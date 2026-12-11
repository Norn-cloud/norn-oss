//! `norn mount`: materialize the caller's NORNFS-1 tree ([`norn_api::nornfs`])
//! as read-only files an agent reads lazily.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use clap::Args;
use norn_api::local_cell::LocalActor;
use norn_api::mcp::Session;
use norn_api::nornfs::{self, Catalog, Skill, Tree};
use norn_api::refusal::Refusal;
use norn_api::scope::ScopeQuery;
use norn_ir::McpTool;
use serde_json::Value;

use crate::authoring::CommandOutput;

use super::pack::PackInput;
use super::{BootFailure, boot_local_cell, format_refusal};

const MAX_INPUT_BYTES: u64 = 4 * 1024 * 1024;
const TOOL_FIELDS: [&str; 5] = [
    "name",
    "title",
    "description",
    "inputSchema",
    "outputSchema",
];

const MOUNT_AFTER_HELP: &str = concat!(
    "Projects what the actor may invoke (the pack's actions and views, decided by its access rules), external MCP catalogs and skills as typed TypeScript stubs.\n",
    "Each stub calls a bridge a codemode runner injects (runtime.d.ts); the server decides every call again.\n",
    "A rerun rewrites changed files and prunes the ones the new tree no longer has; a directory holding other files is refused.\n",
    "Example:\n",
    "  norn mount --source roster.ts --org org_demo --env dev --actor-roles planner --out nornfs\n",
);

#[derive(Debug, Args)]
#[command(after_help = MOUNT_AFTER_HELP)]
pub(crate) struct MountArgs {
    #[arg(
        long,
        conflicts_with = "artifacts",
        required_unless_present = "artifacts",
        help = "Authoring source (`.ts` file or directory) to project."
    )]
    pub(crate) source: Option<PathBuf>,
    #[arg(
        long,
        conflicts_with = "source",
        required_unless_present = "source",
        help = "Compiled JSON artifact file or directory to project."
    )]
    pub(crate) artifacts: Option<PathBuf>,
    #[arg(
        long = "base",
        help = "Base pack(s) (or `std`/`foundation`) installed before the app pack."
    )]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: crate::authoring::base_packs::FoundationArgs,
    #[arg(long, help = "Organization scope (`scope.orgId`), the tree's tenant.")]
    pub(crate) org: String,
    #[arg(long, help = "Environment scope (`scope.environmentId`).")]
    pub(crate) env: String,
    #[arg(long, default_value = "agent", help = "The agent's user id.")]
    pub(crate) actor: String,
    #[arg(
        long = "actor-roles",
        value_delimiter = ',',
        required = true,
        help = "The agent's roles (repeatable or comma-separated); the pack's access rules decide what it may invoke."
    )]
    pub(crate) actor_roles: Vec<String>,
    #[arg(
        long = "mcp",
        help = "An external MCP catalog as <SERVER>=<FILE>, the file a `tools/list` result or a tool array (repeatable)."
    )]
    pub(crate) mcp: Vec<String>,
    #[arg(
        long,
        help = "Directory of skills; each `<name>/SKILL.md` is projected."
    )]
    pub(crate) skills: Option<PathBuf>,
    #[arg(
        long,
        help = "Directory the tree is materialized in: absent, empty or an earlier tree."
    )]
    pub(crate) out: PathBuf,
    #[arg(long, help = "Print the result as JSON.")]
    pub(crate) json: bool,
}

pub(crate) fn execute_mount(args: &MountArgs) -> CommandOutput {
    match mount(args) {
        Ok(output) | Err(output) => output,
    }
}

fn refused(refusal: &Refusal) -> CommandOutput {
    CommandOutput::refused(format_refusal(refusal))
}

fn usage(error: &str) -> CommandOutput {
    CommandOutput::usage_or_io_error(error)
}

