//! `norn i18n`: self-hosted GT-compatible localization CLI (`LEXICON-1`).
//!
//! - `norn i18n extract`: scans admitted V2 definitions (objects, properties,
//!   enum values, actions, views, refusals) and `<T>` UI call sites, then
//!   deterministically emits/updates typed TypeScript `Norn.lexicon(...)` source.
//! - `norn i18n sync`: fills missing or stale locale entries via a pluggable
//!   [`render::TranslationProvider`], strictly honoring `GlossaryLock`
//!   (`DoNotTranslate` / `Fixed`), marking new entries `needs_review`, and
//!   checking the resulting pack in memory before the lexicon file is written:
//!   a refused lexicon is never written.

mod context;
mod render;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use norn_authoring::v2::{self, LexiconDecl, LexiconLayer, Output, Payload};
use norn_authoring::{AuthoringProgram, BoundedVfs, EnvelopeOptions, Profile};
use norn_ir::v2::ty::CoreType;
use norn_ir::{LabelEntry, LabelReview, LabelTarget, LocaleText};
use serde_json::json;

use self::render::{
    DeterministicOfflineProvider, TranslationProvider, TranslationRequest, enforce_glossary_locks,
    humanize_identifier, lookup_locale_ci, parse_layer_flag, render_lexicon_ts, scan_t_call_sites,
    upsert_locale_ci,
};

const MAX_SCAN_DEPTH: usize = 32;
const MAX_SCAN_FILES: usize = 4_096;

/// Arguments for `norn i18n`.
#[derive(Debug, Args)]
pub(crate) struct I18nArgs {
    #[command(subcommand)]
    pub(crate) command: I18nCommand,
}

impl I18nArgs {
    /// Whether the invoked subcommand expects JSON output.
    pub(crate) const fn wants_json(&self) -> bool {
        match &self.command {
            I18nCommand::Extract(args) => args.output.json,
            I18nCommand::Sync(args) => args.output.json,
        }
    }
}

/// Shared JSON output flag for `norn i18n` subcommands.
#[derive(Debug, Args, Default)]
pub(crate) struct I18nOutputArgs {
    /// Print machine-readable JSON output.
    #[arg(long)]
    pub(crate) json: bool,
}

/// Optional target overrides for `norn i18n extract`.
#[derive(Debug, Args, Default)]
pub(crate) struct ExtractTargetArgs {
    /// Output `.ts` path for emitted `Norn.lexicon(...)` source (defaults to `<source>/lexicon.ts`).
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    /// Qualified lexicon id (defaults to `<namespace>.lexicon`).
    #[arg(long)]
    pub(crate) id: Option<String>,
}

/// Subcommands under `norn i18n`.
#[derive(Debug, Subcommand)]
pub(crate) enum I18nCommand {
    /// Scan V2 definitions and `<T>` UI call sites and emit/update typed `Norn.lexicon(...)` TypeScript source.
    Extract(ExtractArgs),
    /// Fill missing/stale lexicon entries via a translation provider, honoring glossary locks, and run `norn check`.
    Sync(SyncArgs),
}

/// Arguments for `norn i18n extract`.
#[derive(Debug, Args)]
pub(crate) struct ExtractArgs {
    /// V2 TypeScript source file or directory to scan.
    #[arg(long, default_value = ".")]
    pub(crate) source: PathBuf,
    /// Optional UI directory or file to scan for `<T>` call sites.
    #[arg(long)]
    pub(crate) ui: Option<PathBuf>,
    #[command(flatten)]
    pub(crate) target: ExtractTargetArgs,
    /// Source BCP 47 locale tag for extracted default labels.
    #[arg(long, default_value = "en")]
    pub(crate) default_locale: String,
    /// Lexicon layer (`base`, `industry`, or `tenant`).
    #[arg(long)]
    pub(crate) layer: Option<String>,
    /// Preview generated TypeScript without writing to disk.
    #[arg(long)]
    pub(crate) dry_run: bool,
    #[command(flatten)]
    pub(crate) output: I18nOutputArgs,
}

