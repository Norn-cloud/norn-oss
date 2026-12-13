#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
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

use norn_checker::{check_object_type_defs, object_types::codes};
use norn_ir::ObjectTypeDef;
use norn_testkit::hegel::generators as gs;
use std::collections::BTreeSet;
fn inherited_identity_definitions() -> Vec<ObjectTypeDef> {
    let mut root: ObjectTypeDef = serde_json::from_str(include_str!(
        "../../../fixtures/ir/entity-v2/object-types/sku.object-type.json"
    ))
    .expect("typed source fixture");
    root.name = norn_ir::ObjectTypeName("identity.Root".to_owned());
    root.properties
        .retain(|property| property.id.as_str() == "sku_code");
    root.properties[0].property_type = norn_ir::PropertyType::Text { format: None };
    root.links.clear();
    let mut child = root.clone();
    child.name = norn_ir::ObjectTypeName("identity.Child".to_owned());
    child.extends = Some(root.name.clone());
    child.properties.clear();
    child.identity.clear();
    let mut sibling = child.clone();
    sibling.name = norn_ir::ObjectTypeName("identity.Sibling".to_owned());
    vec![root, child, sibling]
}
#[test]
fn inherited_key_names_are_reserved() {
    crate::checker_fixture::hegel(256, |tc| {
        let child = tc.draw(gs::integers::<usize>().min_value(1usize).max_value(2));
        let redeclare = tc.draw(gs::booleans());
        let suffix = tc.draw(gs::from_regex("[a-z]{1,14}"));

        let mut defs = inherited_identity_definitions();
        defs[child].name = norn_ir::ObjectTypeName(format!("identity.Child{suffix}"));
        if redeclare {
            let key = defs[0].identity[0].clone();
            defs[child].identity.push(key);
        }
        let findings = check_object_type_defs(&defs, &[], &BTreeSet::new());
        assert_eq!(
            findings
                .iter()
                .any(|d| d.code.as_str() == codes::DUPLICATE_KEY_NAME),
            redeclare
        );
    });
}
