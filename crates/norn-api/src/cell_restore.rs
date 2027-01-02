use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
pub use norn_cell::CompanionKey;
use norn_cell::export::EXPORT_FORMAT;
use norn_cell::restore::HistoryDiagnosis;
use norn_cell::transparency::{Checkpoint, ConsistencyProof, InclusionProof};
use norn_cell::{
    AddedField, CellError, CommitDecides, DroppedMarking, HostStore, ListedRecords, PrefixBackup,
    RestoreError, RestoreReport, RestoreSights, RestoreTrial, SavedRecordsUnderLaws, SightGap,
    StoreDiagnosis, StoreOptions, WithoutSights,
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

fn added_fields_json(fields: &[AddedField]) -> Value {
    fields
        .iter()
        .map(|added| {
            json!({
                "objectType": added.object_type,
                "field": added.field,
                "commit": added.commit,
                "reason": added.reason.text(),
            })
        })
        .collect()
}

fn restored_json(report: &RestoreReport) -> Value {
    json!({
        "commits": report.ledger_head.commits,
        "commitsLeftOut": report.left_out,
        "ledgerSeq": report.ledger_head.seq,
        "ledgerHash": report.ledger_head.hash,
        "exportHead": report.manifest.head_hash,
        "fencedCommands": report.fenced_commands,
        "versionRecordsMissing": missing_json(&report.sight_gaps),
        "addedFieldsNotCompared": added_fields_json(&report.not_compared),
        "keysSharedByRecords": report.shared_keys,
    })
}

fn told_trial(tried: &Result<RestoreTrial, RestoreError>) -> (Value, bool) {
    let told = match tried {
        Ok(trial) => json!({
            "works": trial.works(),
            "headCommit": trial.head_commit,
            "provenInFull": trial.proven_in_full,
            "through": trial.through,
            "restorableThrough": trial.restorable_through,
            "addedFieldsRefused": added_fields_json(&trial.added_fields.refused),
            "addedFieldsNotCompared": added_fields_json(&trial.added_fields.not_compared),
            "stopped": trial.stopped.as_ref().map(|stop| json!({
                "commit": stop.commit,
                "reason": stop.reason,
            })),
        }),
        Err(error) => json!({"unreadable": error.without_record_details()}),
    };
    (told, tried.as_ref().is_ok_and(RestoreTrial::works))
}

pub fn diagnose_and_try(
    source: &Path,
    scratch: &Path,
    without_version_records: bool,
) -> Result<(Value, bool), String> {
    let (found, tried) = HostStore::diagnose_and_try_sync(
        source,
        crate::http_server::wall_clock_ms(),
        scratch,
        without_version_records.then(without_sights),
    )
    .map_err(|error| error.to_string())?;
    let (told, works) = told_trial(&tried);
    Ok((store_json(&found, &told), works))
}

fn listed(records: &ListedRecords) -> Value {
    json!({"count": records.count, "recordIds": records.ids})
}

fn unreadable(error: &CellError) -> Value {
    if let CellError::DefinitionMigrationRefused(reason) = error {
        json!({"unreadable": reason})
    } else {
        json!({"unreadable": error.to_string()})
    }
}

fn laws_json(found: &SavedRecordsUnderLaws) -> Value {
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
                "readsComputedField": records.reads_computed,
                "breaking": listed(&records.breaking),
                "undecided": listed(&records.undecided),
            })
        })
        .collect()
}

fn links_json(types: &BTreeMap<String, u64>) -> Value {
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
}

fn markings_json(found: &BTreeSet<DroppedMarking>) -> Value {
    found
        .iter()
        .map(|lost| {
            json!({
                "objectType": lost.object_type,
                "property": lost.property,
                "marking": lost.marking,
            })
        })
        .collect()
}

pub fn diagnose_cell(source: &Path) -> Result<Value, String> {
    HostStore::diagnose_store(source, crate::http_server::wall_clock_ms())
        .map(|found| store_json(&found, &Value::Null))
        .map_err(|error| error.to_string())
}

fn store_json(found: &StoreDiagnosis, tried: &Value) -> Value {
    let missing = found
        .sight_gaps
        .as_ref()
        .map_or_else(unreadable, |gaps| missing_json(gaps));
    let links = found.marked_links.as_ref().map_or_else(
        || json!({"unreadable": "only a part of the cell's history can be proven, so no links are counted"}),
        |links| links.as_ref().map_or_else(unreadable, links_json),
    );
    let markings = found.markings_to_state_again.as_ref().map_or_else(
        || json!({"unreadable": "only a part of the cell's history can be proven, so no earlier markings are compared"}),
        |markings| markings.as_ref().map_or_else(unreadable, markings_json),
    );
    let laws = found.laws.as_ref().map_or_else(
        || {
            json!({"unreadable": if found.history.is_proven() {
                "the current date isn't known"
            } else {
                "only a part of the cell's history can be proven, so no records are checked"
            }})
        },
        |laws| laws.as_ref().map_or_else(unreadable, laws_json),
    );
    json!({
        "format": "norn.cell.diagnosis/1",
        "savedRecordsUnderLaws": laws,
        "newlyMarkedWithLinks": links,
        "markingsToStateAgain": markings,
        "cellExportFormat": EXPORT_FORMAT,
        "diagnosis": diagnosis_json(&found.history),
        "versionRecordsMissing": missing,
        "restoreTried": tried,
    })
}

pub fn backup_cell(
    source: &Path,
    out_dir: &Path,
    companion: Option<(&Path, &CompanionKey)>,
    scratch: Option<&Path>,
) -> Result<(Value, bool), String> {
    let PrefixBackup {
        diagnosis,
        manifest,
        trial,
    } = HostStore::backup_proven_prefix_sync(
        source,
        out_dir,
        companion,
        crate::actions::v2::entropy,
        scratch,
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
    let (tried, accepted) = trial.as_ref().map_or((Value::Null, true), told_trial);
    let report = json!({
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
        "restoreTried": tried,
    });
    Ok((report, accepted))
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

pub fn convert_cell(file: &Path) -> Result<Value, String> {
    let done = norn_cell::convert_store(file).map_err(|error| error.to_string())?;
    Ok(json!({
        "format": "norn.cell.convert/1",
        "versions": done.versions,
        "backup": done.backup,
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
    through: Option<u64>,
    sights: ExportSights<'_>,
) -> Result<Value, String> {
    let sights = match sights {
        ExportSights::Unstated => None,
        ExportSights::Companion { file, key } => Some(RestoreSights::Companion { file, key }),
        ExportSights::Without => Some(RestoreSights::Without(without_sights())),
    };
    let report =
        HostStore::restore_export_sync(source, target, through, StoreOptions::default(), sights)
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
