use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::{mpsc, oneshot};

use super::{TelemetryError, TelemetryRecord, TelemetryWorkspaceScope, write_records_parquet};

pub const DEFAULT_CHANNEL_CAPACITY: usize = 1024;
pub const DEFAULT_BATCH_SIZE: usize = 65_536;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetrySinkConfig {
    pub output_dir: PathBuf,
    pub channel_capacity: usize,
    pub max_batch_size: usize,
    pub file_prefix: String,
    pub sample_every: u64,
}

impl TelemetrySinkConfig {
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

    #[must_use]
    pub fn with_channel_capacity(mut self, capacity: usize) -> Self {
        self.channel_capacity = capacity.max(1);
        self
    }

    #[must_use]
    pub fn with_max_batch_size(mut self, max_batch_size: usize) -> Self {
        self.max_batch_size = max_batch_size.max(1);
        self
    }

    #[must_use]
    pub fn with_sample_every(mut self, sample_every: u64) -> Self {
        self.sample_every = sample_every.max(1);
        self
    }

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmitOutcome {
    Enqueued,
    DroppedBackpressure,
    SampledOut,
    Closed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TelemetrySinkStats {
    pub accepted: u64,
    pub dropped_backpressure: u64,
    pub sampled_out: u64,
    pub flushed_events: u64,
    pub flushed_files: u64,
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

#[derive(Debug, Clone)]
pub struct TelemetryParquetSink {
    sender: mpsc::Sender<SinkCommand>,
    counters: Arc<SinkCounters>,
    output_dir: PathBuf,
    sample_every: u64,
}

#[derive(Debug)]
pub struct TelemetrySinkHandle {
    join: tokio::task::JoinHandle<()>,
}

impl TelemetrySinkHandle {
    pub async fn join(self) -> Result<(), TelemetryError> {
        self.join
            .await
            .map_err(|err| TelemetryError::DataFusion(format!("telemetry worker join: {err}")))
    }
}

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

    pub fn spawn(
        config: TelemetrySinkConfig,
    ) -> Result<(Self, TelemetrySinkHandle), TelemetryError> {
        let (sink, worker) = Self::with_worker(config)?;
        let join = tokio::spawn(worker.run());
        Ok((sink, TelemetrySinkHandle { join }))
    }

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

    #[must_use]
    pub fn stats(&self) -> TelemetrySinkStats {
        self.counters.snapshot()
    }

    #[must_use]
    pub fn output_dir(&self) -> &Path {
        &self.output_dir
    }
}

#[derive(Debug, Clone)]
pub struct ScopedTelemetrySink {
    inner: TelemetryParquetSink,
    scope: TelemetryWorkspaceScope,
}

impl ScopedTelemetrySink {
    pub fn with_worker(
        config: TelemetrySinkConfig,
        org_id: &str,
        env_id: &str,
    ) -> Result<(Self, TelemetryParquetWorker), TelemetryError> {
        let scope = TelemetryWorkspaceScope::new(org_id, env_id)?;
        let (inner, worker) = TelemetryParquetSink::with_worker(config)?;
        Ok((Self { inner, scope }, worker))
    }

    pub fn spawn(
        config: TelemetrySinkConfig,
        org_id: &str,
        env_id: &str,
    ) -> Result<(Self, TelemetrySinkHandle), TelemetryError> {
        let scope = TelemetryWorkspaceScope::new(org_id, env_id)?;
        let (inner, handle) = TelemetryParquetSink::spawn(config)?;
        Ok((Self { inner, scope }, handle))
    }

    pub fn from_sink(
        inner: TelemetryParquetSink,
        org_id: &str,
        env_id: &str,
    ) -> Result<Self, TelemetryError> {
        let scope = TelemetryWorkspaceScope::new(org_id, env_id)?;
        Ok(Self { inner, scope })
    }

    pub fn emit_record(&self, record: TelemetryRecord) -> Result<EmitOutcome, TelemetryError> {
        if record.org_id != self.scope.org_id || record.env_id != self.scope.env_id {
            return Err(TelemetryError::InvalidScope(format!(
                "record scope ({}/{}) does not match sink scope ({}/{})",
                record.org_id, record.env_id, self.scope.org_id, self.scope.env_id
            )));
        }
        Ok(self.inner.emit(record))
    }

    pub async fn flush(&self) -> Result<usize, TelemetryError> {
        self.inner.flush().await
    }

    #[must_use]
    pub fn stats(&self) -> TelemetrySinkStats {
        self.inner.stats()
    }

    #[must_use]
    pub const fn scope(&self) -> &TelemetryWorkspaceScope {
        &self.scope
    }

    #[must_use]
    pub fn output_dir(&self) -> &Path {
        self.inner.output_dir()
    }
}

impl TelemetryParquetWorker {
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
