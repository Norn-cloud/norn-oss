#![doc = " Reproducible, machine-readable SQLite cell measurements."]
#![doc = ""]
#![doc = " Run with `cargo run --release -p norn-tests-runtime --example cell_measure`."]
#![doc = " This measures one durable FULL-sync SQLite WAL database on the current host."]

use std::error::Error;
use std::fs;
use std::io::Write as _;
use std::time::{Duration, Instant};

use norn_cell::LedgerHead;
use norn_cell::engine::NativeEngine;
use norn_cell::store::{HostStore, JournalMode, StoreOptions};
use norn_cell::{Model, SqliteCell};
use norn_ir::ObjectTypeDef;
use norn_kernel::cell_host::{FactKey, FactMutation, FactVersion, FactWrite, JsonObject};
use norn_kernel::{CellCommit, CellHost};
use serde_json::json;

const COMMITS: u64 = 2_000;
const READS: u64 = 2_000;
const WAL_SAMPLE_EVERY: u64 = 64;
const OBJECT_TYPE: &str = "bench.Record";
const SCOPE: &str = "org_bench/dev";

type Cell = SqliteCell<(), JsonObject, JsonObject, NativeEngine>;

fn main() -> Result<(), Box<dyn Error>> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("cell.sqlite");
    let object_types: Vec<ObjectTypeDef> = serde_json::from_value(json!([{"name":OBJECT_TYPE}]))?;
    let model = Model::from_definitions(&object_types, &[])?;
    let mut cell = Cell::open(
        &path,
        model,
        StoreOptions {
            journal_mode: JournalMode::Wal,
            ..StoreOptions::default()
        },
        SCOPE,
        |command| command.payload.clone(),
    )?;

    cell.owner().checkpoint_wal_truncate()?;
    let initial_sqlite_bytes = file_len(&path)?;
    let mut commit_us = Vec::with_capacity(usize::try_from(COMMITS)?);
    let mut sampled_wal_peak_bytes = 0_u64;
    let commit_started = Instant::now();
    for sequence in 0..COMMITS {
        let key = FactKey::new(OBJECT_TYPE, format!("record-{sequence:06}"));
        let write = FactWrite {
            key,
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: JsonObject::new(),
            },
        };
        let started = Instant::now();
        cell.commit(CellCommit {
            writes: vec![write],
            ..CellCommit::empty()
        })?;
        commit_us.push(micros(started.elapsed()));
        if sequence
            .checked_add(1)
            .ok_or("commit counter overflow")?
            .checked_rem(WAL_SAMPLE_EVERY)
            == Some(0)
        {
            sampled_wal_peak_bytes = sampled_wal_peak_bytes.max(file_len(&wal_path(&path))?);
        }
    }
    let commit_elapsed = commit_started.elapsed();
    sampled_wal_peak_bytes = sampled_wal_peak_bytes.max(file_len(&wal_path(&path))?);
    let sqlite_bytes_before_checkpoint = file_len(&path)?;
    let wal_bytes_before_checkpoint = file_len(&wal_path(&path))?;
    let checkpoint_started = Instant::now();
    cell.owner().checkpoint_wal_truncate()?;
    let checkpoint_ms = millis(checkpoint_started.elapsed());
    let sqlite_bytes_after_checkpoint = file_len(&path)?;
    let wal_bytes_after_checkpoint = file_len(&wal_path(&path))?;
    let checkpointed_growth_bytes = sqlite_bytes_after_checkpoint
        .checked_sub(initial_sqlite_bytes)
        .ok_or("checkpointed database shrank below its empty baseline")?;

    let read_count = u32::try_from(READS)?;
    let read_started = Instant::now();
    for sequence in 0..READS {
        let expected = sequence
            .checked_rem(COMMITS)
            .ok_or("commit count must be nonzero")?;
        let key = format!("record-{expected:06}");
        let row = cell
            .owner()
            .read()
            .object(norn_cell::MAIN_WORLD, OBJECT_TYPE, &key)?
            .ok_or("committed benchmark row was not readable")?;
        if !row.values.is_empty() {
            return Err("empty benchmark row unexpectedly has values".into());
        }
    }
    let read_elapsed = read_started.elapsed();

    let base: LedgerHead = cell.owner().verified_head()?;
    let fork_started = Instant::now();
    let fork_store: HostStore<NativeEngine> = cell.owner().fork("bench-fork", &base)?;
    let fork_create_ms = millis(fork_started.elapsed());
    let fork_bytes = fork_store.fork_bytes()?;
    let mut fork = Cell::new(fork_store, SCOPE, |command| command.payload.clone())?;
    let fork_write_started = Instant::now();
    fork.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(OBJECT_TYPE, "fork-only"),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: JsonObject::new(),
            },
        }],
        ..CellCommit::empty()
    })?;
    let fork_write_ms = millis(fork_write_started.elapsed());
    let fork_discard_started = Instant::now();
    fork.discard_fork()?;
    let fork_discard_ms = millis(fork_discard_started.elapsed());

    commit_us.sort_by(f64::total_cmp);
    let commits_per_second = finite(rate(COMMITS, commit_elapsed)?, "commit rate")?;
    let reads_per_second = finite(rate(READS, read_elapsed)?, "read rate")?;
    let read_latency_mean_us = finite(mean_latency_us(read_elapsed, read_count), "read latency")?;
    let commit_latency_p50_us = finite(percentile(&commit_us, 500), "p50 commit latency")?;
    let commit_latency_p95_us = finite(percentile(&commit_us, 950), "p95 commit latency")?;
    let commit_latency_p99_us = finite(percentile(&commit_us, 990), "p99 commit latency")?;
    let output = json!({
        "schema": "norn.cell.measurement/1",
        "evidence": "runtime-enforced",
        "host": {"os": std::env::consts::OS, "arch": std::env::consts::ARCH},
        "workload": {
            "engine": "SQLite NativeEngine",
            "journal_mode": "WAL",
            "synchronous": "FULL",
            "scope": SCOPE,
            "object_type": OBJECT_TYPE,
            "commits": COMMITS,
            "reads": READS,
            "wal_peak_sampling_interval_commits": WAL_SAMPLE_EVERY,
            "directory": "system temporary directory"
        },
        "commits_per_second": commits_per_second,
        "commit_latency_p50_us": commit_latency_p50_us,
        "commit_latency_p95_us": commit_latency_p95_us,
        "commit_latency_p99_us": commit_latency_p99_us,
        "sqlite_bytes_before_checkpoint": sqlite_bytes_before_checkpoint,
        "sqlite_bytes_after_checkpoint": sqlite_bytes_after_checkpoint,
        "checkpointed_db_growth_bytes_per_commit": per_commit(checkpointed_growth_bytes, COMMITS)?,
        "wal_bytes_before_checkpoint": wal_bytes_before_checkpoint,
        "wal_bytes_per_commit_before_checkpoint": per_commit(wal_bytes_before_checkpoint, COMMITS)?,
        "sampled_wal_peak_bytes_per_commit": per_commit(sampled_wal_peak_bytes, COMMITS)?,
        "wal_peak_bytes_sampled": sampled_wal_peak_bytes,
        "wal_bytes_after_checkpoint": wal_bytes_after_checkpoint,
        "checkpoint_duration_ms": finite(checkpoint_ms, "checkpoint duration")?,
        "reads_per_second": reads_per_second,
        "read_latency_mean_us": read_latency_mean_us,
        "fork_create_ms": finite(fork_create_ms, "fork creation duration")?,
        "fork_bytes": fork_bytes,
        "fork_first_write_ms": finite(fork_write_ms, "fork write duration")?,
        "fork_discard_ms": finite(fork_discard_ms, "fork discard duration")?,
        "verified_rows": COMMITS
    });
    writeln!(
        std::io::stdout().lock(),
        "{}",
        serde_json::to_string(&output)?
    )?;
    Ok(())
}

