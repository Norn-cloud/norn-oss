//! Studio's answer documents are the evaluator's exact output, retained as bytes.
//! `NORN_BLESS=1` rewrites them; review the diff.
#![allow(
    clippy::expect_used,
    missing_docs,
    reason = "retained engine answer documents"
)]

use super::query_support::*;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CommitBatch, KnowledgeCutoff};
use norn_kernel::LogicalTime;

/// [`query_support::load_batch`], committed raw (this suite is compiled in
/// the crate).
fn load(store: &mut norn_cell::HostStore) {
    store.commit(&load_batch()).expect("native fixture commit");
}

const DIRECTORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/demo/answers");

fn retained(name: &str, document: &(impl serde::Serialize + ?Sized)) -> String {
    let path = format!("{DIRECTORY}/{name}");
    let mut text = serde_json::to_string_pretty(document).expect("exact JSON text");
    text.push('\n');
    if std::env::var("NORN_BLESS").as_deref() == Ok("1") {
        std::fs::write(&path, &text).expect("bless retained document");
    }
    let retained = std::fs::read_to_string(&path).expect("retained document");
    if retained == text {
        String::new()
    } else {
        format!("---BEGIN {name}---\n{text}---END {name}---\n")
    }
}

#[test]
fn scrap_yield_answers_are_the_evaluators_exact_documents() {
    let (mut store, plan, context) = fixture();
    load(&mut store);
    let k1 = KnowledgeCutoff {
        recorded_at: LogicalTime::from_millis(CLOCK),
        frontier: store.verified_head().expect("K1").commits,
    };
    let live = store
        .evaluate_question(&plan, context.clone(), |_| Ok(true))
        .expect("K1 answer");
    let (mut host, quarantine_plan, quarantine_context) = quality_fixture();
    capture_quality(&mut host, 80_000, "bad-source");
    let excluded = host
        .owner()
        .evaluate_question(&quarantine_plan, quarantine_context.clone(), |_| Ok(true))
        .expect("engine-owned quarantine answer");
    let finding = host
        .owner()
        .read()
        .observation_findings(&quarantine_context.world, TYPE, "SYN-MELT-15-1")
        .expect("finding")
        .remove(0);
    assert_eq!(excluded.exclusions.get("SYN-MELT-15-1"), Some(&finding.id));

    let now = CLOCK.checked_add(86_400_000).expect("K2 clock");
    store
        .commit(&CommitBatch {
            world: WORLD.into(),
            scope: "synthetic".into(),
            logical_time: now,
            writes: vec![put(
                "SYN-MELT-15-1",
                75_000,
                72_000,
                "2026-10-23T12:01:00Z",
                "gold",
            )],
            ..CommitBatch::default()
        })
        .expect("source correction");
    let mut corrected = context.clone();
    corrected.now_ms = now;
    for cursor in corrected.source_cursors.values_mut() {
        cursor.insert("measurements".into(), "k2/81".into());
    }
    for watermark in corrected
        .watermarks
        .values_mut()
        .flat_map(|source| source.values_mut())
    {
        watermark.observed = "k2/81".into();
        watermark.heartbeat_ms = Some(now);
    }
    let k2 = store
        .evaluate_question(&plan, corrected, |_| Ok(true))
        .expect("K2 answer");
    let as_of = store
        .evaluate_question_known_at(&plan, context.clone(), k1, |_| Ok(true))
        .expect("K1 as-of answer");
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &(CLOCK.saturating_add(1)..now),
        |at| {
            let cutoff = KnowledgeCutoff {
                recorded_at: LogicalTime::from_millis(at),
                frontier: k1.frontier,
            };
            assert!(matches!(
                store.evaluate_question_known_at(&plan, context.clone(), cutoff, |_| Ok(true)),
                Err(norn_cell::CellError::ComputeRefused(
                    "core.compute.stale_input"
                ))
            ));
            let mut matching = context.clone();
            matching.now_ms = at;
            for watermark in matching
                .watermarks
                .values_mut()
                .flat_map(|source| source.values_mut())
            {
                watermark.heartbeat_ms = Some(at);
            }
            let recalled = store
                .evaluate_question_known_at(&plan, matching, cutoff, |_| Ok(true))
                .expect("between revisions");
            assert_eq!(live.rows, recalled.result.rows);
            Ok(())
        },
    );
    let drift = [
        retained("scrap-yield.question.json", plan.question()),
        retained("scrap-yield.metrics.json", plan.definitions()),
        retained("scrap-yield.object-type.json", &object_type()),
        retained("scrap-yield.k1.answer.json", &live),
        retained("scrap-yield.k1-quarantined.answer.json", &excluded),
        retained("scrap-yield.quarantine.finding.json", &finding),
        retained("scrap-yield.k2.answer.json", &k2),
        retained("scrap-yield.k1-as-of.answer.json", &as_of),
    ]
    .concat();
    assert!(drift.is_empty(), "review evaluator output:\n{drift}");
}