/// Arguments for `norn i18n sync`.
#[derive(Debug, Args)]
pub(crate) struct SyncArgs {
    /// V2 TypeScript source file or directory containing definitions and `Norn.lexicon(...)`.
    #[arg(long, default_value = ".")]
    pub(crate) source: PathBuf,
    /// Target lexicon `.ts` file to update (auto-detected under `--source` when omitted).
    #[arg(long)]
    pub(crate) lexicon: Option<PathBuf>,
    /// Target BCP 47 locale(s) to sync (defaults to `requiredLocales` declared on the lexicon).
    #[arg(long)]
    pub(crate) locale: Vec<String>,
    /// Reference BCP 47 locale tag to translate from.
    #[arg(long, default_value = "en")]
    pub(crate) source_locale: String,
    /// Preview synced lexicon without writing to disk.
    #[arg(long)]
    pub(crate) dry_run: bool,
    #[command(flatten)]
    pub(crate) output: I18nOutputArgs,
}

/// Dispatch `norn i18n`.
///
/// # Errors
/// Returns a human-readable error if extraction, translation, glossary lock
/// validation, or `norn check` fails.
pub(crate) fn execute(args: &I18nArgs) -> Result<(String, bool), String> {
    match &args.command {
        I18nCommand::Extract(extract) => run_extract(extract),
        I18nCommand::Sync(sync) => run_sync_with_provider(sync, &DeterministicOfflineProvider),
    }
}

fn run_extract(args: &ExtractArgs) -> Result<(String, bool), String> {
    if !norn_ir::labels::is_valid_locale_tag(&args.default_locale) {
        return Err(format!(
            "{:?} is not a valid BCP 47 locale tag",
            args.default_locale
        ));
    }
    let layer = args.layer.as_deref().map(parse_layer_flag).transpose()?;
    let out_path = resolve_extract_output(&args.source, args.target.out.as_deref());
    let existing = out_path.try_exists().map_err(|err| err.to_string())?;
    let compiled = compile_v2_source_tree(&args.source, existing.then_some(&out_path))?;
    let selected = if existing {
        Some(locate_lexicon(&compiled, Some(&out_path))?)
    } else {
        None
    };
    let expected = selected
        .as_ref()
        .and_then(|(path, _)| compiled.sources.get(path));
    let ui_root = args.ui.as_deref().unwrap_or(&args.source);
    let ui_files = collect_files(ui_root, true)?;
    let mut decl = build_extracted_lexicon(
        &compiled.outputs,
        &ui_files,
        &args.default_locale,
        args.target.id.as_deref(),
        layer,
        selected.map(|(_, decl)| decl),
    )?;
    decl.entries.sort_by_key(|entry| entry.target.key());
    let rendered = render_lexicon_ts(&decl);
    if !matches!(
        v2::compile_source("/lexicon.ts", &rendered, &v2::Options::default())
            .map_err(|err| err.to_string())?,
        v2::Outcome::Ok(_)
    ) {
        return Err(format!("cannot compile extracted lexicon {:?}", decl.id));
    }
    if !args.dry_run {
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        write_catalog(&out_path, expected.map(String::as_str), &rendered)?;
    }
    if args.output.json {
        let doc = json!({
            "command": "i18n.extract",
            "dryRun": args.dry_run,
            "outputPath": out_path.display().to_string(),
            "lexiconId": decl.id,
            "layer": decl.layer.as_str(),
            "entryCount": decl.entries.len(),
            "rendered": rendered,
        });
        Ok((
            serde_json::to_string_pretty(&doc).map_err(|err| err.to_string())?,
            true,
        ))
    } else if args.dry_run {
        Ok((rendered, true))
    } else {
        Ok((
            format!(
                "norn i18n extract: wrote {} entries to {}",
                decl.entries.len(),
                out_path.display()
            ),
            true,
        ))
    }
}

