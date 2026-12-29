//! Tallado por firma. Un solo recorrido secuencial localiza cabeceras;
//! el segundo solo lee lo necesario para cerrar cada archivo (cajas,
//! trozos o el marcador de fin). El origen no se modifica.

use std::io::{Read, Seek, SeekFrom};

use memchr::memmem::Finder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
    Gif,
    Webp,
    Pdf,
    Wav,
    Avi,
    Mp4,
}

impl Format {
    pub fn kind(self) -> super::scan::Kind {
        match self {
            Self::Jpeg | Self::Png | Self::Gif | Self::Webp => super::scan::Kind::Image,
            Self::Pdf => super::scan::Kind::Document,
            Self::Wav => super::scan::Kind::Audio,
            Self::Avi | Self::Mp4 => super::scan::Kind::Video,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Pdf => "pdf",
            Self::Wav => "wav",
            Self::Avi => "avi",
            Self::Mp4 => "mp4",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    High,
    Medium,
}

impl Confidence {
    pub fn label(self) -> &'static str {
        match self {
            Self::High => "Alta",
            Self::Medium => "Media",
        }
    }

    pub fn level(self) -> &'static str {
        match self {
            Self::High => "alta",
            Self::Medium => "media",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub offset: u64,
    pub len: u64,
    pub format: Format,
    pub confidence: Confidence,
}

#[derive(Clone, Copy)]
struct Cand {
    offset: u64,
    kind: CandKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CandKind {
    Jpeg,
    Png,
    Gif,
    Pdf,
    Riff,
    Ftyp,
}

const OVERLAP: usize = 16;
const JPEG_MAX: u64 = 40 * 1024 * 1024;
const PNG_MAX: u64 = 40 * 1024 * 1024;
const GIF_MAX: u64 = 20 * 1024 * 1024;
const PDF_MAX: u64 = 80 * 1024 * 1024;
const RIFF_MAX: u64 = 200 * 1024 * 1024;
const MP4_MAX: u64 = 512 * 1024 * 1024;

pub fn carve_reader<R: Read + Seek>(reader: &mut R) -> std::io::Result<Vec<Span>> {
    let len = reader.seek(SeekFrom::End(0))?;
    reader.seek(SeekFrom::Start(0))?;
    carve_reader_window(reader, len, 8 * 1024 * 1024)
}

pub fn carve_reader_window<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    window: usize,
) -> std::io::Result<Vec<Span>> {
    let window = window.max(OVERLAP + 64);
    let mut cands = Vec::new();
    let mut buf = vec![0u8; window];
    let mut offset = 0u64;
    let mut carry = 0usize;

    loop {
        let capacity = buf.len() - carry;
        let n = read_at_least_some(reader, &mut buf[carry..])?;
        let filled = carry + n;
        if filled == 0 {
            break;
        }
        // Una lectura corta ya agotó el origen: el solapamiento no hace falta.
        let last = n < capacity;
        let limit = if last {
            filled
        } else {
            filled.saturating_sub(OVERLAP)
        };
        if limit > 0 {
            collect(&buf[..filled], offset, limit, &mut cands);
        }
        if last || n == 0 {
            break;
        }
        let keep = OVERLAP.min(filled);
        buf.copy_within(filled - keep..filled, 0);
        offset += (filled - keep) as u64;
        carry = keep;
    }

    cands.sort_by_key(|c| (c.offset, c.kind as u8));

    let mut spans = Vec::new();
    let mut cursor = 0u64;
    for cand in cands {
        if cand.offset < cursor {
            continue;
        }
        if let Some(span) = close_span(reader, cand, len) {
            cursor = span.offset + span.len;
            spans.push(span);
        }
    }
    Ok(spans)
}

fn read_at_least_some<R: Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

fn collect(chunk: &[u8], base: u64, limit: usize, out: &mut Vec<Cand>) {
    let jpeg = Finder::new(b"\xFF\xD8\xFF");
    for pos in jpeg.find_iter(chunk) {
        if pos >= limit {
            break;
        }
        if matches!(
            chunk.get(pos + 3).copied(),
            Some(0xE0 | 0xE1 | 0xE2 | 0xDB | 0xC0 | 0xC2 | 0xC4 | 0xFE | 0xEE)
        ) {
            out.push(Cand {
                offset: base + pos as u64,
                kind: CandKind::Jpeg,
            });
        }
    }
    push_literal(chunk, base, limit, b"\x89PNG\r\n\x1a\n", CandKind::Png, out);
    push_literal(chunk, base, limit, b"GIF87a", CandKind::Gif, out);
    push_literal(chunk, base, limit, b"GIF89a", CandKind::Gif, out);
    push_literal(chunk, base, limit, b"%PDF-", CandKind::Pdf, out);
    push_literal(chunk, base, limit, b"RIFF", CandKind::Riff, out);

    let ftyp = Finder::new(b"ftyp");
    for pos in ftyp.find_iter(chunk) {
        if pos < 4 {
            continue;
        }
        // La caja empieza cuatro bytes antes. Si ese inicio cae en la zona
        // de solape, la verá la ventana siguiente.
        let start = pos - 4;
        if start >= limit {
            continue;
        }
        out.push(Cand {
            offset: base + start as u64,
            kind: CandKind::Ftyp,
        });
    }
}

fn push_literal(chunk: &[u8], base: u64, limit: usize, magic: &[u8], kind: CandKind, out: &mut Vec<Cand>) {
    let finder = Finder::new(magic);
    for pos in finder.find_iter(chunk) {
        if pos >= limit {
            break;
        }
        out.push(Cand {
            offset: base + pos as u64,
            kind,
        });
    }
}

fn close_span<R: Read + Seek>(reader: &mut R, cand: Cand, file_len: u64) -> Option<Span> {
    let (end, format, confidence) = match cand.kind {
        CandKind::Jpeg => {
            let end = find_eoi(reader, cand.offset, file_len)?;
            (end, Format::Jpeg, Confidence::High)
        }
        CandKind::Png => {
            let end = png_end(reader, cand.offset, file_len)?;
            (end, Format::Png, Confidence::High)
        }
        CandKind::Gif => {
            let end = gif_end(reader, cand.offset, file_len)?;
            (end, Format::Gif, Confidence::High)
        }
        CandKind::Pdf => {
            let end = pdf_end(reader, cand.offset, file_len)?;
            (end, Format::Pdf, Confidence::High)
        }
        CandKind::Riff => riff_span(reader, cand.offset, file_len)?,
        CandKind::Ftyp => mp4_end(reader, cand.offset, file_len)?,
    };
    let len = end.checked_sub(cand.offset)?;
    if len == 0 {
        return None;
    }
    Some(Span {
        offset: cand.offset,
        len,
        format,
        confidence,
    })
}

fn read_exact_at<R: Read + Seek>(reader: &mut R, at: u64, buf: &mut [u8]) -> Option<()> {
    reader.seek(SeekFrom::Start(at)).ok()?;
    reader.read_exact(buf).ok()
}

fn find_eoi<R: Read + Seek>(reader: &mut R, start: u64, file_len: u64) -> Option<u64> {
    let max = JPEG_MAX.min(file_len.saturating_sub(start));
    if max < 32 {
        return None;
    }
    reader.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = [0u8; 1024 * 1024];
    let mut prev = 0u8;
    let mut seen = 0u64;
    while seen < max {
        let want = ((max - seen) as usize).min(buf.len());
        let n = read_some(reader, &mut buf[..want])?;
        if n == 0 {
            return None;
        }
        if prev == 0xFF && buf[0] == 0xD9 {
            return Some(start + seen + 1);
        }
        if n >= 2 {
            for i in 0..n - 1 {
                if buf[i] == 0xFF && buf[i + 1] == 0xD9 {
                    return Some(start + seen + i as u64 + 2);
                }
            }
        }
        prev = buf[n - 1];
        seen += n as u64;
    }
    None
}

fn read_some<R: Read>(reader: &mut R, buf: &mut [u8]) -> Option<usize> {
    loop {
        match reader.read(buf) {
            Ok(n) => return Some(n),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
}

fn png_end<R: Read + Seek>(reader: &mut R, start: u64, file_len: u64) -> Option<u64> {
    let mut sig = [0u8; 8];
    read_exact_at(reader, start, &mut sig)?;
    if &sig != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut i = start + 8;
    let limit = start + PNG_MAX.min(file_len.saturating_sub(start));
    while i + 12 <= file_len && i < limit {
        let mut hdr = [0u8; 8];
        read_exact_at(reader, i, &mut hdr)?;
        let data_len = u32::from_be_bytes(hdr[0..4].try_into().ok()?) as u64;
        if data_len > PNG_MAX {
            return None;
        }
        let next = i + 8 + data_len + 4;
        if next > file_len {
            return None;
        }
        let typ = &hdr[4..8];
        if typ == b"IEND" {
            return Some(next);
        }
        i = next;
    }
    None
}

fn gif_end<R: Read + Seek>(reader: &mut R, start: u64, file_len: u64) -> Option<u64> {
    let mut head = [0u8; 13];
    read_exact_at(reader, start, &mut head)?;
    if &head[0..6] != b"GIF87a" && &head[0..6] != b"GIF89a" {
        return None;
    }
    let mut pos = start + 13;
    let packed = head[10];
    if packed & 0x80 != 0 {
        let n = 3u64 * (1u64 << ((packed & 0x07) + 1));
        pos += n;
    }
    let limit = start + GIF_MAX.min(file_len.saturating_sub(start));
    if pos > file_len {
        return None;
    }
    while pos < limit && pos < file_len {
        let mut sep = [0u8; 1];
        read_exact_at(reader, pos, &mut sep)?;
        pos += 1;
        match sep[0] {
            0x3B => return Some(pos),
            0x21 => {
                pos += 1; // etiqueta
                if pos > file_len {
                    return None;
                }
                skip_subblocks(reader, &mut pos, file_len)?;
            }
            0x2C => {
                let mut desc = [0u8; 9];
                read_exact_at(reader, pos, &mut desc)?;
                pos += 9;
                if desc[8] & 0x80 != 0 {
                    let n = 3u64 * (1u64 << ((desc[8] & 0x07) + 1));
                    pos += n;
                }
                pos += 1; // tamaño mínimo de código LZW
                if pos > file_len {
                    return None;
                }
                skip_subblocks(reader, &mut pos, file_len)?;
            }
            _ => return None,
        }
    }
    None
}

fn skip_subblocks<R: Read + Seek>(reader: &mut R, pos: &mut u64, file_len: u64) -> Option<()> {
    loop {
        if *pos >= file_len {
            return None;
        }
        let mut len = [0u8; 1];
        read_exact_at(reader, *pos, &mut len)?;
        *pos += 1;
        if len[0] == 0 {
            return Some(());
        }
        *pos += u64::from(len[0]);
        if *pos > file_len {
            return None;
        }
    }
}

fn pdf_end<R: Read + Seek>(reader: &mut R, start: u64, file_len: u64) -> Option<u64> {
    let mut sig = [0u8; 5];
    read_exact_at(reader, start, &mut sig)?;
    if &sig != b"%PDF-" {
        return None;
    }
    let max = PDF_MAX.min(file_len.saturating_sub(start));
    reader.seek(SeekFrom::Start(start)).ok()?;
    let finder = Finder::new(b"%%EOF");
    let mut buf = [0u8; 256 * 1024];
    // window_base es el offset absoluto de window[0]. Se recorta para no
    // guardar el PDF entero, dejando cola suficiente para el marcador.
    let mut window = Vec::new();
    let mut window_base = start;
    let mut seen = 0u64;
    while seen < max {
        let want = ((max - seen) as usize).min(buf.len());
        let n = read_some(reader, &mut buf[..want])?;
        if n == 0 {
            return None;
        }
        window.extend_from_slice(&buf[..n]);
        if let Some(rel) = finder.find(&window) {
            let mut end = window_base + rel as u64 + 5;
            if rel + 5 < window.len() && matches!(window[rel + 5], b'\n' | b'\r') {
                end += 1;
            }
            return Some(end.min(file_len));
        }
        if window.len() > 16 {
            let drop_n = window.len() - 8;
            window.drain(..drop_n);
            window_base += drop_n as u64;
        }
        seen += n as u64;
    }
    None
}

fn riff_span<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    file_len: u64,
) -> Option<(u64, Format, Confidence)> {
    let mut hdr = [0u8; 12];
    read_exact_at(reader, start, &mut hdr)?;
    if &hdr[0..4] != b"RIFF" {
        return None;
    }
    let size = u32::from_le_bytes(hdr[4..8].try_into().ok()?) as u64;
    let format = match &hdr[8..12] {
        b"WEBP" => Format::Webp,
        b"WAVE" => Format::Wav,
        b"AVI " => Format::Avi,
        _ => return None,
    };
    let total = 8 + size;
    if total < 12 || total > RIFF_MAX || start + total > file_len {
        return None;
    }
    Some((start + total, format, Confidence::High))
}

fn mp4_end<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    file_len: u64,
) -> Option<(u64, Format, Confidence)> {
    let mut i = start;
    let mut saw_ftyp = false;
    let mut saw_media = false;
    for n in 0..64 {
        if i + 8 > file_len || i - start > MP4_MAX {
            break;
        }
        let mut hdr = [0u8; 8];
        read_exact_at(reader, i, &mut hdr)?;
        let size32 = u32::from_be_bytes(hdr[0..4].try_into().ok()?);
        let typ = &hdr[4..8];
        if !is_box(typ) {
            break;
        }
        let size = box_size(reader, i, size32, file_len)?;
        if n == 0 && (typ != b"ftyp" || size > 4096) {
            return None;
        }
        if size < 8 || i + size > file_len {
            break;
        }
        if typ == b"ftyp" {
            saw_ftyp = true;
        }
        if typ == b"mdat" || typ == b"moov" {
            saw_media = true;
        }
        i += size;
    }
    if !saw_ftyp || i <= start + 8 {
        return None;
    }
    let confidence = if saw_media {
        Confidence::High
    } else {
        Confidence::Medium
    };
    Some((i, Format::Mp4, confidence))
}

fn is_box(typ: &[u8]) -> bool {
    typ.iter().all(|b| b.is_ascii_alphanumeric() || *b == b' ')
}

fn box_size<R: Read + Seek>(reader: &mut R, at: u64, size32: u32, file_len: u64) -> Option<u64> {
    if size32 == 1 {
        let mut ext = [0u8; 8];
        read_exact_at(reader, at + 8, &mut ext)?;
        let size = u64::from_be_bytes(ext);
        if size < 16 {
            return None;
        }
        Some(size)
    } else if size32 == 0 {
        Some(file_len - at)
    } else if size32 >= 8 {
        Some(u64::from(size32))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn jpeg_bytes() -> Vec<u8> {
        let img = image::RgbImage::from_pixel(16, 12, image::Rgb([20, 80, 140]));
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut cursor, image::ImageFormat::Jpeg)
            .unwrap();
        cursor.into_inner()
    }

    fn png_bytes() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(10, 8, image::Rgba([10, 200, 90, 255]));
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        cursor.into_inner()
    }

    fn gif_bytes() -> Vec<u8> {
        let img = image::RgbImage::from_pixel(8, 8, image::Rgb([200, 40, 40]));
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut cursor, image::ImageFormat::Gif)
            .unwrap();
        cursor.into_inner()
    }

