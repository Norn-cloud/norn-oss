#![doc = " Non-blocking Ring-1 telemetry micro-batch `Parquet` sink backed by a bounded"]
#![doc = " `tokio::sync::mpsc` ring buffer."]
#![doc = ""]
#![doc = " Callers enqueue [`TelemetryRecord`] values via [`TelemetryParquetSink::emit`], which uses"]
#![doc = " `try_send` and immediately drops or deterministically samples events under backpressure so"]
#![doc = " Ring-0 commits and request handlers are never blocked."]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::{mpsc, oneshot};

use super::{TelemetryError, TelemetryRecord, TelemetryWorkspaceScope, write_records_parquet};

#[doc = " Default bounded channel capacity for [`TelemetryParquetSink`]."]
pub const DEFAULT_CHANNEL_CAPACITY: usize = 1024;
#[doc = " Default micro-batch row threshold before flushing a `Parquet` part file."]
pub const DEFAULT_BATCH_SIZE: usize = 65_536;

#[doc = " Configuration for [`TelemetryParquetSink`]."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetrySinkConfig {
    #[doc = " Directory where flushed `Parquet` micro-batch files (`<prefix>-NNNNNNNN.parquet`) are stored."]
    pub output_dir: PathBuf,
    #[doc = " Bounded `tokio::sync::mpsc` channel depth; excess events are dropped without blocking."]
    pub channel_capacity: usize,
    #[doc = " Number of queued records accumulated per micro-batch before flushing to `Parquet`."]
    pub max_batch_size: usize,
    #[doc = " Filename prefix for generated `Parquet` part files (sanitized to ASCII safe characters)."]
    pub file_prefix: String,
    #[doc = " Deterministic sampling stride (`1` keeps every event, `N > 1` keeps 1 in `N` events)."]
    pub sample_every: u64,
}

impl TelemetrySinkConfig {
    #[doc = " Construct a default sink configuration writing micro-batches into `output_dir`."]
    #[must_use]
    pub fn new(output_dir: impl Into<PathBuf>) -> Self {
        Self {
            output_dir: output_dir.into(),
            channel_capacity: DEFAULT_CHANNEL_CAPACITY,
            max_batch_size: DEFAULT_BATCH_SIZE,
            file_prefix: "telemetry".to_owned(),
            sample_every: 1,
        }
    }

    #[doc = " Set the bounded `tokio::sync::mpsc` ring capacity (clamped to at least `1`)."]
    #[must_use]
    pub fn with_channel_capacity(mut self, capacity: usize) -> Self {
        self.channel_capacity = capacity.max(1);
        self
    }

    #[doc = " Set the micro-batch flush threshold (clamped to at least `1`)."]
    #[must_use]
    pub fn with_max_batch_size(mut self, max_batch_size: usize) -> Self {
        self.max_batch_size = max_batch_size.max(1);
        self
    }

    #[doc = " Set the deterministic sampling stride (`1` = keep all, `N` = keep 1 of every `N`)."]
    #[must_use]
    pub fn with_sample_every(mut self, sample_every: u64) -> Self {
        self.sample_every = sample_every.max(1);
        self
    }

    #[doc = " Set the `Parquet` file prefix (empty values fall back to `\"telemetry\"`)."]
    #[must_use]
    pub fn with_file_prefix(mut self, prefix: &str) -> Self {
        self.file_prefix = sanitize_file_prefix(prefix);
        self
    }
}

fn sanitize_file_prefix(prefix: &str) -> String {
    let cleaned: String = prefix
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
        .take(48)
        .collect();
    if cleaned.is_empty() {
        "telemetry".to_owned()
    } else {
        cleaned
    }
}

#[doc = " Immediate non-blocking outcome of [`TelemetryParquetSink::emit`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmitOutcome {
    #[doc = " Event was accepted into the bounded `tokio::sync::mpsc` queue."]
    Enqueued,
    #[doc = " Event was dropped immediately because the bounded channel was full."]
    DroppedBackpressure,
    #[doc = " Event was deterministically skipped by `sample_every > 1`."]
    SampledOut,
    #[doc = " Event was dropped because the background worker had already shut down."]
    Closed,
}

