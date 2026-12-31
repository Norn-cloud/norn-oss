mod fsx;
mod store;
#[cfg(test)]
mod tests;
mod upstream;

use crate::authoring::CommandOutput;
use clap::{Args, Subcommand};
use fsx::Root;
pub(crate) use norn_pack_lock::project_sources;
use norn_pack_lock::{AddRequest, LOCK_FILE, PackKind, Source, apply_update, checked_relative};
use serde_json::json;
use std::path::{Path, PathBuf};
use upstream::Upstream;

pub(crate) struct GitAccess(());

const DEFAULT_REPOSITORY: &str = "Norn-cloud/norn-packs";

#[derive(Debug, Args)]
pub(crate) struct PackArgs {
    #[command(subcommand)]
    command: PackCommand,
    #[arg(
        long,
        global = true,
        default_value = ".",
        help = "Norn project directory holding norn.json and norn-packs.lock.json"
    )]
    project: PathBuf,
}

#[derive(Debug, Args)]
pub(crate) struct AddArgs {
    #[command(flatten)]
    options: AddOptions,
    #[arg(
        long,
        default_value = ".",
        help = "Norn project directory holding norn.json and norn-packs.lock.json"
    )]
    project: PathBuf,
}

impl From<AddArgs> for PackArgs {
    fn from(args: AddArgs) -> Self {
        Self {
            command: PackCommand::Add(args.options),
            project: args.project,
        }
    }
}

#[derive(Debug, Args)]
struct AddOptions {
    #[arg(help = "Pack name in the upstream norn-packs.json index")]
    pack: String,
    #[arg(
            long,
            default_value = DEFAULT_REPOSITORY,
            help = "Upstream: owner/name on GitHub, an https:// URL, a file:// URL, or a path starting with /, ./ or ../"
        )]
    from: String,
    #[arg(
        long = "ref",
        default_value = "main",
        help = "Upstream branch, tag or commit"
    )]
    reference: String,
    #[arg(
        long,
        help = "Directory for the copy, relative to the project (default packs/<pack>)"
    )]
    to: Option<String>,
    #[arg(long, value_name = "NAME", requires_all = ["org", "env"], help = "Start a scoped project in an empty directory and check this first source pack")]
    init: Option<String>,
    #[arg(
        long,
        requires = "init",
        help = "Organization for the new project's local scope"
    )]
    org: Option<String>,
    #[arg(
        long,
        requires = "init",
        help = "Environment for the new project's local scope"
    )]
    env: Option<String>,
}

#[derive(Debug, Subcommand)]
enum PackCommand {
    #[command(
        about = "Copy an upstream pack into this project and lock the upstream files it came from"
    )]
    Add(AddOptions),
    #[command(about = "Show upstream changes since the lock next to the local edits; never writes")]
    Diff {
        #[arg(help = "Locked pack name")]
        pack: String,
        #[arg(
            long = "ref",
            help = "Upstream branch, tag or commit to compare with (default: the locked ref)"
        )]
        reference: Option<String>,
    },
    #[command(
        about = "Stage a three-way merge of upstream changes into the copy; never applies on its own"
    )]
    Update {
        #[arg(help = "Locked pack name")]
        pack: String,
        #[arg(
            long = "ref",
            help = "Upstream branch, tag or commit to merge (default: the locked ref)"
        )]
        reference: Option<String>,
        #[arg(
            long,
            conflicts_with_all = ["reference", "resume"],
            help = "Apply the staged merge to the copy after checking the copy still matches what was staged"
        )]
        write: bool,
        #[arg(
            long = "continue",
            conflicts_with = "reference",
            help = "Re-check the applied update against upstream and record it in the lock"
        )]
        resume: bool,
        #[arg(
            long = "resolved",
            requires = "resume",
            help = "A binary or edit/delete conflict path you resolved by hand (repeat for each)"
        )]
        resolved: Vec<String>,
    },
}

