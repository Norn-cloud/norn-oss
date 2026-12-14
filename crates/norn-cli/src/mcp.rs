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
        .map(|session| session.with_instructions(crate::mcp_tools::MCP_EXPLORE_INSTRUCTIONS))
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
    use norn_api::refusal::Refusal;
    use norn_ir::{RuntimeObject, RuntimeValue};
    use norn_testkit::hegel::generators as gs;
    use serde_json::{Value, json};

    fn strings(pairs: &[(&str, &str)]) -> RuntimeObject {
        let text = |(k, v): &(&str, &str)| ((*k).to_owned(), RuntimeValue::String((*v).into()));
        pairs.iter().map(text).collect()
    }

    fn refused<T>(result: Result<T, Refusal>, needle: &str) {
        let explanation = result.map(drop).unwrap_err().explanation;
        assert!(explanation.contains(needle), "{needle}: {explanation}");
    }

    #[test]
    fn serve_recovers_after_oversized_and_invalid_utf8_lines() {
        crate::test_support::assert_hegel(8, |tc| {
            let extra = tc.draw(gs::integers::<usize>().min_value(1).max_value(4095));
            let req_id = tc.draw(gs::integers::<u32>().min_value(1).max_value(9999));
            let bad = tc.draw(
                gs::vecs(gs::integers::<u8>().min_value(0x80))
                    .min_size(2)
                    .max_size(12),
            );
            let mut session = catalog_session().unwrap().stateless();
            let mut raw = vec![b'a'; super::MAX_MCP_LINE_BYTES.saturating_add(extra)];
            raw.push(b'\n');
            raw.extend_from_slice(&bad);
            raw.push(b'\n');
            raw.extend_from_slice(
                format!(r#"{{"jsonrpc":"2.0","id":{req_id},"method":"tools/list"}}"#).as_bytes(),
            );
            raw.push(b'\n');
            let (mut cursor, mut out) = (std::io::Cursor::new(raw), Vec::new());
            let mut human = Human::current_dir();
            super::serve_io(&mut session, &mut human, &mut cursor, &mut out)?;
            let replies: Vec<Value> = String::from_utf8(out)?
                .lines()
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()?;
            let codes: Vec<_> = replies
                .iter()
                .map(|r| r.pointer("/error/code")?.as_i64())
                .collect();
            assert_eq!(codes, [Some(-32600), Some(-32700), None]);
            let last = replies.last().ok_or("no reply")?;
            assert!(
                last["id"] == json!(req_id) && last.get("result").is_some(),
                "{last}"
            );
            Ok(())
        });
    }

    fn assert_check_refused_outside(
        session: &mut norn_api::mcp::Session,
        backend: &mut Human,
        source: &str,
    ) {
        let req = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": "norn.check", "arguments": { "source": source, "org": "org_ops", "env": "dev" } }});
        let reply = session.handle(&req.to_string(), backend).unwrap().unwrap();
        let result = serde_json::from_str::<Value>(&reply).unwrap()["result"].take();
        let explanation = result.pointer("/structuredContent/explanation").unwrap();
        let refused = explanation.as_str().unwrap().contains("working directory");
        assert!(result["isError"] == json!(true) && refused, "{result}");
    }

    #[test]
    fn mcp_refuses_flag_injection_parent_traversal_and_escaping_paths() {
        crate::test_support::assert_hegel(8, |tc| {
            let flag = tc.draw(gs::from_regex("--[a-z]{2,8}=[a-z0-9]{1,8}").fullmatch(true));
            let depth = tc.draw(gs::integers::<usize>().min_value(1).max_value(4));
            let leaf = tc.draw(gs::from_regex("[a-z]{3,8}[.]ts").fullmatch(true));
            let cursor = strings(&[("cursor", flag.as_str())]);
            refused(
                Human::current_dir().call("norn.capabilities", cursor, <_>::default()),
                "restart",
            );
            let outside = strings(&[("artifacts", "/etc/hosts"), ("context", "/etc/hosts")]);
            refused(
                Human::current_dir().call("norn.check", outside, RuntimeObject::new()),
                "working directory",
            );
            let escape = format!("{}{leaf}", "../".repeat(depth));
            let ws = TempWorkspace::new("escape-refusal")?;
            let mut session = catalog_session_for(ws.path()).unwrap().stateless();
            let mut backend = Human::with_workspace(ws.path().to_path_buf());
            assert_check_refused_outside(&mut session, &mut backend, &escape);
            #[cfg(unix)]
            {
                let outside = TempWorkspace::new("outside-symlink")?;
                let secret = outside.write(&leaf, "export const x = 1\n")?;
                std::fs::create_dir_all(ws.path().join("src"))?;
                let link_rel = format!("src/{leaf}");
                std::os::unix::fs::symlink(&secret, ws.path().join(&link_rel))?;
                assert_check_refused_outside(&mut session, &mut backend, &link_rel);
            }
            Ok(())
        });
    }

    #[test]
    fn mcp_check_source_stops_norn_json_walk_at_workspace_root() {
        crate::test_support::assert_hegel(4, |tc| {
            let org = tc.draw(gs::from_regex("org_[a-z]{4,8}").fullmatch(true));
            let env = tc.draw(gs::from_regex("[a-z]{3,8}").fullmatch(true));
            let rel = tc.draw(gs::from_regex("src/[a-z]{3,8}[.]ts").fullmatch(true));
            let parent = TempWorkspace::new("confinement-parent")?;
            let outside = r#"{"format":"norn-project/1","name":"outside","sources":["workspace/src"],"scope":{"orgId":"org_outside","environmentId":"prod"}}"#;
            parent.write("norn.json", outside)?;
            parent.write(".github/workflows/ci.yml", "name: outside-ci\non: push\n")?;
            parent.write(&format!("workspace/{rel}"), crate::test_support::TICKET_TS)?;
            let root = parent.path().join("workspace");
            let check = |args: &[(&str, &str)]| {
                crate::mcp_tools::call_tool("norn.check", strings(args), &root)
            };
            let source = ("source", rel.as_str());
            refused(check(&[source]), "--org");
            refused(check(&[source]), "--env");
            let scoped = check(&[source, ("org", org.as_str()), ("env", env.as_str())]).unwrap();
            let admitted = scoped.value.as_object().and_then(|obj| obj.get("admitted"));
            assert!(
                !scoped.is_error && admitted == Some(&RuntimeValue::Bool(true)),
                "{:?}",
                scoped.value
            );
            Ok(())
        });
    }
}
