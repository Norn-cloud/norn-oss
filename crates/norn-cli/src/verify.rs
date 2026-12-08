//! Native obligation checking for admitted definitions.

use clap::{Args, Subcommand};
use norn_api::kernel_set::proof;
use norn_ir::verification::translation::TranslationStatus;
use serde_json::{Value, json};
use std::collections::BTreeSet;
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
        /// Candidate artifact JSON array, pack bundle, directory, or `.ts` authoring source.
        definitions: PathBuf,
        /// Repeatable base layer (artifact JSON, pack bundle, directory, or `.ts` source).
        #[arg(long)]
        base: Vec<PathBuf>,
        /// Optional organization scope (`scope.orgId`; pair with `--env`).
        #[arg(long, requires = "env")]
        org: Option<String>,
        /// Optional environment scope (`scope.environmentId`; pair with `--org`).
        #[arg(long, requires = "org")]
        env: Option<String>,
    },
    /// Verify generated one-step lifecycle obligations with Quint and Veil.
    Quint {
        /// Candidate artifact JSON array, pack bundle, directory, or `.ts` authoring source.
        definitions: PathBuf,
        /// Repeatable base layer (artifact JSON, pack bundle, directory, or `.ts` source).
        #[arg(long)]
        base: Vec<PathBuf>,
        /// Optional organization scope (`scope.orgId`; pair with `--env`).
        #[arg(long, requires = "env")]
        org: Option<String>,
        /// Optional environment scope (`scope.environmentId`; pair with `--org`).
        #[arg(long, requires = "org")]
        env: Option<String>,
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

fn load_artifacts_array(
    paths: &[PathBuf],
    org: Option<&str>,
    env: Option<&str>,
) -> Result<String, String> {
    if paths.is_empty() {
        return Ok("[]".to_owned());
    }
    let scope = crate::authoring::base_packs::BasePackScope {
        scope: crate::authoring::ExplicitScope { org, env },
        forbid_unsafe_zen: false,
        tool_root: None,
        boundary_root: None,
    };
    let mut budget = crate::authoring::InvocationBudget::new();
    let merged = crate::authoring::base_packs::merge_base_packs_into_context(
        "{}",
        None,
        &[],
        paths,
        &scope,
        &mut budget,
    )
    .map_err(|failure| failure.into_output().stderr)?;
    let parsed: Value = serde_json::from_str(&merged).map_err(|e| e.to_string())?;
    let base = parsed
        .get("base")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    serde_json::to_string(&base).map_err(|e| e.to_string())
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

/// Returns `true` when `z3` is executable on `PATH`.
pub(crate) fn z3_available() -> bool {
    Solver::Z3
        .command()
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Run a complete SMT-LIB2 script through `z3` and return its standard output.
pub(crate) fn z3_script(script: &str) -> Result<String, String> {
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
        .and_then(|mut pipe| writeln!(pipe, "{script}").map_err(|_io| "could not write z3 query"));
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    input?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    String::from_utf8(output.stdout).map_err(|e| e.to_string())
}

pub(crate) fn z3(query: &str, model: bool) -> Result<String, String> {
    let suffix = if model { "(get-model)" } else { "" };
    z3_script(&format!("{query}\n(check-sat)\n{suffix}"))
}

pub(crate) fn answer_smt(query: &str) -> proof::Answer {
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
    base: &[PathBuf],
    org: Option<&str>,
    env: Option<&str>,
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
    let defs_json = load_artifacts_array(&[definitions.to_path_buf()], org, env)?;
    let base_json = load_artifacts_array(base, org, env)?;
    let batch = proof::quint(&defs_json, &base_json, &bounds).map_err(|e| e.to_string())?;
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
        let evidence = passed.then(|| {
            proof::bounded_evidence(
                bounds.action.clone(),
                format!("{kind}:{i}"),
                batch.challenge.sha256().to_owned(),
            )
        });
        results.push(json!({
            "index": i,
            "kind": kind,
            "status": if passed {"bounded_pass"} else if !observation && has_witness {"counterexample"} else {"unknown"},
            "proof": evidence.as_ref().map(|ev| ev.proof.as_str()),
            "evidenceDigest": evidence.as_ref().map(|ev| ev.digest.as_str()),
            "model": model,
            "trace": has_witness.then_some(trace),
            "exitCode": answer.status.code(),
            "reason": String::from_utf8_lossy(&answer.stderr).trim()
        }));
    }
    Ok((json!({"backend":"quint/veil","challenge":batch.challenge.sha256(),"bounds":batch.bounds,"verified":verified,"goals":results}).to_string(),verified))
}

pub(crate) fn execute(args: &VerifyArgs) -> Result<(String, bool), String> {
    match &args.backend {
        Backend::Quint {
            definitions,
            base,
            org,
            env,
            bounds,
            output,
        } => quint(
            definitions,
            base,
            org.as_deref(),
            env.as_deref(),
            bounds,
            output,
        ),
        Backend::Smt {
            definitions,
            base,
            org,
            env,
        } => {
            let defs_json = load_artifacts_array(
                std::slice::from_ref(definitions),
                org.as_deref(),
                env.as_deref(),
            )?;
            let base_json = load_artifacts_array(base, org.as_deref(), env.as_deref())?;
            let batch =
                proof::translation_with_diagnostics(&defs_json, &base_json, &BTreeSet::new())?;
            let mut verified = !batch.goals.is_empty();
            let goals: Vec<_> = batch
                .goals
                .into_iter()
                .map(|(law, goal)| {
                    let status = match goal {
                        Ok(queries) => proof::classify(
                            answer_smt(&queries.preservation),
                            answer_smt(&queries.non_vacuity),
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Harness {
        #[command(flatten)]
        args: VerifyArgs,
    }

    #[test]
    fn verify_smt_repeatable_base_diagnostics_and_check_prove_table() {
        let dir = tempfile::tempdir().expect("tempdir");
        let laws = include_str!("../../../fixtures/law-ir/laws.json");
        let (bad, b1, b2) = (
            dir.path().join("bad.json"),
            dir.path().join("b1.json"),
            dir.path().join("b2.json"),
        );
        std::fs::write(&bad, laws).expect("write");
        for path in [&b1, &b2] {
            std::fs::write(path, "[]").expect("write");
        }
        let bs = bad.to_str().expect("utf8");
        let b1s = b1.to_str().expect("utf8");
        let b2s = b2.to_str().expect("utf8");
        for argv in [
            vec![
                "norn", "smt", bs, "--base", b1s, "--base", b2s, "--org", "acme", "--env", "prod",
            ],
            vec!["norn", "smt", bs, "--base", "std", "--base", b1s],
        ] {
            let parsed = Harness::try_parse_from(argv).expect("parse");
            let err = execute(&parsed.args).expect_err("missing base entities must fail");
            assert!(err.contains("erpnext.") && err.contains('['), "{err}");
        }
        let ent = include_str!("../../../fixtures/law-ir/entities.json");
        let ctx = format!(r#"{{"base":{ent}}}"#);
        let report = norn_checker_wasm::check_artifact_set_json(laws, &ctx).expect("check");
        let before: serde_json::Value = serde_json::from_str(&report).expect("json");
        for prove_flag in [false, true] {
            let (_, hon) =
                crate::check_prove::load_grades_and_honesty(laws, &ctx, &report, prove_flag);
            let entries = hon.expect("honesty");
            assert!(!entries.is_empty() && entries.iter().all(|e| e.proof != "unknown"));
            let after: serde_json::Value = serde_json::from_str(&report).expect("json");
            assert_eq!(before["receipt"], after["receipt"]);
        }
    }
}
