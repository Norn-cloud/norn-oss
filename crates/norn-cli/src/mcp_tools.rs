//! Read-only MCP tool schemas, path confinement, and command dispatch.
//!
//! Each MCP tool advertises a lean, hand-curated schema (terse imperative descriptions, only the
//! arguments an agent needs, `additionalProperties: false`), but every call is still parsed by
//! the real clap definition and executed by the same handler as the human CLI. A unit test pins
//! every advertised argument to its clap argument, so the two cannot drift apart.

use std::path::{Component, Path, PathBuf};

use clap::{Arg, ArgAction, CommandFactory as _, Parser as _};
use norn_api::mcp::CallOutput;
use norn_api::refusal::Refusal;
use norn_ir::{McpTool, McpToolAnnotations, RuntimeObject, RuntimeValue};
use serde_json::{Map, Value, json};

use crate::authoring::CommandOutput;
use crate::local::suggest::did_you_mean;
use crate::{Cli, Command};

#[path = "mcp_summary.rs"]
mod summary;

pub(crate) use summary::Detail;
use summary::{summarize_check, summarize_compile, summarize_explain};

/// Read-only human CLI subcommands exposed through `norn mcp`.
pub(crate) const PLATFORM_TOOLS: &[&str] = &[
    "capabilities",
    "check",
    "compile",
    "explain",
    "fmt",
    "optimize",
    "test",
    "verify",
];

/// Plain-language guidance returned by `initialize`.
pub(crate) const MCP_INSTRUCTIONS: &str = r#"Run norn.check on source with base ["std"] if needed, norn.explain on diagnostic codes, and norn.test on scenarios. For check, compile and explain, detail defaults to "summary". Request "full" for complete results."#;

/// Plain-language guidance returned by `initialize` when `--explore` is enabled.
pub(crate) const MCP_EXPLORE_INSTRUCTIONS: &str = r#"Run norn.check on source with base ["std"] if needed, norn.explain on diagnostic codes, and norn.test on scenarios. For check, compile and explain, detail defaults to "summary". Request "full" for complete results. Use norn.explore_open to start an in-memory session."#;

/// JSON type of one advertised argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParamKind {
    Text,
    Choice(&'static [&'static str]),
    TextList,
    Flag,
}

/// One advertised MCP argument; `key` is the clap argument id it maps to.
#[derive(Debug)]
pub(crate) struct ParamSpec {
    pub(crate) key: &'static str,
    pub(crate) kind: ParamKind,
    help: &'static str,
}

/// One MCP tool: its lean schema plus an example used in refusals.
#[derive(Debug)]
pub(crate) struct ToolSpec {
    pub(crate) op: &'static str,
    pub(crate) subcommand: Option<&'static str>,
    description: &'static str,
    pub(crate) params: &'static [ParamSpec],
    required: &'static [&'static str],
    detail: bool,
    example: &'static str,
}

const fn param(key: &'static str, kind: ParamKind, help: &'static str) -> ParamSpec {
    ParamSpec { key, kind, help }
}

const ORG: ParamSpec = param("org", ParamKind::Text, "");
const ENV: ParamSpec = param("env", ParamKind::Text, "");
const BASE: ParamSpec = param(
    "base",
    ParamKind::TextList,
    "Base pack paths or \"std\"/\"foundation\".",
);

