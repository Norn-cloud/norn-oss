//! Shared upload identity and completion for hosted and scenario storage.

use http::StatusCode;
use norn_cell::engine::SqlEngine;

use super::{Column, MAX_OBJECT_BYTES, S3Config, Store, Table, hex, parse_csv, sha256_hex};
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

/// Verify the read-back bytes, profile them as CSV when possible, and keep the
/// completion in the cell before returning its receipt (UPLOAD-RECORD-1).
pub fn complete_upload<E: SqlEngine>(
    host: &DevHost<E>,
    object: UploadObject<'_>,
    bytes: &[u8],
    expected_sha256: Option<&str>,
    now_ms: u64,
) -> Result<(KeptUpload, Result<Table, String>), Refusal> {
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
        Ok(text) => parse_csv(text),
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
    keep_upload(host, &kept, now_ms).map_err(|reason| {
        let message = format!("the upload was read but its record was not kept: {reason}");
        Refusal::new(
            StatusCode::CONFLICT,
            "upload.not_recorded",
            &message,
            &message,
        )
    })?;
    Ok((kept, profile))
}

#[cfg(any(test, feature = "scenario-harness"))]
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
