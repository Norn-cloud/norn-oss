//! Source-bound lifecycle inventory, not solver evidence.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "bounded generated fixtures"
)]
use super::*;

pub(super) fn authority(source: &DefinitionSource) -> ApprovedContract {
    ApprovedContract::approve(
        source,
        &BTreeSet::new(),
        json!({"expr":"norn-zen/7"}),
        json!({"store":"empty"}),
        json!({"level":"bounded"}),
    )
    .expect("admitted")
}
