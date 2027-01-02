use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use norn_api::cell_restore::ExportSights;

use crate::companion_file::read_key;

#[doc = " Export a cell's proven commit journal to a content-addressed backup directory."]
#[derive(Debug, Args)]
pub(super) struct BackupArgs {
    #[doc = " Path to the source SQLite cell file (opened read-only)."]
    pub(super) source: PathBuf,
    #[doc = " Output directory for `manifest.json` and `commits/<hash>.json`."]
    pub(super) out_dir: PathBuf,
    #[doc = " Also write a sealed companion file holding which version each person had open when they saved."]
    #[arg(long, requires = "companion_key")]
    pub(super) companion: Option<PathBuf>,
    #[doc = " Owner-only file with the 32-byte key that seals the companion file."]
    #[arg(long, requires = "companion")]
    pub(super) companion_key: Option<PathBuf>,
    #[doc = " Also restore the written backup into a scratch file in this existing directory, report how far it gets, and delete the file. It fails if the restore stops or covers only part of the history. The directory holds full, readable copies meanwhile, so protect it like the cell file."]
    #[arg(long, value_name = "DIR")]
    pub(super) try_restore: Option<PathBuf>,
    #[doc = " Print the machine-readable JSON backup report."]
    #[arg(long)]
    pub(super) json: bool,
}

#[doc = " Move a SQLite cell file to this release's storage layout."]
#[derive(Debug, Args)]
pub(super) struct ConvertArgs {
    #[doc = " Path to the SQLite cell file. Close everything that uses it first."]
    pub(super) file: PathBuf,
    #[doc = " Print the machine-readable JSON report."]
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

#[doc = " Diagnose a SQLite cell, or rebuild a SQLite cell or a backup directory into an absent target file."]
#[derive(Debug, Args)]
pub(super) struct RestoreArgs {
    #[doc = " Path to the source SQLite cell file (opened read-only), or to a backup directory with `--mode restore`."]
    pub(super) source: PathBuf,
    #[doc = " Absent target SQLite path to rebuild into (required when `--mode restore`)."]
    #[arg(long)]
    pub(super) target: Option<PathBuf>,
    #[doc = " Empty staging directory for the verified export journal (required when restoring a SQLite cell file)."]
    #[arg(long)]
    pub(super) staging: Option<PathBuf>,
    #[doc = " Companion file written with the backup directory."]
    #[arg(
        long,
        requires = "companion_key",
        conflicts_with = "without_version_records"
    )]
    pub(super) companion: Option<PathBuf>,
    #[doc = " Owner-only file with the 32-byte key that sealed the companion file."]
    #[arg(long, requires = "companion")]
    pub(super) companion_key: Option<PathBuf>,
    #[doc = " Restore without the records of which version a person had open; the restored store records the gap."]
    #[arg(long)]
    pub(super) without_version_records: bool,
    #[doc = " Restore only through this commit and leave out the later ones, including any definition, marking or access changes made in them; the report says how many. It can't be past the proven history or inside a group of commits that belong together."]
    #[arg(long)]
    pub(super) through: Option<u64>,
    #[doc = " With `--mode diagnose`: also restore the cell file into a scratch file in this existing directory, report how far it gets, and delete the file. It fails if the restore stops or covers only part of the history. The directory holds full, readable copies meanwhile, so protect it like the cell file."]
    #[arg(long, value_name = "DIR")]
    pub(super) try_restore: Option<PathBuf>,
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
    let companion = args
        .companion
        .as_deref()
        .zip(args.companion_key.as_deref())
        .map(|(file, key)| {
            std::fs::create_dir_all(&args.out_dir)
                .map_err(|error| format!("{}: {error}", args.out_dir.display()))?;
            crate::companion_file::place(file, &args.out_dir)?;
            read_key(key, &args.out_dir).map(|key| (file, key))
        })
        .transpose()?;
    let (report, accepted) = norn_api::cell_restore::backup_cell(
        &args.source,
        &args.out_dir,
        companion.as_ref().map(|(file, key)| (*file, key)),
        args.try_restore.as_deref(),
    )?;
    let included = if companion.is_some() {
        "which version a person had open when they saved is in the companion file"
    } else {
        "which version a person had open when they saved is not included; keep it with --companion and --companion-key"
    };
    if args.json {
        return Ok((report.to_string(), accepted));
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
            "backed up {commits} commits to {} (head {head})\n{included}{}{}",
            args.out_dir.display(),
            later_commits_line(
                &report,
                "This backup holds only those, and a later restore from it won't mention the missing ones"
            ),
            trial_lines(&report)
        ),
        accepted,
    ))
}

