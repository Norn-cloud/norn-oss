#![doc = " `@norn/authoring/v2` modules in the `TypeScript` compile path: a module"]
#![doc = " importing the v2 SDK compiles with the v2 compiler instead of the v1"]
#![doc = " definition and flow compilers, and lowers to the same canonical envelope"]
#![doc = " stream, so `norn compile`, `norn check --source`, `norn test` and"]
#![doc = " `norn dev` all take it. `--client-out` renders the typed client module of"]
#![doc = " the compiled v2 definitions."]

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use clap::Args;

use norn_authoring::{AuthoringProgram, EnvelopeOptions, v2};
use norn_ir::ObjectTypeName;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::output::{ArtifactSink, emit_artifact};
use crate::authoring::compile_scope::compile_with_project_scope;
use crate::authoring::fs_io::write_file_atomic;
use crate::authoring::{AuthoringFailure, CompileArgs};

struct ActiveBaseObjects {
    objects: BTreeMap<ObjectTypeName, v2::BaseObjectSchema>,
    cache_key: String,
}

thread_local! {
    static ACTIVE_BASE_OBJECTS: RefCell<Option<Arc<ActiveBaseObjects>>> =
        const { RefCell::new(None) };
}

struct BaseObjectsGuard(Option<Arc<ActiveBaseObjects>>);

impl Drop for BaseObjectsGuard {
    fn drop(&mut self) {
        let previous = self.0.take();
        ACTIVE_BASE_OBJECTS.with(|slot| {
            let _replaced = slot.replace(previous);
        });
    }
}

const MAX_BASE_OBJECT_CACHE_ENTRIES: usize = 32;

#[derive(Deserialize)]
struct ContextBaseRaw {
    #[serde(default)]
    base: Vec<Box<RawValue>>,
}

fn base_objects_cache() -> &'static Mutex<HashMap<String, Option<Arc<ActiveBaseObjects>>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<ActiveBaseObjects>>>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn extract_active_base_from_raw(raw_entries: &[Box<RawValue>]) -> Option<Arc<ActiveBaseObjects>> {
    let envelopes: Vec<Value> = raw_entries
        .iter()
        .filter(|raw| raw.get().contains("\"objectType\""))
        .filter_map(|raw| serde_json::from_str::<Value>(raw.get()).ok())
        .collect();
    if envelopes.is_empty() {
        return None;
    }
    let objects = v2::base_objects_from_envelopes(&envelopes);
    if objects.is_empty() {
        return None;
    }
    let cache_key = norn_ir::canonical::domain_hash_hex(b"norn.v2.base_objects/1\0", &objects)
        .unwrap_or_else(|_| crate::cache::sha256_hex(format!("{objects:?}").as_bytes()));
    Some(Arc::new(ActiveBaseObjects { objects, cache_key }))
}

fn with_active_base<T>(active: Option<Arc<ActiveBaseObjects>>, run: impl FnOnce() -> T) -> T {
    let Some(active) = active else {
        return run();
    };
    let previous = ACTIVE_BASE_OBJECTS.with(|slot| slot.replace(Some(active)));
    let _guard = BaseObjectsGuard(previous);
    run()
}

#[doc = " Bind external base object schemas extracted from `context_json`'s `base`"]
#[doc = " array for v2 compilation during `run`."]
pub(crate) fn with_base_context_json<T>(context_json: &str, run: impl FnOnce() -> T) -> T {
    if !context_json.contains("\"objectType\"") {
        return run();
    }
    let key = crate::cache::sha256_hex(context_json.as_bytes());
    if let Ok(guard) = base_objects_cache().lock()
        && let Some(cached) = guard.get(&key)
    {
        let active = cached.clone();
        drop(guard);
        return with_active_base(active, run);
    }
    let active = serde_json::from_str::<ContextBaseRaw>(context_json)
        .ok()
        .and_then(|ctx| extract_active_base_from_raw(&ctx.base));
    if let Ok(mut guard) = base_objects_cache().lock() {
        if guard.len() >= MAX_BASE_OBJECT_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, active.clone());
    }
    with_active_base(active, run)
}

#[doc = " Bind external base object schemas extracted from raw base artifact envelopes"]
#[doc = " for v2 compilation during `run`."]
pub(crate) fn with_base_raw_artifacts<T>(
    base_artifacts: &[Box<RawValue>],
    run: impl FnOnce() -> T,
) -> T {
    if base_artifacts.is_empty()
        || !base_artifacts
            .iter()
            .any(|raw| raw.get().contains("\"objectType\""))
    {
        return run();
    }
    let mut hash_input = Vec::new();
    for raw in base_artifacts {
        if raw.get().contains("\"objectType\"") {
            hash_input.extend_from_slice(raw.get().as_bytes());
            hash_input.push(0);
        }
    }
    let key = crate::cache::sha256_hex(&hash_input);
    if let Ok(guard) = base_objects_cache().lock()
        && let Some(cached) = guard.get(&key)
    {
        let active = cached.clone();
        drop(guard);
        return with_active_base(active, run);
    }
    let active = extract_active_base_from_raw(base_artifacts);
    if let Ok(mut guard) = base_objects_cache().lock() {
        if guard.len() >= MAX_BASE_OBJECT_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, active.clone());
    }
    with_active_base(active, run)
}

