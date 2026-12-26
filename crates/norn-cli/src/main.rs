use std::io::{Read as _, Write as _};
mod authoring;
mod cache;
mod cell;
mod cell_ops;
mod cell_render;
mod cell_source;
mod check_grades;
mod check_render;
#[cfg(test)]
mod cli_contract;
mod companion_file;
mod explain;
mod explain_support;
mod host_tools;
mod introspect;
mod local;
mod mcp;
mod mcp_tools;
mod osi_cmd;
mod pack_lock;
mod red_team;
#[cfg(test)]
mod structural_duplicates_tests;
use clap::{Args, Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[cfg(target_os = "linux")]
const _: &str = env!(
    "JEMALLOC_SYS_WITH_MALLOC_CONF",
    "build with the repository's .cargo/config.toml, which sets how freed memory is returned"
);

const MAX_TREE_DEPTH: usize = 64;
const MAX_TREE_FILES: usize = 10_000;
const MAX_TREE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Parser)]
#[command(
    name = "norn",
    version,
    about = "Norn compiler, checker, local cell, and pack CLI"
)]
pub(crate) struct Cli {
    #[command(flatten)]
    cache: cache::CacheArgs,
    #[doc = " Print stage durations and cache statistics to stderr."]
    #[arg(long, global = true)]
    timings: bool,
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CheckArgs {
    #[command(flatten)]
    pub(crate) artifact_input: CheckArtifactArgs,
    #[command(flatten)]
    pub(crate) source_input: CheckSourceArgs,
    #[command(flatten)]
    pub(crate) scope: CheckScopeArgs,
    #[doc = " Refuse artifact sets that violate capability-gated L1/L2 admission or strict domain anchoring."]
    #[arg(long)]
    pub(crate) strict_anchoring: bool,
    #[command(flatten)]
    pub(crate) output: CheckOutputArgs,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CheckOutputArgs {
    #[doc = " Output format: concise `text`, minimal `compact` JSON, or the lossless checker `json` report."]
    #[arg(long, value_enum, default_value_t = check_render::CheckFormat::Text)]
    pub(crate) format: check_render::CheckFormat,
    #[doc = " Print the lossless checker JSON report (same as `--format json`)."]
    #[arg(long, conflicts_with = "format")]
    pub(crate) json: bool,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CheckScopeArgs {
    #[doc = " Explicit organization scope (`scope.orgId`; pair with `--env`, or omit both to use `norn.json` scope)."]
    #[arg(long, requires = "env")]
    pub(crate) org: Option<String>,
    #[doc = " Explicit environment scope (`scope.environmentId`; pair with `--org`, or omit both to use `norn.json` scope)."]
    #[arg(long, requires = "org")]
    pub(crate) env: Option<String>,
    #[doc = " Deprecated no-op: governed or sensitive entity types without an explicit `norn.read` policy are now always refused during shared admission."]
    #[arg(long)]
    pub(crate) forbid_unscoped_reads: bool,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CheckSourceArgs {
    #[doc = " `TypeScript` (`.ts`, `.tsx`) authoring file or directory to compile and check in-process."]
    #[arg(long, conflicts_with = "artifacts")]
    pub(crate) source: Option<PathBuf>,
    #[doc = " Promote `NORN-AUTHORING-UNSAFE-ZEN` warnings to hard errors when compiling `--source`."]
    #[arg(long, requires = "source")]
    pub(crate) forbid_unsafe_zen: bool,
    #[doc = " Optional path to `tools/norn-ts` containing pinned `node_modules/effect`."]
    #[arg(long, requires = "source")]
    pub(crate) tool_root: Option<PathBuf>,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CheckArtifactArgs {
    #[doc = " JSON artifact array file, or a directory of `*.json` artifact envelopes (recursive, bounded, symlink-free)."]
    #[arg(long, conflicts_with = "source")]
    pub(crate) artifacts: Option<PathBuf>,
    #[doc = " Checker context JSON (registry, base and tenant layers); optional when `--org`/`--env` or `norn.json` scope is known."]
    #[arg(long)]
    pub(crate) context: Option<PathBuf>,
    #[doc = " Repeatable base pack path (artifact JSON file, JSON artifact directory, `.ts` authoring source, or `std`/`foundation`) merged into `context.base`."]
    #[arg(long)]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: authoring::base_packs::FoundationArgs,
    #[doc = " Refuse artifact sets with unwaived non-trivial `STRUCT-FP-1` duplicate Objects."]
    #[arg(long)]
    pub(crate) forbid_structural_duplicates: bool,
}

impl CheckArgs {
    pub(crate) const fn output_format(&self) -> check_render::CheckFormat {
        if self.output.json {
            check_render::CheckFormat::Json
        } else {
            self.output.format
        }
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    #[doc = " Explain an action, law or concept through the shared checker."]
    Explain(explain::ExplainArgs),
    #[doc = " Serve bounded read-only authoring tools over MCP stdio."]
    Mcp,
    #[doc = " Plan and apply hosted packs, back up or restore local SQLite cells, and verify proofs."]
    Cell(cell::CellArgs),
    #[doc = " Compile typed `TypeScript` (`@norn/authoring` or `/v2` Core) sources to canonical JSON IR."]
    Compile(authoring::CompileArgs),
    #[doc = " Format typed `TypeScript` (`.ts`, `.tsx`) authoring sources in-process."]
    Fmt(authoring::FmtArgs),
    #[doc = " Draft an evidence-backed `@norn/authoring/v2` module from sampled brownfield data."]
    Introspect(introspect::IntrospectArgs),
    #[doc = " Check a `TypeScript` authoring file against the `norn-effect` profile."]
    Profile(authoring::ProfileArgs),
    #[doc = " Compile standalone `Norn.question` declarations from a `TypeScript` module."]
    Question(authoring::QuestionArgs),
    #[doc = " Compile standalone `Norn.dashboard` declarations from a `TypeScript` module."]
    Dashboard(authoring::DashboardArgs),
    #[command(
        about = "Copy upstream packs into this project and merge later upstream changes into the copy"
    )]
    Pack(pack_lock::PackArgs),
    #[doc = " Copy an upstream pack into this project and lock its source."]
    Add(pack_lock::AddArgs),
    #[doc = " Run declarative scenario suites against an isolated in-memory local cell."]
    #[cfg(feature = "scenarios")]
    Test(local::TestArgs),
    #[doc = " Run a loopback-only local HTTP/1.1 development cell."]
    Dev(local::DevArgs),
    #[command(
        about = "Run a durable self-hosted cell with stable token or host-JWT auth, health probes and graceful shutdown."
    )]
    Serve(Box<local::ServeArgs>),
    #[command(
        about = "Perform one governed action against a local dev cell (SQLite file or in memory)."
    )]
    Perform(local::PerformArgs),
    #[doc = " List the available human operations and their input schemas."]
    #[command(
        long_about = "List the available human operations and their input schemas. Returns tools and a catalogDigest, with at most 32 tools per page. Follow nextCursor using --cursor until it is absent. A cursor is bound to this working directory and catalog; restart without it after a revision. Only installed backends appear; discovery never installs definitions."
    )]
    Capabilities {
        #[doc = " Opaque nextCursor from the preceding catalog page; omit to start discovery."]
        #[arg(long)]
        cursor: Option<String>,
    },
    #[doc = " Check a JSON artifact array or native authoring source using the shared checker and resource limits."]
    #[command(
        long_about = "Check all sources in the nearest norn.json project, a specific TypeScript target (--source) or compiled JSON (--artifacts) without installing it. Project layout checks also apply to explicit targets. Set --org and --env together or use norn.json scope. Compiled artifacts also accept --context. Add --foundation or --base for dependencies. Use --format compact for concise JSON or --json for the full report."
    )]
    Check(CheckArgs),
    #[doc = " Print generated core IR and checker `OpenAPI` components."]
    Openapi,
    #[doc = " Export, import, or scaffold OSI 0.1.1 and Apache Ossie 0.2.0 semantic models."]
    Osi(osi_cmd::OsiArgs),
    #[doc = " Print the HOST-TREE-1 source-tree digest of a directory."]
    #[command(
        long_about = "Print the HOST-TREE-1 source-tree digest of a directory (FUNCTION-HOST-1's implementation.digest for a built-in crate). Every regular file below the directory counts, except entries whose name starts with '.' and directories named 'target'. Symlinks and non-UTF-8 names refuse. Run it on a clean checkout."
    )]
    SourceDigest {
        #[doc = " The source tree's root directory (for a built-in, its crate directory)."]
        dir: PathBuf,
    },
    #[doc = " Print Norn CLI and checker ABI version metadata."]
    Version {
        #[doc = " Print machine-readable checker ABI version JSON."]
        #[arg(long)]
        json: bool,
    },
}