fn mount(args: &MountArgs) -> Result<CommandOutput, CommandOutput> {
    let catalog = catalog(args)?;
    let tree = nornfs::project(&catalog).map_err(|refusal| refused(&refusal))?;
    let (written, pruned) = materialize(&args.out, &tree).map_err(|error| usage(&error))?;
    if !args.json {
        return Ok(CommandOutput::ok(format!(
            "nornfs: {} files at {} (cache key {}); {} written, {} pruned",
            tree.files.len(),
            args.out.display(),
            tree.cache_key,
            written.len(),
            pruned.len()
        )));
    }
    let report = serde_json::json!({
        "out": args.out.display().to_string(),
        "cacheKey": tree.cache_key,
        "modelHash": catalog.model_hash,
        "definitionsVersion": catalog.definitions_version,
        "files": tree.files.len(),
        "written": written,
        "pruned": pruned,
    });
    serde_json::to_string_pretty(&report)
        .map(CommandOutput::ok)
        .map_err(|error| usage(&error.to_string()))
}

fn catalog(args: &MountArgs) -> Result<Catalog, CommandOutput> {
    let pack = match (&args.source, &args.artifacts) {
        (Some(source), _) => PackInput::Source(source.clone()),
        (None, Some(artifacts)) => PackInput::Artifacts(artifacts.clone()),
        (None, None) => return Err(usage("specify --source <PATH> or --artifacts <PATH>")),
    };
    let base = crate::authoring::base_packs::expand_foundation_base(
        args.foundation.foundation,
        &args.base,
    );
    let cell = boot_local_cell(&args.org, &args.env, None, None, &base, Some(&pack))
        .map_err(BootFailure::into_output)?;
    let scope = ScopeQuery {
        org_id: Some(args.org.clone()),
        environment_id: Some(args.env.clone()),
    };
    let actor = LocalActor::new(args.actor.clone(), args.actor_roles.clone());
    let grants = cell
        .nornfs_grants(&scope, Some(&actor))
        .map_err(|refusal| refused(&refusal))?;
    let mut catalog = Catalog::of(args.org.clone(), args.actor_roles.clone(), grants);
    let sessions = mcp_sessions(&args.mcp)?;
    let (tools, digest) = nornfs::mcp_catalog(&sessions).map_err(|refusal| refused(&refusal))?;
    catalog.callables.extend(tools);
    catalog.mcp_catalog_digest = digest;
    catalog.skills = skills(args.skills.as_deref()).map_err(|error| usage(&error))?;
    Ok(catalog)
}

fn mcp_sessions(specs: &[String]) -> Result<BTreeMap<String, Session>, CommandOutput> {
    let mut sessions = BTreeMap::new();
    for spec in specs {
        let (server, session) = mcp_session(spec).map_err(|error| usage(&error))?;
        if sessions.insert(server.clone(), session).is_some() {
            return Err(usage(&format!("--mcp names the server {server} twice")));
        }
    }
    Ok(sessions)
}

fn mcp_session(spec: &str) -> Result<(String, Session), String> {
    let (server, path) = spec
        .split_once('=')
        .ok_or_else(|| format!("--mcp {spec}: expected <SERVER>=<FILE>"))?;
    nornfs::segment(server).map_err(|refusal| refusal.explanation)?;
    let document: Value = serde_json::from_str(&read_bounded(Path::new(path))?)
        .map_err(|error| format!("{path}: {error}"))?;
    let entries = document
        .get("tools")
        .unwrap_or(&document)
        .as_array()
        .ok_or_else(|| format!("{path}: expected a tools/list result or a tool array"))?;
    let tools = entries
        .iter()
        .map(tool)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("{path}: {error}"))?;
    let session = Session::new(tools, server)
        .map_err(|refusal| format!("{path}: {}", refusal.explanation))?;
    Ok((server.to_owned(), session))
}

/// The tool's modelled members; a missing description falls back to its title or name.
fn tool(entry: &Value) -> Result<McpTool, serde_json::Error> {
    let mut fields: serde_json::Map<String, Value> = TOOL_FIELDS
        .iter()
        .filter_map(|field| {
            entry
                .get(*field)
                .map(|value| ((*field).to_owned(), value.clone()))
        })
        .collect();
    if !fields.contains_key("description")
        && let Some(fallback) = entry.get("title").or_else(|| entry.get("name"))
    {
        fields.insert("description".to_owned(), fallback.clone());
    }
    serde_json::from_value(Value::Object(fields))
}

