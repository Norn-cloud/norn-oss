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

fn base_schema(raw: &RawValue) -> bool {
    raw.get().contains("\"objectType\"") || raw.get().contains("\"propertyTypes\"")
}

fn extract_active_base_from_raw(raw_entries: &[Box<RawValue>]) -> Option<Arc<ActiveBaseObjects>> {
    let envelopes: Vec<Value> = raw_entries
        .iter()
        .filter(|raw| base_schema(raw))
        .filter_map(|raw| serde_json::from_str::<Value>(raw.get()).ok())
        .collect();
    if envelopes.is_empty() {
        return None;
    }
    let objects = v2::base_objects_from_envelopes(&envelopes);
    if objects.is_empty() {
        return None;
    }
    let cache_key = norn_ir::canonical::domain_hash_hex(b"norn.v2.base_objects/2\0", &envelopes)
        .unwrap_or_else(|_error| crate::cache::sha256_hex(format!("{envelopes:?}").as_bytes()));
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

fn parse_context_objects(context_json: &str) -> Option<Arc<ActiveBaseObjects>> {
    serde_json::from_str::<ContextBaseRaw>(context_json)
        .ok()
        .and_then(|ctx| extract_active_base_from_raw(&ctx.base))
}

pub(crate) fn with_base_context_json<T>(context_json: &str, run: impl FnOnce() -> T) -> T {
    if let Some(index) = crate::authoring::base_packs::foundation_index(context_json) {
        static FOUNDATION: OnceLock<Option<Arc<ActiveBaseObjects>>> = OnceLock::new();
        let active = FOUNDATION.get_or_init(|| extract_active_base_from_raw(&index.entries));
        return with_active_base(active.clone(), run);
    }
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
    let active = parse_context_objects(context_json);
    if let Ok(mut guard) = base_objects_cache().lock() {
        if guard.len() >= MAX_BASE_OBJECT_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, active.clone());
    }
    with_active_base(active, run)
}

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
        if base_schema(raw) {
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

pub(super) fn base_objects_cache_key() -> Option<String> {
    ACTIVE_BASE_OBJECTS.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|active| active.cache_key.clone())
    })
}

fn current_v2_options(timezone: Option<&str>) -> v2::Options {
    let base_objects = ACTIVE_BASE_OBJECTS.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or_default(|active| active.objects.clone())
    });
    v2::Options {
        timezone: timezone.map(str::to_owned),
        base_objects,
        ..v2::Options::default()
    }
}

pub(super) fn partition<'a>(
    program: &AuthoringProgram,
    roots: &[&'a str],
) -> (Vec<&'a str>, Vec<&'a str>) {
    roots
        .iter()
        .copied()
        .partition(|vpath| v2::is_v2_module(program, vpath))
}

pub(super) fn compile(
    program: &AuthoringProgram,
    roots: &[&str],
    source_paths: &BTreeMap<String, String>,
    scope: &BTreeMap<String, String>,
    timezone: Option<&str>,
    sink: &mut ArtifactSink<'_>,
) -> Result<Vec<Value>, AuthoringFailure> {
    let io = |err: norn_authoring::AuthoringError| AuthoringFailure::Io(err.to_string());
    let display = |vpath: &str| {
        let relative = vpath.trim_start_matches('/');
        source_paths
            .get(&format!("/{relative}"))
            .map_or_else(|| relative.to_owned(), Clone::clone)
    };
    let mut ordered: Vec<&str> = roots.to_vec();
    ordered.sort_by_cached_key(|vpath| (display(vpath), *vpath));
    let Some(first) = ordered.first() else {
        return Ok(Vec::new());
    };
    let source_path = display(first);
    let compiler = current_v2_options(timezone);
    let output = match v2::compile_project(program, &ordered, &compiler).map_err(io)? {
        v2::Outcome::Ok(output) => output,
        v2::Outcome::Err { diagnostics } => {
            let mut by_file: BTreeMap<_, Vec<_>> = BTreeMap::new();
            for diagnostic in &diagnostics {
                by_file
                    .entry(diagnostic.source_file.as_deref())
                    .or_default()
                    .push(diagnostic);
            }
            return Ok(by_file
                .into_iter()
                .map(|(source, findings)| {
                    let paths = source.as_slice();
                    failure(
                        if paths.is_empty() {
                            ordered.as_slice()
                        } else {
                            paths
                        },
                        &display,
                        &json!(findings),
                    )
                })
                .collect());
        }
    };
    let options = EnvelopeOptions {
        scope: scope.clone(),
        source_path: source_path.clone(),
        registry_package_path: None,
    };
    let artifacts = match v2::envelopes(&output, &options) {
        Ok(artifacts) => artifacts,
        Err(message) => {
            return Ok(vec![failure(
                ordered.as_slice(),
                &display,
                &json!([{ "code": "NORN-V2-ENVELOPE", "message": message }]),
            )]);
        }
    };
    let interfaces = interface_sources(&artifacts, &output.modules, &display);
    for mut artifact in artifacts {
        let declared = synthesized_interface_source(&artifact, &interfaces)
            .map(str::to_owned)
            .or_else(|| declaring_file(&artifact, &output.modules).map(display));
        let path = declared.as_deref().unwrap_or(&source_path);
        if let Some(slot) = artifact.pointer_mut("/provenance/sourcePath") {
            *slot = Value::String(path.to_owned());
        }
        emit_artifact(&artifact, path, sink)?;
    }
    Ok(Vec::new())
}

fn failure(files: &[&str], display: &dyn Fn(&str) -> String, diagnostics: &Value) -> Value {
    let paths: Vec<String> = files.iter().map(|file| display(file)).collect();
    match paths.as_slice() {
        [only] => json!({ "file": only, "diagnostics": diagnostics }),
        _ => json!({ "file": paths.first(), "files": paths, "diagnostics": diagnostics }),
    }
}

fn interface_sources(
    artifacts: &[Value],
    modules: &BTreeMap<String, String>,
    display: &dyn Fn(&str) -> String,
) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for artifact in artifacts {
        let Some(implements) = artifact
            .pointer("/payload/objectType/implements")
            .and_then(Value::as_array)
        else {
            continue;
        };
        let Some(path) = declaring_file(artifact, modules).map(display) else {
            continue;
        };
        for iface in implements.iter().filter_map(Value::as_str) {
            out.entry(iface.to_owned())
                .and_modify(|existing| {
                    if path < *existing {
                        existing.clone_from(&path);
                    }
                })
                .or_insert_with(|| path.clone());
        }
    }
    out
}

fn synthesized_interface_source<'a>(
    artifact: &Value,
    interfaces: &'a BTreeMap<String, String>,
) -> Option<&'a str> {
    if !crate::authoring::base_packs::is_synthesized_entity(artifact) {
        return None;
    }
    artifact
        .pointer("/payload/interface/name")
        .and_then(Value::as_str)
        .and_then(|name| interfaces.get(name))
        .map(String::as_str)
}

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
