#![doc = " Source-hash proof manifest and trusted-base log."]
#![doc = ""]
#![doc = " Each [`ProofManifestEntry`] records one verified proof root: the SHA-256 of"]
#![doc = " its source when it was proved, the tool that proved it, the axioms the"]
#![doc = " verdict trusts and any unstable flags it ran with. [`TrustedBaseLog::audit`]"]
#![doc = " fails closed when a root's source changed without re-proving, a flag taints"]
#![doc = " a verdict, or a root is unrecorded."]

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[doc = " One verified proof root and the trusted base its verdict rests on."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProofManifestEntry {
    #[doc = " Repository-relative path of the proof root."]
    pub module: String,
    #[doc = " Lower-case hex SHA-256 of the root's bytes when it was proved."]
    pub source_sha256: String,
    pub tool: String,
    pub tool_version: String,
    #[doc = " Axioms and trusted external items the verdict assumes."]
    pub axioms: Vec<String>,
    #[doc = " Unstable or unsound-by-default flags the proof ran with."]
    pub unstable_flags: Vec<String>,
}

#[doc = " The proof roots a set of verdicts rests on, sorted by module."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrustedBaseLog {
    pub entries: Vec<ProofManifestEntry>,
}

#[doc = " One reason a [`TrustedBaseLog`] does not match the current sources."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestFinding {
    #[doc = " Entries are not strictly sorted by module (or repeat one)."]
    Unsorted { module: String },
    #[doc = " The recorded hash is not 64 lower-case hex digits."]
    MalformedHash { module: String },
    #[doc = " The root's current source differs from the proved source, or is gone."]
    StaleSource { module: String },
    #[doc = " The proof ran with unstable flags."]
    Tainted { module: String },
    #[doc = " A current proof root has no entry."]
    Unrecorded { module: String },
}

#[doc = " Lower-case hex SHA-256 of `bytes`."]
#[must_use]
pub fn source_sha256(bytes: &[u8]) -> String {
    norn_canonical::hex::encode(&Sha256::digest(bytes))
}

impl TrustedBaseLog {
    #[doc = " Compare the log with `current`, the lower-case hex SHA-256 of every"]
    #[doc = " current proof root keyed by module. An empty result means every root"]
    #[doc = " is recorded, unchanged since it was proved, and untainted."]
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
