use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
pub use norn_cell::CompanionKey;
use norn_cell::export::EXPORT_FORMAT;
use norn_cell::restore::HistoryDiagnosis;
use norn_cell::transparency::{Checkpoint, ConsistencyProof, InclusionProof};
use norn_cell::{
    CellError, CommitDecides, HostStore, ListedRecords, RestoreReport, RestoreSights, SightGap,
    StoreOptions, WithoutSights,
};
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

fn missing_json(gaps: &[SightGap]) -> Value {
    gaps.iter()
        .map(|gap| {
            json!({
                "fromCommit": gap.from_commit,
                "throughCommit": gap.through_commit,
                "exportHead": gap.head_hash,
                "restoredAtMs": gap.restored_at,
            })
        })
        .collect()
}

fn restored_json(report: &RestoreReport) -> Value {
    json!({
        "commits": report.ledger_head.commits,
        "ledgerSeq": report.ledger_head.seq,
        "ledgerHash": report.ledger_head.hash,
        "exportHead": report.manifest.head_hash,
        "fencedCommands": report.fenced_commands,
        "versionRecordsMissing": missing_json(&report.sight_gaps),
    })
}

fn listed(records: &ListedRecords) -> Value {
    json!({"count": records.count, "recordIds": records.ids})
}

fn laws_json(source: &Path) -> Value {
    let Some(now) = crate::http_server::wall_clock_ms() else {
        return json!({"unreadable": "the current date isn't known"});
    };
    HostStore::saved_records_under_laws(source, now).map_or_else(
        |error| {
            if let CellError::DefinitionMigrationRefused(reason) = &error {
                json!({"unreadable": reason})
            } else {
                json!({"unreadable": error.to_string()})
            }
        },
        |found| {
            found
                .iter()
                .map(|((object_type, law), records)| {
                    json!({
                        "objectType": object_type,
                        "law": law,
                        "interface": records.interface,
                        "commitDecides": match records.commit {
                            CommitDecides::AtEverySave => "atEverySave",
                            CommitDecides::WhenItsFieldsChange => "whenItsFieldsChange",
                            CommitDecides::Never => "never",
                        },
                        "atEveryAction": records.at_every_action,
                        "breaking": listed(&records.breaking),
                        "undecided": listed(&records.undecided),
                    })
                })
                .collect()
        },
    )
}

pub fn diagnose_cell(source: &Path) -> Result<Value, String> {
    let found = HostStore::diagnose_history(source).map_err(|error| error.to_string())?;
    let missing = HostStore::recorded_sight_gaps(source).map_or_else(
        |error| json!({"unreadable": error.to_string()}),
        |gaps| missing_json(&gaps),
    );
    let proven = found.first_unproven.is_none() && found.proven_through >= found.head_commit;
    let linked = if proven {
        HostStore::links_marked_by_this_release(source).map_or_else(
            |error| json!({"unreadable": error.to_string()}),
            |types| {
                types
                    .iter()
                    .map(|(object_type, links)| {
                        json!({
                            "objectType": object_type,
                            "links": links,
                            "atLeast": *links >= norn_cell::MOST_LINKS_COUNTED,
                        })
                    })
                    .collect()
            },
        )
    } else {
        json!({"unreadable": "only a part of the cell's history can be proven, so no links are counted"})
    };
    let laws = if proven {
        laws_json(source)
    } else {
        json!({"unreadable": "only a part of the cell's history can be proven, so no records are checked"})
    };
    Ok(json!({
        "format": "norn.cell.diagnosis/1",
        "savedRecordsUnderLaws": laws,
        "newlyMarkedWithLinks": linked,
        "cellExportFormat": EXPORT_FORMAT,
        "diagnosis": diagnosis_json(&found),
        "versionRecordsMissing": missing,
    }))
}

pub fn backup_cell(
    source: &Path,
    out_dir: &Path,
    companion: Option<(&Path, &CompanionKey)>,
) -> Result<Value, String> {
    let (diagnosis, manifest) = HostStore::backup_proven_prefix_sync(
        source,
        out_dir,
        companion,
        crate::actions::v2::entropy,
    )
    .map_err(|error| error.to_string())?;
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
        "versionRecordsIncluded": companion.is_some(),
    }))
}

fn without_sights() -> WithoutSights {
    WithoutSights {
        restored_at: crate::http_server::wall_clock_ms(),
    }
}

pub fn restore_cell(
    source: &Path,
    target: &Path,
    staging: &Path,
    through: Option<u64>,
    without_version_records: bool,
) -> Result<Value, String> {
    let restored = HostStore::restore_proven_prefix_sync(
        source,
        target,
        staging,
        through,
        StoreOptions::default(),
        without_version_records.then(without_sights),
    )
    .map_err(|error| error.to_string())?;
    Ok(json!({
        "format": "norn.cell.restore/1",
        "cellExportFormat": EXPORT_FORMAT,
        "diagnosis": diagnosis_json(&restored.diagnosis),
        "restored": restored_json(&restored.report),
    }))
}

#[derive(Debug, Clone, Copy)]
pub enum ExportSights<'a> {
    Unstated,
    Companion {
        file: &'a [u8],
        key: &'a CompanionKey,
    },
    Without,
}

pub fn restore_export(
    source: &Path,
    target: &Path,
    sights: ExportSights<'_>,
) -> Result<Value, String> {
    let sights = match sights {
        ExportSights::Unstated => None,
        ExportSights::Companion { file, key } => Some(RestoreSights::Companion { file, key }),
        ExportSights::Without => Some(RestoreSights::Without(without_sights())),
    };
    let report = HostStore::restore_export_sync(source, target, StoreOptions::default(), sights)
        .map_err(|error| error.to_string())?;
    Ok(json!({
        "format": "norn.cell.restore/1",
        "cellExportFormat": EXPORT_FORMAT,
        "restored": restored_json(&report),
    }))
}

fn decode_root_hash(encoded: &str) -> Result<[u8; 32], String> {
    let bytes = STANDARD
        .decode(encoded.trim())
        .map_err(|error| format!("invalid base64 root hash: {error}"))?;
    <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|_len| format!("root hash must be 32 bytes, found {}", bytes.len()))
}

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
