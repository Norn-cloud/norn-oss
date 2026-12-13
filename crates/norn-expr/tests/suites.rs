//! `norn-expr`'s integration tests, built as one test binary.
//!
//! Each `tests/<name>.rs` is the module `<name>` here, so nextest names a test
//! `binary_id(norn-expr::suites)` and `test(=<name>::<test>)`, and
//! `cargo test -p norn-expr --test suites <name>::` runs one former binary.
//! A `#[path]` module owns its directory as a crate root does, so each suite's
//! own `mod` and `#[path]` helpers resolve as they did when it was a binary.
//! Register each new suite here and use its module path in test filters.
#![allow(
    dead_code,
    unreachable_pub,
    reason = "each suite keeps the visibility it had as its own test binary"
)]

#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::expect_used,
    clippy::panic,
    reason = "shared expression fixture helpers use test-only panics and bounded size casts"
)]
mod support;

#[path = "check.rs"]
mod check;
#[path = "corpus.rs"]
mod corpus;
#[rustfmt::skip]
#[path = "cost.rs"]
mod cost;
#[path = "decimal_binding_zero.rs"]
mod decimal_binding_zero;
#[rustfmt::skip]
#[allow(clippy::expect_used, reason = "fold assertions")]
#[path = "decision/aggregate.rs"]
mod decision_aggregate;
#[rustfmt::skip]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "corpus fixture assertions"
)]
#[path = "decision/corpus.rs"]
mod decision_corpus;
#[rustfmt::skip]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::manual_assert_eq,
    clippy::many_single_char_names,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::unwrap_used,
    reason = "decision fixture assertions"
)]
#[path = "decision/evaluate.rs"]
mod decision_evaluate;
#[rustfmt::skip]
#[path = "decision/principal_inputs.rs"]
mod decision_principal_inputs;
#[rustfmt::skip]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "shared decision fixture helpers"
)]
#[path = "decision/support.rs"]
mod decision_support;
#[rustfmt::skip]
#[path = "decision/table_decimals.rs"]
mod decision_table_decimals;
#[path = "ordered_fold_oracles.rs"]
mod ordered_fold_oracles;
#[path = "profile_conformance.rs"]
mod profile_conformance;
#[rustfmt::skip]
#[path = "temporal_intervals.rs"]
mod temporal_intervals;
#[path = "type_env.rs"]
mod type_env;

#[test]
fn mixed_decision_graphs_are_refused() -> Result<(), &'static str> {
    use decision_support::{binding, read_json, repo_root, rule};
    use norn_expr::decision::{AdmissionError, AdmittedDecision};
    use norn_ir::v2::core::{Block, CoreProgram, Let, Literal, Op};
    use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
    use norn_ir::v2::ty::CoreType;
    use std::collections::BTreeMap;

    let fixture = read_json(
        &repo_root().join("crates/norn-expr/tests/fixtures/decision/corpus/reorder_decision.json"),
    );
    let key = "retail.reorder_priority.rule";
    let admit = |root: &norn_ir::RuleRoot, sub| {
        AdmittedDecision::admit(root, &BTreeMap::from([(key.to_owned(), sub)]), binding())
    };
    let helper = fixture
        .get("subDecisions")
        .and_then(|subs| subs.get(key))
        .ok_or("missing priority decision")?;
    assert!(admit(&rule(&fixture), rule(helper)).is_ok());
    crate::check_oracle([true, false], |flag| -> Result<(), &'static str> {
        let mut root = rule(&fixture);
        let table = root
            .graph
            .as_mut()
            .and_then(|graph| {
                graph.nodes.iter_mut().find_map(|node| {
                    if let norn_ir::jdm::JdmNode::DecisionTableNode { content, .. } = node {
                        Some(content)
                    } else {
                        None
                    }
                })
            })
            .ok_or("missing decision table")?;
        let row = table.rules.first_mut().ok_or("missing row")?;
        row.cells.remove("c_total").ok_or("missing input")?;
        row.cells.insert(
            "c_totla".into(),
            CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![Let {
                        id: ValueId::from_raw(0),
                        ty: CoreType::Bool,
                        op: Op::Const {
                            value: Literal::Bool(flag),
                        },
                    }],
                    result: ValueId::from_raw(0),
                },
            },
        );
        assert!(
            matches!(admit(&root, rule(helper)), Err(AdmissionError::InvalidSchema { path, .. }) if path.ends_with("rules[0].c_totla"))
        );
        Ok(())
    })?;
    for at_root in [true, false] {
        let mut root = rule(&fixture);
        let mut child = rule(helper);
        let target = if at_root { &mut root } else { &mut child };
        target.decision = Some(norn_ir::RuleDecisionV1::Literal {
            value: BTreeMap::new(),
        });
        let expected = target.rule_id.clone();
        assert!(
            matches!(admit(&root, child), Err(AdmissionError::NotDecisionGraph { rule_id, .. }) if rule_id == expected)
        );
    }
    Ok(())
}

fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}
fn check_oracle<T, E>(
    domain: impl IntoIterator<Item = T>,
    law: impl FnMut(T) -> Result<(), E>,
) -> Result<(), E> {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty oracle domain");
    cases.try_for_each(law)
}
