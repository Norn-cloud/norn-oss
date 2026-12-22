use norn_api::{
    mcp::{Backend, CallOutput, Session},
    refusal::Refusal,
};
use norn_ir::{McpTool, RuntimeObject, RuntimeValue};
use std::collections::BTreeSet;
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
    caller_clearance: BTreeSet<String>,
}

impl Human {
    #[cfg(test)]
    const fn current_dir() -> Self {
        Self {
            workspace_root: None,
            caller_clearance: BTreeSet::new(),
        }
    }

    const fn with_workspace(root: PathBuf) -> Self {
        Self {
            workspace_root: Some(root),
            caller_clearance: BTreeSet::new(),
        }
    }

    #[cfg(test)]
    const fn with_workspace_and_clearance(
        root: PathBuf,
        caller_clearance: BTreeSet<String>,
    ) -> Self {
        Self {
            workspace_root: Some(root),
            caller_clearance,
        }
    }

    fn call_check_answerable(
        &self,
        arguments: RuntimeObject,
        workspace_root: &Path,
    ) -> Result<CallOutput, Refusal> {
        let request_bytes = RuntimeValue::Object(arguments)
            .canonical_json()
            .map_err(Refusal::host)?;
        let request_json = String::from_utf8(request_bytes).map_err(Refusal::host)?;
        let (artifacts_json, context_json) =
            load_answerable_workspace(workspace_root, &self.caller_clearance)?;
        let report_json =
            norn_checker_wasm::check_answerable_json(&artifacts_json, &request_json, &context_json)
                .map_err(|error| {
                    if matches!(error, norn_checker_wasm::AbiError::InvalidInput { .. }) {
                        Refusal::invalid(error.to_string())
                    } else {
                        Refusal::host(error.to_string())
                    }
                })?;
        let value = RuntimeValue::from_json_text(&report_json).map_err(Refusal::host)?;
        Ok(CallOutput {
            value,
            is_error: false,
        })
    }
}