#[doc = " Snapshot of atomic observability counters for [`TelemetryParquetSink`]."]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TelemetrySinkStats {
    #[doc = " Total events accepted into the bounded channel."]
    pub accepted: u64,
    #[doc = " Total events dropped due to full queue backpressure or closed worker."]
    pub dropped_backpressure: u64,
    #[doc = " Total events skipped by deterministic sampling."]
    pub sampled_out: u64,
    #[doc = " Total events durably flushed into `Parquet` files."]
    pub flushed_events: u64,
    #[doc = " Total `Parquet` micro-batch files written."]
    pub flushed_files: u64,
    #[doc = " Total micro-batch flush failures observed by the background worker."]
    pub flush_errors: u64,
}

#[derive(Debug, Default)]
struct SinkCounters {
    sample_seq: AtomicU64,
    accepted: AtomicU64,
    dropped_backpressure: AtomicU64,
    sampled_out: AtomicU64,
    flushed_events: AtomicU64,
    flushed_files: AtomicU64,
    flush_errors: AtomicU64,
}

impl SinkCounters {
    fn snapshot(&self) -> TelemetrySinkStats {
        TelemetrySinkStats {
            accepted: self.accepted.load(Ordering::Relaxed),
            dropped_backpressure: self.dropped_backpressure.load(Ordering::Relaxed),
            sampled_out: self.sampled_out.load(Ordering::Relaxed),
            flushed_events: self.flushed_events.load(Ordering::Relaxed),
            flushed_files: self.flushed_files.load(Ordering::Relaxed),
            flush_errors: self.flush_errors.load(Ordering::Relaxed),
        }
    }
}

enum SinkCommand {
    Event(TelemetryRecord),
    Flush(oneshot::Sender<Result<usize, TelemetryError>>),
}

#[doc = " Cloneable, non-blocking producer handle for Ring-1 `Parquet` telemetry ingestion."]
#[derive(Debug, Clone)]
pub struct TelemetryParquetSink {
    sender: mpsc::Sender<SinkCommand>,
    counters: Arc<SinkCounters>,
    output_dir: PathBuf,
    sample_every: u64,
}

#[doc = " Background task handle returned by [`TelemetryParquetSink::spawn`]."]
#[derive(Debug)]
pub struct TelemetrySinkHandle {
    join: tokio::task::JoinHandle<()>,
}

impl TelemetrySinkHandle {
    #[doc = " Wait for the background worker to drain remaining buffered records and exit."]
    #[doc = ""]
    #[doc = " Callers should drop all [`TelemetryParquetSink`] clones before awaiting this method."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError::DataFusion`] if the worker task panicked or was cancelled."]
    pub async fn join(self) -> Result<(), TelemetryError> {
        self.join
            .await
            .map_err(|err| TelemetryError::DataFusion(format!("telemetry worker join: {err}")))
    }
}

#[doc = " Consumer half of [`TelemetryParquetSink::with_worker`] for deterministic testing or custom"]
#[doc = " runtime hosting."]
pub struct TelemetryParquetWorker {
    receiver: mpsc::Receiver<SinkCommand>,
    counters: Arc<SinkCounters>,
    output_dir: PathBuf,
    file_prefix: String,
    max_batch_size: usize,
    next_part: AtomicU64,
}

impl std::fmt::Debug for TelemetryParquetWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryParquetWorker")
            .field("output_dir", &self.output_dir)
            .field("file_prefix", &self.file_prefix)
            .field("max_batch_size", &self.max_batch_size)
            .finish_non_exhaustive()
    }
}