pub(crate) const TOOL_SPECS: &[ToolSpec] = &[
    ToolSpec {
        op: "capabilities",
        subcommand: None,
        description: "List these Norn tools and their input schemas.",
        params: &[param(
            "cursor",
            ParamKind::Text,
            "nextCursor from the previous page.",
        )],
        required: &[],
        detail: false,
        example: "{}",
    },
    ToolSpec {
        op: "check",
        subcommand: None,
        description: "Check Norn authoring source, or compiled artifacts, without installing anything.",
        params: &[
            param(
                "source",
                ParamKind::Text,
                "TS file/dir (@norn/authoring or /v2), or norn.json app dir.",
            ),
            ORG,
            ENV,
            param(
                "artifacts",
                ParamKind::Text,
                "Compiled artifact JSON file or dir (pair with org/env, norn.json, or context).",
            ),
            param("context", ParamKind::Text, "Checker context JSON."),
            BASE,
            param(
                "lockfile",
                ParamKind::Text,
                "Approved data-path lockfile; refuses any widening.",
            ),
        ],
        required: &[],
        detail: true,
        example: r#"{"source":"src/model.ts","org":"org_demo","env":"dev"}"#,
    },
    ToolSpec {
        op: "compile",
        subcommand: None,
        description: "Compile @norn/authoring or @norn/authoring/v2 TS source to canonical Norn IR.",
        params: &[
            param("path", ParamKind::Text, "TS file or directory."),
            ORG,
            ENV,
        ],
        required: &["path", "org", "env"],
        detail: true,
        example: r#"{"path":"src/model.ts","org":"org_demo","env":"dev"}"#,
    },
    ToolSpec {
        op: "explain",
        subcommand: None,
        description: "Explain an action, law, concept, outline, object, role or diagnostic code.",
        params: &[
            param(
                "kind",
                ParamKind::Text,
                "action, law, concept, outline, object, role, diagnostic, or a diagnostic code.",
            ),
            param("id", ParamKind::Text, "Subject id or diagnostic code."),
            param("defs", ParamKind::Text, "Artifact JSON or dir."),
            BASE,
            param("context", ParamKind::Text, "Checker context JSON."),
            param("format", ParamKind::Choice(&["text", "json"]), ""),
            param(
                "who_can_read",
                ParamKind::Flag,
                "Query read policy and markings for kind=object.",
            ),
            param(
                "principal",
                ParamKind::Text,
                "Concrete principal subject id for runtime read evaluation.",
            ),
            param(
                "role",
                ParamKind::TextList,
                "Concrete principal role(s) for runtime read evaluation.",
            ),
            param(
                "resource",
                ParamKind::Text,
                "Concrete resource id (or Type/id for kind=role) for runtime read evaluation.",
            ),
            param(
                "resource_values",
                ParamKind::Text,
                "JSON object of resource row attributes for runtime read evaluation.",
            ),
            param(
                "revision",
                ParamKind::Text,
                "Optional revision identifier for concrete read evaluation.",
            ),
            param(
                "scope",
                ParamKind::Text,
                "Optional JSON scope object for concrete read evaluation.",
            ),
        ],
        required: &["kind"],
        detail: true,
        example: "{\"kind\":\"diagnostic\",\"id\":\"core.laws.preservation_violated\"}",
    },
    ToolSpec {
        op: "fmt",
        subcommand: None,
        description: "List TS files that need formatting (read-only).",
        params: &[param("path", ParamKind::Text, "File or directory.")],
        required: &["path"],
        detail: false,
        example: r#"{"path":"src"}"#,
    },
    ToolSpec {
        op: "optimize",
        subcommand: None,
        description: "Solve a governed LP, MILP, lexicographic, CVaR, or decision-economics JSON file.",
        params: &[
            param(
                "problem",
                ParamKind::Text,
                "Optimization problem JSON file.",
            ),
            param(
                "economics",
                ParamKind::Text,
                "Decision-economics JSON file.",
            ),
        ],
        required: &[],
        detail: false,
        example: r#"{"problem":"opt/problem.json"}"#,
    },
    ToolSpec {
        op: "test",
        subcommand: None,
        description: "Run norn test scenario files on an isolated in-memory cell.",
        params: &[
            param(
                "scenarios",
                ParamKind::TextList,
                "Scenario JSON files or dirs.",
            ),
            param(
                "source",
                ParamKind::Text,
                "Default authoring source for scenarios without pack.",
            ),
            param(
                "artifacts",
                ParamKind::Text,
                "Default artifact JSON for scenarios without pack.",
            ),
            BASE,
            ORG,
            ENV,
            param(
                "schema",
                ParamKind::Flag,
                "Return the scenario JSON Schema instead.",
            ),
        ],
        required: &[],
        detail: false,
        example: r#"{"scenarios":["tests/scenarios"]}"#,
    },
    ToolSpec {
        op: "verify",
        subcommand: Some("smt"),
        description: "Verify generated SMT translation preservation and non-vacuity obligations in-process (Ring-0 solver or pure-Rust oxiz).",
        params: &[
            param(
                "definitions",
                ParamKind::Text,
                "Artifact JSON array, pack bundle, dir, or .ts source. Pair org and env for standalone TS inputs, including bases.",
            ),
            ORG,
            ENV,
            param(
                "base",
                ParamKind::TextList,
                "Optional retained base artifact JSON files, dirs, or .ts sources.",
            ),
        ],
        required: &["definitions"],
        detail: false,
        example: r#"{"definitions":"artifacts.json"}"#,
    },
];