#[cfg(test)]
pub(crate) fn run_check_args(args: &CheckArgs) -> authoring::CommandOutput {
    run_check_args_with_boundary(args, None, None).output
}

pub(crate) fn run_check_args_confined(
    args: &CheckArgs,
    boundary_root: &Path,
) -> authoring::CommandOutput {
    run_check_args_with_boundary(args, Some(boundary_root), None).output
}

fn run_check_args_with_boundary(
    args: &CheckArgs,
    boundary_root: Option<&Path>,
    format: Option<check_render::CheckFormat>,
) -> check_render::CheckRun {
    if args.scope.org.is_some() != args.scope.env.is_some() {
        return authoring::CommandOutput::usage_or_io_error(
            "--org and --env must be supplied together (or omit both to use norn.json scope)",
        )
        .into();
    }
    let policy = red_team::CheckPolicy::from(args);
    let effective_base = authoring::base_packs::expand_foundation_base(
        args.artifact_input.foundation.foundation,
        &args.artifact_input.base,
    );
    if let Some(artifacts_path) = &args.artifact_input.artifacts {
        if args.source_input.source.is_some() {
            return authoring::CommandOutput::usage_or_io_error(
                "--artifacts and --source cannot be combined",
            )
            .into();
        }
        if args.source_input.forbid_unsafe_zen || args.source_input.tool_root.is_some() {
            return authoring::CommandOutput::usage_or_io_error(
                "--forbid-unsafe-zen and --tool-root require --source",
            )
            .into();
        }
        authoring::execute_check_artifacts(
            &authoring::CheckArtifactsRequest {
                artifacts: artifacts_path,
                context: args.artifact_input.context.as_deref(),
                base: &effective_base,
                scope: crate::authoring::ExplicitScope {
                    org: args.scope.org.as_deref(),
                    env: args.scope.env.as_deref(),
                },
                boundary_root,
            },
            policy,
            format,
        )
    } else {
        let run = authoring::execute_check_source_run(
            &authoring::CheckSourceRequest {
                source: args.source_input.source.as_deref(),
                context: args.artifact_input.context.as_deref(),
                base: &effective_base,
                scope: crate::authoring::ExplicitScope {
                    org: args.scope.org.as_deref(),
                    env: args.scope.env.as_deref(),
                },
                forbid_unsafe_zen: args.source_input.forbid_unsafe_zen,
                tool_root: args.source_input.tool_root.as_deref(),
                boundary_root,
            },
            policy,
        );
        match format {
            Some(format) => check_render::render_run(run, format).into(),
            None => run,
        }
    }
}