fn run_sync_with_provider(
    args: &SyncArgs,
    provider: &dyn TranslationProvider,
) -> Result<(String, bool), String> {
    if !norn_ir::labels::is_valid_locale_tag(&args.source_locale) {
        return Err(format!(
            "{:?} is not a valid BCP 47 locale tag",
            args.source_locale
        ));
    }
    for locale in &args.locale {
        if !norn_ir::labels::is_valid_locale_tag(locale) {
            return Err(format!("{locale:?} is not a valid BCP 47 locale tag"));
        }
    }
    let compiled = compile_v2_source_tree(&args.source, args.lexicon.as_deref())?;
    let (lexicon_vpath, mut decl) = locate_lexicon(&compiled, args.lexicon.as_deref())?;
    let target_locales: Vec<String> = if args.locale.is_empty() {
        decl.required_locales.clone()
    } else {
        let mut seen: BTreeSet<String> = decl
            .required_locales
            .iter()
            .map(|tag| tag.to_ascii_lowercase())
            .collect();
        for tag in &args.locale {
            if seen.insert(tag.to_ascii_lowercase()) {
                decl.required_locales.push(tag.clone());
            }
        }
        args.locale.clone()
    };
    if target_locales.is_empty() {
        return Err(
            "no target locales specified; pass --locale <bcp47> or declare requiredLocales"
                .to_owned(),
        );
    }
    let mut updated_count = 0usize;
    let glossary = decl.glossary.clone();
    for entry in &mut decl.entries {
        let Some(source_text) = lookup_locale_ci(&entry.label.0, &args.source_locale).cloned()
        else {
            continue;
        };
        let target_key = entry.target.key();
        for target_locale in &target_locales {
            if target_locale.eq_ignore_ascii_case(&args.source_locale) {
                continue;
            }
            let existing = lookup_locale_ci(&entry.label.0, target_locale).map(String::as_str);
            if existing.is_some_and(|val| !val.trim().is_empty()) {
                continue;
            }
            let translated = provider.translate(&TranslationRequest {
                target_key: &target_key,
                source_locale: &args.source_locale,
                target_locale,
                source_text: &source_text,
                glossary: &glossary,
            })?;
            enforce_glossary_locks(&source_text, &translated, target_locale, &glossary)?;
            upsert_locale_ci(&mut entry.label.0, target_locale.clone(), translated);
            upsert_locale_ci(
                &mut entry.review,
                target_locale.clone(),
                LabelReview::NeedsReview,
            );
            updated_count = updated_count.saturating_add(1);
        }
    }
    decl.entries.sort_by_key(|entry| entry.target.key());
    let rendered = render_lexicon_ts(&decl);
    let out_path = compiled
        .real_paths
        .get(&lexicon_vpath)
        .ok_or("missing lexicon path")?;
    let expected = compiled
        .sources
        .get(&lexicon_vpath)
        .ok_or("missing lexicon source")?;
    let (check_admitted, check_diagnostics) =
        check_synced_pack(&compiled, &lexicon_vpath, &rendered)?;
    let written = check_admitted && !args.dry_run;
    if written {
        write_catalog(out_path, Some(expected), &rendered)?;
    }
    if args.output.json {
        let doc = json!({
            "command": "i18n.sync",
            "dryRun": args.dry_run,
            "written": written,
            "lexiconPath": out_path.display().to_string(),
            "lexiconId": decl.id,
            "locales": target_locales,
            "updatedEntries": updated_count,
            "checkAdmitted": check_admitted,
            "checkDiagnostics": check_diagnostics,
            "rendered": rendered,
        });
        Ok((
            serde_json::to_string_pretty(&doc).map_err(|err| err.to_string())?,
            check_admitted,
        ))
    } else if args.dry_run {
        Ok((rendered, check_admitted))
    } else {
        Ok((
            if written {
                format!(
                    "norn i18n sync: updated {updated_count} entries in {} (check=admitted)",
                    out_path.display()
                )
            } else {
                format!(
                    "norn i18n sync: norn check refused the synced lexicon; {} was not written: {check_diagnostics}",
                    out_path.display()
                )
            },
            check_admitted,
        ))
    }
}

