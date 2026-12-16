#![doc = " Local operator cell operations folded into `norn cell`:"]
#![doc = " - `norn cell backup` (`norn-cell::export` + `norn-cell::restore`)"]
#![doc = " - `norn cell restore` (`norn-cell::restore`, replacing standalone `norn-cell-restore`)"]
#![doc = " - `norn cell verify-proof` (`norn-cell::transparency` RFC 6962 proofs)"]

use std::path::PathBuf;

use clap::{Args, Subcommand};

#[doc = " Export a cell's proven commit journal to a content-addressed backup directory."]
#[derive(Debug, Args)]
pub(super) struct BackupArgs {
    #[doc = " Path to the source SQLite cell file (opened read-only)."]
    pub(super) source: PathBuf,
    #[doc = " Output directory for `manifest.json` and `commits/<hash>.json`."]
    pub(super) out_dir: PathBuf,
    #[doc = " Print the machine-readable JSON backup report."]
    #[arg(long)]
    pub(super) json: bool,
}

#[doc = " Mode for `norn cell restore`."]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum RestoreMode {
    #[doc = " Rebuild the proven commit prefix into an absent target SQLite file."]
    #[default]
    Restore,
    #[doc = " Diagnose history proof boundaries without writing a target file."]
    Diagnose,
}

#[doc = " Diagnose or rebuild the proven prefix of a SQLite cell into an absent target file."]
#[derive(Debug, Args)]
pub(super) struct RestoreArgs {
    #[doc = " Path to the source SQLite cell file (opened read-only)."]
    pub(super) source: PathBuf,
    #[doc = " Absent target SQLite path to rebuild into (required when `--mode restore`)."]
    #[arg(long)]
    pub(super) target: Option<PathBuf>,
    #[doc = " Staging directory for the verified export journal (required when `--mode restore`)."]
    #[arg(long)]
    pub(super) staging: Option<PathBuf>,
    #[doc = " Acknowledge restoring through exactly this diagnosed commit sequence."]
    #[arg(long)]
    pub(super) through: Option<u64>,
    #[doc = " Operation mode: `restore` (default) or `diagnose`."]
    #[arg(long, value_enum, default_value_t = RestoreMode::Restore)]
    pub(super) mode: RestoreMode,
    #[doc = " Print the machine-readable JSON restore/diagnosis report."]
    #[arg(long)]
    pub(super) json: bool,
}

#[doc = " Verify an RFC 6962 receipt inclusion or append-only consistency proof."]
#[derive(Debug, Args)]
pub(super) struct VerifyProofArgs {
    #[doc = " Print the machine-readable JSON verification report."]
    #[arg(long)]
    pub(super) json: bool,
    #[command(subcommand)]
    pub(super) kind: ProofKind,
}

#[derive(Debug, Subcommand)]
pub(super) enum ProofKind {
    #[doc = " Verify a receipt's inclusion in a retained RFC 6962 checkpoint."]
    Inclusion {
        #[doc = " Base64-encoded 32-byte SHA-256 Merkle root hash of the checkpoint."]
        #[arg(long)]
        root: String,
        #[doc = " Number of committed receipt leaves in the checkpoint."]
        #[arg(long)]
        tree_size: u64,
        #[doc = " Canonical committed receipt hash (leaf value)."]
        #[arg(long)]
        receipt_hash: String,
        #[doc = " Zero-based receipt index."]
        #[arg(long)]
        index: u64,
        #[doc = " Base64-encoded concatenated 32-byte audit-path hashes."]
        #[arg(long)]
        proof: String,
    },
    #[doc = " Verify append-only consistency between two retained RFC 6962 checkpoints."]
    Consistency {
        #[doc = " Base64-encoded 32-byte SHA-256 root hash of the earlier checkpoint."]
        #[arg(long)]
        old_root: String,
        #[doc = " Tree size of the earlier nonempty checkpoint."]
        #[arg(long)]
        old_size: u64,
        #[doc = " Base64-encoded 32-byte SHA-256 root hash of the newer checkpoint."]
        #[arg(long)]
        new_root: String,
        #[doc = " Tree size of the newer checkpoint."]
        #[arg(long)]
        new_size: u64,
        #[doc = " Base64-encoded concatenated 32-byte consistency-path hashes."]
        #[arg(long)]
        proof: String,
    },
}

pub(super) fn execute_backup(args: &BackupArgs) -> Result<(String, bool), String> {
    let report = norn_api::cell_restore::backup_cell(&args.source, &args.out_dir)?;
    if args.json {
        return Ok((report.to_string(), true));
    }
    let commits = report
        .pointer("/manifest/headCommitSeq")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let head = report
        .pointer("/manifest/headHash")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    Ok((
        format!(
            "backed up {commits} commits to {} (head {head})",
            args.out_dir.display()
        ),
        true,
    ))
}

pub(super) fn execute_restore(args: &RestoreArgs) -> Result<(String, bool), String> {
    if args.mode == RestoreMode::Diagnose {
        let report = norn_api::cell_restore::diagnose_cell(&args.source)?;
        if args.json {
            return Ok((report.to_string(), true));
        }
        let proven = report
            .pointer("/diagnosis/provenThrough")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let head = report
            .pointer("/diagnosis/headCommit")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        return Ok((
            format!("cell history proven through commit {proven} of {head}"),
            true,
        ));
    }
    let target = args
        .target
        .as_deref()
        .ok_or_else(|| "--target is required when --mode restore is selected".to_owned())?;
    let staging = args
        .staging
        .as_deref()
        .ok_or_else(|| "--staging is required when --mode restore is selected".to_owned())?;
    let report = norn_api::cell_restore::restore_cell(&args.source, target, staging, args.through)?;
    if args.json {
        return Ok((report.to_string(), true));
    }
    let commits = report
        .pointer("/restored/commits")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let fenced = report
        .pointer("/restored/fencedCommands")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    Ok((
        format!(
            "restored {commits} commits into {} ({fenced} commands fenced)",
            target.display()
        ),
        true,
    ))
}

pub(super) fn execute_verify_proof(args: &VerifyProofArgs) -> Result<(String, bool), String> {
    let report = match &args.kind {
        ProofKind::Inclusion {
            root,
            tree_size,
            receipt_hash,
            index,
            proof,
        } => norn_api::cell_restore::verify_inclusion_proof(
            root,
            *tree_size,
            receipt_hash,
            *index,
            proof,
        )?,
        ProofKind::Consistency {
            old_root,
            old_size,
            new_root,
            new_size,
            proof,
        } => norn_api::cell_restore::verify_consistency_proof(
            old_root, *old_size, new_root, *new_size, proof,
        )?,
    };
    if args.json {
        return Ok((report.to_string(), true));
    }
    let kind = report
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("proof");
    Ok((format!("verified RFC 6962 {kind} proof"), true))
}
