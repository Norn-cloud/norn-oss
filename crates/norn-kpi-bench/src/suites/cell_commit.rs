//! `SqliteCell` write-commit throughput on a file-backed store: one durable,
//! idempotency-keyed ledger commit per event, then batch-atomic commits of
//! `N` events each, and the on-disk bytes per committed event.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use norn_cell::engine::NativeEngine;
use norn_cell::{Model, SqliteCell, StoreOptions};
use serde_json::{Value, json};

use crate::report::{BenchmarkKpi, KpiError, SuiteConfig, fail};
use crate::stats::{elapsed_nanos, u64_to_f64, usize_to_u64};

const SUITE: &str = "cell_commit";
const SCOPE: &str = "kpi_bench/dev";
const BATCHES: usize = 8;

type BenchCell = SqliteCell<Value, (), (), NativeEngine>;

static STORE_SEQ: AtomicU64 = AtomicU64::new(0);

fn store_path(scratch: &Path) -> PathBuf {
    let seq = STORE_SEQ.fetch_add(1, Ordering::Relaxed);
    scratch.join(format!(
        "norn-kpi-bench-{}-{seq}.sqlite",
        std::process::id()
    ))
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn file_len(path: &Path) -> Result<u64, KpiError> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(KpiError::new(SUITE, error.to_string())),
    }
}

fn remove(path: &Path) -> Result<(), KpiError> {
    std::fs::remove_file(path).or_else(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Ok(())
        } else {
            Err(KpiError::new(SUITE, error.to_string()))
        }
    })
}

fn event(key: usize, row: usize) -> Value {
    json!({"kind": "kpi.bench", "key": key, "row": row})
}

fn single_commits(cell: &mut BenchCell, samples: usize) -> Result<BenchmarkKpi, KpiError> {
    let mut nanos = Vec::with_capacity(samples);
    for key in 0..samples {
        let idempotency = format!("single-{key}");
        let events = vec![event(key, 0)];
        let start = Instant::now();
        cell.commit_host_events_idempotently(&idempotency, events)
            .map_err(fail(SUITE))?;
        nanos.push(elapsed_nanos(start));
    }
    Ok(BenchmarkKpi::from_samples(
        "cell_commit.single",
        "commit",
        &mut nanos,
        1,
    ))
}

fn batch_commits(cell: &mut BenchCell, rows: usize) -> Result<BenchmarkKpi, KpiError> {
    let mut nanos = Vec::with_capacity(BATCHES);
    for batch in 0..BATCHES {
        let idempotency = format!("batch-{batch}");
        let events = (0..rows).map(|row| event(batch, row)).collect();
        let start = Instant::now();
        cell.commit_host_events_idempotently(&idempotency, events)
            .map_err(fail(SUITE))?;
        nanos.push(elapsed_nanos(start));
    }
    Ok(BenchmarkKpi::from_samples(
        "cell_commit.batch",
        "event",
        &mut nanos,
        usize_to_u64(rows),
    ))
}

/// Run the suite against a fresh store file under `scratch`, removed after.
///
/// # Errors
///
/// A [`KpiError`] when the store refuses a commit, the verified ledger head
/// disagrees with the commits made, or the store files cannot be measured.
pub fn run(config: &SuiteConfig, scratch: &Path) -> Result<Vec<BenchmarkKpi>, KpiError> {
    let path = store_path(scratch);
    let outcome = measure(config, &path);
    let wal = sibling(&path, "-wal");
    let shm = sibling(&path, "-shm");
    let cleanup = [path.as_path(), wal.as_path(), shm.as_path()]
        .into_iter()
        .try_for_each(remove);
    let benchmarks = outcome?;
    cleanup?;
    Ok(benchmarks)
}

fn measure(config: &SuiteConfig, path: &Path) -> Result<Vec<BenchmarkKpi>, KpiError> {
    let model = Model::from_definitions(&[], &[]).map_err(fail(SUITE))?;
    let mut cell = BenchCell::open(path, model, StoreOptions::default(), SCOPE, |_command| ())
        .map_err(fail(SUITE))?;
    let samples = config.samples.max(1);
    let rows = config.n.max(1);
    let single = single_commits(&mut cell, samples)?;
    let batch = batch_commits(&mut cell, rows)?;
    let head = cell.store().verified_head().map_err(fail(SUITE))?;
    let commits = usize_to_u64(samples.saturating_add(BATCHES));
    if head.commits < commits {
        let detail = format!("ledger holds {} commits, made {commits}", head.commits);
        return Err(KpiError::new(SUITE, detail));
    }
    drop(cell);
    let bytes = file_len(path)?.saturating_add(file_len(&sibling(path, "-wal"))?);
    let events = samples.saturating_add(rows.saturating_mul(BATCHES));
    let per_event = u64_to_f64(bytes) / u64_to_f64(usize_to_u64(events));
    Ok(vec![
        single,
        batch.with_metric("bytes_per_event", per_event),
    ])
}
