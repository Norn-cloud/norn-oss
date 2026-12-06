//! Stdio adapter over the human command catalog; unavailable backends are absent.
use norn_api::{
    mcp::{Backend, CallOutput, Session},
    refusal::Refusal,
};
use norn_ir::{McpTool, RuntimeObject, RuntimeValue};
use std::io::{BufRead as _, Read as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MAX_MCP_LINE_BYTES: usize = 1024 * 1024;
const MCP_DISCARD_CHUNK_BYTES: u64 = 4096;

fn platform_tools() -> Result<Vec<McpTool>, String> {
    static TOOLS: OnceLock<Result<Vec<McpTool>, String>> = OnceLock::new();
    TOOLS
        .get_or_init(|| {
            crate::mcp_tools::PLATFORM_TOOLS
                .iter()
                .map(|name| {
                    let spec = crate::mcp_tools::tool_spec(name)
                        .ok_or_else(|| format!("missing {name} tool spec"))?;
                    crate::mcp_tools::command_tool(spec)
                })
                .collect()
        })
        .clone()
}

struct Human {
    workspace_root: Option<PathBuf>,
    explore: Option<norn_api::explore::ExploreManager>,
}

impl Human {
    #[cfg(test)]
    const fn current_dir() -> Self {
        Self {
            workspace_root: None,
            explore: None,
        }
    }

    /// Serve every call against `root`, resolved once when the session starts.
    const fn with_workspace(root: PathBuf) -> Self {
        Self {
            workspace_root: Some(root),
            explore: None,
        }
    }
}

impl Backend for Human {
    fn call(
        &mut self,
        name: &str,
        arguments: RuntimeObject,
        _metadata: RuntimeObject,
    ) -> Result<CallOutput, Refusal> {
        let workspace_root = match &self.workspace_root {
            Some(root) => root.clone(),
            None => std::env::current_dir()
                .and_then(std::fs::canonicalize)
                .map_err(Refusal::host)?,
        };
        if let Some(manager) = &mut self.explore
            && name.starts_with("norn.explore_")
        {
            return crate::explore_mcp::call(manager, name, arguments, &workspace_root);
        }
        crate::mcp_tools::call_tool(name, arguments, &workspace_root)
    }
}

pub(crate) fn catalog_session_for(workspace_root: &Path) -> Result<Session, Refusal> {
    let binding = workspace_root.to_string_lossy().into_owned();
    Session::new(platform_tools().map_err(Refusal::host)?, &binding)
}

fn catalog_session() -> Result<Session, Refusal> {
    let cwd = std::env::current_dir().map_err(Refusal::host)?;
    catalog_session_for(&cwd)
}

pub(crate) fn capabilities_catalog_for(
    cursor: Option<&str>,
    workspace_root: &Path,
) -> Result<RuntimeValue, Refusal> {
    catalog_session_for(workspace_root)?.catalog(cursor, None)
}

fn capabilities_catalog(cursor: Option<&str>) -> Result<RuntimeValue, Refusal> {
    catalog_session()?.catalog(cursor, None)
}
pub(super) fn capabilities(cursor: Option<&str>) -> Result<(String, bool), String> {
    let catalog = capabilities_catalog(cursor).map_err(|e| e.explanation)?;
    let document = String::from_utf8(catalog.canonical_json().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    Ok((document, true))
}

fn drain_until_newline(input: &mut impl std::io::BufRead) -> Result<(), String> {
    let mut discard = Vec::new();
    loop {
        discard.clear();
        let read = input
            .by_ref()
            .take(MCP_DISCARD_CHUNK_BYTES)
            .read_until(b'\n', &mut discard)
            .map_err(|e| e.to_string())?;
        if read == 0 || discard.ends_with(b"\n") {
            return Ok(());
        }
    }
}

fn write_protocol_error(
    output: &mut impl std::io::Write,
    code: i32,
    message: &str,
) -> Result<(), String> {
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": serde_json::Value::Null,
        "error": {
            "code": code,
            "message": message,
        }
    });
    writeln!(output, "{payload}").map_err(|e| e.to_string())?;
    output.flush().map_err(|e| e.to_string())
}

