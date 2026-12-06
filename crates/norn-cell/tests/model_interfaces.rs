#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

//! Interface definitions are semantic model data for commit admission, not
//! projected SQLite schema.

use norn_cell::{CellError, Model};
use norn_ir::{InterfaceDef, ObjectTypeDef};
use serde_json::json;

fn object_type() -> ObjectTypeDef {
    serde_json::from_value(json!({
        "name": "model.Item",
        "implements": ["model.Named"],
        "properties": [{"id": "name", "type": {"kind": "text"}}]
    }))
    .expect("object type")
}

fn interface(min_length: u64) -> InterfaceDef {
    serde_json::from_value(json!({
        "name": "model.Named",
        "properties": [{
            "id": "name",
            "type": {"kind": "text"},
            "constraints": {"minLength": min_length}
        }]
    }))
    .expect("interface")
}

fn budget_types(count: usize) -> Vec<ObjectTypeDef> {
    (0..count)
        .map(|index| {
            serde_json::from_value(serde_json::json!({ "name": format!("budget.T{index:04}") }))
                .expect("object type")
        })
        .collect()
}

#[test]
fn more_than_4096_types_make_model_new_refuse() {
    let objects = budget_types(4_097);
    let refusal = Model::new(&norn_projections::SqliteDdlInput {
        object_types: &objects,
        property_types: &[],
    })
    .expect_err("an unclassifiable catalog must not become a model");
    let CellError::EffectiveViewRefused(refused) = refusal else {
        panic!("expected the effective-view refusal, got {refusal:?}");
    };
    assert_eq!(
        (refused.dimension, refused.limit),
        ("registered types", 4_096)
    );
}

#[test]
fn exactly_4096_types_still_build_a_model_that_knows_every_type() {
    let objects = budget_types(4_096);
    let model = Model::new(&norn_projections::SqliteDdlInput {
        object_types: &objects,
        property_types: &[],
    })
    .expect("4,096 types classify within budget");
    assert!(model.has_type("budget.T0000"));
    assert!(model.has_type("budget.T4095"));
}