fn legacy_to_output(result: Result<(String, bool), String>) -> authoring::CommandOutput {
    match result {
        Ok((document, true)) => authoring::CommandOutput::ok(document),
        Ok((document, false)) => authoring::CommandOutput::refused(document),
        Err(error) => authoring::CommandOutput {
            stdout: String::new(),
            stderr: format!("norn: {error}"),
            exit_code: 1,
        },
    }
}

fn command_wants_json(command: &Command) -> bool {
    match command {
        Command::Check(args) => args.output_format() != check_render::CheckFormat::Text,
        Command::Cell(args) => args.wants_json(),
        Command::Osi(args) => args.wants_json(),
        #[cfg(feature = "scenarios")]
        Command::Test(args) => args.json,
        Command::Introspect(args) => args.json,
        Command::Perform(_) => true,
        Command::Version { json } => *json,
        Command::Explain(_)
        | Command::Mcp
        | Command::Compile(_)
        | Command::Fmt(_)
        | Command::Profile(_)
        | Command::Question(_)
        | Command::Dashboard(_)
        | Command::Add(_)
        | Command::Pack(_)
        | Command::Dev(_)
        | Command::Serve(_)
        | Command::Capabilities { .. }
        | Command::Openapi
        | Command::SourceDigest { .. } => false,
    }
}

