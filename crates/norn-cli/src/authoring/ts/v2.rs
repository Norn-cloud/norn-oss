//! `@norn/authoring/v2` modules in the `TypeScript` compile path: a module
//! importing the v2 SDK compiles with the v2 compiler instead of the v1
//! definition and flow compilers, and lowers to the same canonical envelope
//! stream, so `norn compile`, `norn check --source`, `norn test` and
//! `norn dev` all take it. `--client-out` renders the typed client module of
//! the compiled v2 definitions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use clap::Args;

use norn_authoring::{AuthoringProgram, EnvelopeOptions, v2};
use serde_json::{Value, json};

use super::output::{ArtifactSink, emit_artifact};
use crate::authoring::atomic_io::write_file_atomic;
use crate::authoring::compile_scope::compile_with_project_scope;
use crate::authoring::{AuthoringFailure, CompileArgs};

/// Splits module roots into v2 modules and every other module, keeping order.
pub(super) fn partition<'a>(
    program: &AuthoringProgram,
    roots: &[&'a str],
) -> (Vec<&'a str>, Vec<&'a str>) {
    roots
        .iter()
        .copied()
        .partition(|vpath| v2::is_v2_module(program, vpath))
}

/// Compiles every v2 root and emits its envelopes; returns per-module failures.
pub(super) fn compile(
    program: &AuthoringProgram,
    roots: &[&str],
    source_paths: &BTreeMap<String, String>,
    scope: &BTreeMap<String, String>,
    sink: &mut ArtifactSink<'_>,
) -> Result<Vec<Value>, AuthoringFailure> {
    let mut failures = Vec::new();
    for &vpath in roots {
        let source_path = source_paths
            .get(vpath)
            .map_or_else(|| vpath.trim_start_matches('/'), String::as_str);
        let outcome = v2::compile_program(program, vpath, &v2::Options::default())
            .map_err(|err| AuthoringFailure::Io(err.to_string()))?;
        let output = match outcome {
            v2::Outcome::Ok(output) => output,
            v2::Outcome::Err { diagnostics } => {
                failures.push(json!({ "file": source_path, "diagnostics": diagnostics }));
                continue;
            }
        };
        let options = EnvelopeOptions {
            scope: scope.clone(),
            source_path: source_path.to_owned(),
            registry_package_path: None,
        };
        match v2::envelopes(&output, &options) {
            Ok(artifacts) => {
                for artifact in &artifacts {
                    emit_artifact(artifact, source_path, sink)?;
                }
            }
            Err(message) => failures.push(json!({
                "file": source_path,
                "diagnostics": [{ "code": "NORN-V2-ENVELOPE", "message": message }],
            })),
        }
    }
    Ok(failures)
}

/// `norn compile --client-out`.
#[derive(Debug, Args, Default)]
pub(crate) struct ClientArgs {
    /// Also write the typed `@norn/authoring/client` module (`generated/norn.ts`) of the compiled `@norn/authoring/v2` definitions to this file.
    #[arg(long, conflicts_with = "pack_json")]
    pub(crate) client_out: Option<PathBuf>,
}

/// Compiles `args` and, with `--client-out`, writes the typed client of its v2 envelopes.
pub(crate) fn compile_with_client(
    args: &CompileArgs,
    boundary_root: Option<&Path>,
) -> Result<String, AuthoringFailure> {
    let canonical = compile_with_project_scope(args, boundary_root)?;
    if let Some(out) = &args.client.client_out {
        write_client(&canonical, &args.path, out)?;
    }
    Ok(canonical)
}

fn write_client(canonical: &str, source: &Path, out: &Path) -> Result<(), AuthoringFailure> {
    let artifacts: Vec<Value> =
        serde_json::from_str(canonical).map_err(|err| AuthoringFailure::Io(err.to_string()))?;
    let has_v2 = artifacts.iter().any(|artifact| {
        artifact
            .pointer("/payload/extensions")
            .and_then(|extensions| extensions.get(v2::EXTENSION_KEY))
            .is_some()
    });
    if !has_v2 {
        return Err(AuthoringFailure::Io(format!(
            "{}: --client-out needs @norn/authoring/v2 definitions; none were compiled",
            source.display()
        )));
    }
    let from = source.file_name().map_or_else(
        || source.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let module = v2::render_client(&artifacts, &from).map_err(AuthoringFailure::Io)?;
    write_file_atomic(out, &module).map_err(AuthoringFailure::Io)
}
