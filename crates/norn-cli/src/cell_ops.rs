//! Local operator cell operations folded into `norn cell`:
//! - `norn cell backup` (`norn-cell::export` + `norn-cell::restore`)
//! - `norn cell restore` (`norn-cell::restore`, replacing standalone `norn-cell-restore`)
//! - `norn cell verify-proof` (`norn-cell::transparency` RFC 6962 proofs)

use std::path::PathBuf;

use clap::{Args, Subcommand};

/// Export a cell's proven commit journal to a content-addressed backup directory.
#[derive(Debug, Args)]
pub(super) struct BackupArgs {
    /// Path to the source SQLite cell file (opened read-only).
    pub(super) source: PathBuf,
    /// Output directory for `manifest.json` and `commits/<hash>.json`.
    pub(super) out_dir: PathBuf,
    /// Print the machine-readable JSON backup report.
    #[arg(long)]
    pub(super) json: bool,
}

/// Mode for `norn cell restore`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum RestoreMode {
    /// Rebuild the proven commit prefix into an absent target SQLite file.
    #[default]
    Restore,
    /// Diagnose history proof boundaries without writing a target file.
    Diagnose,
}

/// Diagnose or rebuild the proven prefix of a SQLite cell into an absent target file.
#[derive(Debug, Args)]
pub(super) struct RestoreArgs {
    /// Path to the source SQLite cell file (opened read-only).
    pub(super) source: PathBuf,
    /// Absent target SQLite path to rebuild into (required when `--mode restore`).
    #[arg(long)]
    pub(super) target: Option<PathBuf>,
    /// Staging directory for the verified export journal (required when `--mode restore`).
    #[arg(long)]
    pub(super) staging: Option<PathBuf>,
    /// Acknowledge restoring through exactly this diagnosed commit sequence.
    #[arg(long)]
    pub(super) through: Option<u64>,
    /// Operation mode: `restore` (default) or `diagnose`.
    #[arg(long, value_enum, default_value_t = RestoreMode::Restore)]
    pub(super) mode: RestoreMode,
    /// Print the machine-readable JSON restore/diagnosis report.
    #[arg(long)]
    pub(super) json: bool,
}

/// Verify an RFC 6962 receipt inclusion or append-only consistency proof.
#[derive(Debug, Args)]
pub(super) struct VerifyProofArgs {
    /// Print the machine-readable JSON verification report.
    #[arg(long)]
    pub(super) json: bool,
    #[command(subcommand)]
    pub(super) kind: ProofKind,
}

#[derive(Debug, Subcommand)]
pub(super) enum ProofKind {
    /// Verify a receipt's inclusion in a retained RFC 6962 checkpoint.
    Inclusion {
        /// Base64-encoded 32-byte SHA-256 Merkle root hash of the checkpoint.
        #[arg(long)]
        root: String,
        /// Number of committed receipt leaves in the checkpoint.
        #[arg(long)]
        tree_size: u64,
        /// Canonical committed receipt hash (leaf value).
        #[arg(long)]
        receipt_hash: String,
        /// Zero-based receipt index.
        #[arg(long)]
        index: u64,
        /// Base64-encoded concatenated 32-byte audit-path hashes.
        #[arg(long)]
        proof: String,
    },
    /// Verify append-only consistency between two retained RFC 6962 checkpoints.
    Consistency {
        /// Base64-encoded 32-byte SHA-256 root hash of the earlier checkpoint.
        #[arg(long)]
        old_root: String,
        /// Tree size of the earlier nonempty checkpoint.
        #[arg(long)]
        old_size: u64,
        /// Base64-encoded 32-byte SHA-256 root hash of the newer checkpoint.
        #[arg(long)]
        new_root: String,
        /// Tree size of the newer checkpoint.
        #[arg(long)]
        new_size: u64,
        /// Base64-encoded concatenated 32-byte consistency-path hashes.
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
