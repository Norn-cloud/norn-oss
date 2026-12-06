//! Native obligation checking for admitted definitions.

use clap::{Args, Subcommand};
use norn_api::kernel_set::proof;
use norn_ir::verification::translation::TranslationStatus;
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Args)]
pub(crate) struct VerifyArgs {
    #[command(subcommand)]
    pub(crate) backend: Backend,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Backend {
    /// Verify generated translation preservation and non-vacuity obligations with Z3.
    Smt {
        /// Candidate artifact array.
        definitions: PathBuf,
        /// Independently retained base artifact array.
        #[arg(long)]
        base: Option<PathBuf>,
    },
    /// Verify generated one-step lifecycle obligations with Quint and Veil.
    Quint {
        /// Candidate artifact array.
        definitions: PathBuf,
        /// Independently retained base artifact array.
        #[arg(long)]
        base: Option<PathBuf>,
        /// JSON bounds profile containing action, identity, inputs and seed.
        #[arg(long)]
        bounds: PathBuf,
        /// New directory for generated models and counterexample traces.
        #[arg(long)]
        output: PathBuf,
    },
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

enum Solver {
    Z3,
    Quint,
}

impl Solver {
    fn command(self) -> Command {
        let executable = match self {
            Self::Z3 => "z3",
            Self::Quint => "quint",
        };
        #[expect(
            clippy::disallowed_methods,
            reason = "the native verify command delegates proof obligations to these two solver executables"
        )]
        let mut command = Command::new(executable);
        command.stdin(Stdio::null());
        command
    }
}

fn z3(query: &str, model: bool) -> Result<String, String> {
    let mut child = Solver::Z3
        .command()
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
            writeln!(pipe, "{query}\n(check-sat)\n{suffix}")
                .map_err(|_io| "could not write z3 query")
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
            Ok(raw) if raw.lines().next() == Some("sat") && raw.lines().nth(1).is_some() => {
                proof::Answer::Sat(raw)
            }
            Ok(_) => proof::Answer::Unknown("no model for satisfiable query".into()),
            Err(error) => proof::Answer::Unknown(error),
        },
        Ok(status) => proof::Answer::Unknown(format!("solver returned {status}")),
        Err(error) => proof::Answer::Unknown(error.clone()),
    }
}

fn quint(
    definitions: &Path,
    base: Option<&Path>,
    profile: &Path,
    output: &Path,
) -> Result<(String, bool), String> {
    let profile: serde_json::Value =
        serde_json::from_str(&read(profile)?).map_err(|e| e.to_string())?;
    let field = |key| {
        profile
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("missing bounds field {key}"))
    };
    let bounds = proof::Bounds {
        action: field("action")?,
        identity: field("identity")?,
        inputs: serde_json::from_value(profile.get("inputs").ok_or("missing inputs")?.clone())
            .map_err(|e| e.to_string())?,
        seed: profile
            .get("seed")
            .and_then(serde_json::Value::as_u64)
            .ok_or("missing numeric seed")?,
    };
    let base = base.map(read).transpose()?.unwrap_or_else(|| "[]".into());
    let batch = proof::quint(&read(definitions)?, &base, &bounds).map_err(|e| e.to_string())?;
    std::fs::create_dir(output).map_err(|e| format!("{}: {e}", output.display()))?;
    let mut verified = !batch.goals.is_empty();
    let mut results = Vec::new();
    for (i, goal) in batch.goals.into_iter().enumerate() {
        let kind = batch
            .challenge
            .body()
            .get("obligations")
            .and_then(|v| v.get(i))
            .and_then(|v| v.get("goal"))
            .and_then(|v| v.get("kind"))
            .and_then(serde_json::Value::as_str)
            .ok_or("missing obligation kind")?;
        let source = match goal {
            Ok(source) => source,
            Err(reason) => {
                verified = false;
                results.push(json!({"index":i,"kind":kind,"status":"unsupported","reason":reason}));
                continue;
            }
        };
        let model = output.join(format!("goal-{i}.qnt"));
        let trace = output.join(format!("goal-{i}.itf.json"));
        std::fs::write(&model, source).map_err(|e| e.to_string())?;
        let mut solver = Solver::Quint.command();
        solver.arg("verify").arg(&model).args([
            "--backend",
            "veil",
            "--main",
            "generated",
            "--max-steps",
            "1",
            "--step",
            if kind == "initialization" {
                "idle"
            } else {
                "step"
            },
        ]);
        let observation = kind == "non_vacuity";
        if observation {
            solver
                .args([
                    "--no-invariant",
                    "--observation",
                    "not(unreachable)",
                    "--out-itf",
                ])
                .arg(&trace);
        } else {
            solver
                .args(["--invariants", "law", "--out-itf"])
                .arg(&trace);
        }
        let answer = solver
            .output()
            .map_err(|e| format!("could not start quint: {e}"))?;
        let has_witness = std::fs::read(&trace)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| {
                v.get("states")
                    .and_then(serde_json::Value::as_array)
                    .map(|states| {
                        states.iter().any(|s| {
                            s.get("present").and_then(serde_json::Value::as_bool) == Some(true)
                        })
                    })
            })
            .unwrap_or(false);
        let passed = answer.status.success() && (!observation || has_witness);
        verified &= passed;
        results.push(json!({"index":i,"kind":kind,"status":if passed {"bounded_pass"} else if !observation && has_witness {"counterexample"} else {"unknown"},
            "model":model,"trace":has_witness.then_some(trace),"exitCode":answer.status.code(),"reason":String::from_utf8_lossy(&answer.stderr).trim()}));
    }
    Ok((json!({"backend":"quint/veil","challenge":batch.challenge.sha256(),"bounds":batch.bounds,"verified":verified,"goals":results}).to_string(),verified))
}

pub(crate) fn execute(args: &VerifyArgs) -> Result<(String, bool), String> {
    match &args.backend {
        Backend::Quint {
            definitions,
            base,
            bounds,
            output,
        } => quint(definitions, base.as_deref(), bounds, output),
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
