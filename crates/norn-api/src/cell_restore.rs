#![doc = " Native operator backup, restore, diagnosis, and RFC 6962 transparency proof"]
#![doc = " verification over [`norn_cell::export`], [`norn_cell::restore`], and"]
#![doc = " [`norn_cell::transparency`]."]

use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use norn_cell::export::EXPORT_FORMAT;
use norn_cell::restore::HistoryDiagnosis;
use norn_cell::transparency::{Checkpoint, ConsistencyProof, InclusionProof};
use norn_cell::{HostStore, StoreOptions};
use serde_json::{Value, json};

fn diagnosis_json(found: &HistoryDiagnosis) -> Value {
    json!({
        "headCommit": found.head_commit,
        "journalCommits": found.journal_commits,
        "provenThrough": found.proven_through,
        "firstUnproven": found.first_unproven.as_ref().map(|entry| json!({
            "seq": entry.seq,
            "commitSeq": entry.commit_seq,
            "op": entry.op,
            "reason": entry.reason,
        })),
    })
}

#[doc = " Diagnose how far a SQLite cell's history is proven without modifying it."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns an error string if the cell file cannot be read or fails admission."]
pub fn diagnose_cell(source: &Path) -> Result<Value, String> {
    HostStore::diagnose_history(source)
        .map(|found| {
            json!({
                "format": "norn.cell.diagnosis/1",
                "cellExportFormat": EXPORT_FORMAT,
                "diagnosis": diagnosis_json(&found),
            })
        })
        .map_err(|error| error.to_string())
}

#[doc = " Export a cell's proven commit journal into a content-addressed, fsynced"]
#[doc = " backup directory (`manifest.json` + `commits/<hash>.json`)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns an error string if the source cell has no proven commits or export"]
#[doc = " verification fails."]
pub fn backup_cell(source: &Path, out_dir: &Path) -> Result<Value, String> {
    let (diagnosis, manifest) =
        HostStore::backup_proven_prefix_sync(source, out_dir).map_err(|error| error.to_string())?;
    let cell_id = match (
        manifest
            .bindings
            .get("cell_identity_format")
            .map(String::as_str),
        manifest.bindings.get("cell_id"),
    ) {
        (Some(format), Some(value)) => {
            if format != norn_cell::cell_identity::FORMAT {
                return Err(format!(
                    "unexpected cell identity format `{format}`, expected `{}`",
                    norn_cell::cell_identity::FORMAT
                ));
            }
            let parsed = norn_cell::cell_identity::CellId::try_from(value.clone())
                .map_err(std::borrow::ToOwned::to_owned)?;
            Some(parsed.as_str().to_owned())
        }
        (Some(_), None) => {
            return Err("versioned cell binding has no cell_id".to_owned());
        }
        (None, _) => None,
    };
    Ok(json!({
        "format": "norn.cell.backup/1",
        "cellExportFormat": EXPORT_FORMAT,
        "cellId": cell_id,
        "outDir": out_dir.display().to_string(),
        "diagnosis": diagnosis_json(&diagnosis),
        "manifest": {
            "scope": manifest.scope,
            "headCommitSeq": manifest.head_commit_seq,
            "headHash": manifest.head_hash,
            "ddlHash": manifest.ddl_hash,
            "modelHash": manifest.model_hash,
        },
    }))
}

#[doc = " Rebuild the proven prefix of a cell's export journal into an absent target"]
#[doc = " SQLite file via typed replay."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns an error string if the target exists, the cut is unacknowledged, or"]
#[doc = " replay verification fails."]
pub fn restore_cell(
    source: &Path,
    target: &Path,
    staging: &Path,
    through: Option<u64>,
) -> Result<Value, String> {
    let restored = HostStore::restore_proven_prefix_sync(
        source,
        target,
        staging,
        through,
        StoreOptions::default(),
    )
    .map_err(|error| error.to_string())?;
    Ok(json!({
        "format": "norn.cell.restore/1",
        "cellExportFormat": EXPORT_FORMAT,
        "diagnosis": diagnosis_json(&restored.diagnosis),
        "restored": {
            "commits": restored.report.ledger_head.commits,
            "ledgerSeq": restored.report.ledger_head.seq,
            "ledgerHash": restored.report.ledger_head.hash,
            "exportHead": restored.report.manifest.head_hash,
            "fencedCommands": restored.report.fenced_commands,
        },
    }))
}

fn decode_root_hash(encoded: &str) -> Result<[u8; 32], String> {
    let bytes = STANDARD
        .decode(encoded.trim())
        .map_err(|error| format!("invalid base64 root hash: {error}"))?;
    <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|_len| format!("root hash must be 32 bytes, found {}", bytes.len()))
}

#[doc = " Verify an RFC 6962 receipt inclusion proof against a retained checkpoint."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns an error string on malformed base64/bytes or cryptographic mismatch."]
pub fn verify_inclusion_proof(
    root_hash_b64: &str,
    tree_size: u64,
    receipt_hash: &str,
    index: u64,
    proof_b64: &str,
) -> Result<Value, String> {
    let root = decode_root_hash(root_hash_b64)?;
    let checkpoint = Checkpoint::new(root, tree_size);
    let proof_bytes = STANDARD
        .decode(proof_b64.trim())
        .map_err(|error| format!("invalid base64 inclusion proof: {error}"))?;
    let proof = InclusionProof::try_from_bytes(proof_bytes)
        .map_err(|error| format!("malformed inclusion proof: {error}"))?;
    checkpoint
        .verify_inclusion(&receipt_hash, index, &proof)
        .map_err(|error| format!("inclusion proof verification failed: {error}"))?;
    Ok(json!({
        "format": "norn.transparency.verify/1",
        "kind": "inclusion",
        "verified": true,
        "index": index,
        "treeSize": tree_size,
        "sha256RootHash": root_hash_b64.trim(),
    }))
}

#[doc = " Verify an RFC 6962 append-only consistency proof between two checkpoints."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns an error string on malformed base64/bytes or fork/truncation mismatch."]
pub fn verify_consistency_proof(
    old_root_b64: &str,
    old_size: u64,
    new_root_b64: &str,
    new_size: u64,
    proof_b64: &str,
) -> Result<Value, String> {
    let old_checkpoint = Checkpoint::new(decode_root_hash(old_root_b64)?, old_size);
    let new_checkpoint = Checkpoint::new(decode_root_hash(new_root_b64)?, new_size);
    let proof_bytes = STANDARD
        .decode(proof_b64.trim())
        .map_err(|error| format!("invalid base64 consistency proof: {error}"))?;
    let proof = ConsistencyProof::try_from_bytes(proof_bytes)
        .map_err(|error| format!("malformed consistency proof: {error}"))?;
    new_checkpoint
        .verify_consistency(&old_checkpoint, &proof)
        .map_err(|error| format!("consistency proof verification failed: {error}"))?;
    Ok(json!({
        "format": "norn.transparency.verify/1",
        "kind": "consistency",
        "verified": true,
        "oldSize": old_size,
        "newSize": new_size,
        "oldRootHash": old_root_b64.trim(),
        "newRootHash": new_root_b64.trim(),
    }))
}
