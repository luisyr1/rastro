//! Recorre una carpeta o talla un archivo o dispositivo. En ambos casos
//! el origen se abre solo para lectura.

use std::fs::{self, File};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{bail, Context, Result};

use crate::carve::{self, Confidence, Format, Span};
use crate::format::folder_label;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Image,
    Video,
    Document,
    Audio,
    Other,
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Document => "document",
            Self::Audio => "audio",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Locator {
    File(PathBuf),
    Range { path: PathBuf, offset: u64, len: u64 },
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub name: String,
    pub folder: String,
    pub kind: Kind,
    pub size: u64,
    pub confidence: Confidence,
    pub modified: Option<SystemTime>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub checked: bool,
    pub locator: Locator,
}

pub struct ScanControl {
    pub cancel: Arc<AtomicBool>,
}

impl ScanControl {
    pub fn new() -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

const MAX_HITS: usize = 50_000;
const SKIP_DIRS: &[&str] = &["node_modules", "target", "__pycache__"];

pub fn scan(
    path: &Path,
    ctrl: &ScanControl,
    mut on_hit: impl FnMut(Hit),
    mut on_progress: impl FnMut(f32),
) -> Result<usize> {
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("no se puede abrir {}", path.display()))?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        let followed = fs::metadata(path)
            .with_context(|| format!("no se puede seguir {}", path.display()))?;
        if followed.is_dir() {
            return scan_dir(path, ctrl, &mut on_hit);
        }
        return scan_blob(path, followed.len(), ctrl, &mut on_hit, &mut on_progress);
    }
    if ft.is_dir() {
        return scan_dir(path, ctrl, &mut on_hit);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if ft.is_file() || ft.is_block_device() {
            return scan_blob(path, meta.len(), ctrl, &mut on_hit, &mut on_progress);
        }
    }
    #[cfg(not(unix))]
    if ft.is_file() {
        return scan_blob(path, meta.len(), ctrl, &mut on_hit, &mut on_progress);
    }
    bail!("elige una carpeta, una imagen de disco o un dispositivo");
}

fn scan_dir(root: &Path, ctrl: &ScanControl, on_hit: &mut impl FnMut(Hit)) -> Result<usize> {
    let mut stack = vec![root.to_path_buf()];
    let mut count = 0usize;
    while let Some(dir) = stack.pop() {
        if ctrl.cancel.load(Ordering::Relaxed) || count >= MAX_HITS {
            break;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if ctrl.cancel.load(Ordering::Relaxed) || count >= MAX_HITS {
                break;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&name.as_ref()) {
                    stack.push(path);
                }
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let meta = entry.metadata().ok();
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let modified = meta.and_then(|m| m.modified().ok());
            let mut header = [0u8; 32];
            let n = File::open(&path)
                .and_then(|mut f| std::io::Read::read(&mut f, &mut header))
                .unwrap_or(0);
            let (kind, confidence) = classify(&name, &header[..n], size);
            on_hit(Hit {
                folder: folder_label(&path),
                name: name.into_owned(),
                kind,
                size,
                confidence,
                modified,
                width: None,
                height: None,
                checked: false,
                locator: Locator::File(path),
            });
            count += 1;
        }
    }
    Ok(count)
}

fn classify(name: &str, header: &[u8], _size: u64) -> (Kind, Confidence) {
    if let Some(format) = sniff(header) {
        return (format.kind(), Confidence::High);
    }
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    let kind = match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "tif" | "tiff" | "bmp" => Kind::Image,
        "mp4" | "mov" | "m4v" | "mkv" | "avi" | "webm" => Kind::Video,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "odt" | "rtf" | "csv" => {
            Kind::Document
        }
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" => Kind::Audio,
        _ => Kind::Other,
    };
    // Sin firma reconocible no damos por cerrada la cabecera.
    (kind, Confidence::Medium)
}

fn sniff(header: &[u8]) -> Option<Format> {
    if header.len() >= 3 && header.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(Format::Jpeg);
    }
    if header.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(Format::Png);
    }
    if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") {
        return Some(Format::Gif);
    }
    if header.starts_with(b"%PDF-") {
        return Some(Format::Pdf);
    }
    if header.len() >= 12 && header.starts_with(b"RIFF") {
        return match &header[8..12] {
            b"WEBP" => Some(Format::Webp),
            b"WAVE" => Some(Format::Wav),
            b"AVI " => Some(Format::Avi),
            _ => None,
        };
    }
    if header.len() >= 12 && &header[4..8] == b"ftyp" {
        return Some(Format::Mp4);
    }
    None
}