struct CompiledV2Tree {
    project: context::Project,
    sources: BTreeMap<String, String>,
    real_paths: BTreeMap<String, PathBuf>,
    outputs: Vec<(String, Output)>,
}

fn write_catalog(path: &Path, expected: Option<&str>, rendered: &str) -> Result<(), String> {
    let current = match std::fs::read_to_string(path) {
        Ok(content) => Some(content),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(format!("read {}: {err}", path.display())),
    };
    if current.as_deref() != expected {
        return Err(format!(
            "{} changed during translation; retry with the updated file",
            path.display()
        ));
    }
    crate::authoring::write_file_atomic(path, rendered)
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    path.canonicalize()
        .map_err(|err| format!("resolve {}: {err}", path.display()))
}

fn compile_v2_source_tree(source: &Path, catalog: Option<&Path>) -> Result<CompiledV2Tree, String> {
    let resolved = canonical(source)?;
    let source = resolved.as_path();
    let mut project = context::check_context(source)?;
    if source.is_dir() {
        let default_catalog = source.join("lexicon.ts");
        if default_catalog.is_file() && !project.roots.contains(&default_catalog) {
            project.roots.push(default_catalog);
        }
    }
    let mut ts_files = Vec::new();
    for dir in &project.roots {
        ts_files.extend(collect_files(dir, false)?);
    }
    ts_files.sort();
    ts_files.dedup();
    if ts_files.len() > MAX_SCAN_FILES {
        return Err(format!("scan exceeds {MAX_SCAN_FILES} files"));
    }
    if let Some(path) = catalog {
        let file = canonical(path)?;
        if !ts_files.contains(&file) {
            ts_files.push(file);
        }
    }
    if ts_files.is_empty() {
        return Err(format!("no .ts files found under {}", source.display()));
    }
    let base_dir = if source.is_file() {
        source.parent().unwrap_or_else(|| Path::new("."))
    } else {
        source
    };
    let mut vfs = BoundedVfs::default();
    let mut vpaths = Vec::new();
    let mut sources = BTreeMap::new();
    let mut real_paths = BTreeMap::new();
    for file in ts_files {
        let text = std::fs::read_to_string(&file)
            .map_err(|err| format!("read {}: {err}", file.display()))?;
        let rel = file
            .strip_prefix(base_dir)
            .unwrap_or_else(|_| Path::new("__external_lexicon.ts"));
        let vpath_raw = format!("/{}", rel.to_string_lossy().replace('\\', "/"));
        let vpath = vfs
            .add_file(&vpath_raw, &text)
            .map_err(|err| err.to_string())?;
        sources.insert(vpath.clone(), text);
        real_paths.insert(vpath.clone(), file);
        vpaths.push(vpath);
    }
    let roots: Vec<&str> = vpaths.iter().map(String::as_str).collect();
    let profile = Profile::load().map_err(|err| err.to_string())?;
    let program = AuthoringProgram::new(vfs, &roots, profile).map_err(|err| err.to_string())?;
    let v2_roots: Vec<&str> = roots
        .into_iter()
        .filter(|path| v2::is_v2_module(&program, path))
        .collect();
    if v2_roots.is_empty() {
        return Err(format!(
            "no @norn/authoring/v2 modules found under {}",
            source.display()
        ));
    }
    let opts = &project.options;
    let mut outputs = Vec::new();
    for group in v2::module_groups(&program, &v2_roots).map_err(|err| err.to_string())? {
        let files: Vec<&str> = group.iter().map(String::as_str).collect();
        let first = files.first().copied().unwrap_or_default().to_owned();
        let outcome = match files.as_slice() {
            [only] => v2::compile_program(&program, only, opts),
            _ => v2::compile_program_graph(&program, &files, opts),
        }
        .map_err(|err| err.to_string())?;
        match outcome {
            v2::Outcome::Ok(output) => outputs.push((first, *output)),
            v2::Outcome::Err { diagnostics } => {
                let messages = diagnostics
                    .iter()
                    .map(|d| format!("{}: {}", d.code, d.message))
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(format!("v2 compile error in {first}: {messages}"));
            }
        }
    }
    Ok(CompiledV2Tree {
        project,
        sources,
        real_paths,
        outputs,
    })
}

