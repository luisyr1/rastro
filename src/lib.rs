//! Rastro lee un origen y copia lo elegido a otro sitio. El origen no se abre
//! nunca para escritura.

pub mod carve;
pub mod format;
pub mod recover;
pub mod scan;

use std::path::Path;

use anyhow::Result;
use serde::Serialize;

use crate::scan::{scan, Hit, ScanControl};

#[derive(Serialize)]
struct HitJson<'a> {
    name: &'a str,
    folder: &'a str,
    kind: &'a str,
    size: u64,
    confidence: &'a str,
    offset: Option<u64>,
}

pub fn scan_collect(path: &Path) -> Result<Vec<Hit>> {
    let ctrl = ScanControl::new();
    let mut hits = Vec::new();
    scan(path, &ctrl, |hit| hits.push(hit), |_| {})?;
    Ok(hits)
}

pub fn hits_json(hits: &[Hit]) -> Result<String> {
    let rows: Vec<HitJson> = hits
        .iter()
        .map(|hit| {
            let offset = match &hit.locator {
                scan::Locator::Range { offset, .. } => Some(*offset),
                scan::Locator::File(_) => None,
            };
            HitJson {
                name: &hit.name,
                folder: &hit.folder,
                kind: hit.kind.key(),
                size: hit.size,
                confidence: hit.confidence.label(),
                offset,
            }
        })
        .collect();
    Ok(serde_json::to_string_pretty(&rows)?)
}