pub(crate) fn tool_spec(op: &str) -> Option<&'static ToolSpec> {
    TOOL_SPECS.iter().find(|spec| spec.op == op)
}

/// A parameter's JSON Schema; self-explanatory names (`org`, `env`) carry no description.
fn param_schema(spec: &ParamSpec) -> Value {
    let mut schema = match spec.kind {
        ParamKind::Text => json!({ "type": "string" }),
        ParamKind::Choice(values) => json!({ "type": "string", "enum": values }),
        ParamKind::TextList => json!({ "type": "array", "items": { "type": "string" } }),
        ParamKind::Flag => json!({ "type": "boolean" }),
    };
    if !spec.help.is_empty()
        && let Some(obj) = schema.as_object_mut()
    {
        obj.insert("description".to_owned(), json!(spec.help));
    }
    schema
}

/// Projects one tool spec into its lean [`McpTool`] schema.
pub(crate) fn command_tool(spec: &ToolSpec) -> Result<McpTool, String> {
    let mut properties = Map::new();
    for param in spec.params {
        properties.insert(param.key.to_owned(), param_schema(param));
    }
    if spec.detail {
        properties.insert(
            "detail".to_owned(),
            json!({ "type": "string", "enum": ["summary", "full"], "description": "Default summary." }),
        );
    }
    let mut schema = Map::new();
    schema.insert("type".to_owned(), json!("object"));
    schema.insert("additionalProperties".to_owned(), json!(false));
    schema.insert("properties".to_owned(), Value::Object(properties));
    if !spec.required.is_empty() {
        schema.insert("required".to_owned(), json!(spec.required));
    }
    serde_json::from_value(json!({
        "name": format!("norn.{}", spec.op),
        "description": spec.description,
        "inputSchema": schema,
        "annotations": McpToolAnnotations {
            title: None,
            effects: norn_ir::action::ToolEffectHints {
            read_only_hint: Some(true),
            destructive_hint: None,
            idempotent_hint: None,
            },
            open_world_hint: Some(false),
        },
    }))
    .map_err(|error| error.to_string())
}

/// Confines a regular file or directory path strictly inside `workspace_root` without following symlinks.
pub(crate) fn confine_path(path: &Path, workspace_root: &Path) -> Result<PathBuf, Refusal> {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace_root.join(path)
    };
    let rel = candidate.strip_prefix(workspace_root).map_err(|_outside| {
        Refusal::invalid("paths must stay within the current working directory")
    })?;
    verify_relative_no_symlink(rel, workspace_root)?;
    let meta = std::fs::symlink_metadata(&candidate).map_err(|_error| {
        Refusal::invalid("path is unreadable or outside the current working directory")
    })?;
    if meta.file_type().is_symlink() {
        return Err(Refusal::invalid(
            "symlinks are refused; paths must stay within the current working directory",
        ));
    }
    if !meta.is_file() && !meta.is_dir() {
        return Err(Refusal::invalid(
            "paths must be regular files or directories within the current working directory",
        ));
    }
    let canonical_path = std::fs::canonicalize(&candidate).map_err(|_error| {
        Refusal::invalid("path is unreadable or outside the current working directory")
    })?;
    if !canonical_path.starts_with(workspace_root) {
        return Err(Refusal::invalid(
            "paths must stay within the current working directory",
        ));
    }
    Ok(canonical_path)
}

fn verify_relative_no_symlink(rel: &Path, canonical_root: &Path) -> Result<(), Refusal> {
    let mut cursor = canonical_root.to_path_buf();
    for component in rel.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if cursor == canonical_root || !cursor.pop() {
                    return Err(Refusal::invalid(
                        "paths must stay within the current working directory",
                    ));
                }
            }
            Component::Normal(seg) => {
                cursor.push(seg);
                let meta = std::fs::symlink_metadata(&cursor).map_err(|_error| {
                    Refusal::invalid("path is unreadable or outside the current working directory")
                })?;
                if meta.file_type().is_symlink() {
                    return Err(Refusal::invalid(
                        "symlinks are refused; paths must stay within the current working directory",
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(Refusal::invalid(
                    "paths must stay within the current working directory",
                ));
            }
        }
    }
    Ok(())
}

