//! Pure projections of governed ontology records into deterministic intelligence receipts.

use std::{collections::BTreeSet, fmt};

use norn_ir::canonical::{canonical_json_of, domain_hash_hex, nfc};
use serde::{Deserialize, Serialize};

pub mod anomaly;
pub mod bench;
pub mod blast_radius;
pub mod causal;
pub mod compliance;
pub mod digital_twin;
pub mod hierarchical;
pub mod ocel;
pub mod ocel_trace;
pub mod optimize_compiler;
pub mod reconcile;
pub mod scoped;
pub mod stochastic;
pub mod survival;
pub mod variance;

/// Immutable ledger and Definition provenance supplied by the snapshot reader.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Snapshot {
    pub sequence: u64,
    pub definition_sha256: String,
}

/// Output and a domain-separated SHA-256 commitment to its inputs and evidence.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Receipt<T> {
    pub snapshot: Snapshot,
    pub input_sha256: String,
    pub evidence: T,
    pub receipt_sha256: String,
}

impl<T: Serialize> Receipt<T> {
    /// Canonical receipt bytes for storage, exchange or deterministic comparisons.
    pub fn to_canonical_json_bytes(&self) -> Result<Vec<u8>, IntelligenceError> {
        canonical_json_of(self).map_err(|error| IntelligenceError::Canonical(error.to_string()))
    }
}

/// A typed object identity. Identifiers need only be unique within an `ObjectType`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
pub struct ObjectRef {
    pub object_type: String,
    pub object_id: String,
}

impl ObjectRef {
    fn validate(&self) -> Result<(), IntelligenceError> {
        identifier(&self.object_type)?;
        identifier(&self.object_id)
    }
}

/// Fail-closed errors shared by the pure compilers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntelligenceError {
    InvalidInput(String),
    Arithmetic,
    Canonical(String),
    Solver(String),
}

impl fmt::Display for IntelligenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(message) => write!(f, "invalid intelligence input: {message}"),
            Self::Arithmetic => f.write_str("intelligence arithmetic exceeded its supported range"),
            Self::Canonical(message) => {
                write!(f, "intelligence receipt encoding failed: {message}")
            }
            Self::Solver(message) => write!(f, "optimization evidence failed: {message}"),
        }
    }
}

impl std::error::Error for IntelligenceError {}

fn invalid(message: impl Into<String>) -> IntelligenceError {
    IntelligenceError::InvalidInput(message.into())
}

fn identifier(value: &str) -> Result<(), IntelligenceError> {
    if value.trim().is_empty() || nfc(value) != value {
        return Err(invalid(format!("invalid identifier {value:?}")));
    }
    Ok(())
}

fn unique<'a>(ids: impl IntoIterator<Item = &'a str>) -> Result<(), IntelligenceError> {
    let mut seen = BTreeSet::new();
    for id in ids {
        identifier(id)?;
        if !seen.insert(id) {
            return Err(invalid(format!("duplicate identifier {id}")));
        }
    }
    Ok(())
}

fn sha256(value: &str) -> Result<(), IntelligenceError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(invalid("expected a lowercase SHA-256 digest"));
    }
    Ok(())
}

fn finite(value: f64) -> Result<f64, IntelligenceError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(IntelligenceError::Arithmetic)
    }
}

fn count(value: usize) -> Result<f64, IntelligenceError> {
    u32::try_from(value)
        .ok()
        .map(f64::from)
        .ok_or(IntelligenceError::Arithmetic)
}

fn digest(domain: &[u8], value: &impl Serialize) -> Result<String, IntelligenceError> {
    domain_hash_hex(domain, value).map_err(|error| IntelligenceError::Canonical(error.to_string()))
}

fn receipt<T: Serialize>(
    domain: &[u8],
    snapshot: &Snapshot,
    input: &impl Serialize,
    evidence: T,
) -> Result<Receipt<T>, IntelligenceError> {
    sha256(&snapshot.definition_sha256)?;
    let input_sha256 = digest(b"norn.intelligence.input.v1\0", &(domain, input))?;
    let receipt_sha256 = digest(domain, &(snapshot, &input_sha256, &evidence))?;
    Ok(Receipt {
        snapshot: snapshot.clone(),
        input_sha256,
        evidence,
        receipt_sha256,
    })
}
