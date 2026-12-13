//! Native entrypoint for the same checker ABI used by typed TypeScript authoring.
use std::io::{BufRead as _, Read as _, Write as _};
mod apply;
mod authoring;
mod cache;
mod cell;
mod cell_ops;
mod cell_render;
mod cell_source;
mod check_grades;
mod check_prove;
mod check_render;
#[cfg(test)]
mod cli_contract;
mod completeness;
mod data_path_lock;
mod eval;
mod explain;
mod explain_support;
mod explore_mcp;
mod i18n;
mod intake_cmd;
mod intelligence_cmd;
mod local;
mod mcp;
mod mcp_tools;
mod optimize;
mod pack_lock;
mod red_team;
mod remote;
mod source;
mod verify;
mod worker_cmd;
use clap::{Args, Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const MAX_EVAL_DEFS_BYTES: u64 = 16 * 1024 * 1024;
const MAX_EVAL_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TREE_DEPTH: usize = 64;
const MAX_TREE_FILES: usize = 10_000;
const MAX_TREE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Parser)]
#[command(name = "norn", version, about = "Norn core checker")]
pub(crate) struct Cli {
    #[command(flatten)]
    cache: cache::CacheArgs,
    /// Print stage durations and cache statistics to stderr.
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
    /// Refuse artifact sets that violate capability-gated L1/L2 admission or strict domain anchoring.
    #[arg(long)]
    pub(crate) strict_anchoring: bool,
    #[command(flatten)]
    pub(crate) proof: CheckProofArgs,
    #[command(flatten)]
    pub(crate) output: CheckOutputArgs,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CheckProofArgs {
    /// Run full SMT proof discharge (using `z3` when available on `PATH`) in addition to Ring-0 provers.
    #[arg(long)]
    pub(crate) prove: bool,
    /// Approved data-path lockfile; refuse the check when the candidate widens a path, weakens a guard or law, or leaves safety unknown.
    #[arg(long, value_name = "FILE")]
    pub(crate) lockfile: Option<PathBuf>,
    /// Write the candidate's canonical data-path lockfile to FILE (never the `--lockfile` baseline).
    #[arg(long, value_name = "FILE")]
    pub(crate) write_lockfile: Option<PathBuf>,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CheckOutputArgs {
    /// Output format: concise `text`, minimal `compact` JSON, or the lossless checker `json` report.
    #[arg(long, value_enum, default_value_t = check_render::CheckFormat::Text)]
    pub(crate) format: check_render::CheckFormat,
    /// Print the lossless checker JSON report (same as `--format json`).
    #[arg(long, conflicts_with = "format")]
    pub(crate) json: bool,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CheckScopeArgs {
    /// Explicit organization scope (`scope.orgId`; pair with `--env`, or omit both to use `norn.json` scope).
    #[arg(long, requires = "env")]
    pub(crate) org: Option<String>,
    /// Explicit environment scope (`scope.environmentId`; pair with `--org`, or omit both to use `norn.json` scope).
    #[arg(long, requires = "org")]
    pub(crate) env: Option<String>,
    /// Deprecated no-op: governed or sensitive entity types without an explicit `norn.read` policy are now always refused during shared admission.
    #[arg(long)]
    pub(crate) forbid_unscoped_reads: bool,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CheckSourceArgs {
    /// `TypeScript` (`.ts`, `.tsx`) authoring file or directory to compile and check in-process.
    #[arg(
        long,
        conflicts_with = "artifacts",
        required_unless_present = "artifacts"
    )]
    pub(crate) source: Option<PathBuf>,
    /// Promote `NORN-AUTHORING-UNSAFE-ZEN` warnings to hard errors when compiling `--source`.
    #[arg(long, requires = "source")]
    pub(crate) forbid_unsafe_zen: bool,
    /// Optional path to `tools/norn-ts` containing pinned `node_modules/effect`.
    #[arg(long, requires = "source")]
    pub(crate) tool_root: Option<PathBuf>,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CheckArtifactArgs {
    /// JSON artifact array file, or a directory of `*.json` artifact envelopes (recursive, bounded, symlink-free).
    #[arg(long, conflicts_with = "source", required_unless_present = "source")]
    pub(crate) artifacts: Option<PathBuf>,
    /// Checker context JSON (registry, base and tenant layers); optional when `--org`/`--env` or `norn.json` scope is known.
    #[arg(long)]
    pub(crate) context: Option<PathBuf>,
    /// Repeatable base pack path (artifact JSON file, JSON artifact directory, `.ts` authoring source, or `std`/`foundation`) merged into `context.base`.
    #[arg(long)]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: authoring::base_packs::FoundationArgs,
    /// Refuse artifact sets with unwaived non-trivial `STRUCT-FP-1` duplicate Objects.
    #[arg(long)]
    pub(crate) forbid_structural_duplicates: bool,
}

impl CheckArgs {
    /// The effective output format (`--json` selects `json`).
    pub(crate) const fn output_format(&self) -> check_render::CheckFormat {
        if self.output.json {
            check_render::CheckFormat::Json
        } else {
            self.output.format
        }
    }
}

#[derive(Debug, clap::Args)]
pub(crate) struct McpArgs {
    /// Enable ephemeral in-memory scenario exploration tools.
    #[arg(long)]
    explore: bool,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Verify generated SMT and Quint obligations.
    Verify(verify::VerifyArgs),
    /// Explain an action, law or concept through the shared checker.
    Explain(explain::ExplainArgs),
    /// Serve available human operations over bounded MCP stdio.
    Mcp(McpArgs),
    /// Discover and invoke a remote server's live MCP catalog.
    Remote(remote::RemoteArgs),
    /// Plan and apply a pack on a running hosted cell (HOST-INSTALL-1).
    Cell(cell::CellArgs),
    /// Plan a declarative config-as-code manifest against a live snapshot as governed action calls.
    Apply(apply::ApplyArgs),
    /// Read a configured source and print sealed raw observations.
    Source(source::SourceArgs),
    /// Compile typed `TypeScript` (`.ts`, `.tsx`) authoring sources to canonical JSON IR.
    Compile(authoring::CompileArgs),
    /// Format typed `TypeScript` (`.ts`, `.tsx`) authoring sources in-process.
    Fmt(authoring::FmtArgs),
    /// Check a `TypeScript` authoring file against the `norn-effect` profile.
    Profile(authoring::ProfileArgs),
    /// Compile standalone `Norn.question` declarations from a `TypeScript` module.
    Question(authoring::QuestionArgs),
    /// Compile standalone `Norn.dashboard` declarations from a `TypeScript` module.
    Dashboard(authoring::DashboardArgs),
    /// Extract and sync layered `Norn.lexicon(...)` catalogs (`LEXICON-1`).
    I18n(i18n::I18nArgs),
    #[command(
        about = "Copy upstream packs into this project and merge later upstream changes into the copy"
    )]
    Pack(pack_lock::PackArgs),
    /// Copy an upstream pack into this project and lock its source.
    Add(pack_lock::AddArgs),
    /// Run declarative scenario suites against an isolated in-memory local cell.
    Test(local::TestArgs),
    /// Run a loopback-only local HTTP/1.1 development cell.
    Dev(local::DevArgs),
    #[command(
        about = "Run a durable self-hosted cell with stable token or host-JWT auth, health probes and graceful shutdown."
    )]
    Serve(local::ServeArgs),
    #[command(
        about = "Perform one governed action against a local dev cell (SQLite file or in memory)."
    )]
    Perform(local::PerformArgs),
    #[command(
        about = "Materialize the typed tool and skill tree (nornfs) an agent may invoke, for codemode runners."
    )]
    Mount(local::MountArgs),
    /// List the available human operations and their input schemas.
    #[command(
        long_about = "List the available human operations and their input schemas. Returns tools and a catalogDigest, with at most 32 tools per page. Follow nextCursor using --cursor until it is absent. A cursor is bound to this working directory and catalog; restart without it after a revision. Only installed backends appear; discovery never installs definitions."
    )]
    Capabilities {
        /// Opaque nextCursor from the preceding catalog page; omit to start discovery.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Check a JSON artifact array or native authoring source using the shared checker and resource limits.
    #[command(
        long_about = "Check a JSON artifact array or native TypeScript authoring source using the shared checker and resource limits. Pass --artifacts <FILE|DIR> with --org <ID> --env <ID> (or norn.json scope, or --context <FILE>) for compiled IR, or --source <PATH> [--org <ID> --env <ID>] to compile and check in-process (supply both --org and --env, or omit both to read scope from norn.json). Output is concise text by default; --format compact prints minimal JSON and --format json (or --json) the lossless checker report. A refused report retains diagnostic codes, source locations, remediation and receipt/profile pins. Checking never installs definitions."
    )]
    Check(CheckArgs),
    /// Evaluate an admitted decision, with its sub-decision closure, over
    /// JSON-lines stdin.
    Eval {
        /// Directory of definition envelopes.
        #[arg(long)]
        defs: PathBuf,
        /// Organization (the definitions must carry their own matching scope).
        #[arg(long)]
        org: String,
        /// Environment.
        #[arg(long)]
        env: String,
        /// Exact rule artifact id.
        #[arg(long)]
        rule: String,
        /// Deterministic operation budget per input.
        #[arg(long, default_value_t = 1_000_000)]
        units: u64,
    },
    /// Print generated core IR and checker `OpenAPI` components.
    Openapi,
    /// Solve a governed LP, MILP, lexicographic, `CVaR`, or decision-economics optimization problem.
    Optimize(optimize::OptimizeArgs),
    /// Run a deterministic ontology intelligence compiler against a hosted cell.
    Analyze(intelligence_cmd::AnalyzeArgs),
    /// Compare a reviewed evidence probe offline. Prints JSON and exits nonzero
    /// on gaps, counterexamples or no satisfied assertion. No data is fetched.
    Completeness {
        /// Authorized probe JSON or, with --clients, a probe and exercises object.
        input: PathBuf,
        /// Also require matching CLI, hosted, web and native exercises.
        #[arg(long)]
        clients: bool,
    },
    /// Run a Ring-0 data science, lifecycle, or lineage operation against a hosted cell.
    Science(intelligence_cmd::ScienceArgs),
    /// Run Ring-0 Fellegi-Sunter entity resolution and vector ANN search against a hosted cell.
    Resolve(intelligence_cmd::ResolveArgs),
    /// Parse or ingest multimodal `WhatsApp` group exports via the Ring-1 intake gateway.
    Intake(intake_cmd::IntakeArgs),
    /// Run stateless pure-Rust document, media, and business utility workers.
    Worker(worker_cmd::WorkerArgs),
    /// Print the HOST-TREE-1 source-tree digest of a directory.
    #[command(
        long_about = "Print the HOST-TREE-1 source-tree digest of a directory (FUNCTION-HOST-1's implementation.digest for a built-in crate). Every regular file below the directory counts, except entries whose name starts with '.' and directories named 'target'. Symlinks and non-UTF-8 names refuse. Run it on a clean checkout."
    )]
    SourceDigest {
        /// The source tree's root directory (for a built-in, its crate directory).
        dir: PathBuf,
    },
    /// Print Norn CLI and checker ABI version metadata.
    Version {
        /// Print machine-readable checker ABI version JSON.
        #[arg(long)]
        json: bool,
    },
}

