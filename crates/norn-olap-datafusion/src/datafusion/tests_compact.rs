//! Mirror compaction streaming, memory-bound refusal, and object sweep tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::compact::{COMPACT_AFTER, merge};
use super::mirror::{self, Need, SegmentRow, SegmentRowKind, Version};
use super::tests::engine;
use super::values::Cell;
use super::{EXHAUSTED, Engine};
use norn_cell::analytics::{FrontierRequest, MirrorRow, SyncRequest, TableSchema, TenantId, Value};

const WORLD: &str = "w";

fn tenant() -> TenantId {
    TenantId::of_scope("compaction")
}

fn table() -> TableSchema {
    let v = serde_json::json!({"name": "t.Mirror", "pin": "p1",
        "columns": [{"id": "note", "kind": "text", "nullable": true}]});
    serde_json::from_value(v).expect("table")
}

/// A staged (or tombstone) row of identity `id` at version `v`, committed at `from`.
fn row(id: &str, v: u64, from: u64, ord: u64, note: Option<String>) -> SegmentRow {
    SegmentRow {
        ord,
        kind: if note.is_none() {
            SegmentRowKind::Tombstone
        } else {
            SegmentRowKind::Staged
        },
        version: Version {
            id: id.to_owned(),
            kind: "t.Mirror".to_owned(),
            v,
            from,
            to: None,
            scope: "s".to_owned(),
            bad: false,
            model: "m".to_owned(),
            cells: vec![note.map_or(Cell::Null, Cell::Text)],
        },
    }
}

/// Every row of the segment files at `paths`, with its segment number.
fn read_all(paths: &[PathBuf], table: &TableSchema) -> Vec<(u64, SegmentRow)> {
    let mut rows = Vec::new();
    for path in paths {
        for batch in super::merge::reader(path, 1 << 20).expect("reader") {
            rows.extend(mirror::read_rows(&batch.expect("batch"), table).expect("rows"));
        }
    }
    rows
}

/// Versions as comparable text, in identity order.
fn resolved_text(versions: &[Version]) -> Vec<String> {
    let mut text: Vec<String> = versions.iter().map(|v| format!("{v:?}")).collect();
    text.sort();
    text
}

/// `count` sync-like segments over 120 identities with 1 KiB notes.
fn history(engine: &Engine, count: u64) -> Vec<PathBuf> {
    let table = table();
    engine
        .with(&tenant(), |tenant| {
            let mut paths = Vec::new();
            for seq in 1..=count {
                let rows: Vec<SegmentRow> = (0..120_u64)
                    .filter(|id| id.wrapping_add(seq).rem_euclid(3) != 0)
                    .enumerate()
                    .map(|(ord, id)| {
                        let note = (id.wrapping_mul(seq).rem_euclid(17) != 0)
                            .then(|| format!("{seq}:{id}:{}", "n".repeat(1024)));
                        row(
                            &format!("id{id:03}"),
                            seq,
                            seq.wrapping_mul(10),
                            u64::try_from(ord).unwrap_or(0),
                            note,
                        )
                    })
                    .collect();
                let staged = mirror::write_segment(
                    tenant,
                    &table,
                    seq,
                    rows,
                    &format!("seg-{seq}.parquet"),
                )?;
                paths.push(staged);
            }
            Ok(paths)
        })
        .expect("segments")
}

/// Streaming merge matches whole-history resolution within its memory bound.
fn a_streaming_merge_resolves_as_the_whole_history_does_within_its_bound() {
    let (dir, engine) = engine("64MB");
    let table = table();
    let paths = history(&engine, 12);
    let everything = read_all(&paths, &table);
    let total = everything.len();
    let reference = resolved_text(&mirror::intervals(everything));
    let out = dir.path().join("compacted.parquet");
    let memory = 2 << 20;
    let merged = merge(memory, &table, 12, &paths, &out).expect("merge");
    let compacted = read_all(std::slice::from_ref(&out), &table);
    assert!(
        compacted
            .iter()
            .all(|(seg, row)| *seg == 12 && row.kind.is_resolved())
    );
    assert_eq!(usize::try_from(merged.rows).expect("rows"), compacted.len());
    assert_eq!(resolved_text(&mirror::intervals(compacted)), reference);
    assert!(
        total > 900 && merged.peak < memory.div_euclid(2),
        "{total} {merged:?}"
    );
    let longer = history(&engine, 36);
    let out2 = dir.path().join("longer.parquet");
    let again = merge(memory, &table, 36, &longer, &out2).expect("a longer history");
    assert!(again.peak < memory.div_euclid(2), "{again:?}");
}

/// An identity whose history alone passes the merge's bound refuses the
/// merge; a segment out of identity order refuses it too.
fn a_merge_past_its_bound_or_out_of_order_refuses() {
    let (dir, engine) = engine("64MB");
    let table = table();
    let paths = engine
        .with(&tenant(), |tenant| {
            (1..=9_u64)
                .map(|seq| {
                    let rows = (0..8_u64)
                        .map(|at| {
                            let v = seq.wrapping_mul(8).wrapping_add(at);
                            row("one", v, v, at, Some("w".repeat(8 << 10)))
                        })
                        .collect();
                    mirror::write_segment(tenant, &table, seq, rows, &format!("big-{seq}.parquet"))
                })
                .collect::<super::Outcome<Vec<_>>>()
        })
        .expect("segments");
    let x = dir.path().join("x.parquet");
    let refused = merge(256 << 10, &table, 9, &paths, &x).expect_err("over 64 KiB share");
    assert_eq!(refused.code, EXHAUSTED);
    let unordered = dir.path().join("unordered.parquet");
    let rows = [
        row("b", 1, 1, 0, Some("x".into())),
        row("a", 1, 1, 1, Some("y".into())),
    ];
    let schema = mirror::segment_schema(&table);
    let batch = mirror::segment_batch(&schema, &table, 1, &rows).expect("batch");
    super::columnar::write_parquet(&unordered, &schema, &[batch]).expect("write");
    let y = dir.path().join("y.parquet");
    let refused = merge(64 << 20, &table, 1, &[unordered], &y).expect_err("out of order");
    assert!(
        refused.detail.contains("identity order"),
        "{}",
        refused.detail
    );
}