pub(crate) fn run(command: Command) -> authoring::CommandOutput {
    let wants_json = command_wants_json(&command);
    let output = match command {
        Command::Explain(args) => legacy_to_output(explain::execute(&args)),
        Command::Mcp => legacy_to_output(mcp::serve()),
        Command::Capabilities { cursor } => legacy_to_output(mcp::capabilities(cursor.as_deref())),
        Command::Cell(args) => legacy_to_output(cell::execute(&args)),
        Command::Compile(args) => authoring::execute_compile(&args),
        Command::Fmt(args) => authoring::execute_fmt(&args),
        Command::Introspect(args) => legacy_to_output(introspect::execute(&args)),
        Command::Profile(args) => authoring::execute_profile(&args),
        Command::Question(args) => authoring::execute_question(&args),
        Command::Dashboard(args) => authoring::execute_dashboard(&args),
        Command::Add(args) => pack_lock::execute(&args.into()),
        Command::Pack(args) => pack_lock::execute(&args),
        #[cfg(feature = "scenarios")]
        Command::Test(args) => local::execute_test(&args),
        Command::Dev(args) => local::execute_dev(&args),
        Command::Serve(args) => local::execute_serve(&args),
        Command::Perform(args) => local::execute_perform(&args),
        Command::Openapi => legacy_to_output(
            norn_api::openapi::openapi_json()
                .map(|document| (document, true))
                .map_err(|error| error.to_string()),
        ),
        Command::Osi(args) => osi_cmd::execute(&args),
        Command::SourceDigest { dir } => {
            legacy_to_output(source_digest(&dir).map(|document| (document, true)))
        }
        Command::Version { json } => {
            if json {
                authoring::CommandOutput::ok(norn_checker_wasm::version_json())
            } else {
                authoring::CommandOutput::ok(format!("norn {}", env!("CARGO_PKG_VERSION")))
            }
        }
        Command::Check(args) => {
            run_check_args_with_boundary(&args, None, Some(args.output_format())).output
        }
    };
    if wants_json {
        output.with_json_error_envelope()
    } else {
        output
    }
}