pub(super) fn execute_convert(args: &ConvertArgs) -> Result<(String, bool), String> {
    let report = norn_api::cell_restore::convert_cell(&args.file)
        .map_err(|error| format!("{}: {error}", args.file.display()))?;
    if args.json {
        return Ok((report.to_string(), true));
    }
    let versions = report.get("versions").and_then(serde_json::Value::as_u64);
    let backup = report.get("backup").and_then(serde_json::Value::as_str);
    Ok((
        format!(
            "moved {} saved record versions to the new layout\nthe file as it was: {}\ndelete it once you have checked the store: it is a whole copy, with the keys of sealed fields",
            versions.unwrap_or(0),
            backup.unwrap_or_default()
        ),
        true,
    ))
}

pub(super) fn execute_restore(args: &RestoreArgs) -> Result<(String, bool), String> {
    if args.mode == RestoreMode::Diagnose {
        let (report, accepted) = match args.try_restore.as_deref() {
            Some(scratch) => norn_api::cell_restore::diagnose_and_try(
                &args.source,
                scratch,
                args.without_version_records,
            )?,
            None => (norn_api::cell_restore::diagnose_cell(&args.source)?, true),
        };
        if args.json {
            return Ok((report.to_string(), accepted));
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
            format!(
                "cell history proven through commit {proven} of {head}{}{}{}{}{}{}",
                missing_lines(&report, "/versionRecordsMissing"),
                marked_lines(&report),
                earlier_marking_lines(&report),
                law_lines(&report),
                later_commits_line(
                    &report,
                    "A restore of this file without --through is refused"
                ),
                trial_lines(&report)
            ),
            accepted,
        ));
    }
    if args.try_restore.is_some() {
        return Err("--try-restore belongs to --mode diagnose or to a backup".to_owned());
    }
    let target = args
        .target
        .as_deref()
        .ok_or_else(|| "--target is required when --mode restore is selected".to_owned())?;
    let report = if args.source.is_dir() {
        restore_directory(args, target)?
    } else {
        if args.companion.is_some() {
            return Err("--companion belongs to a backup directory; a cell file already holds which version a person had open".to_owned());
        }
        let staging = args
            .staging
            .as_deref()
            .ok_or_else(|| "--staging is required when restoring a cell file".to_owned())?;
        norn_api::cell_restore::restore_cell(
            &args.source,
            target,
            staging,
            args.through,
            args.without_version_records,
        )?
    };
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
            "restored {commits} commits into {} ({fenced} commands fenced){}{}{}{}",
            target.display(),
            left_out_line(&report),
            not_compared_line(&report, "/restored/addedFieldsNotCompared"),
            missing_lines(&report, "/restored/versionRecordsMissing"),
            shared_keys_line(&report),
        ),
        true,
    ))
}

fn shared_keys_line(report: &serde_json::Value) -> String {
    let keys: Vec<_> = report
        .pointer("/restored/keysSharedByRecords")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .collect();
    if keys.is_empty() {
        return String::new();
    }
    format!(
        "\nsome saved records share a value that must be unique; saves can't add more of them: {}",
        keys.join(", ")
    )
}

fn left_out_line(report: &serde_json::Value) -> String {
    match report
        .pointer("/restored/commitsLeftOut")
        .and_then(serde_json::Value::as_u64)
    {
        None | Some(0) => String::new(),
        Some(lost) => {
            format!(
                "\n{lost} later commits are left out and are not in the restored file, including any definition, marking or access changes made in them"
            )
        }
    }
}

