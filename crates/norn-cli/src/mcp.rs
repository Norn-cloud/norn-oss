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
    use crate::test_support::TempWorkspace;
    use norn_api::mcp::Backend as _;
    use norn_ir::{RuntimeObject, RuntimeValue};

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(3))]
        #[test]
        fn clap_flag_injection_and_outside_check_paths_are_refused(generated in "--help=[a-z]{4}") {
            let injected = Human::current_dir()
                .call(
                    "norn.capabilities",
                    RuntimeObject::from([("cursor".into(), RuntimeValue::String(generated.as_str().into()))]),
                    RuntimeObject::new(),
                )
                .map(|_| ())
                .unwrap_err();
            assert!(injected.explanation.contains("restart"));
            let escaped = Human::current_dir()
                .call(
                    "norn.check",
                    RuntimeObject::from([
                        ("artifacts".into(), RuntimeValue::String("/etc/hosts".into())),
                        ("context".into(), RuntimeValue::String("/etc/hosts".into())),
                    ]),
                    RuntimeObject::new(),
                )
                .map(|_| ())
                .unwrap_err();
            assert!(escaped.explanation.contains("working directory"));
        }
        #[test]
        fn serve_recovers_after_oversized_and_invalid_utf8_lines(generated in 1_usize..4096) {
            let mut session = catalog_session().unwrap().stateless();
            let mut backend = Human::current_dir();
            let mut raw = vec![b'a'; super::MAX_MCP_LINE_BYTES.saturating_add(generated)];
            raw.push(b'\n');
            raw.extend_from_slice(&[0xff, 0xfe, b'\n']);
            raw.extend_from_slice(br#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#);
            raw.push(b'\n');
            let mut cursor = std::io::Cursor::new(raw);
            let mut out = Vec::new();
            super::serve_io(&mut session, &mut backend, &mut cursor, &mut out).unwrap();
            let replies: Vec<serde_json::Value> =
                String::from_utf8(out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
            let codes: Vec<_> = replies.iter().map(|reply| reply.pointer("/error/code")?.as_i64()).collect();
            assert_eq!(codes, [Some(-32600), Some(-32700), None]);
            let last = replies.last().unwrap();
            assert!(last.get("id") == Some(&serde_json::json!(7)) && last.get("result").is_some());
        }
    }

    fn assert_check_refused_outside(
        session: &mut norn_api::mcp::Session,
        backend: &mut Human,
        source: &str,
    ) {
        let req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": { "name": "norn.check", "arguments": { "source": source, "org": "org_ops", "env": "dev" } }
        });
        let reply = session.handle(&req.to_string(), backend).unwrap().unwrap();
        let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
        let result = reply.get("result").unwrap();
        assert_eq!(result.get("isError"), Some(&serde_json::json!(true)));
        let explanation = result.pointer("/structuredContent/explanation").unwrap();
        assert!(explanation.as_str().unwrap().contains("working directory"));
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(3))]
        #[test]
        fn mcp_refuses_parent_traversal_and_escaping_symlink_paths(generated in "[.][.]/[a-z]{6}[.]ts") {
            let ws = TempWorkspace::new("escape-refusal").unwrap();
            let mut session = catalog_session_for(ws.path()).unwrap().stateless();
            let mut backend = Human::with_workspace(ws.path().to_path_buf());
            assert_check_refused_outside(&mut session, &mut backend, generated.as_str());
            #[cfg(unix)]
            {
                let outside = TempWorkspace::new("outside-symlink").unwrap();
                let secret = outside.write("secret.ts", "export const x = 1\n").unwrap();
                std::fs::create_dir_all(ws.path().join("src")).unwrap();
                let link = ws.path().join("src/escape_link.ts");
                std::os::unix::fs::symlink(&secret, &link).unwrap();
                assert_check_refused_outside(&mut session, &mut backend, "src/escape_link.ts");
            }
        }
        #[test]
        fn mcp_check_source_stops_norn_json_walk_at_workspace_root(generated in "org_[a-z]{6}") {
            let parent = TempWorkspace::new("confinement-parent").unwrap();
            parent.write(
                            "norn.json",
                            r#"{"format":"norn-project/1","name":"outside","sources":["workspace/src"],"scope":{"orgId":"org_outside","environmentId":"prod"}}"#,
                        ).unwrap();
            parent.write(".github/workflows/ci.yml", "name: outside-ci\non: push\n").unwrap();
            let workspace_root = parent.path().join("workspace");
            std::fs::create_dir_all(&workspace_root).unwrap();
            parent.write("workspace/src/model.ts", crate::test_support::TICKET_TS).unwrap();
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
                    ("org".into(), RuntimeValue::String(generated.as_str().into())),
                    ("env".into(), RuntimeValue::String("dev".into())),
                ]),
                &workspace_root,
            )
            .unwrap();
            assert!(!with_scope.is_error, "confined check with explicit scope failed: {:?}", with_scope.value);
            assert_eq!(with_scope.value.as_object().and_then(|obj| obj.get("admitted")), Some(&RuntimeValue::Bool(true)));
        }
    }
}