impl TelemetryParquetSink {
    #[doc = " Create a bounded non-blocking sink and its unstarted [`TelemetryParquetWorker`]."]
    #[doc = ""]
    #[doc = " Useful both for custom task supervision and deterministic backpressure tests."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError::Io`] if `config.output_dir` cannot be created."]
    pub fn with_worker(
        config: TelemetrySinkConfig,
    ) -> Result<(Self, TelemetryParquetWorker), TelemetryError> {
        std::fs::create_dir_all(&config.output_dir)?;
        let capacity = config.channel_capacity.max(1);
        let max_batch_size = config.max_batch_size.max(1);
        let sample_every = config.sample_every.max(1);
        let file_prefix = sanitize_file_prefix(&config.file_prefix);
        let next_part = next_sequence_start(&config.output_dir, &file_prefix);
        let (sender, receiver) = mpsc::channel(capacity);
        let counters = Arc::new(SinkCounters::default());

        let sink = Self {
            sender,
            counters: Arc::clone(&counters),
            output_dir: config.output_dir.clone(),
            sample_every,
        };
        let worker = TelemetryParquetWorker {
            receiver,
            counters,
            output_dir: config.output_dir,
            file_prefix,
            max_batch_size,
            next_part: AtomicU64::new(next_part),
        };
        Ok((sink, worker))
    }

    #[doc = " Create a bounded non-blocking sink and spawn its background micro-batch writer on the"]
    #[doc = " active Tokio runtime."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError::Io`] if `config.output_dir` cannot be created."]
    pub fn spawn(
        config: TelemetrySinkConfig,
    ) -> Result<(Self, TelemetrySinkHandle), TelemetryError> {
        let (sink, worker) = Self::with_worker(config)?;
        let join = tokio::spawn(worker.run());
        Ok((sink, TelemetrySinkHandle { join }))
    }

    #[doc = " Enqueue `record` without blocking."]
    #[doc = ""]
    #[doc = " Drops immediately when the bounded channel is full or the worker has closed, and skips"]
    #[doc = " deterministically when `sample_every > 1`."]
    #[must_use]
    pub fn emit(&self, record: TelemetryRecord) -> EmitOutcome {
        if self.sample_every > 1 {
            let seq = self.counters.sample_seq.fetch_add(1, Ordering::Relaxed);
            if seq.checked_rem(self.sample_every) != Some(0) {
                self.counters.sampled_out.fetch_add(1, Ordering::Relaxed);
                return EmitOutcome::SampledOut;
            }
        }
        match self.sender.try_send(SinkCommand::Event(record)) {
            Ok(()) => {
                self.counters.accepted.fetch_add(1, Ordering::Relaxed);
                EmitOutcome::Enqueued
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.counters
                    .dropped_backpressure
                    .fetch_add(1, Ordering::Relaxed);
                EmitOutcome::DroppedBackpressure
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.counters
                    .dropped_backpressure
                    .fetch_add(1, Ordering::Relaxed);
                EmitOutcome::Closed
            }
        }
    }

    #[doc = " Request an explicit micro-batch flush to `Parquet` and await its completion."]
    #[doc = ""]
    #[doc = " Returns the number of events written by this flush."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError`] if the worker is closed or writing the `Parquet` file fails."]
    pub async fn flush(&self) -> Result<usize, TelemetryError> {
        let (tx, rx) = oneshot::channel();
        self.sender
            .send(SinkCommand::Flush(tx))
            .await
            .map_err(|_closed| {
                TelemetryError::DataFusion("telemetry worker is closed".to_owned())
            })?;
        rx.await.map_err(|_dropped| {
            TelemetryError::DataFusion("telemetry flush reply dropped".to_owned())
        })?
    }

    #[doc = " Read current atomic ingestion, backpressure drop, sampling, and flush statistics."]
    #[must_use]
    pub fn stats(&self) -> TelemetrySinkStats {
        self.counters.snapshot()
    }

    #[doc = " Directory receiving flushed `Parquet` micro-batch files."]
    #[must_use]
    pub fn output_dir(&self) -> &Path {
        &self.output_dir
    }
}

#[doc = " Workspace-scoped non-blocking `Parquet` telemetry sink enforcing strict `(org_id, env_id)`"]
#[doc = " tenant isolation on every enqueued [`TelemetryRecord`]."]
#[doc = ""]
#[doc = " Wraps [`TelemetryParquetSink`] with a validated [`TelemetryWorkspaceScope`] and rejects"]
#[doc = " records targeting any other organization or environment before they enter the bounded queue."]
#[derive(Debug, Clone)]
pub struct ScopedTelemetrySink {
    inner: TelemetryParquetSink,
    scope: TelemetryWorkspaceScope,
}