fn serve_io(
    session: &mut Session,
    backend: &mut impl Backend,
    input: &mut impl std::io::BufRead,
    output: &mut impl std::io::Write,
) -> Result<(), String> {
    let mut line = Vec::new();
    let max_read = u64::try_from(MAX_MCP_LINE_BYTES)
        .map_err(|e| e.to_string())?
        .saturating_add(1);
    loop {
        line.clear();
        let bytes = input
            .by_ref()
            .take(max_read)
            .read_until(b'\n', &mut line)
            .map_err(|e| e.to_string())?;
        if bytes == 0 {
            break;
        }
        if bytes > MAX_MCP_LINE_BYTES {
            if !line.ends_with(b"\n") {
                drain_until_newline(input)?;
            }
            write_protocol_error(output, -32600, "MCP message exceeds 1 MiB")?;
            continue;
        }
        let Ok(source) = std::str::from_utf8(&line) else {
            write_protocol_error(output, -32700, "MCP message is not valid UTF-8")?;
            continue;
        };
        if let Some(response) = session.handle(source, backend).map_err(|e| e.message)? {
            writeln!(output, "{response}").map_err(|e| e.to_string())?;
            output.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The stdio session: the catalog plus the authoring-loop `initialize` instructions.
fn serving_session_for(workspace_root: &Path) -> Result<Session, Refusal> {
    Ok(catalog_session_for(workspace_root)?.with_instructions(crate::mcp_tools::MCP_INSTRUCTIONS))
}

fn exploring_session_for(root: &Path) -> Result<Session, String> {
    let mut tools = platform_tools()?;
    tools.extend(crate::explore_mcp::tools()?);
    Session::new(tools, &root.to_string_lossy())
        .map_err(|error| error.explanation)
        .map(|session| session.with_instructions(crate::mcp_tools::MCP_INSTRUCTIONS))
}

#[cfg(test)]
pub(crate) fn explore_stream(root: &Path, mut input: &[u8]) -> Result<Vec<u8>, String> {
    let mut session = exploring_session_for(root)?;
    let mut backend = Human::with_workspace(root.to_path_buf());
    backend.explore = Some(norn_api::explore::ExploreManager::default());
    let mut output = Vec::new();
    serve_io(&mut session, &mut backend, &mut input, &mut output)?;
    Ok(output)
}

pub(super) fn serve(explore: bool) -> Result<(String, bool), String> {
    let cwd = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .map_err(|e| e.to_string())?;
    let mut session = if explore {
        exploring_session_for(&cwd)?
    } else {
        serving_session_for(&cwd).map_err(|error| error.explanation)?
    };
    let mut backend = Human::with_workspace(cwd);
    if explore {
        backend.explore = Some(norn_api::explore::ExploreManager::default());
    }
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    serve_io(&mut session, &mut backend, &mut input, &mut output)?;
    Ok((String::new(), true))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "human/MCP correspondence assertions")]
mod tests {
    use super::{Human, catalog_session, catalog_session_for};
    use norn_api::mcp::Backend as _;
    use norn_ir::{RuntimeObject, RuntimeValue};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static MCP_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct ScratchWorkspace(PathBuf);

    impl ScratchWorkspace {
        fn new(label: &str) -> Self {
            let seq = MCP_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join(format!("norn-cli-mcp-{label}-{}-{seq}", std::process::id()));
            let _stale = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(std::fs::canonicalize(&root).unwrap())
        }

        fn write(&self, rel: &str, content: &str) -> PathBuf {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&path, content).unwrap();
            path
        }
    }

    impl Drop for ScratchWorkspace {
        fn drop(&mut self) {
            let _cleanup = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn clap_flag_injection_and_outside_check_paths_are_refused() {
        let injected = Human::current_dir()
            .call(
                "norn.capabilities",
                RuntimeObject::from([("cursor".into(), RuntimeValue::String("--help".into()))]),
                RuntimeObject::new(),
            )
            .map(|_| ())
            .unwrap_err();
        assert!(injected.explanation.contains("restart"));

        let escaped = Human::current_dir()
            .call(
                "norn.check",
                RuntimeObject::from([
                    (
                        "artifacts".into(),
                        RuntimeValue::String("/etc/hosts".into()),
                    ),
                    ("context".into(), RuntimeValue::String("/etc/hosts".into())),
                ]),
                RuntimeObject::new(),
            )
            .map(|_| ())
            .unwrap_err();
        assert!(escaped.explanation.contains("working directory"));
    }

    #[test]
    fn serve_recovers_after_oversized_and_invalid_utf8_lines() {
        let mut session = catalog_session().unwrap().stateless();
        let mut backend = Human::current_dir();
        let mut raw = vec![b'a'; super::MAX_MCP_LINE_BYTES.saturating_add(16)];
        raw.push(b'\n');
        raw.extend_from_slice(&[0xff, 0xfe, b'\n']);
        raw.extend_from_slice(br#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#);
        raw.push(b'\n');
        let mut cursor = std::io::Cursor::new(raw);
        let mut out = Vec::new();
        super::serve_io(&mut session, &mut backend, &mut cursor, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        let first: serde_json::Value = serde_json::from_str(lines.first().unwrap()).unwrap();
        assert_eq!(
            first.pointer("/error/code"),
            Some(&serde_json::json!(-32600))
        );
        let second: serde_json::Value = serde_json::from_str(lines.get(1).unwrap()).unwrap();
        assert_eq!(
            second.pointer("/error/code"),
            Some(&serde_json::json!(-32700))
        );
        let third: serde_json::Value = serde_json::from_str(lines.get(2).unwrap()).unwrap();
        assert_eq!(third.get("id"), Some(&serde_json::json!(7)));
        assert!(third.get("result").is_some());
    }

    fn mcp_call(
        session: &mut norn_api::mcp::Session,
        backend: &mut Human,
        id: u64,
        name: &str,
        arguments: &serde_json::Value,
    ) -> serde_json::Value {
        let req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        });
        let reply = session.handle(&req.to_string(), backend).unwrap().unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    #[test]
    fn mcp_refuses_parent_traversal_and_escaping_symlink_paths() {
        let ws = ScratchWorkspace::new("escape-refusal");
        let mut session = catalog_session_for(&ws.0).unwrap().stateless();
        let mut backend = Human::with_workspace(ws.0.clone());

        let escape_res = mcp_call(
            &mut session,
            &mut backend,
            7,
            "norn.check",
            &serde_json::json!({
                "source": "../escape.ts",
                "org": "org_ops",
                "env": "dev"
            }),
        );
        assert_eq!(
            escape_res.pointer("/result/isError"),
            Some(&serde_json::json!(true))
        );
        assert!(
            escape_res
                .pointer("/result/structuredContent/explanation")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|text| text.contains("working directory"))
        );

        #[cfg(unix)]
        {
            let outside = ScratchWorkspace::new("outside-symlink");
            let secret = outside.write("secret.ts", "export const x = 1\n");
            std::fs::create_dir_all(ws.0.join("src")).unwrap();
            let link = ws.0.join("src/escape_link.ts");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            let sym_res = mcp_call(
                &mut session,
                &mut backend,
                8,
                "norn.check",
                &serde_json::json!({
                    "source": "src/escape_link.ts",
                    "org": "org_ops",
                    "env": "dev"
                }),
            );
            assert_eq!(
                sym_res.pointer("/result/isError"),
                Some(&serde_json::json!(true))
            );
            assert!(
                sym_res
                    .pointer("/result/structuredContent/explanation")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|text| text.contains("working directory"))
            );
        }
    }

    #[test]
    fn mcp_check_source_stops_norn_json_walk_at_workspace_root() {
        let parent = ScratchWorkspace::new("confinement-parent");
        parent.write(
            "norn.json",
            r#"{"format":"norn-project/1","name":"outside","sources":["workspace/src"],"scope":{"orgId":"org_outside","environmentId":"prod"}}"#,
        );
        parent.write(".github/workflows/ci.yml", "name: outside-ci\non: push\n");
        let workspace_root = parent.0.join("workspace");
        std::fs::create_dir_all(&workspace_root).unwrap();
        parent.write(
            "workspace/src/model.ts",
            r#"import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const Ticket = Norn.type({
  name: "ops.Ticket",
  title: "Ticket",
  version: "0.1.0",
  properties: Schema.Struct({ ticket_id: Schema.String }),
  identity: [{ name: "primary", properties: ["ticket_id"] }],
})
"#,
        );

        let without_scope = crate::mcp_tools::call_tool(
            "norn.check",
            RuntimeObject::from([("source".into(), RuntimeValue::String("src/model.ts".into()))]),
            &workspace_root,
        );
        let refusal = without_scope.map(|_| ()).unwrap_err();
        assert!(
            refusal.explanation.contains("--org") && refusal.explanation.contains("--env"),
            "expected missing-scope refusal without reading parent norn.json, got: {refusal:?}"
        );

        let with_scope = crate::mcp_tools::call_tool(
            "norn.check",
            RuntimeObject::from([
                ("source".into(), RuntimeValue::String("src/model.ts".into())),
                ("org".into(), RuntimeValue::String("org_ws".into())),
                ("env".into(), RuntimeValue::String("dev".into())),
            ]),
            &workspace_root,
        )
        .unwrap();
        assert!(
            !with_scope.is_error,
            "confined check with explicit scope failed: {:?}",
            with_scope.value
        );
        assert_eq!(
            with_scope
                .value
                .as_object()
                .and_then(|obj| obj.get("admitted")),
            Some(&RuntimeValue::Bool(true))
        );
    }
}
