//! RFC 6962 receipt-stream transparency proof routes:
//! - `GET /v1/transparency/checkpoint`
//! - `GET /v1/transparency/inclusion`
//! - `GET /v1/transparency/consistency`

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::StatusCode;
use norn_cell::CellError;
use norn_cell::engine::SqlEngine;
use norn_cell::export::EXPORT_FORMAT;
use norn_cell::transparency::checkpoint_json;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::host::DevHost;
use crate::refusal::{Refusal, RefusalCategory};
use crate::routes::admit_definition_read;
use crate::scope::ScopeQuery;

/// Query parameters for `GET /v1/transparency/inclusion`.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct TransparencyInclusionQuery {
    /// Organization scope.
    pub org_id: Option<String>,
    /// Environment scope.
    pub environment_id: Option<String>,
    /// Zero-based receipt index in the cell's Merkle transparency tree.
    pub index: u64,
}

/// Query parameters for `GET /v1/transparency/consistency`.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct TransparencyConsistencyQuery {
    /// Organization scope.
    pub org_id: Option<String>,
    /// Environment scope.
    pub environment_id: Option<String>,
    /// Previously retained nonempty tree size (`0 < oldSize <= treeSize`).
    pub old_size: u64,
}

/// Wire response for `GET /v1/transparency/checkpoint`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornTransparencyCheckpoint {
    /// Stable response contract format tag.
    pub format: String,
    /// Number of committed receipt leaves in the tree.
    pub tree_size: u64,
    /// Base64-encoded SHA-256 RFC 6962 Merkle root digest.
    pub sha256_root_hash: String,
    /// Deterministic RFC 6962 `get-sth` JSON string.
    pub sth_json: String,
    /// Cell commit-export contract version.
    pub cell_export_format: String,
}

/// Wire response for `GET /v1/transparency/inclusion`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornTransparencyInclusion {
    /// Stable response contract format tag.
    pub format: String,
    /// Zero-based receipt index proved by this audit path.
    pub index: u64,
    /// Tree size of the checkpoint this inclusion proof targets.
    pub tree_size: u64,
    /// Base64-encoded SHA-256 Merkle root digest of the checkpoint.
    pub sha256_root_hash: String,
    /// Base64-encoded concatenated 32-byte RFC 6962 audit-path hashes.
    pub proof_base64: String,
    /// Number of 32-byte sibling hashes in the audit path.
    pub hashes_count: usize,
}

/// Wire response for `GET /v1/transparency/consistency`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornTransparencyConsistency {
    /// Stable response contract format tag.
    pub format: String,
    /// Previously retained nonempty tree size.
    pub old_size: u64,
    /// Current tree size extending `oldSize`.
    pub new_size: u64,
    /// Base64-encoded SHA-256 Merkle root digest of the current checkpoint.
    pub sha256_root_hash: String,
    /// Base64-encoded concatenated 32-byte RFC 6962 consistency hashes.
    pub proof_base64: String,
    /// Number of 32-byte hashes in the consistency proof.
    pub hashes_count: usize,
}

fn map_transparency_error(error: CellError) -> Refusal {
    if matches!(error, CellError::ForkEvidenceForbidden) {
        return Refusal::new(
            StatusCode::CONFLICT,
            "core.world.fork_evidence_forbidden",
            "transparency proofs are unavailable in a scenario fork",
            "query transparency proofs against the live cell, not a forked scenario",
        )
        .with_category(RefusalCategory::Conflict);
    }
    Refusal::host(error)
}

/// Read the cell's current unsigned RFC 6962 transparency tree checkpoint.
///
/// # Errors
/// Refuses unauthorized callers (403), scenario forks (409), or host failures.
#[utoipa::path(
    get,
    path = "/v1/transparency/checkpoint",
    params(ScopeQuery),
    responses(
        (status = 200, description = "Current RFC 6962 receipt-stream checkpoint.", body = NornTransparencyCheckpoint),
        (status = 403, description = "Scope or authority denied.", body = Refusal),
        (status = 409, description = "Unavailable in a scenario fork.", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal)
    )
)]
pub fn get_checkpoint<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
) -> Result<NornTransparencyCheckpoint, Refusal> {
    let _epoch = admit_definition_read(
        host,
        scope.org_id.as_deref(),
        scope.environment_id.as_deref(),
        actor,
    )?;
    let guard = host.cell()?;
    let checkpoint = guard
        .owner()
        .transparency_checkpoint()
        .map_err(map_transparency_error)?;
    let sth_json = checkpoint_json(&checkpoint).map_err(Refusal::host)?;
    Ok(NornTransparencyCheckpoint {
        format: "norn.transparency.checkpoint/1".to_owned(),
        tree_size: checkpoint.num_leaves(),
        sha256_root_hash: STANDARD.encode(checkpoint.as_bytes()),
        sth_json,
        cell_export_format: EXPORT_FORMAT.to_owned(),
    })
}

