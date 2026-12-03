use norn_cell::{CommitBatch, FactWriteRow, InstalledDefinitionInput, MAIN_WORLD};

/// A test-only retained set with a synthetic receipt pin.
pub(crate) fn retained(
    canonical_set: String,
    receipt_sha256: impl Into<String>,
    installed_at: u64,
) -> InstalledDefinitionInput {
    InstalledDefinitionInput {
        canonical_set,
        registry: vec![],
        receipt_sha256: receipt_sha256.into(),
        admission_receipt: None,
        readmission: None,
        diff: serde_json::json!({}),
        installed_at,
        layout: None,
    }
}

/// A main-world fixture turn with explicit scope and clock.
pub(crate) fn main_batch(scope: String, logical_time: u64) -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.into(),
        scope,
        logical_time,
        ..CommitBatch::default()
    }
}

pub(crate) fn writes(scope: String, logical_time: u64, writes: Vec<FactWriteRow>) -> CommitBatch {
    CommitBatch {
        writes,
        ..main_batch(scope, logical_time)
    }
}
