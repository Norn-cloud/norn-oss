use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProofManifestEntry {
    pub module: String,
    pub source_sha256: String,
    pub tool: String,
    pub tool_version: String,
    pub axioms: Vec<String>,
    pub unstable_flags: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrustedBaseLog {
    pub entries: Vec<ProofManifestEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestFinding {
    Unsorted { module: String },
    MalformedHash { module: String },
    StaleSource { module: String },
    Tainted { module: String },
    UnverifiedAxioms { module: String },
    Unrecorded { module: String },
}

#[must_use]
pub fn source_sha256(bytes: &[u8]) -> String {
    norn_canonical::hex::encode(&Sha256::digest(bytes))
}

impl TrustedBaseLog {
    #[must_use]
    pub fn audit(&self, current: &BTreeMap<String, String>) -> Vec<ManifestFinding> {
        let mut findings = Vec::new();
        let mut previous: Option<&str> = None;
        for entry in &self.entries {
            let module = || entry.module.clone();
            if previous.is_some_and(|prior| prior >= entry.module.as_str()) {
                findings.push(ManifestFinding::Unsorted { module: module() });
            }
            previous = Some(entry.module.as_str());
            let well_formed = entry.source_sha256.len() == 64
                && entry
                    .source_sha256
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
            let proved = current.get(&entry.module) == Some(&entry.source_sha256);
            if !well_formed {
                findings.push(ManifestFinding::MalformedHash { module: module() });
            }
            if well_formed && !proved {
                findings.push(ManifestFinding::StaleSource { module: module() });
            }
            if !entry.unstable_flags.is_empty() {
                findings.push(ManifestFinding::Tainted { module: module() });
            }
            if !entry.axioms.is_empty() {
                findings.push(ManifestFinding::UnverifiedAxioms { module: module() });
            }
        }
        let recorded: BTreeSet<&String> = self.entries.iter().map(|entry| &entry.module).collect();
        let present: BTreeSet<&String> = current.keys().collect();
        findings.extend(
            present
                .difference(&recorded)
                .map(|module| ManifestFinding::Unrecorded {
                    module: (*module).clone(),
                }),
        );
        findings
    }
}
