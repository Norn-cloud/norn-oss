#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "focused cross-language ontology registry fixtures"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

use norn_checker::validate_ontology_registry;
use norn_ir::JsonValue;
use norn_testkit::hegel::generators as gs;

const COMPANY_PACK: &str =
    include_str!("../../../verification/ontology/packs/company-commerce-v0/pack.json");
const QUANTITY_PACK: &str =
    include_str!("../../../verification/ontology/packs/quantity-units-v0/pack.json");

fn envelope_payload(source: &str) -> JsonValue {
    let envelope: serde_json::Value = serde_json::from_str(source).expect("pack JSON must decode");
    serde_json::from_value(envelope["payload"].clone()).expect("payload must decode")
}

fn packs() -> Vec<JsonValue> {
    vec![
        envelope_payload(COMPANY_PACK),
        envelope_payload(QUANTITY_PACK),
    ]
}

#[test]
fn registry_pack_ids_are_unique() {
    crate::checker_fixture::hegel(256, |tc| {
        let indices = tc.draw(gs::vecs(gs::integers::<usize>().max_value(1)).max_size(5));

        let available = packs();
        let selected: Vec<_> = indices.iter().map(|&i| available[i].clone()).collect();
        let unique = indices.iter().collect::<std::collections::BTreeSet<_>>();
        let accepted = validate_ontology_registry(&selected).is_ok();
        if selected.is_empty() || selected.len() != unique.len() {
            assert!(!accepted);
        }
        if selected.len() == 2 && unique.len() == 2 {
            assert!(accepted);
        }
    });
}