impl ScopedTelemetrySink {
    #[doc = " Create a workspace-scoped non-blocking sink and its unstarted [`TelemetryParquetWorker`]."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError::InvalidScope`] when `(org_id, env_id)` is empty or invalid, or"]
    #[doc = " [`TelemetryError::Io`] if `config.output_dir` cannot be created."]
    pub fn with_worker(
        config: TelemetrySinkConfig,
        org_id: &str,
        env_id: &str,
    ) -> Result<(Self, TelemetryParquetWorker), TelemetryError> {
        let scope = TelemetryWorkspaceScope::new(org_id, env_id)?;
        let (inner, worker) = TelemetryParquetSink::with_worker(config)?;
        Ok((Self { inner, scope }, worker))
    }

    #[doc = " Spawn a workspace-scoped non-blocking `Parquet` telemetry sink bound to `(org_id, env_id)`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError::InvalidScope`] when `(org_id, env_id)` is empty or invalid, or"]
    #[doc = " [`TelemetryError::Io`] if `config.output_dir` cannot be created."]
    pub fn spawn(
        config: TelemetrySinkConfig,
        org_id: &str,
        env_id: &str,
    ) -> Result<(Self, TelemetrySinkHandle), TelemetryError> {
        let scope = TelemetryWorkspaceScope::new(org_id, env_id)?;
        let (inner, handle) = TelemetryParquetSink::spawn(config)?;
        Ok((Self { inner, scope }, handle))
    }

    #[doc = " Wrap an existing [`TelemetryParquetSink`] with a validated `(org_id, env_id)` workspace"]
    #[doc = " boundary."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError::InvalidScope`] when `org_id` or `env_id` is empty or invalid."]
    pub fn from_sink(
        inner: TelemetryParquetSink,
        org_id: &str,
        env_id: &str,
    ) -> Result<Self, TelemetryError> {
        let scope = TelemetryWorkspaceScope::new(org_id, env_id)?;
        Ok(Self { inner, scope })
    }

    #[doc = " Enqueue `record` without blocking after verifying its `(org_id, env_id)` matches this"]
    #[doc = " sink's bound [`TelemetryWorkspaceScope`]."]
    #[doc = ""]
    #[doc = " Rejects cross-tenant or cross-environment records before they enter the bounded queue."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError::InvalidScope`] when `record.org_id` or `record.env_id` does not"]
    #[doc = " match this sink's bound scope."]
    pub fn emit_record(&self, record: TelemetryRecord) -> Result<EmitOutcome, TelemetryError> {
        if record.org_id != self.scope.org_id || record.env_id != self.scope.env_id {
            return Err(TelemetryError::InvalidScope(format!(
                "record scope ({}/{}) does not match sink scope ({}/{})",
                record.org_id, record.env_id, self.scope.org_id, self.scope.env_id
            )));
        }
        Ok(self.inner.emit(record))
    }

    #[doc = " Trigger an explicit micro-batch flush to `Parquet` and await completion."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError`] if the worker is closed or writing fails."]
    pub async fn flush(&self) -> Result<usize, TelemetryError> {
        self.inner.flush().await
    }

    #[doc = " Read current atomic ingestion, backpressure drop, sampling, and flush statistics."]
    #[must_use]
    pub fn stats(&self) -> TelemetrySinkStats {
        self.inner.stats()
    }

    #[doc = " Borrow the validated [`TelemetryWorkspaceScope`] bound to this sink."]
    #[must_use]
    pub const fn scope(&self) -> &TelemetryWorkspaceScope {
        &self.scope
    }

    #[doc = " Directory receiving flushed `Parquet` micro-batch files."]
    #[must_use]
    pub fn output_dir(&self) -> &Path {
        self.inner.output_dir()
    }
}