/// Argument vector for clap plus the MCP-only `detail` selector.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct McpArgv {
    pub(crate) argv: Vec<String>,
    pub(crate) detail: Detail,
}

fn bad_argument(spec: &ToolSpec, what: &str) -> Refusal {
    let mut valid: Vec<&str> = spec.params.iter().map(|param| param.key).collect();
    if spec.detail {
        valid.push("detail");
    }
    Refusal::invalid(format!(
        "norn.{}: {what}. Valid arguments: {}. Example: {}",
        spec.op,
        if valid.is_empty() {
            "none".to_owned()
        } else {
            valid.join(", ")
        },
        spec.example
    ))
}

const fn expected_type(kind: ParamKind) -> &'static str {
    match kind {
        ParamKind::Text | ParamKind::Choice(_) => "a string",
        ParamKind::TextList => "an array of strings",
        ParamKind::Flag => "a boolean",
    }
}

/// The string items of `value` for `param`, or an actionable refusal.
fn param_texts(
    spec: &ToolSpec,
    param: &ParamSpec,
    value: RuntimeValue,
) -> Result<Vec<String>, Refusal> {
    let mismatch = || {
        bad_argument(
            spec,
            &format!("`{}` must be {}", param.key, expected_type(param.kind)),
        )
    };
    match (param.kind, value) {
        (ParamKind::Text | ParamKind::TextList, RuntimeValue::String(text)) => Ok(vec![text]),
        (ParamKind::Choice(values), RuntimeValue::String(text)) => {
            if values.contains(&text.as_str()) {
                Ok(vec![text])
            } else {
                Err(bad_argument(
                    spec,
                    &format!(
                        "`{}` must be one of {}{}",
                        param.key,
                        values.join(", "),
                        did_you_mean(&text, values)
                    ),
                ))
            }
        }
        (ParamKind::TextList, RuntimeValue::Array(items)) => items
            .into_iter()
            .map(|item| match item {
                RuntimeValue::String(text) => Ok(text),
                RuntimeValue::Null
                | RuntimeValue::Bool(_)
                | RuntimeValue::Number(_)
                | RuntimeValue::Array(_)
                | RuntimeValue::Object(_) => Err(mismatch()),
            })
            .collect(),
        (ParamKind::Flag, RuntimeValue::Bool(enabled)) => Ok(if enabled {
            vec!["true".to_owned()]
        } else {
            Vec::new()
        }),
        _ => Err(mismatch()),
    }
}

fn find_clap_arg<'a>(subcmd: &'a clap::Command, key: &str) -> Result<&'a Arg, Refusal> {
    subcmd
        .get_arguments()
        .find(|arg| arg.get_id().as_str() == key)
        .ok_or_else(|| {
            Refusal::host(format!(
                "MCP schema drift: `{key}` is not an argument of `norn {}`",
                subcmd.get_name()
            ))
        })
}

fn parse_detail(spec: &ToolSpec, value: &RuntimeValue) -> Result<Detail, Refusal> {
    match value.as_str() {
        Some("summary") => Ok(Detail::Summary),
        Some("full") => Ok(Detail::Full),
        Some(other) => Err(bad_argument(
            spec,
            &format!(
                "`detail` must be summary or full{}",
                did_you_mean(other, &["summary", "full"])
            ),
        )),
        None => Err(bad_argument(spec, "`detail` must be a string")),
    }
}