fn load_answerable_workspace(
    workspace_root: &Path,
    caller_clearance: &BTreeSet<String>,
) -> Result<(String, String), Refusal> {
    let root_dir = crate::authoring::TrustedDir::open(workspace_root).map_err(Refusal::invalid)?;
    let mut budget = crate::authoring::InvocationBudget::new();

    let artifacts_json = if root_dir
        .try_read_regular_file_rel(Path::new("norn.json"), &mut budget)
        .map_err(Refusal::invalid)?
        .is_some()
    {
        let compile_args = crate::authoring::CompileArgs {
            path: workspace_root.to_path_buf(),
            ..crate::authoring::CompileArgs::default()
        };
        let (compiled, _) =
            crate::authoring::compile_local_pack(&compile_args, Some(workspace_root)).map_err(
                |failure| match failure {
                    crate::authoring::AuthoringFailure::Diagnostics(doc)
                    | crate::authoring::AuthoringFailure::Io(doc) => Refusal::invalid(doc),
                },
            )?;
        compiled
    } else if let Some(raw) = root_dir
        .try_read_regular_file_rel(Path::new("artifacts.json"), &mut budget)
        .map_err(Refusal::invalid)?
    {
        raw
    } else {
        "[]".to_owned()
    };

    let mut context = serde_json::Map::new();
    context.insert(
        "callerClearance".to_owned(),
        serde_json::to_value(caller_clearance).map_err(Refusal::host)?,
    );
    context.insert(
        "base".to_owned(),
        serde_json::from_str(crate::authoring::base_packs::foundation_artifacts_json())
            .map_err(Refusal::host)?,
    );
    for (file_name, field_name) in [
        ("metrics.json", "metrics"),
        ("lcwa.json", "lcwa"),
        ("owa.json", "owa"),
    ] {
        if let Some(raw) = root_dir
            .try_read_regular_file_rel(Path::new(file_name), &mut budget)
            .map_err(Refusal::invalid)?
        {
            let parsed: serde_json::Value = serde_json::from_str(&raw).map_err(|error| {
                Refusal::invalid(format!("invalid workspace {file_name}: {error}"))
            })?;
            context.insert(field_name.to_owned(), parsed);
        }
    }

    let context_json =
        serde_json::to_string(&serde_json::Value::Object(context)).map_err(Refusal::host)?;
    Ok((artifacts_json, context_json))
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
        if name == norn_checker_wasm::CHECK_ANSWERABLE_TOOL_NAME {
            return self.call_check_answerable(arguments, &workspace_root);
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

fn serving_session_for(workspace_root: &Path) -> Result<Session, Refusal> {
    let mut tools = platform_tools().map_err(Refusal::host)?;
    tools.push(norn_checker_wasm::check_answerable_tool());
    let binding = workspace_root.to_string_lossy().into_owned();
    Session::new(tools, &binding)
        .map(|session| session.with_instructions(crate::mcp_tools::MCP_INSTRUCTIONS))
}

pub(super) fn serve() -> Result<(String, bool), String> {
    let cwd = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .map_err(|e| e.to_string())?;
    let mut session = serving_session_for(&cwd).map_err(|error| error.explanation)?;
    let mut backend = Human::with_workspace(cwd);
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

    const TICKET_V2_TS: &str = "import { Norn, T } from \"@norn/authoring/v2\"\nexport const ops = Norn.domain({ namespace: \"ops\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"ops.desk\" })\nexport const desk = Norn.access(ops, { id: \"desk\", roles: [\"agent\"] })\nexport const Ticket = Norn.object(ops, { name: \"Ticket\", implements: [\"ops.WorkItem\"], properties: { ticket_id: T.text({ maxBytes: 64 }) } })\n";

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
            parent.write(&format!("workspace/{rel}"), TICKET_V2_TS)?;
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

    fn marked_order_artifacts() -> Value {
        json!([
            {
                "irVersion": "0.1", "artifactId": "commerce.markings.v2", "kind": "entity",
                "namespace": "commerce", "name": "commerce.markings", "version": "0.1.0",
                "lifecycle": "draft", "scope": {}, "dependencies": [],
                "provenance": { "source": "authoring_sdk" },
                "payload": {
                    "entityVersion": "2.0",
                    "markings": [{
                        "id": "pii.contact", "label": "Contact PII", "severity": "high",
                        "category": "pii", "mask": { "kind": "redacted" }
                    }]
                }
            },
            {
                "irVersion": "0.1", "artifactId": "commerce.Order.entity.v2", "kind": "entity",
                "namespace": "commerce", "name": "commerce.Order", "version": "0.1.0",
                "lifecycle": "draft", "scope": {}, "dependencies": [],
                "provenance": { "source": "authoring_sdk" },
                "payload": {
                    "entityVersion": "2.0",
                    "objectType": {
                        "name": "commerce.Order",
                        "properties": [
                            { "id": "region", "type": { "kind": "text" } },
                            { "id": "customer_email", "type": { "kind": "text" }, "markings": ["pii.contact"] }
                        ]
                    }
                }
            }
        ])
    }

    fn handle_json(
        session: &mut norn_api::mcp::Session,
        backend: &mut Human,
        req: &Value,
    ) -> Value {
        let reply = session.handle(&req.to_string(), backend).unwrap().unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    #[test]
    fn mcp_row_counts_require_the_requested_population() {
        let ws = TempWorkspace::new("row-counts-mcp").unwrap();
        let mut artifacts = marked_order_artifacts();
        artifacts[1]["payload"]["objectType"]["properties"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"ordered_at","type":{"kind":"timestamp","timezone":"utc"}}));
        ws.write("artifacts.json", &artifacts.to_string()).unwrap();
        ws.write("metrics.json", &json!([{
            "name":"commerce.orders","label":"Orders","type":"simple",
            "type_params":{"expr":"*","metric_aggregation_params":{
                "semantic_model":"commerce.Order","agg":"count","agg_time_dimension":"ordered_at"}},
            "x-norn":{"irVersion":"0.1","additivity":{"kind":"additive"},"owner":"analytics","certified":true}
        }]).to_string()).unwrap();
        let mut session = super::serving_session_for(ws.path()).unwrap().stateless();
        let mut user = Human::with_workspace(ws.path().to_path_buf());
        let mut ask = |id, ty: &str| {
            let req = json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":"norn_check_answerable","arguments":{
                "rowCounts":{"commerce.orders":ty},"requireClosedWorld":false
            }}});
            handle_json(&mut session, &mut user, &req)["result"]["structuredContent"].clone()
        };
        assert_eq!(ask(1, "commerce.Order")["answerable"], true);
        let rejected = ask(2, "commerce.Customer");
        assert_eq!(rejected["answerable"], false);
        assert_eq!(rejected["blockers"][0]["kind"], "population_mismatch");
    }

    #[test]
    fn mcp_answers_about_records_that_implement_foundation_interfaces() {
        let ws = TempWorkspace::new("foundation-answers-mcp").unwrap();
        let mut artifacts = marked_order_artifacts();
        artifacts[1]["payload"]["objectType"]["implements"] = json!(["core.Process"]);
        ws.write("artifacts.json", &artifacts.to_string()).unwrap();
        let mut session = super::serving_session_for(ws.path()).unwrap().stateless();
        let mut user = Human::with_workspace(ws.path().to_path_buf());
        let mut ask = |id, dimension: &str| {
            let req = json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":"norn_check_answerable","arguments":{
                "objectTypes":["commerce.Order"],"dimensions":[dimension]
            }}});
            handle_json(&mut session, &mut user, &req)["result"]["structuredContent"].clone()
        };
        let answered = ask(1, "region");
        assert_eq!(answered["answerable"], true, "{answered}");
        let missing = ask(2, "colour");
        assert_eq!(missing["blockers"][0]["kind"], "missing_dimension");
        assert_eq!(missing["blockers"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn mcp_dispatches_norn_check_answerable_with_server_filled_clearance() {
        let ws = TempWorkspace::new("check-answerable-mcp").unwrap();
        ws.write("artifacts.json", &marked_order_artifacts().to_string())
            .unwrap();

        let mut session = super::serving_session_for(ws.path()).unwrap().stateless();
        let mut guest = Human::with_workspace(ws.path().to_path_buf());

        let list_req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        let list_val = handle_json(&mut session, &mut guest, &list_req);
        let tools = list_val["result"]["tools"].as_array().unwrap();
        let tool = tools
            .iter()
            .find(|item| item["name"] == json!("norn_check_answerable"))
            .expect("norn_check_answerable registered");
        assert!(
            tool["inputSchema"]["properties"]
                .get("callerClearance")
                .is_none()
        );
        assert_eq!(
            tool["outputSchema"]["properties"]["format"]["const"],
            json!("norn-checker/answerable@1")
        );

        let spoof_req = json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {
                "name": "norn_check_answerable",
                "arguments": {
                    "objectTypes": ["commerce.Order"],
                    "dimensions": ["customer_email"],
                    "callerClearance": ["pii.contact"]
                }
            }
        });
        let spoof_val = handle_json(&mut session, &mut guest, &spoof_req);
        assert_eq!(spoof_val["result"]["isError"], json!(true));

        let call_req = json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {
                "name": "norn_check_answerable",
                "arguments": {
                    "objectTypes": ["commerce.Order"],
                    "dimensions": ["customer_email"],
                    "requireClosedWorld": true
                }
            }
        });
        let blocked_val = handle_json(&mut session, &mut guest, &call_req);
        let blocked_content = &blocked_val["result"]["structuredContent"];
        assert_eq!(
            blocked_content["format"],
            json!("norn-checker/answerable@1")
        );
        assert_eq!(blocked_content["answerable"], json!(false));

        let mut cleared = Human::with_workspace_and_clearance(
            ws.path().to_path_buf(),
            std::collections::BTreeSet::from(["pii.contact".to_owned()]),
        );
        let ok_val = handle_json(&mut session, &mut cleared, &call_req);
        let ok_content = &ok_val["result"]["structuredContent"];
        assert_eq!(ok_content["format"], json!("norn-checker/answerable@1"));
        assert_eq!(ok_content["answerable"], json!(true));
        assert_eq!(ok_content["coverageBps"], json!(10_000));
    }
}
