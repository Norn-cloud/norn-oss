#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "native lineage conformance"
)]

use super::query_support::*;
use crate::hegel_support::{Gen, VecOf, assert_hegel, draw, gs};
use norn_cell::compute::lineage::LineageDisclosure;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellError, CommitBatch};

/// [`query_support::load_batch`], committed raw (this suite is compiled in
/// the crate).
fn load(store: &mut norn_cell::HostStore) {
    store.commit(&load_batch()).expect("native fixture commit");
}
const WEEK: &str = "\"2026-10-19\"";

#[test]
fn data_lineage_reconciles_294_over_300_with_exact_fact_versions_and_restricted_values() {
    assert_hegel(5, |tc| {
        let index = draw(&tc, 0usize..4);
        let (mut store, plan, context) = fixture();
        load(&mut store);
        let result = store
            .evaluate_question(&plan, context.clone(), |_| Ok(true))
            .expect("result");
        let hidden = result.rows[WEEK]
            .members
            .keys()
            .nth(index)
            .expect("member")
            .clone();
        let trace = store
            .trace_question(
                &plan,
                context.clone(),
                &result.lineage_ref,
                WEEK,
                |_| Ok(true),
                LineageDisclosure {
                    values: &mut |row| Ok(row.id != hidden.as_str()),
                    source: &mut |_| Ok(true),
                },
            )
            .expect("trace");
        assert_eq!(trace.result, result);
        assert!(trace.contributions.iter().all(|c| matches!(
            c.source,
            norn_cell::compute::lineage::ContributionSource::Unavailable
        )));
        assert_eq!(trace.contributions.len(), 4);
        assert_eq!(trace.result.rows[WEEK].totals[0].canonical(), "294");
        assert_eq!(trace.result.rows[WEEK].totals[1].canonical(), "300");
        for member in &trace.contributions {
            assert_eq!(
                member.fact.version,
                result.rows[WEEK].members[&member.fact.key].version
            );
            let expected = if trace.contributions.iter().any(|c| c.restricted) {
                None
            } else {
                result.rows[WEEK].members[&member.fact.key].amounts.clone()
            };
            assert_eq!(member.amounts, expected);
            assert!(member.fact.stable_id().starts_with("fact:demo.Conversion/"));
            let receipt = store
                .read()
                .receipt_for_fact_version(WORLD, TYPE, &member.fact.key, member.fact.version)
                .expect("receipt");
            assert_eq!(member.receipt_hash, None);
            assert_eq!(member.recorded_at_ms, receipt.body.logical_time);
            assert_eq!(member.restricted, member.fact.key == hidden.as_str());
            assert!(member.values.is_none() && member.fact_digest.is_none());
        }
        let bytes = serde_json::to_string(&trace).expect("wire");
        assert!(bytes.contains("\"restricted\":true,\"values\":null"));
        let head = store.verified_head().expect("head");
        assert!(matches!(
            store.trace_question(
                &plan,
                context,
                &result.lineage_ref,
                WEEK,
                |row| Ok(row.id != hidden.as_str()),
                LineageDisclosure {
                    values: &mut |_| Ok(true),
                    source: &mut |_| Ok(true)
                }
            ),
            Err(CellError::ComputeRefused("core.projection.answer_moved"))
        ));
        assert_eq!(head, store.verified_head().expect("unchanged"));
    });
}

/// a single-write commit (no consumes, no idempotency key) has a
/// receipt hash that commits to its values, so a reader without the Values
/// grant could test guesses offline. A restricted bucket withholds it; an
/// unrestricted bucket keeps it (the host keys it for a reader without
/// whole-world Values).
#[test]
fn a_restricted_bucket_withholds_the_receipt_hash_of_a_single_write() {
    assert_hegel(5, |tc| {
        let yielded = draw(&tc, 1i64..1_000);
        let (mut store, plan, context) = fixture();
        store
            .commit(&CommitBatch {
                world: WORLD.into(),
                scope: "synthetic".into(),
                logical_time: CLOCK,
                writes: vec![put("solo", 1_000, yielded, "2026-10-23T00:00:00Z", "gold")],
                ..CommitBatch::default()
            })
            .expect("single write");
        let result = store
            .evaluate_question(&plan, context.clone(), |_| Ok(true))
            .expect("result");
        let trace = |values_allowed: bool| {
            store
                .trace_question(
                    &plan,
                    context.clone(),
                    &result.lineage_ref,
                    WEEK,
                    |_| Ok(true),
                    LineageDisclosure {
                        values: &mut |_| Ok(values_allowed),
                        source: &mut |_| Ok(true),
                    },
                )
                .expect("trace")
        };
        let withheld = trace(false);
        let [member] = withheld.contributions.as_slice() else {
            panic!("one contribution")
        };
        assert!(member.restricted);
        assert_eq!(member.receipt_hash, None);
        let receipt = store
            .read()
            .receipt_for_fact_version(WORLD, TYPE, &member.fact.key, member.fact.version)
            .expect("receipt");
        let wire = serde_json::to_string(&withheld).expect("wire");
        assert!(wire.contains("\"receiptHash\":null"), "{wire}");
        assert!(!wire.contains(&receipt.hash), "{wire}");
        let granted = trace(true);
        assert_eq!(
            granted.contributions[0].receipt_hash.as_deref(),
            Some(receipt.hash.as_str())
        );
    });
}

