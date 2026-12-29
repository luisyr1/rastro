//! Copia los bytes elegidos a otra carpeta. Nunca abre el origen para escritura.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::scan::{Hit, Locator};

pub fn recover_one(hit: &Hit, source_root: &Path, dest_dir: &Path) -> Result<PathBuf> {
    if !dest_dir.is_dir() {
        bail!("el destino no es una carpeta");
    }
    ensure_outside(source_root, dest_dir)?;
    let name = sanitize(&hit.name);
    let final_path = unique_path(dest_dir, &name);
    let tmp = dest_dir.join(format!(
        ".{}.rastro-partial",
        final_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("archivo")
    ));
    let result = (|| -> Result<()> {
        match &hit.locator {
            Locator::File(src) => {
                fs::copy(src, &tmp).with_context(|| format!("no se pudo copiar {}", src.display()))?;
            }
            Locator::Range { path, offset, len } => {
                copy_range(path, *offset, *len, &tmp)?;
            }
        }
        fs::rename(&tmp, &final_path).context("no se pudo dejar el archivo en su sitio")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    Ok(final_path)
}

fn ensure_outside(source_root: &Path, dest_dir: &Path) -> Result<()> {
    let dest = dest_dir
        .canonicalize()
        .context("no se puede resolver el destino")?;
    let Ok(source) = source_root.canonicalize() else {
        return Ok(());
    };
    if source.is_dir() && (dest == source || dest.starts_with(&source)) {
        bail!("el destino está dentro del origen; elige otro disco o otra carpeta");
    }
    if source.is_file() && dest == source {
        bail!("no puedo escribir encima del origen");
    }
    Ok(())
}

fn sanitize(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("archivo");
    let clean: String = base
        .chars()
        .map(|c| if c.is_control() || c == '/' || c == '\\' { '_' } else { c })
        .collect();
    if clean.is_empty() || clean == "." || clean == ".." {
        "archivo".into()
    } else {
        clean
    }
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let direct = dir.join(name);
    if !direct.exists() {
        return direct;
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("archivo");
    let ext = path.extension().and_then(|s| s.to_str());
    for n in 2..10_000 {
        let candidate = match ext {
            Some(ext) => dir.join(format!("{stem} ({n}).{ext}")),
            None => dir.join(format!("{stem} ({n})")),
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}", std::process::id()))
}

fn copy_range(path: &Path, offset: u64, len: u64, dest: &Path) -> Result<()> {
    let mut src = File::open(path).with_context(|| format!("no se puede leer {}", path.display()))?;
    src.seek(SeekFrom::Start(offset))?;
    let mut limited = src.take(len);
    let mut out = File::create(dest)?;
    io::copy(&mut limited, &mut out)?;
    out.flush()?;
    out.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Kind;
    use std::time::SystemTime;

    fn hit(path: PathBuf) -> Hit {
        Hit {
            name: "nota.txt".into(),
            folder: "origen".into(),
            kind: Kind::Document,
            size: 4,
            confidence: crate::carve::Confidence::High,
            modified: Some(SystemTime::UNIX_EPOCH),
            width: None,
            height: None,
            checked: false,
            locator: Locator::File(path),
        }
    }

    #[test]
    fn refuses_a_destination_inside_the_source() {
        let root = std::env::temp_dir().join(format!("rastro-recover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let source = root.join("origen");
        let nested = source.join("salida");
        fs::create_dir_all(&nested).unwrap();
        fs::write(source.join("nota.txt"), b"hola").unwrap();
        let err = recover_one(&hit(source.join("nota.txt")), &source, &nested).unwrap_err();
        assert!(err.to_string().contains("dentro del origen"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn copies_outside_the_source() {
        let root = std::env::temp_dir().join(format!("rastro-recover-ok-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let source = root.join("origen");
        let dest = root.join("destino");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(source.join("nota.txt"), b"hola").unwrap();
        let written = recover_one(&hit(source.join("nota.txt")), &source, &dest).unwrap();
        assert_eq!(fs::read(&written).unwrap(), b"hola");
        let _ = fs::remove_dir_all(&root);
    }
}