/// Validates MCP arguments against the lean schema and builds the clap argument vector.
pub(crate) fn build_argv(operation: &str, arguments: RuntimeObject) -> Result<McpArgv, Refusal> {
    let spec = tool_spec(operation).ok_or_else(|| Refusal::invalid("backend unavailable"))?;
    let mut root = Cli::command();
    root.build();
    let top_subcmd = root
        .find_subcommand(operation)
        .ok_or_else(|| Refusal::invalid("unknown command"))?;
    let mut argv = vec!["norn".to_owned(), operation.to_owned()];
    let subcmd = if let Some(sub) = spec.subcommand {
        argv.push(sub.to_owned());
        top_subcmd
            .find_subcommand(sub)
            .ok_or_else(|| Refusal::invalid("unknown subcommand"))?
    } else {
        top_subcmd
    };
    let mut positionals: Vec<(usize, String)> = Vec::new();
    let mut detail = Detail::Summary;
    for required in spec.required {
        if !arguments.contains_key(*required) {
            return Err(bad_argument(
                spec,
                &format!("missing required argument `{required}`"),
            ));
        }
    }
    for (key, value) in arguments {
        if spec.detail && key == "detail" {
            detail = parse_detail(spec, &value)?;
            continue;
        }
        let Some(param) = spec.params.iter().find(|param| param.key == key) else {
            let mut keys: Vec<&str> = spec.params.iter().map(|param| param.key).collect();
            if spec.detail {
                keys.push("detail");
            }
            return Err(bad_argument(
                spec,
                &format!("unknown argument `{key}`{}", did_you_mean(&key, &keys)),
            ));
        };
        let arg = find_clap_arg(subcmd, param.key)?;
        let texts = param_texts(spec, param, value)?;
        if arg.is_positional() {
            let index = arg.get_index().unwrap_or(0);
            positionals.extend(texts.into_iter().map(|text| (index, text)));
        } else {
            push_flag(arg, param.kind, texts, &mut argv)?;
        }
    }
    if !positionals.is_empty() {
        positionals.sort_by_key(|(idx, _)| *idx);
        argv.push("--".to_owned());
        argv.extend(positionals.into_iter().map(|(_, text)| text));
    }
    Ok(McpArgv { argv, detail })
}

fn push_flag(
    arg: &Arg,
    kind: ParamKind,
    texts: Vec<String>,
    argv: &mut Vec<String>,
) -> Result<(), Refusal> {
    let long = arg
        .get_long()
        .ok_or_else(|| Refusal::host("MCP schema drift: flag argument without a long name"))?;
    if kind == ParamKind::Flag {
        if !texts.is_empty() {
            argv.push(format!("--{long}"));
        }
        return Ok(());
    }
    if texts.len() > 1 && !matches!(arg.get_action(), ArgAction::Append) {
        return Err(Refusal::host(format!(
            "MCP schema drift: `--{long}` does not repeat"
        )));
    }
    argv.extend(texts.into_iter().map(|text| format!("--{long}={text}")));
    Ok(())
}

/// One-line clap error with the tool's example, never clap's usage banner.
fn clap_refusal(operation: &str, error: &clap::Error) -> Refusal {
    let rendered = error.to_string();
    let lines: Vec<&str> = rendered
        .lines()
        .map(str::trim)
        .take_while(|line| !line.starts_with("Usage:") && !line.starts_with("For more information"))
        .filter(|line| !line.is_empty())
        .collect();
    let joined = lines.join(" ");
    let message = joined.strip_prefix("error: ").unwrap_or(&joined);
    tool_spec(operation).map_or_else(
        || Refusal::invalid(message.to_owned()),
        |spec| bad_argument(spec, message),
    )
}

/// Wraps a command's stdout as one object: JSON objects verbatim, arrays under `array_key`,
/// anything else as `text`.
pub(crate) fn json_object_output(raw: &str, is_error: bool, array_key: Option<&str>) -> CallOutput {
    let wrap = |field: &str, value: RuntimeValue| CallOutput {
        value: RuntimeValue::Object(RuntimeObject::from([
            ("ok".into(), RuntimeValue::Bool(!is_error)),
            (field.into(), value),
        ])),
        is_error,
    };
    match RuntimeValue::from_json_text(raw) {
        Ok(parsed @ RuntimeValue::Object(_)) => CallOutput {
            value: parsed,
            is_error,
        },
        Ok(parsed @ RuntimeValue::Array(_)) => wrap(array_key.unwrap_or("output"), parsed),
        Ok(
            parsed @ (RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::String(_)),
        ) => wrap("output", parsed),
        Err(_) => wrap("text", RuntimeValue::String(raw.to_owned())),
    }
}

fn from_command_output(
    output: &CommandOutput,
    array_key: Option<&str>,
) -> Result<CallOutput, Refusal> {
    if output.exit_code == 2 {
        return Err(Refusal::invalid(output.stderr.clone()));
    }
    let is_error = output.exit_code != 0;
    Ok(json_object_output(&output.stdout, is_error, array_key))
}

