//! Shared upload identity and completion for hosted and scenario storage.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use http::StatusCode;
use norn_cell::engine::SqlEngine;

use super::{Column, MAX_OBJECT_BYTES, S3Config, Store, hex, sha256_hex, visit_csv};
use crate::host::DevHost;
use crate::refusal::Refusal;
use crate::sources::{KeptUpload, keep_upload, rfc3339};

/// A storage key's file name, derived from the caller's display name.
#[must_use]
pub fn upload_key_name(file_name: &str) -> String {
    file_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(100)
        .collect()
}

/// A sealed upload id containing the store and object key (UPLOAD-ID-1).
#[must_use]
pub fn upload_id(store: Store, key: &str, s3: &S3Config) -> String {
    let tag = match store {
        Store::Uploads => 'u',
        Store::Documents => 'd',
    };
    let seal = s3.seal(&format!("upload/{tag}/{key}"));
    format!("{tag}{}.{seal}", hex(key.as_bytes()))
}

/// The store and key of a sealed upload id, if its seal checks.
pub fn unseal<'a>(
    id: &str,
    store_of: impl Fn(Store) -> Option<&'a S3Config>,
) -> Option<(Store, String)> {
    let (head, seal) = id.split_once('.')?;
    let seal = seal.split_once('.').map_or(seal, |(legacy, _)| legacy);
    let mut chars = head.chars();
    let store = match chars.next()? {
        'u' => Store::Uploads,
        'd' => Store::Documents,
        _ => return None,
    };
    let digits: Vec<u32> = chars.map(|c| c.to_digit(16)).collect::<Option<_>>()?;
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Vec<u8> = digits
        .chunks(2)
        .map(|pair| match pair {
            [high, low] => u8::try_from(high.saturating_mul(16).saturating_add(*low)).ok(),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let key = String::from_utf8(bytes).ok()?;
    let s3 = store_of(store)?;
    if id.matches('.').count() != 1 {
        upload_metadata(id, s3)?;
    }
    let expected = upload_id(store, &key, s3);
    let expected = expected.rsplit_once('.').map_or("", |(_, seal)| seal);
    (same(expected.as_bytes(), seal.as_bytes()) && !key.contains("..")).then_some((store, key))
}

/// Recover the authenticated file name and content type from a current upload id.
#[must_use]
pub fn upload_metadata(id: &str, s3: &S3Config) -> Option<(String, String)> {
    let (metadata, seal) = id.rsplit_once('.')?;
    let (legacy, encoded) = metadata.rsplit_once('.')?;
    let expected = s3.seal(&format!("upload-metadata/{metadata}"));
    if !legacy.contains('.') || !same(expected.as_bytes(), seal.as_bytes()) {
        return None;
    }
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).ok()?).ok()
}

/// Whether `a` equals `b`, in time that depends only on their lengths.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// Whether `key` lies under the prefix the cell serving `scope_key` writes.
#[must_use]
pub fn owns(key: &str, scope_key: &str) -> bool {
    key.strip_prefix("uploads/")
        .and_then(|rest| rest.strip_prefix(scope_key))
        .is_some_and(|rest| rest.starts_with('/'))
        && !key.contains("..")
}

/// The operator-only namespace of shared fixtures (UPLOAD-SCOPE-1): no
/// tenant has ever been able to sign a write under it.
const FIXTURES: &str = "fixtures/";

/// Whether `key` is one of the operator's shared fixtures (UPLOAD-SCOPE-1):
/// readable from every scope, writable from none. A legacy bare
/// `synthetic/` key is not one: any tenant could write there.
fn fixture(key: &str) -> bool {
    key.starts_with(FIXTURES) && !key.contains("..")
}

/// Whether the cell serving `scope_key` may read `key`: its own, or a fixture.
#[must_use]
pub fn readable(key: &str, scope_key: &str) -> bool {
    owns(key, scope_key) || fixture(key)
}

/// The direct-to-storage upload URL and the identity it was issued for.
pub struct Begun {
    pub id: String,
    pub key: String,
    pub uri: String,
    pub store: Store,
    pub file_name: String,
    pub content_type: String,
    pub response: serde_json::Value,
}