fn run_eval(
    defs: &Path,
    org: &str,
    env: &str,
    rule: &str,
    units: u64,
) -> Result<(String, bool), String> {
    let documents =
        cell::read_json_dir_bounded(defs, MAX_EVAL_DEFS_BYTES, "16 MiB eval definitions limit")?;
    let mut artifacts = Vec::with_capacity(documents.len());
    let mut exact_payloads = std::collections::BTreeMap::new();
    for text in &documents {
        let artifact: norn_ir::ArtifactEnvelope =
            serde_json::from_str(text).map_err(|error| error.to_string())?;
        if artifact.scope.org_id.as_deref() != Some(org)
            || artifact.scope.environment_id.as_deref() != Some(env)
        {
            return Err("definition scope does not match --org and --env".to_owned());
        }
        let exact =
            norn_ir::RuntimeValue::from_json_text(text).map_err(|error| error.to_string())?;
        if let Some(payload) = exact.as_object().and_then(|object| object.get("payload")) {
            exact_payloads.insert(artifact.artifact_id.clone(), payload.clone());
        }
        artifacts.push(artifact);
    }
    let input = format!("[{}]", documents.join(","));
    let report = norn_checker_wasm::check_artifact_set_json(&input, "{}")
        .map_err(|error| error.to_string())?;
    let report: serde_json::Value =
        serde_json::from_str(&report).map_err(|error| error.to_string())?;
    if report.get("admitted").and_then(serde_json::Value::as_bool) != Some(true) {
        return Err(report.to_string());
    }
    let receipt = report.get("receipt").ok_or("missing checker receipt")?;
    let digest = report
        .get("receiptSha256")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing checker digest")?;
    let decision =
        eval::OfflineDecision::prepare(&artifacts, &input, &exact_payloads, receipt, digest, rule)?;
    let closure_digest = decision.closure_digest();
    let closure_digest_json =
        serde_json::to_string(closure_digest).map_err(|error| error.to_string())?;
    let mut accepted = 0_u64;
    let mut refused = 0_u64;
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let mut line_buf = Vec::new();
    let max_line_read = u64::try_from(MAX_EVAL_LINE_BYTES)
        .map_err(|error| error.to_string())?
        .saturating_add(1);
    loop {
        line_buf.clear();
        let read = stdin
            .by_ref()
            .take(max_line_read)
            .read_until(b'\n', &mut line_buf)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        if read > MAX_EVAL_LINE_BYTES {
            return Err("eval input line exceeds 4 MiB limit".to_owned());
        }
        let line = std::str::from_utf8(&line_buf).map_err(|error| error.to_string())?;
        let line = line.trim_end_matches(['\r', '\n']);
        let response = match decision.run(line, units) {
            Ok(output) => {
                accepted = accepted.checked_add(1).ok_or("eval counter overflow")?;
                format!(
                    "{{\"ok\":true,\"closureDigest\":{closure_digest_json},\"output\":{output}}}"
                )
            }
            Err(error) => {
                refused = refused.checked_add(1).ok_or("eval counter overflow")?;
                serde_json::json!({"ok":false,"closureDigest":closure_digest,"error":error})
                    .to_string()
            }
        };
        writeln!(stdout, "{response}").map_err(|error| error.to_string())?;
    }
    writeln!(
        std::io::stderr().lock(),
        "norn eval: {accepted} accepted, {refused} refused"
    )
    .map_err(|error| error.to_string())?;
    Ok((String::new(), refused == 0))
}

