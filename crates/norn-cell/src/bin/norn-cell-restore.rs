use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;

use norn_cell::{HistoryDiagnosis, HostStore, StoreOptions, WithoutSights};
use serde_json::{Value, json};

const USAGE: &str = "usage: norn-cell-restore diagnose <cell.sqlite>\n       norn-cell-restore restore <cell.sqlite> <target.sqlite> <staging-dir> [--through N] [--without-version-records]\n       norn-cell-restore convert <cell.sqlite>";

fn diagnosis(found: &HistoryDiagnosis) -> Value {
    json!({
        "headCommit": found.head_commit,
        "journalCommits": found.journal_commits,
        "provenThrough": found.proven_through,
        "firstUnproven": found.first_unproven.as_ref().map(|entry| json!({
            "seq": entry.seq, "commitSeq": entry.commit_seq, "op": entry.op, "reason": entry.reason,
        })),
    })
}

fn run(args: &[String]) -> Result<Value, String> {
    let options = StoreOptions::default();
    match args {
        [command, source] if command == "diagnose" => {
            HostStore::diagnose_history(Path::new(source))
                .map(|found| diagnosis(&found))
                .map_err(|error| error.to_string())
        }
        [command, source] if command == "convert" => norn_cell::convert_store(Path::new(source))
            .map(|done| json!({"versions": done.versions, "backup": done.backup}))
            .map_err(|error| error.to_string()),
        [command, source, target, staging, rest @ ..] if command == "restore" => {
            let (rest, without) = match rest {
                [rest @ .., flag] if flag == "--without-version-records" => {
                    (rest, Some(WithoutSights { restored_at: None }))
                }
                rest => (rest, None),
            };
            let through = match rest {
                [] => None,
                [flag, cut] if flag == "--through" => Some(
                    cut.parse::<u64>()
                        .map_err(|error| format!("--through {cut}: {error}"))?,
                ),
                _other => return Err(USAGE.to_owned()),
            };
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?;
            let restored = runtime
                .block_on(HostStore::restore_proven_prefix(
                    Path::new(source),
                    Path::new(target),
                    Path::new(staging),
                    through,
                    options,
                    without,
                ))
                .map_err(|error| error.to_string())?;
            Ok(json!({
                "diagnosis": diagnosis(&restored.diagnosis),
                "restored": {
                    "commits": restored.report.ledger_head.commits,
                    "commitsLeftOut": restored.report.left_out,
                    "ledgerSeq": restored.report.ledger_head.seq,
                    "ledgerHash": restored.report.ledger_head.hash,
                    "exportHead": restored.report.manifest.head_hash,
                    "fencedCommands": restored.report.fenced_commands,
                },
            }))
        }
        _other => Err(USAGE.to_owned()),
    }
}

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let (text, code) = match run(&args) {
        Ok(report) => (report.to_string(), ExitCode::SUCCESS),
        Err(error) => (error, ExitCode::FAILURE),
    };
    let written = if code == ExitCode::SUCCESS {
        writeln!(std::io::stdout().lock(), "{text}")
    } else {
        writeln!(std::io::stderr().lock(), "{text}")
    };
    if written.is_err() {
        return ExitCode::FAILURE;
    }
    code
}
