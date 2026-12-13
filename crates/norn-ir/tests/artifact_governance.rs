#![allow(
    clippy::pedantic,
    missing_docs,
    reason = "exhaustive reference table for a security-critical pure guard"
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

use norn_ir::{ArtifactKind, ArtifactLifecycle, direct_artifact_write_allowed};

#[test]
fn every_authority_bearing_kind_requires_governed_approval_and_activation() {
    let wire = |name: &str| serde_json::Value::String(name.to_owned());
    let kinds = "entity relation action rule connector customization setting business_pack policy widget derived source_schema mapping law defined_concept labels model";
    let lifecycles = "draft proposed approved active deprecated superseded rejected";
    crate::check_property(kinds.split(' '), |kind_name| {
        let kind: ArtifactKind = serde_json::from_value(wire(kind_name)).expect("kind");
        for name in lifecycles.split(' ') {
            let lifecycle: ArtifactLifecycle =
                serde_json::from_value(wire(name)).expect("lifecycle");
            let expected = kind_name == "source_schema" || !matches!(name, "approved" | "active");
            assert_eq!(
                direct_artifact_write_allowed(&kind, &lifecycle),
                expected,
                "{kind_name} {name}"
            );
        }
    });
}
