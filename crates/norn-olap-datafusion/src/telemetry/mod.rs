pub mod sink;
pub mod views;

#[cfg(test)]
mod tests;

use std::fmt;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use datafusion::arrow::array::{ArrayRef, Int64Array, StringArray};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use parquet::arrow::ArrowWriter;
use parquet::basic::{Compression, Encoding, ZstdLevel};
use parquet::file::properties::{EnabledStatistics, WriterProperties};
use parquet::schema::types::ColumnPath;
use serde::{Deserialize, Serialize};

pub use sink::{
    DEFAULT_BATCH_SIZE, DEFAULT_CHANNEL_CAPACITY, EmitOutcome, ScopedTelemetrySink,
    TelemetryParquetSink, TelemetryParquetWorker, TelemetrySinkConfig, TelemetrySinkHandle,
    TelemetrySinkStats,
};
pub use views::{
    DauWauRow, DeadViewRow, LatencyQuantileRow, TELEMETRY_DAU_WAU_VIEW, TELEMETRY_DEAD_VIEWS_VIEW,
    TELEMETRY_EVENTS_TABLE, TELEMETRY_FUNNEL_VIEW, TELEMETRY_LATENCY_QUANTILES_VIEW,
    TelemetryQuerySession, TelemetryWorkspaceScope, ViewFunnelRow,
    query_approval_refusal_latencies, query_dau_wau, query_dead_views, query_latency_quantiles,
    query_view_funnel, register_workspace_telemetry_views,
    register_workspace_telemetry_views_from_batches,
};

pub const MAX_TELEMETRY_LABEL_BYTES: usize = 128;
pub const MAX_REFUSAL_CODE_BYTES: usize = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelemetryKind {
    ViewOpen,
    FilterApplied,
    RecordViewed,
    ActionAttempt,
    KernelRefusal,
    ApprovalResolved,
    UiError,
}

impl TelemetryKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ViewOpen => "view_open",
            Self::FilterApplied => "filter_applied",
            Self::RecordViewed => "record_viewed",
            Self::ActionAttempt => "action_attempt",
            Self::KernelRefusal => "kernel_refusal",
            Self::ApprovalResolved => "approval_resolved",
            Self::UiError => "ui_error",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "view_open" => Some(Self::ViewOpen),
            "filter_applied" => Some(Self::FilterApplied),
            "record_viewed" => Some(Self::RecordViewed),
            "action_attempt" => Some(Self::ActionAttempt),
            "kernel_refusal" => Some(Self::KernelRefusal),
            "approval_resolved" => Some(Self::ApprovalResolved),
            "ui_error" => Some(Self::UiError),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct TelemetryRecord {
    pub timestamp_ms: u64,
    pub event_kind: TelemetryKind,
    pub org_id: String,
    pub env_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
}

impl TelemetryRecord {
    #[must_use]
    pub fn new(
        timestamp_ms: u64,
        event_kind: TelemetryKind,
        org_id: &str,
        env_id: &str,
        session_id: &str,
    ) -> Self {
        Self {
            timestamp_ms,
            event_kind,
            org_id: sanitize_label(org_id, MAX_TELEMETRY_LABEL_BYTES),
            env_id: sanitize_label(env_id, MAX_TELEMETRY_LABEL_BYTES),
            session_id: sanitize_label(session_id, MAX_TELEMETRY_LABEL_BYTES),
            view_id: None,
            action_id: None,
            refusal_code: None,
            latency_ms: None,
        }
    }

    #[must_use]
    pub fn with_view(mut self, view_id: &str) -> Self {
        let cleaned = sanitize_label(view_id, MAX_TELEMETRY_LABEL_BYTES);
        if !cleaned.is_empty() {
            self.view_id = Some(cleaned);
        }
        self
    }

    #[must_use]
    pub fn with_action(mut self, action_id: &str) -> Self {
        let cleaned = sanitize_label(action_id, MAX_TELEMETRY_LABEL_BYTES);
        if !cleaned.is_empty() {
            self.action_id = Some(cleaned);
        }
        self
    }

    #[must_use]
    pub fn with_refusal_code(mut self, code: &str) -> Self {
        let cleaned = sanitize_label(code, MAX_REFUSAL_CODE_BYTES);
        if !cleaned.is_empty() {
            self.refusal_code = Some(cleaned);
        }
        self
    }

    #[must_use]
    pub const fn with_latency_ms(mut self, latency_ms: u64) -> Self {
        self.latency_ms = Some(latency_ms);
        self
    }
}

#[must_use]
pub fn sanitize_label(raw: &str, max_bytes: usize) -> String {
    raw.chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | ':' | '/'))
        .take(max_bytes)
        .collect()
}

#[derive(Debug)]
pub enum TelemetryError {
    Io(std::io::Error),
    Arrow(String),
    Parquet(String),
    DataFusion(String),
    InvalidScope(String),
}

impl fmt::Display for TelemetryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "telemetry I/O error: {err}"),
            Self::Arrow(msg) => write!(f, "telemetry Arrow error: {msg}"),
            Self::Parquet(msg) => write!(f, "telemetry Parquet error: {msg}"),
            Self::DataFusion(msg) => write!(f, "telemetry DataFusion error: {msg}"),
            Self::InvalidScope(msg) => write!(f, "invalid telemetry workspace scope: {msg}"),
        }
    }
}