fn scan_blob(
    path: &Path,
    _len: u64,
    ctrl: &ScanControl,
    on_hit: &mut impl FnMut(Hit),
    on_progress: &mut impl FnMut(f32),
) -> Result<usize> {
    let mut file = File::open(path)
        .with_context(|| format!("no se puede leer {}", path.display()))?;
    // El informe de progreso sale del propio tallado por tramos.
    let spans = carve_with_progress(&mut file, ctrl, on_progress)?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("archivo");
    let folder = stem.to_string();
    let mut counters = [0u32; 8];
    let mut count = 0usize;
    for span in spans {
        if ctrl.cancel.load(Ordering::Relaxed) || count >= MAX_HITS {
            break;
        }
        let idx = span.format as usize;
        counters[idx] += 1;
        let n = counters[idx];
        on_hit(hit_from_span(path, &folder, span, n));
        count += 1;
    }
    on_progress(1.0);
    Ok(count)
}

fn hit_from_span(path: &Path, folder: &str, span: Span, n: u32) -> Hit {
    Hit {
        name: format!("REC_{n:04}.{}", span.format.extension()),
        folder: folder.to_string(),
        kind: span.format.kind(),
        size: span.len,
        confidence: span.confidence,
        modified: None,
        width: None,
        height: None,
        checked: false,
        locator: Locator::Range {
            path: path.to_path_buf(),
            offset: span.offset,
            len: span.len,
        },
    }
}

fn carve_with_progress<R: Read + Seek>(
    reader: &mut R,
    ctrl: &ScanControl,
    on_progress: &mut impl FnMut(f32),
) -> Result<Vec<Span>> {
    if ctrl.cancel.load(Ordering::Relaxed) {
        return Ok(Vec::new());
    }
    on_progress(0.02);
    let spans = carve::carve_reader(reader).context("falló el tallado del origen")?;
    on_progress(0.9);
    Ok(spans)
}

/// Descripción corta del volumen que contiene `path` (etiqueta, sistema, tamaño).
pub fn describe_source(path: &Path) -> (String, String) {
    let fallback = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("origen")
        .to_string();
    let output = std::process::Command::new("findmnt")
        .args(["-J", "-o", "LABEL,FSTYPE,SIZE", "-T"])
        .arg(path)
        .output();
    let Ok(output) = output else {
        return (fallback, "carpeta".into());
    };
    if !output.status.success() {
        return (fallback, "carpeta".into());
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        return (fallback, "carpeta".into());
    };
    let fs = value
        .get("filesystems")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first());
    let Some(fs) = fs else {
        return (fallback, "carpeta".into());
    };
    let label = fs
        .get("label")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&fallback)
        .to_string();
    let fstype = fs.get("fstype").and_then(|v| v.as_str()).unwrap_or("");
    let size = fs.get("size").and_then(|v| v.as_str()).unwrap_or("");
    let meta = if size.is_empty() && fstype.is_empty() {
        "carpeta".into()
    } else {
        format!("{size} · {}", pretty_fs(fstype))
    };
    (label, meta)
}

fn pretty_fs(fstype: &str) -> String {
    match fstype {
        "exfat" => "exFAT".into(),
        "vfat" => "FAT".into(),
        "ntfs" => "NTFS".into(),
        "" => "carpeta".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_tree() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rastro-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("DCIM")).unwrap();
        let jpeg = {
            let img = image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3]));
            let mut c = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut c, image::ImageFormat::Jpeg)
                .unwrap();
            c.into_inner()
        };
        fs::write(dir.join("DCIM/IMG_0001.jpg"), &jpeg).unwrap();
        fs::write(dir.join("DCIM/notas.txt"), b"hola").unwrap();
        let mut empty = File::create(dir.join("DCIM/vacio.txt")).unwrap();
        empty.write_all(b"").unwrap();
        dir
    }

    #[test]
    fn directory_scan_marks_a_real_jpeg_as_high() {
        let dir = temp_tree();
        let ctrl = ScanControl::new();
        let mut hits = Vec::new();
        scan(&dir, &ctrl, |h| hits.push(h), |_| {}).unwrap();
        let jpeg = hits.iter().find(|h| h.name == "IMG_0001.jpg").unwrap();
        assert_eq!(jpeg.kind, Kind::Image);
        assert_eq!(jpeg.confidence, Confidence::High);
        let notes = hits.iter().find(|h| h.name == "notas.txt").unwrap();
        assert_eq!(notes.kind, Kind::Document);
        assert_eq!(notes.confidence, Confidence::Medium);
        let _ = fs::remove_dir_all(&dir);
    }
}
