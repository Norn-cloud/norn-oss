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
    use hegel::generators as gs;
    let wire = |name: &str| serde_json::Value::String(name.to_owned());
    let kinds = "entity relation action rule connector customization setting business_pack policy widget derived source_schema mapping law defined_concept labels model membership";
    let lifecycles = "draft proposed approved active deprecated superseded rejected";
    let names = |closed: &str| format!("{}|[a-z_]{{1,16}}", closed.replace(' ', "|"));
    crate::assert_hegel(256, |tc| {
        let kind_name = tc.draw(gs::from_regex(&names(kinds)));
        let name = tc.draw(gs::from_regex(&names(lifecycles)));
        let kind = serde_json::from_value::<ArtifactKind>(wire(&kind_name));
        let lifecycle = serde_json::from_value::<ArtifactLifecycle>(wire(&name));
        assert_eq!(
            kind.is_ok(),
            kinds.split(' ').any(|known| known == kind_name)
        );
        assert_eq!(
            lifecycle.is_ok(),
            lifecycles.split(' ').any(|known| known == name)
        );
        if let (Ok(kind), Ok(lifecycle)) = (kind, lifecycle) {
            let expected =
                kind_name == "source_schema" || !matches!(name.as_str(), "approved" | "active");
            assert_eq!(
                direct_artifact_write_allowed(&kind, &lifecycle),
                expected,
                "{kind_name} {name}"
            );
        }
    });
}