fn build_extracted_lexicon(
    outputs: &[(String, Output)],
    ui_files: &[PathBuf],
    default_locale: &str,
    id_override: Option<&str>,
    layer: Option<LexiconLayer>,
    existing_lexicon: Option<LexiconDecl>,
) -> Result<LexiconDecl, String> {
    let mut first_namespace: Option<String> = None;
    let mut first_version: Option<String> = None;
    let mut extracted_defaults: BTreeMap<LabelTarget, String> = BTreeMap::new();

    for (_, output) in outputs {
        for def in &output.definitions {
            match &def.payload {
                Payload::Domain(domain) => {
                    if first_namespace.is_none() {
                        first_namespace = Some(domain.namespace.clone());
                        first_version = Some(domain.version.clone());
                    }
                }
                Payload::Object(object) => {
                    if first_namespace.is_none()
                        && let Some((ns, _)) = object.name.0.rsplit_once('.')
                    {
                        first_namespace = Some(ns.to_owned());
                        first_version = Some(object.version.clone());
                    }
                    extracted_defaults.insert(
                        LabelTarget::ObjectType {
                            object_type: object.name.0.clone(),
                        },
                        humanize_identifier(&object.name.0),
                    );
                    for (prop_id, prop) in &object.properties {
                        extracted_defaults.insert(
                            LabelTarget::Property {
                                object_type: object.name.0.clone(),
                                property: prop_id.clone(),
                            },
                            humanize_identifier(prop_id),
                        );
                        collect_enum_targets(
                            &object.name.0,
                            prop_id,
                            &prop.ty,
                            &mut extracted_defaults,
                        );
                    }
                }
                Payload::ActionDecl(action) => {
                    extracted_defaults.insert(
                        LabelTarget::Action {
                            action_id: action.contract.action_id.clone(),
                        },
                        humanize_identifier(&action.contract.action_id),
                    );
                }
                Payload::Action(contract) => {
                    extracted_defaults.insert(
                        LabelTarget::Action {
                            action_id: contract.action_id.clone(),
                        },
                        humanize_identifier(&contract.action_id),
                    );
                }
                Payload::View(view) => {
                    let ns = view
                        .view_id
                        .rsplit_once('.')
                        .map_or("views", |(prefix, _)| prefix);
                    extracted_defaults.insert(
                        LabelTarget::UiString {
                            namespace: format!("{ns}.views"),
                            content_hash: view.view_id.clone(),
                        },
                        humanize_identifier(&view.view_id),
                    );
                }
                Payload::Refusal(refusal) => {
                    let ns = refusal
                        .code
                        .rsplit_once('.')
                        .map_or("refusals", |(prefix, _)| prefix);
                    extracted_defaults.insert(
                        LabelTarget::UiString {
                            namespace: format!("{ns}.refusals"),
                            content_hash: refusal.code.clone(),
                        },
                        humanize_identifier(&refusal.code),
                    );
                }
                Payload::Lexicon(_)
                | Payload::Rule(_)
                | Payload::Setting(_)
                | Payload::Ledger(_)
                | Payload::Access(_)
                | Payload::NoOverlap(_) => {}
            }
        }
    }

    let default_ui_ns = first_namespace
        .as_deref()
        .map_or_else(|| "ui".to_owned(), |ns| format!("{ns}.ui"));
    for file in ui_files {
        let text = std::fs::read_to_string(file)
            .map_err(|err| format!("read {}: {err}", file.display()))?;
        for site in scan_t_call_sites(&text, &default_ui_ns) {
            extracted_defaults.insert(
                LabelTarget::UiString {
                    namespace: site.namespace,
                    content_hash: site.content_hash,
                },
                site.text,
            );
        }
    }

    let mut by_target: BTreeMap<LabelTarget, LabelEntry> = BTreeMap::new();
    if let Some(existing) = &existing_lexicon {
        for entry in &existing.entries {
            by_target.insert(entry.target.clone(), entry.clone());
        }
    }
    for (target, default_text) in extracted_defaults {
        let entry = by_target
            .entry(target.clone())
            .or_insert_with(|| LabelEntry {
                target,
                label: LocaleText(BTreeMap::new()),
                description: None,
                review: BTreeMap::new(),
                aliases: BTreeMap::new(),
                plural: BTreeMap::new(),
            });
        let has_default = lookup_locale_ci(&entry.label.0, default_locale).is_some();
        if !has_default {
            entry
                .label
                .0
                .insert(default_locale.to_owned(), default_text);
        }
    }

    let namespace = first_namespace.unwrap_or_else(|| "app".to_owned());
    let base = existing_lexicon.unwrap_or_else(|| LexiconDecl {
        id: format!("{namespace}.lexicon"),
        title: format!("{namespace}.lexicon"),
        version: first_version.unwrap_or_else(|| "0.1.0".to_owned()),
        layer: LexiconLayer::Base,
        entries: Vec::new(),
        required_locales: vec![default_locale.to_owned()],
        glossary: Vec::new(),
    });
    let id = id_override.map_or(base.id, |raw| {
        raw.strip_suffix(".labels").unwrap_or(raw).to_owned()
    });
    let title = if id_override.is_some() {
        id.clone()
    } else {
        base.title
    };
    Ok(LexiconDecl {
        id,
        title,
        version: base.version,
        layer: layer.unwrap_or(base.layer),
        entries: by_target.into_values().collect(),
        required_locales: base.required_locales,
        glossary: base.glossary,
    })
}

