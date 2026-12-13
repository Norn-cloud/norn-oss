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

//! Lifecycle validation codes, guard narrowing, and interface inheritance.

use crate::checker_fixture::code_pointers;
use crate::ir_fixture as ir;
use serde_json::json;
use std::collections::BTreeSet;

use norn_checker::{EntityContext, EntityModel, check_entity_model, lifecycles::codes};
use norn_ir::{ExtensionNamespace, ObjectTypeDef, PropertyTypeName};
use norn_testkit::hegel::generators as gs;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/ir/entity-v2");

fn read(path: &str) -> String {
    std::fs::read_to_string(format!("{FIXTURES}/{path}"))
        .unwrap_or_else(|error| panic!("{path} should be readable: {error}"))
}

fn purchase_order() -> ObjectTypeDef {
    serde_json::from_str(&read("object-types/purchase-order.object-type.json"))
        .expect("purchase order JSON")
}

fn typed_guard(name: &str) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(include_str!("fixtures/lifecycle-typed-guards.json"))
        .expect("typed lifecycle guard fixtures")["guards"][name]
        .clone()
}

/// Check `object_types` as a layer over the base `base`, for `tenant`.
fn run(
    object_types: &[ObjectTypeDef],
    base: &[ObjectTypeDef],
    tenant: Option<&str>,
) -> Vec<(String, String)> {
    let registry = BTreeSet::<PropertyTypeName>::new();
    let tenant = tenant.map(|namespace| ExtensionNamespace(namespace.to_owned()));
    let context = EntityContext {
        catalog: &[],
        registry: &registry,
        base: EntityModel {
            object_types: base,
            ..EntityModel::EMPTY
        },
        tenant: tenant.as_ref(),
    };
    let model = EntityModel {
        object_types,
        ..EntityModel::EMPTY
    };
    code_pointers(check_entity_model(&model, &context))
}

fn submit_guards(guards: &serde_json::Value) -> Vec<(String, String)> {
    let subtype: ObjectTypeDef = serde_json::from_value(serde_json::json!({
        "name": "test.CheckedOrder",
        "extends": "commerce.PurchaseOrder",
        "lifecycles": [ir::lifecycle("status", &["draft"], &["received", "cancelled"], json!([
                { "id": "submit", "from": ["draft"], "to": "submitted", "guards": guards },
                ir::transition("approve", &["submitted"], "approved"),
                ir::transition("receive", &["approved"], "received"),
                ir::transition("reject", &["submitted"], "rejected"),
                ir::transition("revise", &["rejected"], "draft"),
                ir::transition("cancel", &["draft"], "cancelled")
            ]))]
    }))
    .expect("decodes");
    run(&[subtype], &[purchase_order()], None)
}
#[test]
fn subtype_guards_are_monotone() {
    crate::checker_fixture::hegel(256, |tc| {
        let retain = tc.draw(gs::booleans());
        let extra = tc.draw(gs::booleans());
        let reverse = tc.draw(gs::booleans());

        let mut guards = Vec::new();
        if retain {
            guards.push(typed_guard("po-number-nonempty"));
        }
        if extra {
            guards.push(typed_guard("len-po-number-eq-10"));
        }
        if reverse {
            guards.reverse();
        }
        let findings = submit_guards(&json!(guards));
        assert_eq!(
            findings.iter().any(|(code, _)| code == codes::DROPS_GUARD),
            !retain
        );
    });
}