fn confine_opt_path(slot: &mut Option<PathBuf>, workspace_root: &Path) -> Result<(), Refusal> {
    if let Some(path) = slot.as_deref() {
        *slot = Some(confine_path(path, workspace_root)?);
    }
    Ok(())
}

fn confine_all(paths: &mut [PathBuf], workspace_root: &Path) -> Result<(), Refusal> {
    for path in paths {
        if !crate::authoring::base_packs::is_foundation_alias(path) {
            *path = confine_path(path, workspace_root)?;
        }
    }
    Ok(())
}

fn run_mcp_fmt(
    mut fmt_args: crate::authoring::FmtArgs,
    workspace_root: &Path,
) -> Result<CallOutput, Refusal> {
    fmt_args.check = true;
    fmt_args.path = confine_path(&fmt_args.path, workspace_root)?;
    let output = crate::authoring::execute_fmt(&fmt_args);
    if output.exit_code == 2 {
        return Err(Refusal::invalid(output.stderr));
    }
    if let Ok(RuntimeValue::Object(obj)) = RuntimeValue::from_json_text(&output.stdout) {
        return Ok(CallOutput {
            value: RuntimeValue::Object(obj),
            is_error: output.exit_code != 0,
        });
    }
    let unformatted: Vec<RuntimeValue> = output
        .stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| RuntimeValue::String(line.to_owned()))
        .collect();
    let clean = output.exit_code == 0;
    Ok(CallOutput {
        value: RuntimeValue::Object(RuntimeObject::from([
            ("ok".into(), RuntimeValue::Bool(clean)),
            ("formatted".into(), RuntimeValue::Bool(clean)),
            ("unformattedFiles".into(), RuntimeValue::Array(unformatted)),
        ])),
        is_error: !clean,
    })
}

fn run_mcp_check(
    mut check_args: crate::CheckArgs,
    workspace_root: &Path,
    detail: Detail,
) -> Result<CallOutput, Refusal> {
    confine_opt_path(&mut check_args.artifact_input.artifacts, workspace_root)?;
    confine_opt_path(&mut check_args.artifact_input.context, workspace_root)?;
    confine_opt_path(&mut check_args.source_input.source, workspace_root)?;
    confine_opt_path(&mut check_args.source_input.tool_root, workspace_root)?;
    confine_all(&mut check_args.artifact_input.base, workspace_root)?;
    if check_args.proof.write_lockfile.is_some() {
        return Err(Refusal::invalid(
            "MCP norn.check is read-only and refuses --write-lockfile",
        ));
    }
    confine_opt_path(&mut check_args.proof.lockfile, workspace_root)?;
    let output = crate::run_check_args_confined(&check_args, workspace_root);
    from_command_output(&output, None).map(|call| summarize_check(call, detail))
}

fn run_mcp_compile(
    mut compile_args: crate::authoring::CompileArgs,
    workspace_root: &Path,
    detail: Detail,
) -> Result<CallOutput, Refusal> {
    if compile_args.out.is_some() {
        return Err(Refusal::invalid(
            "MCP norn.compile is read-only and refuses --out",
        ));
    }
    compile_args.path = confine_path(&compile_args.path, workspace_root)?;
    confine_opt_path(&mut compile_args.scope.tool_root, workspace_root)?;
    confine_opt_path(&mut compile_args.metadata.root, workspace_root)?;
    confine_opt_path(&mut compile_args.modules, workspace_root)?;
    let output = crate::authoring::execute_compile_confined(&compile_args, workspace_root);
    from_command_output(&output, Some("artifacts")).map(|call| summarize_compile(call, detail))
}

fn run_mcp_explain(
    mut explain_args: crate::explain::ExplainArgs,
    workspace_root: &Path,
    detail: Detail,
) -> Result<CallOutput, Refusal> {
    confine_opt_path(&mut explain_args.defs, workspace_root)?;
    confine_opt_path(&mut explain_args.context, workspace_root)?;
    confine_opt_path(&mut explain_args.translation.wording, workspace_root)?;
    confine_all(&mut explain_args.base, workspace_root)?;
    let (text, admitted) = crate::explain::execute(&explain_args).map_err(|error| {
        Refusal::invalid(format!(
            "norn explain failed: {error}. Repair the named arguments or files and retry. Example: {}",
            tool_spec("explain").map_or("{}", |spec| spec.example)
        ))
    })?;
    Ok(summarize_explain(
        json_object_output(&text, !admitted, None),
        detail,
    ))
}

