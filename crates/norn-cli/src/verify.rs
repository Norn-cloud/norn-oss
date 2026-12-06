//! Native obligation checking for admitted definitions.

use clap::{Args, Subcommand, ValueEnum};
use norn_api::kernel_set::proof;
use norn_ir::verification::translation::TranslationStatus;
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Args)]
pub(crate) struct VerifyArgs {
    #[command(subcommand)]
    backend: Backend,
}

#[derive(Debug, Subcommand)]
enum Backend {
    /// Verify generated translation preservation and non-vacuity obligations with Z3.
    Smt {
        /// Candidate artifact array.
        definitions: PathBuf,
        /// Independently retained base artifact array.
        #[arg(long)]
        base: Option<PathBuf>,
    },
    /// Prepare generated Quint jobs or bind their checked results, reading control JSON from stdin.
    Quint {
        #[arg(value_enum)]
        mode: QuintMode,
        original: PathBuf,
        mutant: PathBuf,
        base: PathBuf,
        bounds: PathBuf,
        work: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum QuintMode {
    Prepare,
    Bind,
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn z3(query: &str, model: bool) -> Result<String, String> {
    let mut child = Command::new("z3")
        .args(["-in", "-smt2", "-T:30"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start z3: {e}"))?;
    let input = child
        .stdin
        .take()
        .ok_or("missing z3 input pipe")
        .and_then(|mut pipe| {
            let suffix = if model { "(get-model)" } else { "" };
            writeln!(pipe, "{query}\n(check-sat)\n{suffix}").map_err(|_| "could not write z3 query")
        });
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    input?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    String::from_utf8(output.stdout).map_err(|e| e.to_string())
}

fn answer(query: &str) -> proof::Answer {
    match z3(query, false).as_deref().map(str::trim) {
        Ok("unsat") => proof::Answer::Unsat,
        Ok("sat") => match z3(query, true) {
            Ok(raw)
                if raw.lines().next() == Some("sat") && raw.lines().skip(1).next().is_some() =>
            {
                proof::Answer::Sat(raw)
            }
            Ok(_) => proof::Answer::Unknown("no model for satisfiable query".into()),
            Err(error) => proof::Answer::Unknown(error),
        },
        Ok(status) => proof::Answer::Unknown(format!("solver returned {status}")),
        Err(error) => proof::Answer::Unknown(error.clone()),
    }
}

pub(crate) fn execute(args: &VerifyArgs) -> Result<(String, bool), String> {
    match &args.backend {
        Backend::Quint {
            mode,
            original,
            mutant,
            base,
            bounds,
            work,
        } => {
            let mode = match mode {
                QuintMode::Prepare => proof::DriverMode::Prepare,
                QuintMode::Bind => proof::DriverMode::Bind,
            };
            proof::run(&proof::DriverRequest {
                mode,
                original,
                mutant,
                base,
                profile: bounds,
                work,
            })
            .map_err(|e| e.to_string())?;
            Ok((String::new(), true))
        }
        Backend::Smt { definitions, base } => {
            let base = base
                .as_deref()
                .map(read)
                .transpose()?
                .unwrap_or_else(|| "[]".into());
            let batch =
                proof::translation(&read(definitions)?, &base).map_err(|e| e.to_string())?;
            let mut verified = !batch.goals.is_empty();
            let goals: Vec<_> = batch
                .goals
                .into_iter()
                .map(|(law, goal)| {
                    let status = match goal {
                        Ok(queries) => proof::classify(
                            answer(&queries.preservation),
                            answer(&queries.non_vacuity),
                        ),
                        Err(reason) => TranslationStatus::Unsupported { reason },
                    };
                    verified &= matches!(status, TranslationStatus::ProvedUnderAssumptions { .. });
                    json!({"law":law, "status":status})
                })
                .collect();
            Ok((json!({"backend":"z3","challenge":batch.challenge.sha256(),"verified":verified,"goals":goals}).to_string(), verified))
        }
    }
}
