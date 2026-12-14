#![allow(
    clippy::expect_used,
    missing_docs,
    reason = "native query history and quarantine checks"
)]
use super::query_support::*;
use crate::hegel_support::{assert_hegel, draw};
use norn_cell::{CellError, CommitBatch, KnowledgeCutoff, test_door::TestCommit as _};
use norn_kernel::{LogicalTime, World};
use std::collections::BTreeMap;

#[test]
fn scrap_yield_isolated_corrections_preserve_historical_answers() {
    let (mut store, plan, ctx) = fixture();
    store.commit(&load_batch()).expect("native fixture commit");
    let at_time = |ms, obs: Option<&str>| {
        let mut c = ctx.clone();
        c.now_ms = ms;
        for w in c.watermarks.values_mut().flat_map(BTreeMap::values_mut) {
            w.heartbeat_ms = Some(ms);
            if let Some(o) = obs {
                w.observed = o.into();
            }
        }
        if let Some(observed) = obs {
            for cursor in c.source_cursors.values_mut() {
                cursor.insert("measurements".into(), observed.into());
            }
        }
        c
    };
    let k1 = KnowledgeCutoff {
        recorded_at: LogicalTime::from_millis(CLOCK),
        frontier: store.verified_head().expect("K1").commits,
    };
    let ok = |_: &norn_cell::ObjectRecord| Ok(true);
    let live = store.evaluate_question(&plan, ctx.clone(), ok).expect("K1");
    assert!(live.complete && live.exclusions.is_empty() && !live.rows.is_empty());
    for r in live.rows.values() {
        assert!(r.totals.len() == 2 && !r.members.is_empty() && r.value.is_some());
    }
    let (week, id) = ("\"2026-10-19\"", "SYN-MELT-15-1");
    let lw = live.rows.get(week).expect("K1 target week");
    assert_eq!(lw.members.get(id).map(|m| m.version), Some(1));
    let only_target = |rows: &BTreeMap<String, norn_cell::compute::QueryRow>| {
        let same_other = live
            .rows
            .iter()
            .all(|(b, r)| b == week || rows.get(b) == Some(r));
        assert!(rows.len() == live.rows.len() && same_other);
    };
    let (host, qp, qc) = quality_fixture();
    let host = capture_quality(host, 80_000, "bad-source");
    let own = host.owner();
    let ex = own.evaluate_question(&qp, qc.clone(), ok).expect("q");
    let finding = own
        .read()
        .observation_findings(&qc.world, TYPE, id)
        .expect("f")
        .remove(0);
    assert!(!ex.complete && ex.exclusions.get(id) == Some(&finding.id));
    only_target(&ex.rows);
    let ew = ex.rows.get(week).expect("quarantined target week");
    assert!(!ew.members.contains_key(id) && ew.totals != lw.totals);
    assert_eq!(Some(ew.members.len()), lw.members.len().checked_sub(1));
    let now = CLOCK.checked_add(86_400_000).expect("K2 clock");
    let write = put(id, 75_000, 72_000, "2026-10-23T12:01:00Z", "gold");
    let batch = CommitBatch {
        world: WORLD.into(),
        scope: "synthetic".into(),
        logical_time: now,
        writes: vec![write],
        ..CommitBatch::default()
    };
    store.commit(&batch).expect("source correction");
    let k2 = store
        .evaluate_question(&plan, at_time(now, Some("k2/81")), ok)
        .expect("K2");
    assert!(k2.complete && k2.exclusions.is_empty());
    only_target(&k2.rows);
    let kw = k2.rows.get(week).expect("K2 target week");
    assert_eq!(kw.members.get(id).map(|m| m.version), Some(2));
    assert!(kw.totals != lw.totals && kw.value != lw.value);
    let as_of = store
        .evaluate_question_known_at(&plan, ctx.clone(), k1, ok)
        .expect("as-of");
    let ar = &as_of.result;
    assert!(matches!(as_of.world, World::Historical { .. }));
    assert_eq!(
        (as_of.knowledge_time_ms, ar.known_as_of),
        (CLOCK, live.known_as_of)
    );
    assert!(ar.complete && ar.exclusions.is_empty() && ar.rows == live.rows);
    assert_hegel(8, |tc| {
        let at = draw(&tc, CLOCK.saturating_add(1)..now);
        let c = KnowledgeCutoff {
            recorded_at: LogicalTime::from_millis(at),
            frontier: k1.frontier,
        };
        let stale = store.evaluate_question_known_at(&plan, ctx.clone(), c, ok);
        assert!(matches!(
            stale,
            Err(CellError::ComputeRefused("core.compute.stale_input"))
        ));
        let rec = store
            .evaluate_question_known_at(&plan, at_time(at, None), c, ok)
            .expect("rec");
        assert_eq!(live.rows, rec.result.rows);
    });
}