fn skills(dir: Option<&Path>) -> Result<Vec<Skill>, String> {
    let Some(dir) = dir else {
        return Ok(Vec::new());
    };
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).map_err(io(dir))? {
        let entry = entry.map_err(io(dir))?;
        let file = entry.path().join("SKILL.md");
        if !entry.file_type().map_err(io(dir))?.is_dir()
            || !std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file())
        {
            continue;
        }
        let name = entry.file_name().into_string().map_err(|raw| {
            format!(
                "{}: skill name {} is not UTF-8",
                dir.display(),
                raw.display()
            )
        })?;
        found.insert(name, read_bounded(&file)?);
    }
    Ok(found
        .into_iter()
        .map(|(name, body)| Skill { name, body })
        .collect())
}

fn io(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |error| format!("{}: {error}", path.display())
}

fn read_bounded(path: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path).map_err(io(path))?;
    if !meta.is_file() || meta.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "{}: expected a regular file of at most 4 MiB",
            path.display()
        ));
    }
    std::fs::read_to_string(path).map_err(io(path))
}

/// Write `tree` under `out`, pruning what an earlier tree there listed and
/// this one does not; the manifest is written last.
fn materialize(out: &Path, tree: &Tree) -> Result<(Vec<String>, Vec<String>), String> {
    let mut pruned = Vec::new();
    for path in previous_files(out)? {
        if !tree.files.contains_key(&path) {
            prune(out, &path)?;
            pruned.push(path);
        }
    }
    let mut written = Vec::new();
    let (manifest, stubs): (Vec<_>, Vec<_>) = tree
        .files
        .iter()
        .partition(|(path, _)| path.as_str() == nornfs::MANIFEST);
    for (path, text) in stubs.into_iter().chain(manifest) {
        if write(out, path, text)? {
            written.push(path.clone());
        }
    }
    Ok((written, pruned))
}

fn previous_files(out: &Path) -> Result<Vec<String>, String> {
    match std::fs::symlink_metadata(out) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!("{}: symlinks are refused", out.display()));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io(out)(error)),
    }
    let mut entries = std::fs::read_dir(out).map_err(io(out))?;
    if entries.next().is_none() {
        return Ok(Vec::new());
    }
    let manifest = out.join(nornfs::MANIFEST);
    if !std::fs::symlink_metadata(&manifest).is_ok_and(|meta| meta.is_file()) {
        return Err(format!(
            "{}: holds files that are not a nornfs tree; choose an empty directory",
            out.display()
        ));
    }
    nornfs::manifest_files(&read_bounded(&manifest)?).map_err(|refusal| refusal.explanation)
}

/// `relative` under `out`, refused when it is unsafe or passes through a symlink.
fn confined(out: &Path, relative: &str) -> Result<PathBuf, String> {
    nornfs::relative_path(relative).map_err(|refusal| refusal.explanation)?;
    let mut target = out.to_path_buf();
    for part in relative.split('/') {
        target.push(part);
        if std::fs::symlink_metadata(&target).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(format!("{}: symlinks are refused", target.display()));
        }
    }
    Ok(target)
}

fn remove_file(target: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(target) {
        Ok(meta) if meta.is_file() => std::fs::remove_file(target).map_err(io(target)),
        Ok(_) => Err(format!("{}: not a regular file", target.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io(target)(error)),
    }
}

fn prune(out: &Path, relative: &str) -> Result<(), String> {
    let target = confined(out, relative)?;
    remove_file(&target)?;
    let mut dir = target.parent();
    while let Some(parent) = dir.filter(|parent| *parent != out) {
        if std::fs::remove_dir(parent).is_err() {
            break;
        }
        dir = parent.parent();
    }
    Ok(())
}

/// Write one file read-only; `false` when it already holds `text`, which is
/// sealed read-only again.
fn write(out: &Path, relative: &str, text: &str) -> Result<bool, String> {
    let target = confined(out, relative)?;
    if std::fs::read_to_string(&target).is_ok_and(|current| current == text) {
        seal(&target)?;
        return Ok(false);
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(io(parent))?;
    }
    remove_file(&target)?;
    std::fs::write(&target, text).map_err(io(&target))?;
    seal(&target)?;
    Ok(true)
}

#[cfg(unix)]
fn seal(target: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o444)).map_err(io(target))
}

#[cfg(not(unix))]
fn seal(_target: &Path) -> Result<(), String> {
    Ok(())
}
