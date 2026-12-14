//! `SqliteCell` write-commit throughput on a file-backed store: one durable,
//! idempotency-keyed ledger commit per event, then batch-atomic commits of
//! `N` events each, and the on-disk bytes per committed event. A second store
//! opened in WAL mode times `cell_commit.single_durable_full`. Every line
//! carries the durability SQLite reports on the measuring connection
//! (`sqlite_synchronous`, `sqlite_journal_wal`, `storage_file_backed`), and
//! the suite refuses to report a commit that was not `synchronous = FULL` on
//! a file.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use norn_cell::engine::NativeEngine;
use norn_cell::engine_release::Durability;
use norn_cell::{JournalMode, Model, SqliteCell, StoreOptions};
use serde_json::{Value, json};

use crate::report::{BenchmarkKpi, KpiError, SuiteConfig, fail};
use crate::stats::{elapsed_nanos, u64_to_f64, usize_to_u64};

const SUITE: &str = "cell_commit";
const SCOPE: &str = "kpi_bench/dev";
const BATCHES: usize = 8;
const SYNCHRONOUS_FULL: i64 = 2;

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

fn durable(durability: &Durability, wal: bool) -> Result<[(&'static str, f64); 3], KpiError> {
    let expected_mode = if wal { "wal" } else { "delete" };
    let journal_wal = durability.journal_mode.eq_ignore_ascii_case("wal");
    let full = durability.synchronous == SYNCHRONOUS_FULL;
    if !full
        || durability.file.is_none()
        || !durability.journal_mode.eq_ignore_ascii_case(expected_mode)
    {
        let detail = format!("the measured store is not durable as reported: {durability:?}");
        return Err(KpiError::new(SUITE, detail));
    }
    Ok([
        ("sqlite_synchronous", 2.0),
        ("sqlite_journal_wal", f64::from(u8::from(journal_wal))),
        ("storage_file_backed", 1.0),
    ])
}

fn labelled(bench: BenchmarkKpi, metrics: &[(&'static str, f64)]) -> BenchmarkKpi {
    metrics
        .iter()
        .fold(bench, |bench, (key, value)| bench.with_metric(key, *value))
}

fn open(path: &Path, journal_mode: JournalMode) -> Result<BenchCell, KpiError> {
    let model = Model::from_definitions(&[], &[]).map_err(fail(SUITE))?;
    let options = StoreOptions {
        journal_mode,
        ..StoreOptions::default()
    };
    BenchCell::open(path, model, options, SCOPE, |_command| ()).map_err(fail(SUITE))
}

fn single_commits(
    cell: &mut BenchCell,
    samples: usize,
    name: &str,
) -> Result<BenchmarkKpi, KpiError> {
    let mut nanos = Vec::with_capacity(samples);
    for key in 0..samples {
        let idempotency = format!("single-{key}");
        let events = vec![event(key, 0)];
        let start = Instant::now();
        cell.commit_host_events_idempotently(&idempotency, events)
            .map_err(fail(SUITE))?;
        nanos.push(elapsed_nanos(start));
    }
    Ok(BenchmarkKpi::from_samples(name, "commit", &mut nanos, 1))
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
/// A [`KpiError`] when the store refuses a commit, reports a connection that
/// is not `synchronous = FULL` on a file in the expected journal mode, the
/// verified ledger head disagrees with the commits made, or the store files
/// cannot be measured.
pub fn run(config: &SuiteConfig, scratch: &Path) -> Result<Vec<BenchmarkKpi>, KpiError> {
    let path = store_path(scratch);
    let wal_path = store_path(scratch);
    let outcome = measure(config, &path).and_then(|mut benchmarks| {
        benchmarks.push(measure_wal(config, &wal_path)?);
        Ok(benchmarks)
    });
    let cleanup = [&path, &wal_path].into_iter().try_for_each(|store| {
        let files = [
            store.clone(),
            sibling(store, "-wal"),
            sibling(store, "-shm"),
        ];
        files.iter().map(PathBuf::as_path).try_for_each(remove)
    });
    let benchmarks = outcome?;
    cleanup?;
    Ok(benchmarks)
}

fn measure_wal(config: &SuiteConfig, path: &Path) -> Result<BenchmarkKpi, KpiError> {
    let mut cell = open(path, JournalMode::Wal)?;
    let durability = cell.owner().durability().map_err(fail(SUITE))?;
    let metrics = durable(&durability, true)?;
    let name = "cell_commit.single_durable_full";
    let single = single_commits(&mut cell, config.samples.max(1), name)?;
    Ok(labelled(single, &metrics))
}

fn measure(config: &SuiteConfig, path: &Path) -> Result<Vec<BenchmarkKpi>, KpiError> {
    let mut cell = open(path, JournalMode::Delete)?;
    let durability = cell.owner().durability().map_err(fail(SUITE))?;
    let metrics = durable(&durability, false)?;
    let samples = config.samples.max(1);
    let rows = config.n.max(1);
    let single = single_commits(&mut cell, samples, "cell_commit.single")?;
    let batch = batch_commits(&mut cell, rows)?;
    let head = cell.owner().verified_head().map_err(fail(SUITE))?;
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
        labelled(single, &metrics),
        labelled(batch.with_metric("bytes_per_event", per_event), &metrics),
    ])
}