fn not_compared_line(report: &serde_json::Value, path: &str) -> String {
    let fields: Vec<_> = report
        .pointer(path)
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|added| {
            let named = |key: &str| added.get(key).and_then(serde_json::Value::as_str);
            Some(format!("{}.{}", named("objectType")?, named("field")?))
        })
        .collect();
    if fields.is_empty() {
        return String::new();
    }
    format!(
        "\nthe default of these added fields isn't compared with the original, because their type had no records when they were added: {}",
        fields.join(", ")
    )
}

fn also_refused_line(tried: &serde_json::Value, reason: &str) -> String {
    let fields: Vec<_> = tried
        .get("addedFieldsRefused")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|added| {
            let named = |key: &str| added.get(key).and_then(serde_json::Value::as_str);
            let place = added
                .get("commit")
                .and_then(serde_json::Value::as_u64)
                .map_or_else(String::new, |commit| format!(", added at commit {commit}"));
            Some(format!(
                "`{}.{}`{place}: {}",
                named("objectType")?,
                named("field")?,
                named("reason")?
            ))
        })
        .filter(|field| !reason.contains(field.as_str()))
        .collect();
    if fields.is_empty() {
        return String::new();
    }
    format!(
        "\nthese added fields are refused too: {}",
        fields.join("; ")
    )
}

fn later_commits_line(report: &serde_json::Value, consequence: &str) -> String {
    let number = |path: &str| report.pointer(path).and_then(serde_json::Value::as_u64);
    number("/diagnosis/provenThrough")
        .zip(number("/diagnosis/headCommit"))
        .filter(|(proven, head)| proven < head)
        .map_or_else(String::new, |(proven, head)| {
            format!("\nonly commits 1 to {proven} of {head} are proven. {consequence}")
        })
}

fn trial_lines(report: &serde_json::Value) -> String {
    let Some(tried) = report.get("restoreTried").filter(|tried| !tried.is_null()) else {
        return "\na restore hasn't been tried; --try-restore DIR tries one".to_owned();
    };
    if let Some(reason) = tried.get("unreadable").and_then(serde_json::Value::as_str) {
        return format!("\na restore couldn't be tried: {reason}");
    }
    let not_compared = not_compared_line(report, "/restoreTried/addedFieldsNotCompared");
    let number = |name: &str| tried.get(name).and_then(serde_json::Value::as_u64);
    let through = number("through").unwrap_or_default();
    let head = number("headCommit").unwrap_or_default();
    let Some(stop) = tried.get("stopped").filter(|stop| !stop.is_null()) else {
        return format!("\na restore was tried and works through commit {through}{not_compared}");
    };
    let reason = stop
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let place = stop
        .get("commit")
        .and_then(serde_json::Value::as_u64)
        .map_or_else(String::new, |commit| format!(" at commit {commit}"));
    let rest = number("restorableThrough").map_or_else(
        || "no earlier commit is known to restore".to_owned(),
        |last| {
            format!(
                "a restore through commit {last} works (--through {last}) and leaves out {} commits, including any definition, marking or access changes made in them",
                head.saturating_sub(last)
            )
        },
    );
    let also_refused = also_refused_line(tried, reason);
    format!(
        "\na restore was tried and stopped{place}: {reason}{also_refused}\n{rest}{not_compared}"
    )
}

fn marked_lines(report: &serde_json::Value) -> String {
    let types = report.pointer("/newlyMarkedWithLinks");
    if let Some(reason) = types
        .and_then(|found| found.get("unreadable"))
        .and_then(serde_json::Value::as_str)
    {
        return format!(
            "\nwhich linked types this release marks as a whole can't be read: {reason}"
        );
    }
    types
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .map(|found| {
            let name = found.get("objectType").and_then(serde_json::Value::as_str);
            let links = found.get("links").and_then(serde_json::Value::as_u64);
            let at_least = found
                .get("atLeast")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or_default();
            format!(
                "\nthis release marks {} as a whole. Its saved links ({}{}) stay, but an action that makes or changes one can be refused. If it still needs new links, mark only the fields that need it before you upgrade",
                name.unwrap_or_default(),
                if at_least { "at least " } else { "" },
                links.unwrap_or(0)
            )
        })
        .collect::<Vec<_>>()
        .concat()
}