#[doc = " Cache key distinguishing v2 compilations with active external base objects."]
pub(super) fn base_objects_cache_key() -> Option<String> {
    ACTIVE_BASE_OBJECTS.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|active| active.cache_key.clone())
    })
}

fn current_v2_options() -> v2::Options {
    let base_objects = ACTIVE_BASE_OBJECTS.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or_default(|active| active.objects.clone())
    });
    v2::Options {
        base_objects,
        ..v2::Options::default()
    }
}

#[doc = " Splits module roots into v2 modules and every other module, keeping order."]
pub(super) fn partition<'a>(
    program: &AuthoringProgram,
    roots: &[&'a str],
) -> (Vec<&'a str>, Vec<&'a str>) {
    roots
        .iter()
        .copied()
        .partition(|vpath| v2::is_v2_module(program, vpath))
}

#[doc = " Compiles every v2 root and emits its envelopes; returns per-module failures."]
#[doc = " Roots that import one another by relative specifier compile together as"]
#[doc = " one module graph; every other root compiles on its own."]
pub(super) fn compile(
    program: &AuthoringProgram,
    roots: &[&str],
    source_paths: &BTreeMap<String, String>,
    scope: &BTreeMap<String, String>,
    sink: &mut ArtifactSink<'_>,
) -> Result<Vec<Value>, AuthoringFailure> {
    let io = |err: norn_authoring::AuthoringError| AuthoringFailure::Io(err.to_string());
    let display = |vpath: &str| {
        source_paths
            .get(vpath)
            .map_or_else(|| vpath.trim_start_matches('/'), String::as_str)
            .to_owned()
    };
    let v2_opts = current_v2_options();
    let mut failures = Vec::new();
    for group in v2::module_groups(program, roots).map_err(io)? {
        let files: Vec<&str> = group.iter().map(String::as_str).collect();
        let source_path = display(files.first().copied().unwrap_or_default());
        let outcome = match files.as_slice() {
            [only] => v2::compile_program(program, only, &v2_opts),
            _ => v2::compile_program_graph(program, &files, &v2_opts),
        }
        .map_err(io)?;
        let output = match outcome {
            v2::Outcome::Ok(output) => output,
            v2::Outcome::Err { diagnostics } => {
                failures.push(failure(&files, &display, &json!(diagnostics)));
                continue;
            }
        };
        let options = EnvelopeOptions {
            scope: scope.clone(),
            source_path: source_path.clone(),
            registry_package_path: None,
        };
        match v2::envelopes(&output, &options) {
            Ok(artifacts) => {
                for mut artifact in artifacts {
                    let declared = declaring_file(&artifact, &output.modules).map(display);
                    let path = declared.as_deref().unwrap_or(&source_path);
                    if let Some(slot) = artifact.pointer_mut("/provenance/sourcePath") {
                        *slot = Value::String(path.to_owned());
                    }
                    emit_artifact(&artifact, path, sink)?;
                }
            }
            Err(message) => failures.push(failure(
                &files,
                &display,
                &json!([{ "code": "NORN-V2-ENVELOPE", "message": message }]),
            )),
        }
    }
    Ok(failures)
}

#[doc = " One failure of a module (or module graph) of `files`."]
fn failure(files: &[&str], display: &dyn Fn(&str) -> String, diagnostics: &Value) -> Value {
    let paths: Vec<String> = files.iter().map(|file| display(file)).collect();
    match paths.as_slice() {
        [only] => json!({ "file": only, "diagnostics": diagnostics }),
        _ => json!({ "file": paths.first(), "files": paths, "diagnostics": diagnostics }),
    }
}

#[doc = " The file of a module graph that declared `artifact`, or the one declaring"]
#[doc = " its namespace's domain; `None` for a single-file module."]
fn declaring_file<'a>(artifact: &Value, modules: &'a BTreeMap<String, String>) -> Option<&'a str> {
    let kind = artifact.get("kind").and_then(Value::as_str)?;
    let id = artifact.get("artifactId").and_then(Value::as_str)?;
    let id = id.strip_suffix(&format!(".{kind}")).unwrap_or(id);
    let namespace = artifact.get("namespace").and_then(Value::as_str);
    modules
        .get(id)
        .or_else(|| namespace.and_then(|namespace| modules.get(namespace)))
        .map(String::as_str)
}

#[doc = " `norn compile --client-out`."]
#[derive(Debug, Args, Default)]
pub(crate) struct ClientArgs {
    #[doc = " Also write the typed `@norn/authoring/client` module (`generated/norn.ts`) of the compiled `@norn/authoring/v2` definitions to this file."]
    #[arg(long, conflicts_with = "pack_json")]
    pub(crate) client_out: Option<PathBuf>,
}

#[doc = " Compiles `args` and, with `--client-out`, writes the typed client of its v2 envelopes."]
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