pub(crate) fn execute(args: &PackArgs) -> CommandOutput {
    let result = upstream::cache_root().and_then(|cache| {
        if let PackCommand::Add(options) = &args.command
            && let Some(name) = options.init.as_deref()
        {
            return initialize(&args.project, &cache, name, options);
        }
        let root = store::project_root(&args.project)?;
        match &args.command {
            PackCommand::Add(options) => add(&root, &cache, root.path(), options),
            PackCommand::Diff { pack, reference } => {
                diff(&root, &cache, pack, reference.as_deref())
            }
            PackCommand::Update {
                pack,
                reference,
                write,
                resume,
                resolved,
            } => {
                if *resume {
                    resume_update(&root, &cache, pack, resolved)
                } else if *write {
                    apply_update(&root, pack)
                } else {
                    stage_update(&root, &cache, pack, reference.as_deref())
                }
            }
        }
    });
    match result {
        Ok(text) => CommandOutput::ok(text),
        Err(message) => CommandOutput::usage_or_io_error(&message),
    }
}

fn initialize(
    directory: &Path,
    cache: &Path,
    name: &str,
    options: &AddOptions,
) -> Result<String, String> {
    let org = options.org.as_deref().ok_or("--init requires --org")?;
    let env = options.env.as_deref().ok_or("--init requires --env")?;
    for (flag, value) in [("--init", name), ("--org", org), ("--env", env)] {
        if value.is_empty() || value.trim() != value || value.chars().any(char::is_control) {
            return Err(format!(
                "{flag} needs a nonempty value without surrounding space or control characters"
            ));
        }
    }
    let project = json!({
        "format": "norn-project/1", "name": name, "sources": [],
        "scope": {"orgId": org, "environmentId": env},
        "foundation": true, "strictAnchoring": true,
    });
    let target = options.to.as_deref().unwrap_or("packs");
    checked_relative(target.trim_end_matches('/'))?;
    let top = target.split('/').next().ok_or("missing pack destination")?;
    if top.starts_with('.')
        || [LOCK_FILE, "norn.json"]
            .iter()
            .any(|file| top.eq_ignore_ascii_case(file))
    {
        return Err(format!("invalid first pack destination {top}"));
    }
    Root::stage_project(directory, top, |staged, destination| {
        let added = add(staged, cache, destination, options)?;
        let mut manifest =
            serde_json::to_string_pretty(&project).map_err(|error| error.to_string())?;
        manifest.push('\n');
        staged.write("norn.json", manifest.as_bytes())?;
        let check = crate::run_check_args_confined(&crate::CheckArgs::default(), staged.path());
        if check.exit_code != 0 {
            return Err(format!(
                "first pack failed project admission\n{}{}",
                check.stderr, check.stdout
            ));
        }
        Ok(format!("initialized {name} for {org}/{env}\n{added}"))
    })
}

fn fetch<'a>(
    root: &'a Root,
    cache: &'a Path,
) -> impl FnOnce(&Source) -> Result<Upstream, String> + 'a {
    |source| Upstream::fetch(cache, source, root.path())
}

fn add(root: &Root, cache: &Path, project: &Path, options: &AddOptions) -> Result<String, String> {
    let request = AddRequest {
        pack: &options.pack,
        from: &options.from,
        reference: &options.reference,
        to: options.to.as_deref(),
        required_kind: options.init.as_ref().map(|_| PackKind::SourceV2),
    };
    let fetch = |source: &Source| Upstream::fetch(cache, source, project);
    norn_pack_lock::add(root, fetch, project, request)
}

fn diff(root: &Root, cache: &Path, pack: &str, reference: Option<&str>) -> Result<String, String> {
    norn_pack_lock::diff(root, fetch(root, cache), pack, reference)
}

fn stage_update(
    root: &Root,
    cache: &Path,
    pack: &str,
    reference: Option<&str>,
) -> Result<String, String> {
    norn_pack_lock::stage_update(root, fetch(root, cache), pack, reference)
}

fn resume_update(
    root: &Root,
    cache: &Path,
    pack: &str,
    resolved: &[String],
) -> Result<String, String> {
    norn_pack_lock::resume_update(root, fetch(root, cache), pack, resolved)
}