fn collect_enum_targets(
    object_type: &str,
    property: &str,
    ty: &CoreType,
    out: &mut BTreeMap<LabelTarget, String>,
) {
    let values = match ty {
        CoreType::Enum { values } => Some(values),
        CoreType::Option { inner } => match inner.as_ref() {
            CoreType::Enum { values } => Some(values),
            CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Decimal(_)
            | CoreType::Quantity(_)
            | CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt => None,
        },
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    };
    for value in values.into_iter().flatten() {
        out.insert(
            LabelTarget::EnumValue {
                object_type: object_type.to_owned(),
                property: property.to_owned(),
                value: value.clone(),
            },
            humanize_identifier(value),
        );
    }
}

fn locate_lexicon(
    compiled: &CompiledV2Tree,
    explicit: Option<&Path>,
) -> Result<(String, LexiconDecl), String> {
    let requested = explicit.map(canonical).transpose()?;
    let mut selected = None;
    for (vpath, output) in &compiled.outputs {
        for def in &output.definitions {
            if let Payload::Lexicon(lex) = &def.payload {
                let owner = output.modules.get(&lex.id).unwrap_or(vpath);
                let catalog_path =
                    norn_authoring::normalize_virtual_path(owner).map_err(|err| err.to_string())?;
                if requested.is_some()
                    && compiled.real_paths.get(&catalog_path) != requested.as_ref()
                {
                    continue;
                }
                let mixed = if output.modules.is_empty() {
                    output.definitions.len() != 1
                } else {
                    output
                        .modules
                        .values()
                        .filter(|file| *file == owner)
                        .count()
                        != 1
                };
                if mixed || selected.is_some() {
                    return Err(
                        "select a dedicated module with exactly one Norn.lexicon declaration"
                            .to_owned(),
                    );
                }
                selected = Some((catalog_path, (**lex).clone()));
            }
        }
    }
    selected.ok_or_else(|| "no Norn.lexicon(...) found in the selected source".to_owned())
}