    fn wrap(payload: &[u8], pad_before: usize) -> Vec<u8> {
        let mut data = vec![0xA5; pad_before];
        data.extend_from_slice(payload);
        data.extend_from_slice(&[0x5A; 32]);
        data
    }

    #[test]
    fn finds_jpeg_png_and_gif_between_noise() {
        let jpeg = jpeg_bytes();
        let png = png_bytes();
        let gif = gif_bytes();
        let mut data = wrap(&jpeg, 100);
        let png_at = data.len();
        data.extend_from_slice(&png);
        data.extend_from_slice(&[0x11; 50]);
        let gif_at = data.len();
        data.extend_from_slice(&gif);
        data.extend_from_slice(&[0x22; 20]);

        let mut cursor = Cursor::new(data.clone());
        let spans = carve_reader_window(&mut cursor, data.len() as u64, 128).unwrap();
        assert!(spans.len() >= 3, "{spans:?}");
        let jpeg_span = spans.iter().find(|s| s.format == Format::Jpeg).unwrap();
        assert_eq!(jpeg_span.offset, 100);
        assert_eq!(jpeg_span.len, jpeg.len() as u64);
        let png_span = spans.iter().find(|s| s.format == Format::Png).unwrap();
        assert_eq!(png_span.offset, png_at as u64);
        assert_eq!(png_span.len, png.len() as u64);
        let gif_span = spans.iter().find(|s| s.format == Format::Gif).unwrap();
        assert_eq!(gif_span.offset, gif_at as u64);

        let carved = &data[jpeg_span.offset as usize..(jpeg_span.offset + jpeg_span.len) as usize];
        assert!(image::load_from_memory(carved).is_ok());
    }