/// Read an RFC 6962 Merkle inclusion proof for the committed receipt at
/// `query.index`.
///
/// # Errors
/// Refuses unauthorized callers (403), out-of-range indices (404), scenario
/// forks (409), or host failures.
#[utoipa::path(
    get,
    path = "/v1/transparency/inclusion",
    params(TransparencyInclusionQuery),
    responses(
        (status = 200, description = "RFC 6962 inclusion proof for the requested receipt index.", body = NornTransparencyInclusion),
        (status = 400, description = "Invalid index parameter.", body = Refusal),
        (status = 403, description = "Scope or authority denied.", body = Refusal),
        (status = 404, description = "No receipt exists at the requested index.", body = Refusal),
        (status = 409, description = "Unavailable in a scenario fork.", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal)
    )
)]
pub fn get_inclusion<E: SqlEngine>(
    host: &DevHost<E>,
    query: &TransparencyInclusionQuery,
    actor: Option<&str>,
) -> Result<NornTransparencyInclusion, Refusal> {
    let _epoch = admit_definition_read(
        host,
        query.org_id.as_deref(),
        query.environment_id.as_deref(),
        actor,
    )?;
    let index = usize::try_from(query.index)
        .map_err(|_overflow| Refusal::invalid("index is out of platform range"))?;
    let guard = host.cell()?;
    let store = guard.owner();
    let checkpoint = store
        .transparency_checkpoint()
        .map_err(map_transparency_error)?;
    let proof = store
        .transparency_inclusion(index)
        .map_err(map_transparency_error)?
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::NOT_FOUND,
                "transparency.index_not_found",
                "no committed receipt at this index",
                format!(
                    "index {} is outside the current tree size {}",
                    query.index,
                    checkpoint.num_leaves()
                ),
            )
            .with_category(RefusalCategory::Visibility)
        })?;
    let bytes = proof.as_bytes();
    Ok(NornTransparencyInclusion {
        format: "norn.transparency.inclusion/1".to_owned(),
        index: query.index,
        tree_size: checkpoint.num_leaves(),
        sha256_root_hash: STANDARD.encode(checkpoint.as_bytes()),
        proof_base64: STANDARD.encode(bytes),
        hashes_count: bytes.len().saturating_div(32),
    })
}

/// Read an RFC 6962 Merkle consistency proof from `query.old_size` to the
/// cell's current transparency checkpoint.
///
/// # Errors
/// Refuses unauthorized callers (403), invalid `oldSize` (`0` or greater than
/// current tree size, 400), scenario forks (409), or host failures.
#[utoipa::path(
    get,
    path = "/v1/transparency/consistency",
    params(TransparencyConsistencyQuery),
    responses(
        (status = 200, description = "RFC 6962 consistency proof extending oldSize to the current checkpoint.", body = NornTransparencyConsistency),
        (status = 400, description = "Invalid oldSize parameter (must satisfy 0 < oldSize <= treeSize).", body = Refusal),
        (status = 403, description = "Scope or authority denied.", body = Refusal),
        (status = 409, description = "Unavailable in a scenario fork.", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal)
    )
)]
pub fn get_consistency<E: SqlEngine>(
    host: &DevHost<E>,
    query: &TransparencyConsistencyQuery,
    actor: Option<&str>,
) -> Result<NornTransparencyConsistency, Refusal> {
    let _epoch = admit_definition_read(
        host,
        query.org_id.as_deref(),
        query.environment_id.as_deref(),
        actor,
    )?;
    let guard = host.cell()?;
    let store = guard.owner();
    let checkpoint = store
        .transparency_checkpoint()
        .map_err(map_transparency_error)?;
    let tree_size = checkpoint.num_leaves();
    if query.old_size == 0 || query.old_size > tree_size {
        return Err(Refusal::invalid(format!(
            "oldSize must satisfy 0 < oldSize <= {tree_size}"
        )));
    }
    let proof = store
        .transparency_consistency(query.old_size)
        .map_err(map_transparency_error)?
        .ok_or_else(|| {
            Refusal::invalid(format!(
                "consistency proof unavailable for oldSize {}",
                query.old_size
            ))
        })?;
    let bytes = proof.as_bytes();
    Ok(NornTransparencyConsistency {
        format: "norn.transparency.consistency/1".to_owned(),
        old_size: query.old_size,
        new_size: tree_size,
        sha256_root_hash: STANDARD.encode(checkpoint.as_bytes()),
        proof_base64: STANDARD.encode(bytes),
        hashes_count: bytes.len().saturating_div(32),
    })
}