/// Runs `norn check` and returns the raw checker JSON report.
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
    if let Err(error) = data_path_lock::DataPathGate::from(&args.proof).validate() {
        return authoring::CommandOutput::usage_or_io_error(&error).into();
    }
    let policy = red_team::CheckPolicy::from(args);
    let effective_base = authoring::base_packs::expand_foundation_base(
        args.artifact_input.foundation.foundation,
        &args.artifact_input.base,
    );
    if let Some(source_path) = &args.source_input.source {
        if args.artifact_input.artifacts.is_some() {
            return authoring::CommandOutput::usage_or_io_error(
                "--artifacts and --source cannot be combined",
            )
            .into();
        }
        let run = authoring::execute_check_source_run(
            &authoring::CheckSourceRequest {
                source: source_path,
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
    } else {
        let Some(artifacts_path) = &args.artifact_input.artifacts else {
            return authoring::CommandOutput::usage_or_io_error(
                "specify either --artifacts <FILE|DIR> [--org <ID> --env <ID>] [--context <FILE>] or --source <PATH> [--org <ID> --env <ID>]",
            )
            .into();
        };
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
        Command::Apply(args) => args.json,
        Command::Optimize(args) => args.json,
        Command::Analyze(args) => args.json,
        Command::Science(args) => args.json,
        Command::Resolve(args) => args.json,
        Command::I18n(args) => args.wants_json(),
        Command::Intake(args) => args.wants_json(),
        Command::Worker(args) => args.wants_json(),
        Command::Test(args) => args.json,
        Command::Perform(_) | Command::Completeness { .. } => true,
        Command::Mount(args) => args.json,
        Command::Version { json } => *json,
        Command::Explain(_)
        | Command::Mcp(_)
        | Command::Remote(_)
        | Command::Source(_)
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
        | Command::Eval { .. }
        | Command::Openapi
        | Command::SourceDigest { .. }
        | Command::Verify(_) => false,
    }
}

pub(crate) fn run(command: Command) -> authoring::CommandOutput {
    let wants_json = command_wants_json(&command);
    let output = match command {
        Command::Explain(args) => legacy_to_output(explain::execute(&args)),
        Command::Mcp(args) => legacy_to_output(mcp::serve(args.explore)),
        Command::Capabilities { cursor } => legacy_to_output(mcp::capabilities(cursor.as_deref())),
        Command::Remote(args) => legacy_to_output(remote::execute(&args)),
        Command::Cell(args) => legacy_to_output(cell::execute(&args)),
        Command::Apply(args) => apply::execute(&args),
        Command::Source(args) => legacy_to_output(source::execute(&args)),
        Command::Compile(args) => authoring::execute_compile(&args),
        Command::Fmt(args) => authoring::execute_fmt(&args),
        Command::Profile(args) => authoring::execute_profile(&args),
        Command::Question(args) => authoring::execute_question(&args),
        Command::Dashboard(args) => authoring::execute_dashboard(&args),
        Command::Add(args) => pack_lock::execute(&args.into()),
        Command::Pack(args) => pack_lock::execute(&args),
        Command::Test(args) => local::execute_test(&args),
        Command::Dev(args) => local::execute_dev(&args),
        Command::Serve(args) => local::execute_serve(&args),
        Command::Perform(args) => local::execute_perform(&args),
        Command::Completeness { input, clients } => {
            legacy_to_output(completeness::execute(&input, clients))
        }
        Command::Mount(args) => local::execute_mount(&args),
        Command::Openapi => legacy_to_output(
            norn_api::openapi::openapi_json()
                .map(|document| (document, true))
                .map_err(|error| error.to_string()),
        ),
        Command::Optimize(args) => optimize::execute(&args),
        Command::Analyze(args) => legacy_to_output(intelligence_cmd::execute_analyze(&args)),
        Command::Science(args) => legacy_to_output(intelligence_cmd::execute_science(&args)),
        Command::Resolve(args) => legacy_to_output(intelligence_cmd::execute_resolve(&args)),
        Command::I18n(args) => legacy_to_output(i18n::execute(&args)),
        Command::Intake(args) => legacy_to_output(intake_cmd::execute(&args)),
        Command::Worker(args) => legacy_to_output(worker_cmd::execute(&args)),
        Command::Eval {
            defs,
            org,
            env,
            rule,
            units,
        } => legacy_to_output(run_eval(&defs, &org, &env, &rule, units)),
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
        Command::Verify(args) => legacy_to_output(verify::execute(&args)),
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
fn open_tree_entry<P: rustix::path::Arg>(
    dir: impl std::os::fd::AsFd,
    name: P,
    display_path: &Path,
) -> Result<std::fs::File, String> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name, flags, Mode::empty())
        .map(std::fs::File::from)
        .map_err(|error| {
            if error == rustix::io::Errno::LOOP {
                format!("{}: symlinks are refused", display_path.display())
            } else if error == rustix::io::Errno::NXIO || error == rustix::io::Errno::OPNOTSUPP {
                format!("{}: not a regular file", display_path.display())
            } else {
                format!("{}: {error}", display_path.display())
            }
        })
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
        let opened = open_tree_entry(dir_fd, entry.as_c_str(), &child_display)?;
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

/// HOST-TREE-1: read every counted file below `root` and digest the tree.
#[cfg(unix)]
fn source_digest(root: &Path) -> Result<String, String> {
    let target: PathBuf = root.components().collect();
    let root_fd = open_tree_entry(rustix::fs::CWD, &target, root)?;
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
    let digest = norn_ir::source_tree::source_tree_digest(
        files
            .iter()
            .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
    )
    .map_err(|error| error.to_string())?;
    Ok(serde_json::json!({ "digest": digest.0, "files": files.len() }).to_string())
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
    let digest = norn_ir::source_tree::source_tree_digest(
        files
            .iter()
            .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
    )
    .map_err(|error| error.to_string())?;
    Ok(serde_json::json!({ "digest": digest.0, "files": files.len() }).to_string())
}

fn main() -> ExitCode {
    let Cli {
        cache,
        timings,
        command,
    } = Cli::parse();
    if matches!(
        command,
        Command::Check(_)
            | Command::Compile(_)
            | Command::Test(_)
            | Command::Cell(_)
            | Command::Explain(_)
    ) {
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

#[rustfmt::skip]
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "HOST-TREE-EXCLUDE fixture assertions")]
mod tests {
    //! HOST-TREE-EXCLUDE: the walk's exclusion order (Core 07, HOST-TREE-1).
    use norn_testkit::hegel::generators as gs;
    use super::test_support::TempWorkspace;

    fn tree(name: &str) -> TempWorkspace {
        let workspace = TempWorkspace::new(name).unwrap();
        workspace.write("src/lib.rs", "//! crate\n").unwrap();
        workspace
    }

    fn digest(workspace: &TempWorkspace) -> Result<String, String> { super::source_digest(workspace.path()) }

    #[rustfmt::skip]
    #[test]
    fn hidden_entries_and_target_directories_are_skipped_but_a_file_named_target_counts() {
        crate::test_support::assert_hegel(3, |tc| {
            let generated = tc.draw(gs::from_regex("[.][a-z]{5,14}"));
            let base = digest(&tree("base")).unwrap();
            for (files, skipped) in [
                (&[generated.as_str(), ".git/config", "src/.cache/blob", "target/debug/out", "src/target/nested"][..], true),
                (&["src/target"][..], false),
            ] {
                let workspace = tree("files");
                for file in files {
                    workspace.write(file, "x").unwrap();
                }
                assert_eq!(digest(&workspace).unwrap() == base, skipped, "{files:?}");
            }
            Ok(())
        });
    }

    #[rustfmt::skip]
    #[cfg(unix)]
    #[test]
    fn hidden_links_are_skipped_and_visible_links_specials_and_non_utf8_names_refuse() {
        crate::test_support::assert_hegel(3, |tc| {
            let generated = tc.draw(gs::from_regex("link[a-z]{4}"));
            use std::ffi::OsStr;
            use std::os::unix::{ffi::OsStrExt as _, fs::symlink};
            let base = digest(&tree("link-base")).unwrap();
            let hidden = tree("hidden-link");
            symlink(hidden.path().join("src/lib.rs"), hidden.path().join(".link")).unwrap();
            symlink(hidden.path().join("src"), hidden.path().join("src/.dir")).unwrap();
            assert_eq!(digest(&hidden).unwrap(), base);
            let unvisited = tree("hidden-dir");
            std::fs::create_dir_all(unvisited.path().join(".git")).unwrap();
            symlink(unvisited.path().join("src"), unvisited.path().join(".git/link")).unwrap();
            let _optional = std::fs::write(unvisited.path().join(".git").join(OsStr::from_bytes(b"\xff")), b"x");
            assert_eq!(digest(&unvisited).unwrap(), base);
            for name in [generated.as_str(), "target"] {
                let visible = tree(&format!("visible-{name}"));
                symlink(visible.path().join("src"), visible.path().join(name)).unwrap();
                assert!(digest(&visible).unwrap_err().contains("symlinks are refused"));
            }
            let socket = tree("socket");
            let _listener = std::os::unix::net::UnixListener::bind(socket.path().join("src/sock")).unwrap();
            let refused = digest(&socket).unwrap_err();
            assert!(refused.contains("not a regular file"), "{refused}");
            let non_utf8 = tree("non-utf8");
            if std::fs::write(non_utf8.path().join(OsStr::from_bytes(b".\xff")), b"x").is_ok() {
                assert!(digest(&non_utf8).unwrap_err().contains("non-UTF-8"));
            }
            let (target, links) = (tree("symlink-root-target"), TempWorkspace::new("root-link").unwrap());
            let link = links.path().join(generated.as_str());
            symlink(target.path(), &link).unwrap();
            let refused = super::source_digest(&link).unwrap_err();
            assert!(refused.contains("symlinks are refused"), "{refused}");
            Ok(())
        });
    }
}

#[cfg(test)]
mod test_support {
    use std::path::{Path, PathBuf};

    pub(crate) const TICKET_TS: &str = include_str!("../tests/fixtures/ticket.ts");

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

        pub(crate) fn write(
            &self,
            relative: &str,
            content: &str,
        ) -> Result<PathBuf, Box<dyn std::error::Error>> {
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, content)?;
            Ok(path)
        }
    }

    pub(crate) fn assert_hegel(
        cases: u64,
        mut property: impl FnMut(
            norn_testkit::hegel::TestCase,
        ) -> Result<(), Box<dyn std::error::Error>>,
    ) {
        use norn_testkit::hegel::{Database, HealthCheck, Hegel, Settings};
        let settings = Settings::new()
            .test_cases(cases)
            .database(Database::Disabled)
            .suppress_health_check([HealthCheck::TooSlow]);
        Hegel::new(|tc| {
            let outcome = property(tc);
            assert!(outcome.is_ok(), "{outcome:?}");
        })
        .settings(settings)
        .run();
    }

    pub(crate) fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    pub(crate) fn tools_norn_ts_root() -> PathBuf {
        repo_root().join("tools/norn-ts")
    }
}
