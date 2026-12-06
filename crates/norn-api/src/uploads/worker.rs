//! Authenticated metadata exchanged with a stateless upload worker. Only the
//! worker's native processor opens the upload and writes columnar files.

use http::StatusCode;
use norn_cell::dataset_manifest::ManifestFile;
use serde::{Deserialize, Serialize};

use super::{Column, MAX_COLUMNS, S3Config, Store, unseal};
use crate::refusal::Refusal;

#[cfg(all(feature = "upload-worker", not(target_arch = "wasm32")))]
mod processor;
#[cfg(all(feature = "upload-worker", not(target_arch = "wasm32")))]
pub use processor::{ObjectStorage, S3Storage, process, process_request, stream_batches};

/// Maximum signed metadata or page size accepted by the Cell.
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// Maximum rows in an operational page.
pub const BATCH_ROWS: usize = 100;
/// Time after the start deadline in which a signed result can be recorded.
pub(super) const COMPLETION_GRACE_MS: u64 = 60 * 60 * 1000;

/// Tabular formats understood by the upload worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Csv,
    Parquet,
    Jsonl,
    Xlsx,
}

/// Stores, scope, and object identity are checked again by the worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Job {
    pub scope: String,
    pub upload_id: String,
    pub key: String,
    pub uri: String,
    pub documents: bool,
    pub format: Option<Format>,
    pub expires_ms: u64,
    pub expected_sha256: Option<String>,
    pub expected_size: Option<u64>,
}

impl Job {
    /// Bind an authorized upload to a short-lived worker job.
    ///
    /// # Errors
    /// The upload is not sealed to this scope and bucket.
    pub fn prepare(
        s3: &S3Config,
        scope: &str,
        object: super::UploadObject<'_>,
        expected_sha256: Option<String>,
        now_ms: u64,
    ) -> Result<Self, Refusal> {
        let key = object
            .uri
            .strip_prefix(&format!("s3://{}/", s3.bucket))
            .ok_or_else(invalid_receipt)?;
        let documents = object.store == Store::Documents;
        let job = Self {
            scope: scope.to_owned(),
            upload_id: object.id.to_owned(),
            key: key.to_owned(),
            uri: object.uri.to_owned(),
            documents,
            format: if documents {
                None
            } else {
                format(object.file_name, object.content_type)
            },
            expires_ms: super::completion::worker_expiry(now_ms),
            expected_sha256,
            expected_size: None,
        };
        if !job.owns(s3) {
            return Err(invalid_receipt());
        }
        Ok(job)
    }

    /// Verify the key and store belong to the signed upload in this scope.
    #[must_use]
    pub fn owns(&self, s3: &S3Config) -> bool {
        let store = if self.documents {
            Store::Documents
        } else {
            Store::Uploads
        };
        self.scope
            .split_once('/')
            .is_some_and(|(org, env)| !org.is_empty() && !env.is_empty() && !env.contains('/'))
            && super::owns(&self.key, &self.scope)
            && self.uri == s3.uri(&self.key)
            && unseal(&self.upload_id, |_| Some(s3))
                .is_some_and(|(issued_store, key)| issued_store == store && key == self.key)
            && (!self.documents || self.format.is_none())
    }
}

/// A signed profile and the content identity of its normalized lake object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Receipt {
    pub job: Job,
    pub sha256: String,
    pub size: u64,
    pub columns: Vec<Column>,
    pub lake: Option<ManifestFile>,
}

impl Receipt {
    /// Completion metadata and the signed receipt for subsequent batches.
    #[must_use]
    pub fn document(&self, signed: &Sealed) -> serde_json::Value {
        serde_json::json!({
            "uploadId": self.job.upload_id, "uri": self.job.uri, "sha256": self.sha256, "size": self.size,
            "columns": self.columns, "rows": self.lake.as_ref().map(|lake| lake.rows),
            "lake": self.lake, "workerReceipt": signed,
        })
    }
}

/// One bounded consecutive range of a verified normalized upload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Batch {
    pub scope: String,
    pub upload_id: String,
    pub sha256: String,
    pub lake_sha256: String,
    /// Zero-based row offset; lineage uses the corresponding one-based row.
    pub offset: u64,
    pub rows: Vec<Vec<Option<String>>>,
}