fn file_len(path: &std::path::Path) -> Result<u64, std::io::Error> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

fn wal_path(database: &std::path::Path) -> std::path::PathBuf {
    let mut path = database.as_os_str().to_owned();
    path.push("-wal");
    path.into()
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "floating point division emits the benchmark throughput metric"
)]
fn rate(items: u64, elapsed: Duration) -> Result<f64, Box<dyn Error>> {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 {
        return Err("benchmark elapsed time must be positive".into());
    }
    Ok(items.to_string().parse::<f64>()? / seconds)
}

fn finite(value: f64, metric: &'static str) -> Result<f64, &'static str> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(metric)
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "seconds-to-milliseconds conversion for benchmark output"
)]
fn millis(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1_000.0
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "seconds-to-microseconds conversion for benchmark output"
)]
fn micros(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1_000_000.0
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "floating point ratios are the benchmark's emitted storage metrics"
)]
fn per_commit(bytes: u64, commits: u64) -> Result<f64, Box<dyn Error>> {
    if commits == 0 {
        return Err("benchmark commit count must be positive".into());
    }
    Ok(bytes.to_string().parse::<f64>()? / commits.to_string().parse::<f64>()?)
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "floating point conversion and division emit the benchmark read latency"
)]
fn mean_latency_us(elapsed: Duration, reads: u32) -> f64 {
    elapsed.as_secs_f64() * 1_000_000.0 / f64::from(reads)
}

fn percentile(sorted: &[f64], permille: usize) -> f64 {
    let index = sorted
        .len()
        .saturating_mul(permille)
        .div_ceil(1_000)
        .saturating_sub(1);
    sorted.get(index).copied().unwrap_or_default()
}