/// Issue the same length-bound `SigV4` PUT for inline and worker uploads.
///
/// # Errors
/// Invalid input, a disallowed prefix, or missing storage configuration.
pub fn begin_upload<'a>(
    scope: &str,
    body: &str,
    nonce: &str,
    now_ms: u64,
    inline: bool,
    storage: impl FnOnce(Store) -> Option<&'a S3Config>,
) -> Result<Begun, Refusal> {
    use serde_json::json;
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Begin {
        file_name: String,
        content_type: String,
        size: u64,
        prefix: Option<String>,
    }
    let fail = |status, code, message: &str| Refusal::new(status, code, message, message);
    let begin: Begin = serde_json::from_str(body).map_err(|error| {
        fail(
            StatusCode::BAD_REQUEST,
            "upload.invalid_request",
            &error.to_string(),
        )
    })?;
    let store = Store::for_content_type(&begin.content_type);
    let s3 = storage(store).ok_or_else(|| {
        fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "upload.storage_unconfigured",
            "this server has no storage for this kind of file",
        )
    })?;
    if inline {
        check_upload_size(begin.size)?;
    }
    let name = upload_key_name(&begin.file_name);
    let key = match begin.prefix.as_deref() {
        None => format!("uploads/{scope}/{nonce}-{name}"),
        Some(prefix)
            if prefix.starts_with("synthetic/")
                && prefix.len() <= 100
                && prefix
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_'))
                && !prefix.contains("//") =>
        {
            format!("uploads/{scope}/{}/{name}", prefix.trim_end_matches('/'))
        }
        Some(_) => {
            return Err(fail(
                StatusCode::BAD_REQUEST,
                "upload.invalid_prefix",
                "a prefix is synthetic/… of letters, digits, '-', '_' and '/'",
            ));
        }
    };
    let id = upload_id(store, &key, s3);
    let metadata = norn_ir::canonical::canonical_json_of(&(&begin.file_name, &begin.content_type))
        .map_err(Refusal::host)?;
    let encoded = URL_SAFE_NO_PAD.encode(metadata);
    let id = format!("{id}.{encoded}");
    let seal = s3.seal(&format!("upload-metadata/{id}"));
    let id = format!("{id}.{seal}");
    let uri = s3.uri(&key);
    let put_url = s3.presign_put(&key, begin.size, now_ms, super::URL_SECONDS);
    let response = json!({
        "uploadId": id, "uri": uri, "putUrl": put_url,
        "putHeaders": {"Content-Type": begin.content_type},
        "expiresAt": rfc3339(worker_expiry(now_ms)),
    });
    Ok(Begun {
        id,
        key,
        uri,
        store,
        file_name: begin.file_name,
        content_type: begin.content_type,
        response,
    })
}

pub(super) fn worker_expiry(now_ms: u64) -> u64 {
    now_ms.saturating_add(u64::from(super::URL_SECONDS).saturating_mul(1000))
}

/// Refuse an object larger than the upload limit.
pub fn check_upload_size(size: u64) -> Result<(), Refusal> {
    if size > MAX_OBJECT_BYTES {
        return Err(Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "upload.too_large",
            "uploads are at most 20 MB",
            "uploads are at most 20 MB",
        ));
    }
    Ok(())
}

/// The authorized, scope-owned object the host read back from storage.
#[derive(Clone, Copy)]
pub struct UploadObject<'a> {
    pub id: &'a str,
    pub store: Store,
    pub uri: &'a str,
    pub content_type: &'a str,
    pub file_name: &'a str,
    pub owner: &'a str,
    pub prior_columns: &'a [Column],
}

/// A CSV completion profile without materializing its rows.
pub struct CsvProfile {
    pub columns: Vec<Column>,
    pub rows: u64,
}

/// Verify the read-back bytes, profile them as CSV when possible, and keep the
/// completion in the cell before returning its receipt (UPLOAD-RECORD-1).
pub fn complete_upload<E: SqlEngine>(
    host: &DevHost<E>,
    object: UploadObject<'_>,
    bytes: &[u8],
    expected_sha256: Option<&str>,
    now_ms: u64,
) -> Result<(KeptUpload, Result<CsvProfile, String>), Refusal> {
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    check_upload_size(size)?;
    let sha256 = sha256_hex(bytes);
    if expected_sha256.is_some_and(|expected| expected != sha256) {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "upload.changed",
            "the object does not match expected sha256",
            "the object does not match expected sha256",
        ));
    }
    let profile = match std::str::from_utf8(bytes) {
        Ok(text) => visit_csv(text, super::MAX_ROWS, |_| Ok(()))
            .map(|(columns, rows)| CsvProfile { columns, rows }),
        Err(_) => Err("the object is not UTF-8 text".to_owned()),
    };
    let kept = KeptUpload {
        upload_id: object.id.to_owned(),
        store: object.store,
        uri: object.uri.to_owned(),
        sha256,
        size,
        content_type: object.content_type.to_owned(),
        file_name: object.file_name.to_owned(),
        csv: profile.is_ok(),
        columns: profile.as_ref().map_or_else(
            |_| object.prior_columns.to_vec(),
            |table| table.columns.clone(),
        ),
        owner: object.owner.to_owned(),
        completed_at: rfc3339(now_ms),
    };
    record(host, &kept, now_ms)?;
    Ok((kept, profile))
}