/// The serialized payload itself is authenticated, including every field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sealed {
    payload: String,
    seal: String,
}

/// Sign a worker message. The message domains prevent reuse as upload ids
/// or as a different kind of worker message.
pub fn seal<T: Serialize>(s3: &S3Config, domain: Domain, value: &T) -> Result<Sealed, Refusal> {
    let payload = serde_json::to_string(value).map_err(Refusal::host)?;
    let seal = s3.seal(&format!("upload-worker/1/{}/{payload}", domain.tag()));
    Ok(Sealed { payload, seal })
}

/// Check the HMAC before decoding a typed message.
pub fn open<T: serde::de::DeserializeOwned>(
    s3: &S3Config,
    domain: Domain,
    signed: &Sealed,
) -> Result<T, Refusal> {
    let expected = s3.seal(&format!(
        "upload-worker/1/{}/{}",
        domain.tag(),
        signed.payload
    ));
    if expected.len() != signed.seal.len()
        || expected
            .bytes()
            .zip(signed.seal.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            != 0
    {
        return Err(invalid_receipt());
    }
    serde_json::from_str(&signed.payload).map_err(|_error| invalid_receipt())
}

/// Distinct HMAC domains for the handoff directions and message types.
#[derive(Clone, Copy)]
pub enum Domain {
    Job,
    Receipt,
    Batch,
}

impl Domain {
    const fn tag(self) -> &'static str {
        match self {
            Self::Job => "job",
            Self::Receipt => "receipt",
            Self::Batch => "batch",
        }
    }
}

/// Verify a completion's identity, source digest, and tenant-local pointer.
pub fn verify_receipt(s3: &S3Config, job: &Job, signed: &Sealed) -> Result<Receipt, Refusal> {
    let receipt: Receipt = open(s3, Domain::Receipt, signed)?;
    if receipt.job != *job || !job.owns(s3) || !digest(&receipt.sha256) {
        return Err(invalid_receipt());
    }
    if job
        .expected_sha256
        .as_ref()
        .is_some_and(|expected| *expected != receipt.sha256)
        || job
            .expected_size
            .is_some_and(|expected| expected != receipt.size)
    {
        return Err(changed());
    }
    match (&receipt.lake, job.format) {
        (None, None) if receipt.columns.is_empty() => {}
        (Some(lake), Some(_))
            if digest(&lake.sha256)
                && lake.format.is_parquet()
                && lake.bytes > 0
                && lake.uri == s3.uri(&lake_key(&job.scope, &receipt.sha256, &lake.sha256))
                && valid_columns(&receipt.columns, lake.rows) => {}
        _ => return Err(invalid_receipt()),
    }
    Ok(receipt)
}

fn valid_columns(columns: &[Column], rows: u64) -> bool {
    !columns.is_empty()
        && columns.len() <= MAX_COLUMNS
        && columns.iter().all(|c| {
            c.name.len() <= 256
                && c.id.len() <= 256
                && c.null_count <= rows
                && c.nullable == (c.null_count > 0)
                && c.samples.len() <= 3
                && u64::try_from(c.samples.len())
                    .is_ok_and(|n| n <= rows.saturating_sub(c.null_count))
                && c.samples
                    .iter()
                    .all(|s| !s.trim().is_empty() && s.len() <= 256)
        })
}

/// The lake object is immutable by content and confined to the same scope.
#[must_use]
pub fn lake_key(scope: &str, source: &str, normalized: &str) -> String {
    format!("datasets/{scope}/uploads/{source}/{normalized}.parquet")
}

/// Identity of the normalized artifact associated with a kept raw upload.
pub(crate) fn normalized_id(upload: &str, sha256: &str) -> String {
    format!("worker-parquet/{upload}/{sha256}")
}

pub(crate) fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Refusal for an unauthenticated or inconsistent worker response.
#[must_use]
pub fn invalid_receipt() -> Refusal {
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "upload.worker_receipt",
        "invalid upload worker receipt",
        "invalid upload worker receipt",
    )
}

pub(crate) fn changed() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "upload.changed",
        "the upload does not match its expected identity",
        "the upload does not match its expected identity",
    )
}