fn earlier_marking_lines(report: &serde_json::Value) -> String {
    let markings = report.pointer("/markingsToStateAgain");
    if let Some(reason) = markings
        .and_then(|found| found.get("unreadable"))
        .and_then(serde_json::Value::as_str)
    {
        return format!("\nwhich earlier markings have to be stated again can't be read: {reason}");
    }
    markings
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .map(|found| {
            let text = |name| found.get(name).and_then(serde_json::Value::as_str);
            let name = text("objectType").unwrap_or_default();
            let marking = text("marking").unwrap_or_default();
            text("property").map_or_else(
                || format!("\n{name} had the marking {marking} in an earlier version of these definitions and has records from that time or before. State the marking on the type again"),
                |property| format!("\n{name}.{property} had the marking {marking} in an earlier version of these definitions, and {name} has records from that time or before. State the marking on the field again. If the field is gone, bring it back with the marking"),
            )
        })
        .collect::<Vec<_>>()
        .concat()
}

fn law_lines(report: &serde_json::Value) -> String {
    let laws = report.pointer("/savedRecordsUnderLaws");
    if let Some(reason) = laws
        .and_then(|found| found.get("unreadable"))
        .and_then(serde_json::Value::as_str)
    {
        return format!("\nwhich saved records break a law can't be read: {reason}");
    }
    laws.and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|found| {
            let text = |name| {
                let value = found.get(name).and_then(serde_json::Value::as_str);
                value.unwrap_or_default()
            };
            let (name, law, commit) = (text("objectType"), text("law"), text("commitDecides"));
            let every_action = found.get("atEveryAction").and_then(serde_json::Value::as_bool);
            let computed = found.get("readsComputedField").and_then(serde_json::Value::as_bool);
            let computed = computed.unwrap_or_default();
            let refused = if computed && commit == "never" && !every_action.unwrap_or_default() {
                "an action that creates such a record or writes a stored field this law reads is refused"
            } else {
                refused_saves(commit, every_action.unwrap_or_default())
            };
            let breaking = records_in(found, "breaking").map(|records| {
                format!("\n{name}: the law {law} is broken by {records}. Until they are corrected, {refused}. An install that changes {name} can be refused as well")
            });
            let undecided = records_in(found, "undecided").map(|records| if computed {
                format!("\n{name}: the law {law} can't be decided for {records}, because it reads a computed field. Adding a value doesn't help. Until the law reads stored fields instead, {refused}. An install that changes {name} can be refused as well")
            } else {
                format!("\n{name}: the law {law} can't be decided for {records}. A field or a setting it reads is missing or can't be read. Until that is added, {refused}. An install that changes {name} can be refused as well")
            });
            let reads_more = found.get("interface").is_some_and(serde_json::Value::is_string);
            let actions = (commit == "never").then(|| {
                let why = if reads_more { " reads a setting or a link, so" } else { ":" };
                format!("\n{name}: the law {law}{why} only actions decide it")
            });
            breaking.into_iter().chain(undecided).chain(actions)
        })
        .collect()
}

fn refused_saves(commit: &str, every_action: bool) -> &'static str {
    match (commit, every_action) {
        ("atEverySave", _) => {
            "every save that doesn't fix this is refused, whatever else it changes"
        }
        ("whenItsFieldsChange", true) => {
            "every action that writes such a record without fixing this is refused, and so is any other save that changes a field this law reads"
        }
        ("whenItsFieldsChange", false) => {
            "a save that changes a field this law reads without fixing this is refused, and so is an action that writes one, even with the same value"
        }
        (_, true) => "every action that writes such a record without fixing this is refused",
        (_, false) => {
            "an action that writes a field this law reads without fixing this is refused, even with the same value"
        }
    }
}