fn record<E: SqlEngine>(host: &DevHost<E>, kept: &KeptUpload, now_ms: u64) -> Result<(), Refusal> {
    keep_upload(host, kept, now_ms).map_err(|reason| {
        let message = format!("the upload was read but its record was not kept: {reason}");
        Refusal::new(
            StatusCode::CONFLICT,
            "upload.not_recorded",
            &message,
            &message,
        )
    })
}

/// Record a verified worker completion and its digest-bound normalized copy.
/// The normalized record is reachable by the loader only after the raw
/// upload record has been kept for the same digest.
pub fn complete_worker_upload<E: SqlEngine>(
    host: &DevHost<E>,
    object: UploadObject<'_>,
    s3: &S3Config,
    job: &super::worker::Job,
    signed: &super::worker::Sealed,
    now_ms: u64,
) -> Result<super::worker::Receipt, Refusal> {
    use super::worker::{Format, invalid_receipt, normalized_id, verify_receipt};
    if job.scope != host.scope().key()
        || job.uri != object.uri
        || job.upload_id != object.id
        || job.documents != (object.store == Store::Documents)
        || now_ms
            > job
                .expires_ms
                .saturating_add(super::worker::COMPLETION_GRACE_MS)
    {
        return Err(invalid_receipt());
    }
    let receipt = verify_receipt(s3, job, signed)?;
    let kept = KeptUpload {
        upload_id: object.id.to_owned(),
        store: object.store,
        uri: object.uri.to_owned(),
        sha256: receipt.sha256.clone(),
        size: receipt.size,
        content_type: object.content_type.to_owned(),
        file_name: object.file_name.to_owned(),
        csv: job.format == Some(Format::Csv),
        columns: receipt.columns.clone(),
        owner: object.owner.to_owned(),
        completed_at: rfc3339(now_ms),
    };
    let prior = crate::sources::kept_upload(host, object.id).map_err(Refusal::host)?;
    if let Some(prior) = &prior
        && prior.sha256 != kept.sha256
    {
        let completed = prior
            .completed_at
            .parse::<jiff::Timestamp>()
            .map_err(Refusal::host)?;
        let issued_ms = job.expires_ms.saturating_sub(worker_expiry(0));
        if u64::try_from(completed.as_millisecond()).map_err(Refusal::host)? >= issued_ms {
            return Err(super::worker::changed());
        }
    }
    if let Some(lake) = &receipt.lake {
        let normalized = KeptUpload {
            upload_id: normalized_id(object.id, &receipt.sha256),
            uri: lake.uri.clone(),
            sha256: lake.sha256.clone(),
            size: lake.bytes,
            content_type: "application/vnd.apache.parquet".to_owned(),
            csv: false,
            ..kept.clone()
        };
        let existing =
            crate::sources::kept_upload(host, &normalized.upload_id).map_err(Refusal::host)?;
        if let Some(existing) = existing {
            if existing.sha256 != normalized.sha256
                || existing.uri != normalized.uri
                || existing.size != normalized.size
                || existing.columns != normalized.columns
            {
                return Err(super::worker::changed());
            }
        } else {
            record(host, &normalized, now_ms)?;
        }
    }
    if prior.is_none_or(|prior| prior.sha256 != kept.sha256) {
        record(host, &kept, now_ms)?;
    }
    Ok(receipt)
}

