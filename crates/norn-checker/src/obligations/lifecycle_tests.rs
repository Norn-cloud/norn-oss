//! Source-bound lifecycle inventory, not solver evidence.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "bounded generated fixtures"
)]
use super::*;

pub(super) fn units() -> Value {
    serde_json::from_str(include_str!(
        "../../../../registry/core/artifacts/core.units.json"
    ))
    .expect("units")
}

pub(super) fn jewelry(entity_root: bool) -> Value {
    let mut declarations: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/jewelry_demo.json"))
            .expect("authored source");
    if entity_root {
        declarations[1]["payload"]["scope"]["root"] = json!({"kind":"entity","id":"demo.Melt"});
    }
    declarations
}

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