#[cfg(unix)]
fn walk_source_tree(
    dir_fd: &std::fs::File,
    dir_display: &Path,
    prefix: &str,
    depth: usize,
    budget: &mut u64,
    files: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    if depth > MAX_TREE_DEPTH {
        return Err(format!(
            "{}: directory nesting exceeds {MAX_TREE_DEPTH}",
            dir_display.display()
        ));
    }
    let mut entries = Vec::new();
    for entry in rustix::fs::Dir::read_from(dir_fd)
        .map_err(|error| format!("{}: {error}", dir_display.display()))?
    {
        let name = entry
            .map_err(|error| format!("{}: {error}", dir_display.display()))?
            .file_name()
            .to_owned();
        if name.as_bytes() == b"." || name.as_bytes() == b".." {
            continue;
        }
        entries.push(name);
    }
    entries.sort();
    for entry in entries {
        let name = entry
            .to_str()
            .map_err(|_error| format!("non-UTF-8 name under {}", dir_display.display()))?;
        if name.starts_with('.') {
            continue;
        }
        let child_display = dir_display.join(name);
        let opened = authoring::open_entry_no_follow(dir_fd, entry.as_c_str(), &child_display)?;
        let kind = opened
            .metadata()
            .map_err(|error| format!("{}: {error}", child_display.display()))?
            .file_type();
        if kind.is_dir() {
            if name == "target" {
                continue;
            }
            let next_prefix = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            walk_source_tree(
                &opened,
                &child_display,
                &next_prefix,
                depth.saturating_add(1),
                budget,
                files,
            )?;
        } else if kind.is_file() {
            if files.len() >= MAX_TREE_FILES {
                return Err(format!(
                    "{}: source tree exceeds {MAX_TREE_FILES} files",
                    child_display.display()
                ));
            }
            let relative = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            let mut bytes = Vec::new();
            opened
                .take(budget.saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(|error| format!("{}: {error}", child_display.display()))?;
            let used = u64::try_from(bytes.len())
                .map_err(|error| format!("{}: {error}", child_display.display()))?;
            *budget = budget.checked_sub(used).ok_or_else(|| {
                format!(
                    "{}: source tree exceeds 64 MiB limit",
                    child_display.display()
                )
            })?;
            files.push((relative, bytes));
        } else {
            return Err(format!("{}: not a regular file", child_display.display()));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn source_digest(root: &Path) -> Result<String, String> {
    let target: PathBuf = root.components().collect();
    let root_fd = authoring::open_entry_no_follow(rustix::fs::CWD, &target, root)?;
    if !root_fd
        .metadata()
        .map_err(|error| format!("{}: {error}", root.display()))?
        .is_dir()
    {
        return Err(format!("{}: not a directory", root.display()));
    }
    let mut budget = MAX_TREE_BYTES;
    let mut files = Vec::new();
    walk_source_tree(&root_fd, root, "", 0, &mut budget, &mut files)?;
    let digest = compute_source_tree_digest(&files)?;
    Ok(serde_json::json!({ "digest": digest, "files": files.len() }).to_string())
}

fn compute_source_tree_digest(files: &[(String, Vec<u8>)]) -> Result<String, String> {
    use std::fmt::Write as _;
    let mut entries = Vec::with_capacity(files.len());
    for (path, bytes) in files {
        let mut hex = String::with_capacity(bytes.len().saturating_mul(2));
        for byte in bytes {
            let _written = write!(&mut hex, "{byte:02x}");
        }
        let file_hash = norn_ir::canonical::domain_hash_hex(
            b"norn/source-file/v1",
            &norn_ir::JsonValue::String(hex),
        )
        .map_err(|error| error.to_string())?;
        entries.push(norn_ir::JsonValue::Array(vec![
            norn_ir::JsonValue::String(path.clone()),
            norn_ir::JsonValue::String(file_hash),
        ]));
    }
    norn_ir::canonical::domain_hash_hex(b"norn/source-tree/v1", &norn_ir::JsonValue::Array(entries))
        .map_err(|error| error.to_string())
}

#[cfg(not(unix))]
fn walk_source_tree(
    root: &Path,
    dir: &Path,
    depth: usize,
    budget: &mut u64,
    files: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    if depth > MAX_TREE_DEPTH {
        return Err(format!(
            "{}: directory nesting exceeds {MAX_TREE_DEPTH}",
            dir.display()
        ));
    }
    let mut entries = std::fs::read_dir(dir)
        .map_err(|error| format!("{}: {error}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| format!("non-UTF-8 name under {}", dir.display()))?;
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if name.starts_with('.') || (kind.is_dir() && name == "target") {
            continue;
        }
        let path = entry.path();
        if kind.is_symlink() {
            return Err(format!("{}: symlinks are refused", path.display()));
        }
        if kind.is_dir() {
            walk_source_tree(root, &path, depth.saturating_add(1), budget, files)?;
        } else if kind.is_file() {
            if files.len() >= MAX_TREE_FILES {
                return Err(format!(
                    "{}: source tree exceeds {MAX_TREE_FILES} files",
                    path.display()
                ));
            }
            let relative = path
                .strip_prefix(root)
                .map_err(|error| error.to_string())?
                .components()
                .map(|part| {
                    part.as_os_str()
                        .to_str()
                        .ok_or_else(|| format!("{}: non-UTF-8 name", path.display()))
                })
                .collect::<Result<Vec<_>, _>>()?
                .join("/");
            let file = std::fs::File::open(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let mut bytes = Vec::new();
            file.take(budget.saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let used = u64::try_from(bytes.len())
                .map_err(|error| format!("{}: {error}", path.display()))?;
            *budget = budget
                .checked_sub(used)
                .ok_or_else(|| format!("{}: source tree exceeds 64 MiB limit", path.display()))?;
            files.push((relative, bytes));
        } else {
            return Err(format!("{}: not a regular file", path.display()));
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn source_digest(root: &Path) -> Result<String, String> {
    let meta =
        std::fs::symlink_metadata(root).map_err(|error| format!("{}: {error}", root.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{}: symlinks are refused", root.display()));
    }
    if !meta.is_dir() {
        return Err(format!("{}: not a directory", root.display()));
    }
    let mut budget = MAX_TREE_BYTES;
    let mut files = Vec::new();
    walk_source_tree(root, root, 0, &mut budget, &mut files)?;
    let digest = compute_source_tree_digest(&files)?;
    Ok(serde_json::json!({ "digest": digest, "files": files.len() }).to_string())
}

#[cfg(not(feature = "scenarios"))]
fn explain_missing_scenarios(mut error: clap::Error) -> clap::Error {
    use clap::error::{ContextKind, ContextValue};
    let named = matches!(
        error.get(ContextKind::InvalidSubcommand),
        Some(ContextValue::String(name)) if name == "test"
    );
    let top_level = matches!(
        error.get(ContextKind::Usage),
        Some(ContextValue::StyledStr(usage))
            if usage.to_string().split_whitespace().nth(2) == Some("[OPTIONS]")
    );
    if named && top_level {
        let hint = "this build leaves out `norn test`; build norn-cli with `--features scenarios`";
        let _previous = error.insert(
            ContextKind::Suggested,
            ContextValue::StyledStrs(vec![hint.into()]),
        );
    }
    error
}

fn main() -> ExitCode {
    let Cli {
        cache,
        timings,
        command,
    } = Cli::try_parse().unwrap_or_else(|error| {
        #[cfg(not(feature = "scenarios"))]
        let error = explain_missing_scenarios(error);
        error.exit()
    });
    let cached = matches!(
        command,
        Command::Check(_) | Command::Compile(_) | Command::Cell(_) | Command::Explain(_)
    );
    #[cfg(feature = "scenarios")]
    let cached = cached || matches!(command, Command::Test(_));
    if cached {
        cache::begin(cache, timings);
    }
    let total = cache::stage("total");
    let output = run(command);
    drop(total);
    cache::finish();
    if !output.stderr.is_empty() {
        let _written = writeln!(std::io::stderr().lock(), "{}", output.stderr);
    }
    if !output.stdout.is_empty() {
        let write_result = if output.stdout.ends_with('\n') {
            write!(std::io::stdout().lock(), "{}", output.stdout)
        } else {
            writeln!(std::io::stdout().lock(), "{}", output.stdout)
        };
        if write_result.is_err() {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::from(output.exit_code)
}

#[cfg(all(test, unix))]
mod tests {
    use super::test_support::TempWorkspace;
    use norn_testkit::hegel::generators as gs;

    #[allow(clippy::unwrap_used, reason = "test fixture workspace builder")]
    fn tree(name: &str) -> TempWorkspace {
        let workspace = TempWorkspace::new(name).unwrap();
        workspace
            .write("src/lib.rs", "pub struct Example;\n")
            .unwrap();
        workspace
    }

    fn digest(workspace: &TempWorkspace) -> Result<String, String> {
        super::source_digest(workspace.path())
    }

    #[cfg(not(feature = "scenarios"))]
    #[test]
    fn only_the_missing_test_command_names_its_feature() {
        use clap::Parser as _;
        for (line, named) in [
            ("norn test --source . cases", true),
            ("norn --no-cache test cases", true),
            ("norn tset cases", false),
            ("norn pack test", false),
        ] {
            let error = super::Cli::try_parse_from(line.split(' ')).unwrap_err();
            let shown = super::explain_missing_scenarios(error).to_string();
            assert_eq!(shown.contains("--features scenarios"), named, "{shown}");
        }
    }

    #[test]
    fn hidden_and_target_entries_are_skipped_while_visible_links_and_specials_refuse() {
        use std::ffi::OsStr;
        use std::os::unix::{ffi::OsStrExt as _, fs::symlink};
        crate::test_support::assert_hegel(16, |tc| {
            let base = digest(&tree("base")).unwrap();
            let entries = tc.draw(
                gs::vecs(gs::from_regex("(src/)?([.][a-z]{1,6}|target)/[a-z]{1,6}")).max_size(4),
            );
            let skipped = tree("skipped");
            for entry in &entries {
                skipped.write(entry, "x").unwrap();
            }
            symlink(skipped.path().join("src"), skipped.path().join("src/.0")).unwrap();
            assert_eq!(digest(&skipped), Ok(base.clone()), "{entries:?}");
            let name = tc.draw(gs::from_regex("(src/)?([.]?l[a-z]{1,6}|target)"));
            let linked = tree("linked");
            symlink(linked.path().join("src/lib.rs"), linked.path().join(&name)).unwrap();
            let hidden = name
                .rsplit('/')
                .next()
                .is_some_and(|leaf| leaf.starts_with('.'));
            let outcome = digest(&linked).map_err(|e| e.contains("symlinks are refused"));
            assert_eq!(
                outcome,
                if hidden { Ok(base.clone()) } else { Err(true) },
                "{name}"
            );
            let counted = tree("counted");
            counted.write("src/target", "x").unwrap();
            assert_ne!(digest(&counted), Ok(base));
            let socket = tree("socket");
            let _listener =
                std::os::unix::net::UnixListener::bind(socket.path().join("src/sock")).unwrap();
            assert!(digest(&socket).unwrap_err().contains("not a regular file"));
            let non_utf8 = tree("non-utf8");
            if std::fs::write(non_utf8.path().join(OsStr::from_bytes(b".\xff")), b"x").is_ok() {
                assert!(digest(&non_utf8).unwrap_err().contains("non-UTF-8"));
            }
            let links = TempWorkspace::new("root-link").unwrap();
            let root = links.path().join(name.replace('/', "_"));
            symlink(linked.path(), &root).unwrap();
            assert!(
                super::source_digest(&root)
                    .unwrap_err()
                    .contains("symlinks are refused")
            );
            Ok(())
        });
    }
}

#[cfg(test)]
mod test_support {
    use norn_testkit::hegel::{TestCase, generators as gs};
    use std::path::{Path, PathBuf};

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    pub(crate) struct TempWorkspace {
        _directory: tempfile::TempDir,
        path: PathBuf,
    }

    impl TempWorkspace {
        pub(crate) fn new(label: &str) -> std::io::Result<Self> {
            let directory = tempfile::Builder::new().prefix(label).tempdir()?;
            let path = directory.path().canonicalize()?;
            Ok(Self {
                _directory: directory,
                path,
            })
        }

        pub(crate) fn path(&self) -> &Path {
            &self.path
        }

        pub(crate) fn write(&self, relative: &str, content: &str) -> Fallible<PathBuf> {
            let path = self.path.join(relative);
            std::fs::create_dir_all(path.parent().unwrap_or(&self.path))?;
            std::fs::write(&path, content)?;
            Ok(path)
        }
    }

    pub(crate) fn assert_hegel(cases: u64, mut property: impl FnMut(TestCase) -> Fallible<()>) {
        norn_testkit::assert_hegel(cases, |tc| {
            let outcome = property(tc);
            assert!(outcome.is_ok(), "{outcome:?}");
        });
    }

    pub(crate) fn rx(tc: &TestCase, pat: &str) -> String {
        tc.draw(gs::from_regex(pat).fullmatch(true))
    }

    pub(crate) fn flag(tc: &TestCase) -> bool {
        tc.draw(gs::booleans())
    }

    pub(crate) fn range(tc: &TestCase, lo: usize, hi: usize) -> usize {
        tc.draw(gs::integers::<usize>().min_value(lo).max_value(hi))
    }

    pub(crate) fn authorized_visit() -> Fallible<String> {
        let source = include_str!("../tests/fixtures/v2/count_recording.ts");
        let mut out = source.to_owned();
        for (from, to) in [
            (
                "  pins: { site: Site },\n  produces: { visit: Visit },",
                "  pins: { site: Site, auth: Authorization },\n  authority: \"auth\",\n  produces: { visit: Visit },",
            ),
            (
                "refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.visit_ref)) === 0, invalid)]",
                "refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.visit_ref)) === 0, invalid), Norn.refuseIf(ctx.auth.status !== \"active\", invalid), Norn.refuseIf(ctx.auth.principal !== ctx.actor.id, invalid)]",
            ),
        ] {
            if out.matches(from).count() != 1 {
                return Err(from.into());
            }
            out = out.replace(from, to);
        }
        Ok(out)
    }

    pub(crate) fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    pub(crate) fn tools_norn_ts_root() -> PathBuf {
        repo_root().join("tools/norn-ts")
    }
}