/// Read the digest-bound artifact of a completed upload, with its tenant
/// prefix checked again before an analytics host signs a URL for it.
pub fn normalized_upload<E: SqlEngine>(
    host: &DevHost<E>,
    id: &str,
    uri: &str,
    sha256: &str,
) -> Result<Option<KeptUpload>, Refusal> {
    use super::worker::{digest, invalid_receipt, lake_key, normalized_id};
    let Some(file) =
        crate::sources::kept_upload(host, &normalized_id(id, sha256)).map_err(Refusal::host)?
    else {
        return Ok(None);
    };
    let scope = host.scope().key();
    let bucket = uri
        .strip_prefix("s3://")
        .and_then(|uri| uri.split_once('/'))
        .map(|(bucket, _)| bucket);
    let key = lake_key(&scope, sha256, &file.sha256);
    if !digest(sha256)
        || !digest(&file.sha256)
        || file.store != Store::Uploads
        || bucket.is_none_or(|bucket| file.uri != format!("s3://{bucket}/{key}"))
    {
        return Err(invalid_receipt());
    }
    Ok(Some(file))
}

pub(crate) fn normalized_dataset<E: SqlEngine>(
    host: &DevHost<E>,
    id: &str,
    uri: &str,
    sha256: &str,
) -> Result<Option<(KeptUpload, u64)>, Refusal> {
    let Some(normalized) = normalized_upload(host, id, uri, sha256)? else {
        return Ok(None);
    };
    let source = crate::sources::kept_upload(host, id)
        .map_err(Refusal::host)?
        .filter(|kept| kept.sha256 == sha256 && kept.uri == uri)
        .ok_or_else(super::worker::changed)?;
    Ok(Some((normalized, source.size)))
}

/// Context for a bounded inline CSV define or load.
pub struct InlineLoad<'a> {
    pub uri: &'a str,
    pub sha256: &'a str,
    pub file_name: &'a str,
    pub actor: &'a str,
    pub started_ms: u64,
    pub now_ms: u64,
}

/// Define and optionally ingest a verified small local CSV through its
/// generated mapping.
///
/// # Errors
/// Invalid CSV or a refusal from the definitions or mapping pipeline.
pub fn load_inline<E: SqlEngine>(
    host: &DevHost<E>,
    load: &InlineLoad<'_>,
    request: &super::LoadRequest,
    bytes: &[u8],
    rows: bool,
) -> Result<serde_json::Value, Refusal> {
    use crate::sources::{UploadRun, report_upload};
    use serde_json::json;
    let refuse = |code: &str, message: &str| {
        Refusal::new(StatusCode::UNPROCESSABLE_ENTITY, code, message, message)
    };
    let table = std::str::from_utf8(bytes)
        .map_err(|e| e.to_string())
        .and_then(super::parse_csv)
        .map_err(|e| refuse("upload.not_csv", &e))?;
    let generated = super::generate(
        &table,
        request,
        load.uri,
        load.sha256,
        &rfc3339(load.now_ms),
    )
    .map_err(|e| refuse("upload.refused", &e))?;
    let version =
        super::install(host, &generated, load.now_ms).map_err(|e| refuse("upload.refused", &e))?;
    if !rows {
        return Ok(json!({
            "objectType": generated.object_type, "definitionsVersion": version,
            "sourceSchema": generated.source_schema, "mapping": generated.mapping,
        }));
    }
    let loaded = super::load_rows(host, &generated, &table, load.uri, load.sha256, load.now_ms)
        .map_err(|e| refuse("upload.refused", &e))?;
    let connection = format!("upload.{}", request.type_name.to_ascii_lowercase());
    report_upload(
        host,
        &UploadRun {
            id: &connection,
            label: load.file_name,
            uri: load.uri,
            sha256: load.sha256,
            mapping: &generated.mapping,
            actor: load.actor,
            started_ms: load.started_ms,
            ended_ms: load.now_ms,
            counts: (
                loaded.rows_read,
                loaded.rows_landed,
                loaded.rows_quarantined,
            ),
            reasons: loaded.quarantine_reasons.clone(),
        },
    );
    Ok(json!({
        "connectionId": connection, "objectType": generated.object_type, "definitionsVersion": version,
        "rowsRead": loaded.rows_read, "rowsLanded": loaded.rows_landed,
        "rowsQuarantined": loaded.rows_quarantined, "quarantineReasons": loaded.quarantine_reasons,
    }))
}

#[cfg(feature = "scenario-harness")]
impl S3Config {
    pub(crate) fn fixed(
        endpoint: &str,
        bucket: &str,
        region: &str,
        id: &str,
        secret: &str,
    ) -> Self {
        Self {
            endpoint: endpoint.to_owned(),
            bucket: bucket.to_owned(),
            region: region.to_owned(),
            access_key_id: id.to_owned(),
            secret_access_key: secret.to_owned(),
        }
    }
}