fn check_synced_pack(
    compiled: &CompiledV2Tree,
    lexicon_vpath: &str,
    rendered_lexicon: &str,
) -> Result<(bool, serde_json::Value), String> {
    let context = &compiled.project.context;
    let mut updated_sources = compiled.sources.clone();
    updated_sources.insert(lexicon_vpath.to_owned(), rendered_lexicon.to_owned());
    let mut vfs = BoundedVfs::default();
    let mut vpaths = Vec::new();
    for (vpath, text) in &updated_sources {
        vpaths.push(vfs.add_file(vpath, text).map_err(|err| err.to_string())?);
    }
    let roots: Vec<&str> = vpaths.iter().map(String::as_str).collect();
    let profile = Profile::load().map_err(|err| err.to_string())?;
    let program = AuthoringProgram::new(vfs, &roots, profile).map_err(|err| err.to_string())?;
    let v2_roots: Vec<&str> = roots
        .into_iter()
        .filter(|path| v2::is_v2_module(&program, path))
        .collect();
    let mut artifacts = Vec::new();
    let opts = &compiled.project.options;
    for group in v2::module_groups(&program, &v2_roots).map_err(|err| err.to_string())? {
        let files: Vec<&str> = group.iter().map(String::as_str).collect();
        let outcome = match files.as_slice() {
            [only] => v2::compile_program(&program, only, opts),
            _ => v2::compile_program_graph(&program, &files, opts),
        }
        .map_err(|err| err.to_string())?;
        match outcome {
            v2::Outcome::Ok(output) => {
                let env_opts = EnvelopeOptions {
                    scope: compiled.project.scope.clone(),
                    source_path: files
                        .first()
                        .map_or_else(String::new, |path| path.trim_start_matches('/').to_owned()),
                    ..EnvelopeOptions::default()
                };
                artifacts.extend(v2::envelopes(&output, &env_opts)?);
            }
            v2::Outcome::Err { diagnostics } => {
                let refused = diagnostics
                    .iter()
                    .map(|diagnostic| json!({ "code": diagnostic.code, "message": diagnostic.message }))
                    .collect();
                return Ok((false, serde_json::Value::Array(refused)));
            }
        }
    }
    let artifacts_json = serde_json::to_string(&artifacts).map_err(|err| err.to_string())?;
    let artifacts_json =
        crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(&artifacts_json, context)?;
    let scope = crate::authoring::ExplicitScope {
        org: compiled.project.scope.get("orgId").map(String::as_str),
        env: compiled
            .project
            .scope
            .get("environmentId")
            .map(String::as_str),
    };
    let report = crate::red_team::CheckPolicy::default()
        .with_manifest(compiled.project.strict_anchoring)
        .check(&artifacts_json, context, &scope)?
        .stdout;
    let mut parsed: serde_json::Value =
        serde_json::from_str(&report).map_err(|err| err.to_string())?;
    let admitted = parsed.get("admitted").and_then(serde_json::Value::as_bool) == Some(true);
    let diagnostics = parsed
        .get_mut("diagnostics")
        .map_or(serde_json::Value::Null, serde_json::Value::take);
    Ok((admitted, diagnostics))
}

fn resolve_extract_output(source: &Path, explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if source.is_file() {
        source
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("lexicon.ts")
    } else {
        source.join("lexicon.ts")
    }
}

fn is_matching_ext(path: &Path, include_tsx: bool) -> bool {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("ts") || (include_tsx && ext.eq_ignore_ascii_case("tsx"))
        })
}

fn collect_files(root: &Path, include_tsx: bool) -> Result<Vec<PathBuf>, String> {
    if root.is_file() {
        return Ok(if is_matching_ext(root, include_tsx) {
            vec![root.to_path_buf()]
        } else {
            Vec::new()
        });
    }
    let mut out = Vec::new();
    let mut visited = BTreeSet::new();
    walk_dir(root, 0, include_tsx, &mut visited, &mut out)?;
    out.sort();
    Ok(out)
}