fn records_in(found: &serde_json::Value, kind: &str) -> Option<String> {
    let records = found.get(kind)?;
    let count = records.get("count")?.as_u64().filter(|count| *count > 0)?;
    let ids: Vec<_> = records
        .get("recordIds")?
        .as_array()?
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    let more = if u64::try_from(ids.len()).is_ok_and(|named| named < count) {
        " and more"
    } else {
        ""
    };
    Some(format!(
        "{count} saved record{} ({}{more})",
        if count == 1 { "" } else { "s" },
        ids.join(", ")
    ))
}

fn missing_lines(report: &serde_json::Value, at: &str) -> String {
    if let Some(reason) = report
        .pointer(at)
        .and_then(|found| found.get("unreadable"))
        .and_then(serde_json::Value::as_str)
    {
        return format!(
            "\nwhether records of which version a person had open are missing can't be read: {reason}"
        );
    }
    let gaps = report.pointer(at).and_then(serde_json::Value::as_array);
    gaps.into_iter()
        .flatten()
        .map(|gap| {
            let commit = |name| {
                gap.get(name)
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0)
            };
            format!(
                "\nwhich version a person had open is missing for commits {} to {}",
                commit("fromCommit"),
                commit("throughCommit")
            )
        })
        .collect::<Vec<_>>()
        .concat()
}

fn restore_directory(args: &RestoreArgs, target: &Path) -> Result<serde_json::Value, String> {
    if args.staging.is_some() {
        return Err("--staging belongs to a cell file, not to a backup directory".to_owned());
    }
    let restore =
        |sights| norn_api::cell_restore::restore_export(&args.source, target, args.through, sights);
    if args.without_version_records {
        return restore(ExportSights::Without);
    }
    let Some((file, key)) = args.companion.as_deref().zip(args.companion_key.as_deref()) else {
        return restore(ExportSights::Unstated);
    };
    let (file, key) = crate::companion_file::read(file)
        .and_then(|file| Ok((file, read_key(key, &args.source)?)))
        .map_err(|error| {
            format!(
                "the companion can't be opened: {error}; give the companion file and key made with this export, or restore without it (--without-version-records), which the restored store records"
            )
        })?;
    restore(ExportSights::Companion {
        file: &file,
        key: &key,
    })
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

#[cfg(test)]
mod tests {
    use super::trial_lines;
    use crate::test_support::{assert_hegel, flag, range};
    use serde_json::json;

    #[test]
    fn a_tried_restore_names_every_refused_field_once() {
        assert_hegel(64, |tc| {
            let (told, texts): (Vec<_>, Vec<_>) = (0..range(&tc, 0, 5))
                .map(|at| {
                    let commit = flag(&tc).then(|| range(&tc, 1, 12));
                    let place = commit
                        .map_or_else(String::new, |commit| format!(", added at commit {commit}"));
                    (
                        json!({
                            "objectType": "Order",
                            "field": format!("field_{at}"),
                            "commit": commit,
                            "reason": "its default can't be read",
                        }),
                        format!("`Order.field_{at}`{place}: its default can't be read"),
                    )
                })
                .unzip();
            let first = range(&tc, 0, texts.len());
            let reason = texts
                .iter()
                .take(first)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            let shown = trial_lines(&json!({
                "restoreTried": {
                    "headCommit": 12,
                    "through": 12,
                    "restorableThrough": null,
                    "addedFieldsRefused": told,
                    "addedFieldsNotCompared": [],
                    "stopped": {"commit": 3, "reason": reason},
                }
            }));
            for text in &texts {
                assert_eq!(shown.matches(text.as_str()).count(), 1, "{shown}");
            }
            assert_eq!(
                shown.contains("are refused too"),
                first < texts.len(),
                "{shown}"
            );
            Ok(())
        });
    }
}
