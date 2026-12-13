#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

//! Interface definitions are semantic model data for commit admission, not
//! projected SQLite schema.

use crate::hegel_support::{assert_hegel, draw};
use norn_cell::{CellError, Model};
use norn_ir::ObjectTypeDef;

fn budget_types(count: usize) -> Vec<ObjectTypeDef> {
    (0..count)
        .map(|index| {
            serde_json::from_value(serde_json::json!({ "name": format!("budget.T{index:04}") }))
                .expect("object type")
        })
        .collect()
}

#[test]
fn effective_view_admits_exactly_the_bounded_catalog() {
    assert_hegel(6, |tc| {
        let distance = draw(&tc, 0usize..16);
        let limit = 4096usize;
        for count in [
            limit.saturating_sub(distance),
            limit,
            limit.saturating_add(1),
            limit.saturating_add(distance),
        ] {
            let objects = budget_types(count);
            let result = Model::new(&norn_projections::SqliteDdlInput {
                object_types: &objects,
                property_types: &[],
            });
            if count <= limit {
                let model = result.expect("within budget");
                assert!(
                    objects
                        .iter()
                        .all(|object| model.has_type(object.name.as_str()))
                );
            } else {
                assert!(
                    matches!(result,Err(CellError::EffectiveViewRefused(refused)) if refused.dimension=="registered types" && refused.limit==4096)
                );
            }
        }
    });
}
