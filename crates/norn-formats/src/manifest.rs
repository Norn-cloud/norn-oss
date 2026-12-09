//! A pack's source-reading manifest: the format family, where its pinned
//! originals live, and what the pack projects. Reading stays free of the file
//! system: the caller loads each pinned file by its path under the originals
//! root and bounds what it reads.

use std::collections::BTreeSet;

use norn_ir::OntologySource;
use serde::Deserialize;

use crate::contract::{SchemaImport, SchemaImporter as _};
use crate::pack::ProjectionSpec;
use crate::xsd::{MAX_BUNDLE_BYTES, XsdConfig, XsdFile, XsdReader};

/// A pack's source-reading manifest.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    /// The format family; `xsd` today.
    pub format: String,
    /// The URL prefix every pinned file path starts with; the rest of the
    /// path is the file's location under the originals root.
    pub originals_base: String,
    /// The caller-supplied observation time (no clock is read).
    pub observed_at: String,
    /// Licence, release and per-file SHA-256 pins.
    pub admission: OntologySource,
    /// What the pack projects, and its committed contract.
    pub projection: ProjectionSpec,
}

impl Manifest {
    /// Read every pinned original with the reader of the manifest's format.
    /// `load` returns the bytes at a pin's location under the originals root.
    ///
    /// # Errors
    /// No pinned file, a repeated pin, a pin outside `originalsBase`, a
    /// failed load, a bundle over 64 MiB, or a format without a reader.
    pub fn read(
        &self,
        mut load: impl FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> Result<SchemaImport, String> {
        let pins = self.admission.files.clone().unwrap_or_default();
        if pins.is_empty() {
            return Err("admission pins no file".into());
        }
        if !self.originals_base.ends_with('/') {
            return Err("originalsBase must end with `/`".into());
        }
        let mut total = 0_usize;
        let mut seen = BTreeSet::new();
        let mut bytes = Vec::with_capacity(pins.len());
        for pin in &pins {
            if !seen.insert(pin.path.as_str()) {
                return Err(format!("duplicate pinned path {}", pin.path));
            }
            let relative = pin
                .path
                .strip_prefix(&self.originals_base)
                .filter(|rest| {
                    !rest.is_empty()
                        && !rest.starts_with('/')
                        && !rest.split('/').any(|step| step.is_empty() || step == "..")
                })
                .ok_or_else(|| format!("{} is not a file under originalsBase", pin.path))?;
            let file = load(relative)?;
            total = total.saturating_add(file.len());
            if total > MAX_BUNDLE_BYTES {
                return Err("schema bundle exceeds 64 MiB".to_owned());
            }
            bytes.push(file);
        }
        match self.format.as_str() {
            "xsd" => {
                let files: Vec<XsdFile<'_>> = pins
                    .iter()
                    .zip(&bytes)
                    .map(|(pin, bytes)| XsdFile {
                        path: &pin.path,
                        bytes,
                    })
                    .collect();
                let config = XsdConfig {
                    admission: self.admission.clone(),
                    observed_at: self.observed_at.clone(),
                };
                Ok(XsdReader.import(&files, &config))
            }
            other => Err(format!("no reader for format {other:?}")),
        }
    }
}