fn run_mcp_test(
    mut test_args: crate::local::TestArgs,
    workspace_root: &Path,
) -> Result<CallOutput, Refusal> {
    test_args.json = true;
    let output = crate::local::execute_test_confined(&test_args, workspace_root);
    from_command_output(&output, None)
}

fn run_mcp_optimize(
    mut optimize_args: crate::optimize::OptimizeArgs,
    workspace_root: &Path,
) -> Result<CallOutput, Refusal> {
    confine_opt_path(&mut optimize_args.problem, workspace_root)?;
    confine_opt_path(&mut optimize_args.economics, workspace_root)?;
    optimize_args.json = true;
    let output = crate::optimize::execute_with_boundary(&optimize_args, workspace_root);
    from_command_output(&output, None)
}

fn run_mcp_verify(
    mut verify_args: crate::verify::VerifyArgs,
    workspace_root: &Path,
) -> Result<CallOutput, Refusal> {
    match &mut verify_args.backend {
        crate::verify::Backend::Smt {
            definitions, base, ..
        } => {
            *definitions = confine_path(definitions, workspace_root)?;
            for entry in base {
                *entry = confine_path(entry, workspace_root)?;
            }
        }
        crate::verify::Backend::Quint { .. } => {
            return Err(Refusal::invalid(
                "MCP norn.verify supports read-only SMT verification only",
            ));
        }
    }
    let (text, verified) = crate::verify::execute(&verify_args)
        .map_err(|error| Refusal::invalid(format!("norn verify failed: {error}")))?;
    Ok(json_object_output(&text, !verified, None))
}

/// Executes an MCP tool call confined strictly to `workspace_root`.
pub(crate) fn call_tool(
    name: &str,
    arguments: RuntimeObject,
    workspace_root: &Path,
) -> Result<CallOutput, Refusal> {
    let operation = name
        .strip_prefix("norn.")
        .ok_or_else(|| Refusal::invalid("unknown command"))?;
    let McpArgv { argv, detail } = build_argv(operation, arguments)?;
    let parsed = Cli::try_parse_from(argv).map_err(|error| clap_refusal(operation, &error))?;
    match parsed.command {
        Command::Capabilities { cursor } => {
            crate::mcp::capabilities_catalog_for(cursor.as_deref(), workspace_root).map(|value| {
                CallOutput {
                    value,
                    is_error: false,
                }
            })
        }
        Command::Check(check_args) => run_mcp_check(check_args, workspace_root, detail),
        Command::Compile(compile_args) => run_mcp_compile(compile_args, workspace_root, detail),
        Command::Explain(explain_args) => run_mcp_explain(explain_args, workspace_root, detail),
        Command::Fmt(fmt_args) => run_mcp_fmt(fmt_args, workspace_root),
        Command::Optimize(optimize_args) => run_mcp_optimize(optimize_args, workspace_root),
        Command::Test(test_args) => run_mcp_test(test_args, workspace_root),
        Command::Verify(verify_args) => run_mcp_verify(verify_args, workspace_root),
        Command::Mcp(_)
        | Command::Remote(_)
        | Command::Cell(_)
        | Command::Apply(_)
        | Command::Source(_)
        | Command::Profile(_)
        | Command::Question(_)
        | Command::Dashboard(_)
        | Command::Eval { .. }
        | Command::Openapi
        | Command::SourceDigest { .. }
        | Command::Version { .. }
        | Command::Dev(_)
        | Command::Serve(_)
        | Command::Completeness { .. }
        | Command::Perform(_)
        | Command::Mount(_)
        | Command::Add(_)
        | Command::Pack(_)
        | Command::Analyze(_)
        | Command::Science(_)
        | Command::Resolve(_)
        | Command::Intake(_)
        | Command::I18n(_)
        | Command::Worker(_) => Err(Refusal::invalid("backend unavailable")),
    }
}

#[cfg(test)]
#[path = "mcp_tools_tests.rs"]
mod tests;