/// Select the upload parser by the declared MIME type or file extension.
#[must_use]
pub fn format(file: &str, content_type: &str) -> Option<Format> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let extension = file
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match (extension.as_deref(), mime.as_str()) {
        (Some("csv"), _) | (_, "text/csv") => Some(Format::Csv),
        (Some("parquet"), _) | (_, "application/vnd.apache.parquet" | "application/x-parquet") => {
            Some(Format::Parquet)
        }
        (Some("jsonl" | "ndjson"), _) | (_, "application/x-ndjson" | "application/jsonl") => {
            Some(Format::Jsonl)
        }
        (Some("xlsx"), _)
        | (_, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet") => {
            Some(Format::Xlsx)
        }
        _ => None,
    }
}

/// Parse the trusted worker endpoint from deployment configuration.
pub fn endpoint(value: Option<&String>) -> Result<Option<String>, String> {
    let Some(value) = value else { return Ok(None) };
    let url = url::Url::parse(value).map_err(|_error| "invalid NORN_S3_UPLOAD_WORKER_URL")?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("NORN_S3_UPLOAD_WORKER_URL must be an HTTPS endpoint".to_owned());
    }
    Ok(Some(url.into()))
}

/// Completion accepts an optional expected digest. A caller may also ask
/// for a signed job to run asynchronously and submit the signed result.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionRequest {
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub prepare: bool,
    pub worker_receipt: Option<Sealed>,
}

impl CompletionRequest {
    /// Parse the bounded completion request.
    ///
    /// # Errors
    /// Invalid JSON, digest syntax, or mutually exclusive worker steps.
    pub fn parse(body: &str) -> Result<Self, Refusal> {
        if body.trim().is_empty() {
            return Ok(Self::default());
        }
        if body.len() > MAX_MESSAGE_BYTES {
            return Err(invalid_receipt());
        }
        let request: Self =
            serde_json::from_str(body).map_err(|e| Refusal::invalid(e.to_string()))?;
        if request
            .expected_sha256
            .as_ref()
            .is_some_and(|sha256| !digest(sha256))
        {
            return Err(Refusal::invalid(
                "expectedSha256 must be 64 lowercase hexadecimal digits",
            ));
        }
        if request.prepare && request.worker_receipt.is_some() {
            return Err(Refusal::invalid(
                "request a worker job or submit its signed result",
            ));
        }
        Ok(request)
    }
}
/// The next step of an authenticated completion.
pub enum CompletionAction {
    /// Return the signed job for asynchronous processing.
    Prepared(Sealed),
    /// Record a signed receipt from an asynchronous worker.
    Complete(Box<Job>, Sealed),
    /// Send the signed job to the configured endpoint.
    Forward(Box<Job>, crate::sources::HttpRequest),
}

impl CompletionRequest {
    /// Prepare a worker handoff or verify a submitted receipt's identity.
    ///
    /// # Errors
    /// The submitted receipt was invalid or named a different upload.
    pub fn plan(
        self,
        s3: &S3Config,
        scope: &str,
        object: super::UploadObject<'_>,
        url: String,
        now_ms: u64,
    ) -> Result<CompletionAction, Refusal> {
        if let Some(signed) = self.worker_receipt {
            let receipt: Receipt = open(s3, Domain::Receipt, &signed)?;
            if receipt.job.upload_id != object.id
                || receipt.job.scope != scope
                || receipt.job.uri != object.uri
            {
                return Err(invalid_receipt());
            }
            if self
                .expected_sha256
                .is_some_and(|sha| sha != receipt.sha256)
            {
                return Err(changed());
            }
            return Ok(CompletionAction::Complete(Box::new(receipt.job), signed));
        }
        let job = Job::prepare(s3, scope, object, self.expected_sha256, now_ms)?;
        let signed = seal(s3, Domain::Job, &job)?;
        if self.prepare {
            return Ok(CompletionAction::Prepared(signed));
        }
        let body = serde_json::to_string(&signed).map_err(Refusal::host)?;
        let request = crate::sources::HttpRequest {
            method: "POST",
            url,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: Some(body),
        };
        Ok(CompletionAction::Forward(Box::new(job), request))
    }
}

/// Decode a bounded message before authenticating its inner document.
pub fn parse_message(body: &[u8]) -> Result<Sealed, Refusal> {
    if body.len() > MAX_MESSAGE_BYTES {
        return Err(invalid_receipt());
    }
    serde_json::from_slice(body).map_err(|_error| invalid_receipt())
}
