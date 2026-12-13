#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "QUERY-FANOUT native conformance"
)]

use super::query_support::fanout::{
    Fixture, fanout_batch as batch, fanout_fixture as fixture, holding, tags,
};
use crate::hegel_support::{VecOf, assert_hegel, draw};
use norn_cell::compute::{Engine, ivm::IncrementalQuestion};
use norn_cell::test_door::TestCommit as _;
use norn_ir::Decimal;

#[test]
fn catalog_link_multiplicity_preserves_numeric_membership_and_delta_equals_recompute() {
    assert_hegel(16, |tc| {
        let population = draw(&tc, VecOf((0i64..1000, 0u8..6), 1..7));
        let Fixture {
            mut store,
            plan,
            context,
            ..
        } = fixture();
        let mut initial = batch();
        initial.writes = population
            .iter()
            .enumerate()
            .map(|(i, (value, _))| holding(&format!("H{i}"), *value))
            .collect();
        store.commit(&initial).expect("seed");
        let mut ivm = IncrementalQuestion::rebuild(&store, &plan, context.clone(), |_| Ok(true))
            .expect("rebuild");
        let numeric = ivm.result().rows.clone();
        let mut enrichment = batch();
        for (i, (_, count)) in population.iter().enumerate() {
            tags(&mut enrichment, &format!("H{i}"), *count);
        }
        store.commit(&enrichment).expect("catalog links");
        ivm.advance(&store, context.clone(), |_| Ok(true))
            .expect("link-only delta");
        let mut exact = store
            .evaluate_question(&plan, context, |_| Ok(true))
            .expect("recompute");
        exact.engine = Engine::Ivm;
        assert_eq!(ivm.result(), &exact);
        assert_eq!(&exact.rows, &numeric);
        let expected: i64 = population.iter().map(|(value, _)| value).sum();
        assert_eq!(
            exact.rows["null"].value,
            Some(Decimal::parse(&expected.to_string()).expect("independent sum"))
        );
        assert_eq!(exact.rows["null"].members.len(), population.len());
    });
}