impl std::error::Error for TelemetryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Arrow(_) | Self::Parquet(_) | Self::DataFusion(_) | Self::InvalidScope(_) => None,
        }
    }
}

impl From<std::io::Error> for TelemetryError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

#[must_use]
pub fn telemetry_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("timestamp_ms", DataType::Int64, false),
        Field::new("event_kind", DataType::Utf8, false),
        Field::new("org_id", DataType::Utf8, false),
        Field::new("env_id", DataType::Utf8, false),
        Field::new("session_id", DataType::Utf8, false),
        Field::new("view_id", DataType::Utf8, true),
        Field::new("action_id", DataType::Utf8, true),
        Field::new("refusal_code", DataType::Utf8, true),
        Field::new("latency_ms", DataType::Int64, true),
    ]))
}

pub fn records_to_record_batch(records: &[TelemetryRecord]) -> Result<RecordBatch, TelemetryError> {
    let schema = telemetry_schema();
    if records.is_empty() {
        return Ok(RecordBatch::new_empty(schema));
    }

    let timestamps: Vec<i64> = records
        .iter()
        .map(|rec| i64::try_from(rec.timestamp_ms).unwrap_or(i64::MAX))
        .collect();
    let kinds = StringArray::from_iter_values(records.iter().map(|rec| rec.event_kind.as_str()));
    let orgs = StringArray::from_iter_values(records.iter().map(|rec| rec.org_id.as_str()));
    let envs = StringArray::from_iter_values(records.iter().map(|rec| rec.env_id.as_str()));
    let sessions = StringArray::from_iter_values(records.iter().map(|rec| rec.session_id.as_str()));
    let views: Vec<Option<&str>> = records.iter().map(|rec| rec.view_id.as_deref()).collect();
    let actions: Vec<Option<&str>> = records.iter().map(|rec| rec.action_id.as_deref()).collect();
    let refusals: Vec<Option<&str>> = records
        .iter()
        .map(|rec| rec.refusal_code.as_deref())
        .collect();
    let latencies: Vec<Option<i64>> = records
        .iter()
        .map(|rec| {
            rec.latency_ms
                .map(|ms| i64::try_from(ms).unwrap_or(i64::MAX))
        })
        .collect();

    let columns: Vec<ArrayRef> = vec![
        Arc::new(Int64Array::from(timestamps)),
        Arc::new(kinds),
        Arc::new(orgs),
        Arc::new(envs),
        Arc::new(sessions),
        Arc::new(StringArray::from(views)),
        Arc::new(StringArray::from(actions)),
        Arc::new(StringArray::from(refusals)),
        Arc::new(Int64Array::from(latencies)),
    ];

    RecordBatch::try_new(schema, columns).map_err(|err| TelemetryError::Arrow(err.to_string()))
}

pub fn write_records_parquet(
    path: &Path,
    records: &[TelemetryRecord],
) -> Result<usize, TelemetryError> {
    if records.is_empty() {
        return Ok(0);
    }
    let batch = records_to_record_batch(records)?;
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("telemetry.parquet");
    let tmp_path = parent.join(format!(".{file_name}.tmp"));

    let write_res = (|| -> Result<(), TelemetryError> {
        let file = File::create(&tmp_path)?;
        let level = ZstdLevel::try_new(3).unwrap_or_default();
        let mut props_builder = WriterProperties::builder()
            .set_compression(Compression::ZSTD(level))
            .set_statistics_enabled(EnabledStatistics::Page)
            .set_column_bloom_filter_enabled(ColumnPath::from("session_id"), true)
            .set_column_bloom_filter_fpp(ColumnPath::from("session_id"), 0.01)
            .set_column_bloom_filter_enabled(ColumnPath::from("view_id"), true)
            .set_column_bloom_filter_fpp(ColumnPath::from("view_id"), 0.01);
        for dict_col in [
            "event_kind",
            "org_id",
            "env_id",
            "view_id",
            "action_id",
            "refusal_code",
        ] {
            props_builder =
                props_builder.set_column_dictionary_enabled(ColumnPath::from(dict_col), true);
        }
        for delta_col in ["timestamp_ms", "latency_ms"] {
            let col_path = ColumnPath::from(delta_col);
            props_builder = props_builder
                .set_column_dictionary_enabled(col_path.clone(), false)
                .set_column_encoding(col_path, Encoding::DELTA_BINARY_PACKED);
        }
        let props = props_builder.build();
        let mut writer = ArrowWriter::try_new(file, batch.schema(), Some(props))
            .map_err(|err| TelemetryError::Parquet(err.to_string()))?;
        writer
            .write(&batch)
            .map_err(|err| TelemetryError::Parquet(err.to_string()))?;
        let inner = writer
            .into_inner()
            .map_err(|err| TelemetryError::Parquet(err.to_string()))?;
        inner.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _removed = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _removed = std::fs::remove_file(&tmp_path);
        return Err(TelemetryError::Io(err));
    }
    Ok(records.len())
}