fn walk_dir(
    dir: &Path,
    depth: usize,
    include_tsx: bool,
    visited: &mut BTreeSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    if depth > MAX_SCAN_DEPTH {
        return Err(format!(
            "scan depth exceeds {MAX_SCAN_DEPTH} at {}",
            dir.display()
        ));
    }
    if !visited.insert(dir.to_path_buf()) {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|err| format!("read {}: {err}", dir.display()))?
        .map(|entry| entry.map(|file| file.path()))
        .collect::<Result<_, _>>()
        .map_err(|err| err.to_string())?;
    entries.sort();
    for path in entries {
        let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
            continue;
        };
        if name.starts_with('.') || matches!(name, "node_modules" | "target" | "dist") {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk_dir(&path, depth.saturating_add(1), include_tsx, visited, out)?;
        } else if meta.is_file() && is_matching_ext(&path, include_tsx) {
            if out.len() >= MAX_SCAN_FILES {
                return Err(format!("scan exceeds {MAX_SCAN_FILES} files"));
            }
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_testkit::hegel::generators as gs;

    struct BrokenProvider;
    impl TranslationProvider for BrokenProvider {
        fn translate(&self, _: &TranslationRequest<'_>) -> Result<String, String> {
            Ok("dropped".to_owned())
        }
    }

    #[rustfmt::skip]
    #[test]
    fn checker_lints_lexicons_and_sync_refuses_a_translation_that_drops_a_locked_term() {
        crate::test_support::assert_hegel(3, |tc| {
            let generated = tc.draw(gs::from_regex("edited [a-z]{1,20}"));
            let check = || -> Result<(), Box<dyn std::error::Error>> {
                let root = Path::new(env!("CARGO_MANIFEST_DIR"));
                let ui = include_str!("../../tests/fixtures/i18n/messages.tsx");
                let sites = scan_t_call_sites(ui, "default");
                let actual = sites.iter().map(|s| (&*s.namespace, &*s.content_hash, &*s.text));
                assert!(actual.eq([("nested", "save", "(Save)"), ("good", "real", "Hello")]));
                for code in ["ambiguous_alias", "glossary_violation"] {
                    let dir = tempfile::tempdir()?;
                    let sales = root.join("../../fixtures/authoring_v2/sales/sales.ts");
                    std::fs::copy(sales, dir.path().join("sales.ts"))?;
                    let lexicon = root.join(format!("tests/fixtures/i18n/{code}.ts"));
                    std::fs::write(dir.path().join("norn.json"), r#"{"sources":["sales.ts"]}"#)?;
                    let path = dir.path().join("lexicon.ts");
                    std::fs::copy(lexicon, &path)?;
                    let mut envs = Vec::new();
                    for (_, output) in &compile_v2_source_tree(dir.path(), None)?.outputs {
                        envs.extend(v2::envelopes(output, &EnvelopeOptions::default())?);
                    }
                    let envs = serde_json::to_string(&envs)?;
                    let report = norn_checker_wasm::check_artifact_set_json(&envs, "{}")?;
                    assert!(report.contains(&format!("lexicon.lint.{code}")), "{report}");
                    let sync = SyncArgs {
                        source: dir.path().to_path_buf(),
                        lexicon: None,
                        locale: vec!["ar".to_owned()],
                        source_locale: "en".to_owned(),
                        dry_run: true,
                        output: I18nOutputArgs::default(),
                    };
                    let refused = run_sync_with_provider(&sync, &BrokenProvider).is_err();
                    std::fs::write(&path, generated.as_str())?;
                    assert!(write_catalog(&path, Some("original"), "overwrite").is_err());
                    assert_eq!(std::fs::read_to_string(path)?, generated.as_str());
                    assert_eq!(refused, code == "glossary_violation", "{code}");
                }
                Ok(())
            };
            check().expect("boundary law");
            Ok(())
        });
    }
}