#[test]
fn changed_generation_frontier_epoch_and_nonexact_inputs_refuse_without_revealing() {
    assert_hegel(5, |tc| {
        let yielded = draw(&tc, 1i64..1_000);
        let (mut store, plan, context) = fixture();
        load(&mut store);
        let result = store
            .evaluate_question(&plan, context.clone(), |_| Ok(true))
            .expect("result");
        for change in 0..5 {
            let mut changed = context.clone();
            match change {
                0 => changed.authorization_epoch = changed.authorization_epoch.saturating_add(1),
                1 => changed.population_pin.push_str("/new"),
                2 => changed.watermarks.clear(),
                3 => {
                    changed
                        .source_cursors
                        .get_mut("erp")
                        .expect("source")
                        .insert("measurements".into(), "new-frontier".into());
                }
                _ => changed.now_ms = changed.now_ms.saturating_add(1),
            }
            let expected = if change < 2 {
                "core.projection.answer_moved"
            } else {
                "core.compute.stale_input"
            };
            assert!(
                matches!(store.trace_question(&plan, changed, &result.lineage_ref, WEEK,
                    |_| Ok(true), LineageDisclosure { values: &mut |_| panic!("no disclosure before pin/freshness checks"), source: &mut |_| panic!("no source disclosure before pin/freshness checks") }),
                    Err(CellError::ComputeRefused(code)) if code == expected)
            );
        }
        store
            .commit(&CommitBatch {
                world: WORLD.into(),
                scope: "synthetic".into(),
                logical_time: CLOCK,
                writes: vec![put(
                    "correction",
                    1_000,
                    yielded,
                    "2026-10-23T00:00:00Z",
                    "gold",
                )],
                ..CommitBatch::default()
            })
            .expect("change");
        assert!(matches!(
            store.trace_question(
                &plan,
                context.clone(),
                &result.lineage_ref,
                WEEK,
                |_| Ok(true),
                LineageDisclosure {
                    values: &mut |_| panic!("no changed-generation disclosure"),
                    source: &mut |_| panic!("no changed-generation source disclosure")
                }
            ),
            Err(CellError::ComputeRefused("core.projection.answer_moved"))
        ));
        let answered = |frontier: u64| {
            store.trace_question_answered_matching(
                &plan,
                context.clone(),
                frontier,
                &|lineage| lineage == result.lineage_ref,
                WEEK,
                |_| Ok(true),
                LineageDisclosure {
                    values: &mut |_| Ok(true),
                    source: &mut |_| Ok(true),
                },
            )
        };
        let traced = answered(result.known_as_of).expect("traced as answered");
        assert_eq!(traced.result, result);
        assert!(
            traced
                .contributions
                .iter()
                .all(|contribution| contribution.fact.key != "correction")
        );
        assert!(matches!(
            answered(result.known_as_of.checked_add(1).expect("next commit")),
            Err(CellError::ComputeRefused("core.projection.answer_moved"))
        ));
    });
}

#[test]
fn generated_members_reconcile_and_hidden_values_withhold_amounts() {
    assert_hegel(16, |tc| {
        let amounts = draw(&tc, VecOf((1i64..100_000, 0i64..100_000), 1..8));
        let hide = draw(&tc, Gen(gs::booleans()));
        let hide_source = draw(&tc, Gen(gs::booleans()));
        let (mut store, plan, context) = fixture();
        let writes = amounts
            .iter()
            .enumerate()
            .map(|(i, (input, recovered))| {
                put(
                    &format!("row-{i}"),
                    *input,
                    *recovered,
                    "2026-10-23T00:00:00Z",
                    "gold",
                )
            })
            .collect();
        store
            .commit(&CommitBatch {
                world: WORLD.into(),
                scope: "synthetic".into(),
                logical_time: CLOCK,
                writes,
                ..CommitBatch::default()
            })
            .expect("commit");
        let result = store
            .evaluate_question(&plan, context.clone(), |_| Ok(true))
            .expect("result");
        let trace = store
            .trace_question(
                &plan,
                context,
                &result.lineage_ref,
                WEEK,
                |_| Ok(true),
                LineageDisclosure {
                    values: &mut |_| Ok(!hide),
                    source: &mut |_| Ok(!hide_source),
                },
            )
            .expect("trace");
        assert_eq!(&trace.result, &result);
        assert_eq!(trace.contributions.len(), amounts.len());
        let recovered: i64 = amounts.iter().map(|(_, value)| value).sum();
        let input: i64 = amounts.iter().map(|(value, _)| value).sum();
        assert_eq!(
            &trace.result.rows[WEEK].totals,
            &vec![
                norn_ir::Decimal::parse(&format!("{recovered}e-3")).expect("numerator"),
                norn_ir::Decimal::parse(&format!("{input}e-3")).expect("denominator")
            ]
        );
        for member in trace.contributions {
            let expected = if hide {
                None
            } else {
                result.rows[WEEK].members[&member.fact.key].amounts.clone()
            };
            assert_eq!(&member.amounts, &expected);
            assert_eq!(member.values.is_none(), hide);
            assert_eq!(member.fact_digest.is_none(), hide);
            assert_eq!(member.receipt_hash.is_none(), hide);
            assert_eq!(member.restricted, hide);
            assert_eq!(
                matches!(
                    member.source,
                    norn_cell::compute::lineage::ContributionSource::Restricted
                ),
                hide_source
            );
        }
    });
}