    #[test]
    fn ignores_random_bytes_and_a_truncated_header() {
        let mut data = vec![0u8; 4096];
        data[100] = 0xFF;
        data[101] = 0xD8;
        data[102] = 0xFF;
        data[103] = 0x00; // cuarto byte imposible en un JPEG real
        let mut cursor = Cursor::new(data.clone());
        let spans = carve_reader(&mut cursor).unwrap();
        assert!(spans.is_empty(), "{spans:?}");
    }

    #[test]
    fn finds_pdf_and_a_small_mp4() {
        let pdf = b"%PDF-1.4\n1 0 obj<</Type/Catalog>>endobj\n%%EOF\n";
        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&20u32.to_be_bytes());
        mp4.extend_from_slice(b"ftypisom");
        mp4.extend_from_slice(&0u32.to_be_bytes());
        mp4.extend_from_slice(b"isom");
        mp4.extend_from_slice(&8u32.to_be_bytes());
        mp4.extend_from_slice(b"mdat");
        let mut data = Vec::new();
        data.extend_from_slice(&[0u8; 40]);
        let pdf_at = data.len();
        data.extend_from_slice(pdf);
        data.extend_from_slice(&[0u8; 16]);
        let mp4_at = data.len();
        data.extend_from_slice(&mp4);

        let len = data.len() as u64;
        let mut cursor = Cursor::new(data);
        let spans = carve_reader_window(&mut cursor, len, 64).unwrap();
        let pdf_span = spans.iter().find(|s| s.format == Format::Pdf).unwrap();
        assert_eq!(pdf_span.offset, pdf_at as u64);
        assert_eq!(pdf_span.confidence, Confidence::High);
        let mp4_span = spans.iter().find(|s| s.format == Format::Mp4).unwrap();
        assert_eq!(mp4_span.offset, mp4_at as u64);
        assert_eq!(mp4_span.len, mp4.len() as u64);
        assert_eq!(mp4_span.confidence, Confidence::High);
    }
}
