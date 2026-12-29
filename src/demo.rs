//! Carpeta de mentira para ver la interfaz sin tocar discos del usuario.

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

pub fn make_demo_dir() -> PathBuf {
    let root = std::env::temp_dir().join("rastro-demo");
    let folder = root.join("VIAJES/DCIM/100CANON");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&folder).expect("no se pudo crear la demo");

    let colors: [([u8; 3], [u8; 3]); 9] = [
        ([30, 90, 140], [250, 180, 90]),
        ([140, 190, 190], [14, 120, 130]),
        ([244, 239, 228], [80, 70, 60]),
        ([20, 70, 80], [250, 160, 70]),
        ([40, 80, 110], [220, 70, 40]),
        ([250, 220, 170], [14, 131, 145]),
        ([60, 90, 70], [240, 230, 210]),
        ([90, 50, 40], [230, 180, 120]),
        ([15, 40, 70], [180, 210, 200]),
    ];
    for (i, (base, accent)) in colors.iter().enumerate() {
        let mut img = image::RgbImage::new(480, 300);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            let dx = x as i32 - 340;
            let dy = y as i32 - 110;
            if dx * dx + dy * dy < 46 * 46 {
                *pixel = image::Rgb(*accent);
            } else if y > 190 {
                *pixel = image::Rgb([
                    base[0].saturating_sub(20),
                    base[1].saturating_sub(10),
                    base[2],
                ]);
            } else {
                *pixel = image::Rgb(*base);
            }
        }
        let path = folder.join(format!("IMG_{:04}.JPG", 4821 + i));
        let file = File::create(&path).expect("jpeg");
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(file, 82);
        encoder
            .encode(img.as_raw(), 480, 300, image::ExtendedColorType::Rgb8)
            .expect("encode");
    }

    fs::write(
        folder.join("contrato.pdf"),
        b"%PDF-1.4\n1 0 obj<<>>endobj\n%%EOF\n",
    )
    .unwrap();
    let mut wav = File::create(folder.join("entrevista.wav")).unwrap();
    wav.write_all(&wav_bytes()).unwrap();
    root.join("VIAJES")
}

fn wav_bytes() -> Vec<u8> {
    let samples = [0u8; 64];
    let data_len = samples.len() as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&8_000u32.to_le_bytes());
    bytes.extend_from_slice(&16_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.extend_from_slice(&samples);
    bytes
}