fn frontier(model: &str) -> FrontierRequest {
    let (tenant, world, tables, links) = (tenant(), WORLD.to_owned(), vec![table()], Vec::new());
    FrontierRequest {
        tenant,
        world,
        tables,
        links,
        model_pin: model.to_owned(),
    }
}

/// One sync batch `(after, through]` writing a version of `ids` identities.
fn batch(after: u64, through: u64, ids: u64, width: usize, model: &str) -> SyncRequest {
    let note = format!("{through}:{}", "v".repeat(width));
    let rows = (0..ids)
        .map(|id| MirrorRow {
            table: "t.Mirror".to_owned(),
            object_type: "t.Mirror".to_owned(),
            id: format!("id{id:03}"),
            version: through,
            commit_seq: through,
            scope: "s".to_owned(),
            values: Some(vec![Value::Text(note.clone())]),
            model: model.to_owned(),
            bad: false,
        })
        .collect();
    SyncRequest {
        tenant: tenant(),
        world: WORLD.to_owned(),
        after,
        through,
        rows,
        model_pin: model.to_owned(),
        schema_pins: BTreeMap::from([("t.Mirror".to_owned(), "p1".to_owned())]),
        links: Vec::new(),
    }
}

fn objects(root: &Path) -> Vec<PathBuf> {
    let dir = root.join("t").join(tenant().as_str()).join("objects");
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_or_default(|entries| entries.map(|entry| entry.expect("entry").path()).collect());
    found.sort();
    found
}

/// Every sync compacts under a small memory limit and removes replaced segments.
fn compaction_keeps_up_under_a_memory_limit_below_the_history() {
    let (dir, engine) = engine("4MB");
    engine.frontier(&frontier("m")).expect("frontier");
    for t in 1..=30_u64 {
        engine
            .sync(&batch(t.saturating_sub(1), t, 100, 2 << 10, "m"))
            .expect("sync");
    }
    let (segments, current) = engine
        .with(&tenant(), |tenant| {
            let segs = tenant.catalog.segments("t.Mirror", WORLD)?;
            let cur = mirror::versions(&engine, tenant, &table(), &segs, Need::Current(30))?;
            Ok((segs, cur))
        })
        .expect("mirror");
    assert!(
        segments.len() <= COMPACT_AFTER.saturating_add(1),
        "{}",
        segments.len()
    );
    assert!(current.len() == 100 && current.iter().all(|version| version.v == 30));
    let mut named: Vec<PathBuf> = segments.iter().map(|s| s.path.clone()).collect();
    named.sort();
    assert_eq!(objects(dir.path()), named, "replaced segments are removed");
}

/// Refused sync installs nothing; reset sweeps unnamed objects and keeps named ones.
fn a_reset_sweeps_unnamed_objects_and_a_refused_sync_leaves_none() {
    let (dir, engine) = engine("64MB");
    engine.frontier(&frontier("m1")).expect("frontier");
    for t in 1..=3_u64 {
        engine
            .sync(&batch(t.saturating_sub(1), t, 5, 16, "m1"))
            .expect("sync");
    }
    let before = objects(dir.path());
    assert!(before.len() == 3 && engine.sync(&batch(7, 8, 5, 16, "m1")).is_err());
    assert_eq!(objects(dir.path()), before);
    let obj_dir = before
        .first()
        .and_then(|p| p.parent())
        .expect("objects dir");
    let orphan = obj_dir.join(format!("{}.parquet", "0".repeat(64)));
    let kept = obj_dir.join(format!("{}.parquet", "1".repeat(64)));
    std::fs::write(&orphan, b"PAR1").expect("orphan");
    std::fs::write(&kept, b"PAR1").expect("kept");
    let kept_rec = format!("{{\"data\":{kept:?}}}");
    engine
        .with(&tenant(), |t| {
            t.catalog
                .write(|tx| super::catalog::set(tx, "files:t.Kept", &kept_rec))
        })
        .expect("record");
    engine.frontier(&frontier("m2")).expect("a reset");
    assert_eq!(objects(dir.path()), vec![kept.clone()]);
    engine
        .sync(&batch(0, 1, 5, 16, "m2"))
        .expect("a fresh sync");
    assert!(objects(dir.path()).len() == 2 && kept.exists());
}

#[test]
fn datafusion_compact_cases() {
    let cases: [fn(); 4] = [
        a_streaming_merge_resolves_as_the_whole_history_does_within_its_bound,
        a_merge_past_its_bound_or_out_of_order_refuses,
        compaction_keeps_up_under_a_memory_limit_below_the_history,
        a_reset_sweeps_unnamed_objects_and_a_refused_sync_leaves_none,
    ];
    let mut ran = 0_usize;
    for case in cases {
        case();
        ran += 1;
    }
    assert_eq!(ran, cases.len());
}
