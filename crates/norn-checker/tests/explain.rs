#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "read-only explanation conformance tests"
)]
use norn_checker::{EntityArtifactSetContext, explain::explain};
use norn_ir::{ArtifactEnvelope, explain::ExplainKind};
use norn_testkit::hegel::generators as gs;
use std::collections::BTreeSet;

fn pool() -> Vec<ArtifactEnvelope> {
    let mut pool: Vec<_> =
        serde_json::from_str(include_str!("../../../fixtures/law-ir/entities.json")).unwrap();
    pool.extend(
        serde_json::from_str::<Vec<ArtifactEnvelope>>(include_str!(
            "../../../fixtures/law-ir/laws.json"
        ))
        .unwrap(),
    );
    pool
}
fn run(pool: &[ArtifactEnvelope], kind: ExplainKind, id: &str) -> norn_ir::explain::ExplainReport {
    explain(
        pool,
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &[],
            tenant: None,
        },
        kind,
        id,
    )
    .expect("admitted explanation")
}

#[test]
fn explanation_is_invariant_under_input_permutation() {
    crate::checker_fixture::hegel(256, |tc| {
        let rotation = tc.draw(gs::integers::<usize>().max_value(79));

        let mut artifacts = pool();
        let expected =
            serde_json::to_value(run(&artifacts, ExplainKind::Law, "erpnext.no_unpaid_ship"))
                .unwrap();
        let count = artifacts.len();
        artifacts.rotate_left(rotation.checked_rem(count).unwrap_or_default());
        if rotation.is_multiple_of(2) {
            artifacts.reverse();
        }
        assert_eq!(
            serde_json::to_value(run(&artifacts, ExplainKind::Law, "erpnext.no_unpaid_ship"))
                .unwrap(),
            expected
        );
    });
}