impl TelemetryParquetWorker {
    #[doc = " Run the async micro-batch worker until all [`TelemetryParquetSink`] handles are dropped,"]
    #[doc = " flushing any buffered events before exiting."]
    pub async fn run(mut self) {
        let init_cap = self.max_batch_size.min(256);
        let mut batch = Vec::with_capacity(init_cap);
        while let Some(cmd) = self.receiver.recv().await {
            match cmd {
                SinkCommand::Event(record) => {
                    batch.push(record);
                    if batch.len() >= self.max_batch_size {
                        let to_write = std::mem::replace(&mut batch, Vec::with_capacity(init_cap));
                        let _outcome = self.flush_async(to_write).await;
                    }
                }
                SinkCommand::Flush(reply) => {
                    let to_write = std::mem::replace(&mut batch, Vec::with_capacity(init_cap));
                    let outcome = self.flush_async(to_write).await;
                    let _sent = reply.send(outcome);
                }
            }
        }
        if !batch.is_empty() {
            let _outcome = self.flush_async(batch).await;
        }
    }

    #[doc = " Synchronously drain every currently queued event and flush it to `Parquet` micro-batches."]
    #[doc = ""]
    #[doc = " Returns total rows flushed across all written micro-batch files."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError`] if writing a `Parquet` part file fails."]
    pub fn drain_and_flush_sync(&mut self) -> Result<usize, TelemetryError> {
        let mut batch = Vec::with_capacity(self.max_batch_size.min(256));
        let mut total = 0_usize;
        while let Ok(cmd) = self.receiver.try_recv() {
            match cmd {
                SinkCommand::Event(record) => {
                    batch.push(record);
                    if batch.len() >= self.max_batch_size {
                        let written = self.write_batch_sync(&batch)?;
                        total = total.saturating_add(written);
                        batch.clear();
                    }
                }
                SinkCommand::Flush(reply) => {
                    let res = self.write_batch_sync(&batch);
                    batch.clear();
                    if let Ok(written) = res {
                        total = total.saturating_add(written);
                    }
                    let _sent = reply.send(res);
                }
            }
        }
        if !batch.is_empty() {
            let written = self.write_batch_sync(&batch)?;
            total = total.saturating_add(written);
        }
        Ok(total)
    }

    async fn flush_async(&self, batch: Vec<TelemetryRecord>) -> Result<usize, TelemetryError> {
        if batch.is_empty() {
            return Ok(0);
        }
        let path = self.next_part_path();
        let counters = Arc::clone(&self.counters);
        let result = tokio::task::spawn_blocking(move || write_records_parquet(&path, &batch))
            .await
            .map_err(|err| TelemetryError::DataFusion(format!("telemetry flush task: {err}")))?;
        match result {
            Ok(written) => {
                record_flush_success(&counters, written);
                Ok(written)
            }
            Err(err) => {
                counters.flush_errors.fetch_add(1, Ordering::Relaxed);
                Err(err)
            }
        }
    }

    fn write_batch_sync(&self, batch: &[TelemetryRecord]) -> Result<usize, TelemetryError> {
        if batch.is_empty() {
            return Ok(0);
        }
        let path = self.next_part_path();
        match write_records_parquet(&path, batch) {
            Ok(written) => {
                record_flush_success(&self.counters, written);
                Ok(written)
            }
            Err(err) => {
                self.counters.flush_errors.fetch_add(1, Ordering::Relaxed);
                Err(err)
            }
        }
    }

    fn next_part_path(&self) -> PathBuf {
        let seq = self.next_part.fetch_add(1, Ordering::Relaxed);
        self.output_dir
            .join(format!("{}-{seq:08}.parquet", self.file_prefix))
    }
}

fn record_flush_success(counters: &SinkCounters, written: usize) {
    if written > 0 {
        let count = u64::try_from(written).unwrap_or(u64::MAX);
        counters.flushed_events.fetch_add(count, Ordering::Relaxed);
        counters.flushed_files.fetch_add(1, Ordering::Relaxed);
    }
}

fn next_sequence_start(dir: &Path, prefix: &str) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let head = format!("{prefix}-");
    let mut max_seen: Option<u64> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(rest) = name_str.strip_prefix(&head) else {
            continue;
        };
        let Some(num_str) = rest.strip_suffix(".parquet") else {
            continue;
        };
        if let Ok(seq) = num_str.parse::<u64>() {
            max_seen = Some(max_seen.map_or(seq, |prev| prev.max(seq)));
        }
    }
    max_seen.map_or(0, |seq| seq.saturating_add(1))
}
