//! `norn test --schema`, did-you-mean scenario errors, and confined (MCP) scenario runs.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use super::scenario::{TestArgs, execute_test, execute_test_confined};

type TestResult = Result<(), Box<dyn Error>>;

static SEQ: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Result<Self, Box<dyn Error>> {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "norn-cli-scenario-{label}-{}-{seq}",
            std::process::id()
        ));
        if root.exists() {
            std::fs::remove_dir_all(&root)?;
        }
        std::fs::create_dir_all(&root)?;
        Ok(Self(std::fs::canonicalize(&root)?))
    }

    fn write(&self, rel: &str, text: &str) -> Result<PathBuf, Box<dyn Error>> {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, text)?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(_cleanup) = std::fs::remove_dir_all(&self.0) {}
    }
}

fn args_for(scenarios: Vec<PathBuf>) -> TestArgs {
    TestArgs {
        scenarios,
        schema: false,
        source: None,
        artifacts: None,
        base: Vec::new(),
        org: None,
        env: None,
        json: true,
    }
}

fn run_one(scratch: &Scratch, scenario: &Value) -> Result<String, Box<dyn Error>> {
    let path = scratch.write("scenario.json", &scenario.to_string())?;
    let output = execute_test(&args_for(vec![path]));
    assert_eq!(output.exit_code, 2, "expected a usage error: {output:?}");
    Ok(output.stderr)
}

const TICKET_TS: &str = r#"import { Schema } from "effect"; import { Norn } from "@norn/authoring"
export const Ticket = Norn.type({ name: "ops.Ticket", title: "Ticket", version: "0.1.0", properties: Schema.Struct({ ticket_id: Schema.String }), identity: [{ name: "primary", properties: ["ticket_id"] }] })
"#;

#[test]
fn scenario_upload_ingests_verified_csv_through_admitted_mapping() -> TestResult {
    let scratch = Scratch::new("upload-ingest")?;
    scratch.write("capture.ts", OBSERVATION_TS)?;
    let csv = "id,quantity\nvalid,7\ninvalid,-1\n";
    let sha = norn_api::uploads::sha256_hex(csv.as_bytes());
    let (owner, reader) = (
        json!({"userId": "owner", "roles": ["owner"]}),
        json!({"userId": "reader", "roles": ["member"]}),
    );
    let up = |text: &str, mapping: &str, extra: Value, expect: Value| {
        let mut s = json!({"op": "upload", "actor": owner, "fileName": "r.csv", "contentType": "text/csv", "text": text, "sha256": sha, "mapping": mapping, "dataset": "Rows", "expect": expect});
        if let (Some(dst), Some(src)) = (s.as_object_mut(), extra.as_object()) {
            dst.extend(src.clone());
        }
        s
    };
    let scenario = scratch.write("upload-ingest.json", &json!({
        "name": "upload-ingest", "org": "org_demo", "env": "dev", "pack": {"source": "capture.ts"},
        "steps": [
            up(csv, "capture.mapping", json!({"as": "batch"}), json!({"outputContains": {"rows": 2, "landed": 2, "quarantined": 0, "mapping": "capture.mapping", "sha256": sha}})),
            {"op": "get_object", "type": "capture.Row", "id": "valid", "actor": reader, "expect": {"ok": true, "fields": {"id": "valid", "quantity": 7}}},
            quarantine_step("invalid", Some(&reviewer()), true, 1),
            up(csv, "missing.mapping", json!({}), json!({"refusalCode": "upload.mapping_not_admitted"})),
            up(csv, "capture.mapping", json!({"mappingSha256": "0".repeat(64)}), json!({"refusalCode": "upload.mapping_mismatch"})),
            up("id,quantity\ntampered,9\n", "capture.mapping", json!({}), json!({"refusalCode": "upload.changed"})),
            {"op": "get_object", "type": "capture.Row", "id": "tampered", "actor": reader, "expect": {"ok": false, "refusalCode": "object.not_found"}},
            {"op": "action", "actionId": "capture.create", "idempotencyKey": "k-bind", "actor": reader, "input": {"quantity": 2}, "uploadInputs": {"id": "batch.uploadId"}, "expect": {"assertReceipt": true}}
        ]
    }).to_string())?;
    let output = execute_test(&args_for(vec![scenario]));
    assert_eq!(output.exit_code, 0, "{output:?}");
    assert!(run_one(&scratch, &json!({"name": "bad", "org": "org_demo", "env": "dev", "steps": [{"op": "upload", "fileName": "a.csv", "contentType": "text/csv", "text": "a\n1\n", "sha256": sha, "dataset": "Rows"}]}))?.contains("require `mapping`"));
    Ok(())
}

fn confined(root: &Path, scenarios: Vec<PathBuf>) -> crate::authoring::CommandOutput {
    execute_test_confined(&args_for(scenarios), root)
}

#[test]
fn confined_runs_compile_inside_the_workspace_and_refuse_escapes() -> TestResult {
    let parent = Scratch::new("confined")?;
    let workspace = parent.0.join("ws");
    parent.write("ws/src/model.ts", TICKET_TS)?;
    parent.write("outside.ts", TICKET_TS)?;
    parent.write("ws/scenarios/ok.json", &json!({"name":"boots","org":"org_ops","env":"dev","pack":{"source":"../src/model.ts"},"steps":[{"op":"advance_clock","ms":5}]}).to_string())?;
    let ok = confined(&workspace, vec![PathBuf::from("scenarios")]);
    assert_eq!(ok.exit_code, 0, "{ok:?}");
    let report: Value = serde_json::from_str(&ok.stdout)?;
    assert_eq!(report.get("ok"), Some(&json!(true)), "{report}");

    parent.write("ws/escape.json", &json!({"name":"escape","org":"org_ops","env":"dev","pack":{"source":"../outside.ts"},"steps":[]}).to_string())?;
    let escaped = confined(&workspace, vec![PathBuf::from("escape.json")]);
    assert_eq!(escaped.exit_code, 2, "{escaped:?}");
    assert!(escaped.stderr.contains("working directory"), "{escaped:?}");
    assert_eq!(
        confined(&workspace, vec![PathBuf::from("../outside.ts")]).exit_code,
        2
    );

    #[cfg(unix)]
    {
        let outside_scenario = parent.write(
            "outside.json",
            &json!({"name":"o","org":"o","env":"e","steps":[]}).to_string(),
        )?;
        std::os::unix::fs::symlink(&outside_scenario, workspace.join("link.json"))?;
        let linked = confined(&workspace, vec![PathBuf::from("link.json")]);
        assert_eq!(linked.exit_code, 2, "{linked:?}");
        assert!(linked.stderr.contains("symlink"), "{linked:?}");
    }
    Ok(())
}

const OBSERVATION_TS: &str = r#"import { Schema } from "effect"; import { Norn } from "@norn/authoring"
export const Identified = Norn.interfaceType({ name: "capture.Identified", title: "Identified", version: "1.0.0", properties: Schema.Struct({ id: Schema.String }) })
export const Row = Norn.type({ name: "capture.Row", title: "Row", version: "1.0.0", implements: [Identified], properties: Schema.Struct({ id: Schema.String, quantity: Schema.Int }), identity: [{ name: "primary", properties: ["id"] }] })
export const Positive = Norn.law("positive_quantity", { on: Row, must: row => row.quantity > 0, because: "Authoritative quantity is positive" })
export const Source = Norn.sourceSchema({ id: "capture.source", title: "Synthetic source", version: "1.0.0", source: { system: "synthetic", instance: "fixture" }, observedAt: "2026-11-03T00:00:00Z", adapter: { name: "fixture", version: "1.0.0" }, rawMetadata: { uri: "evidence://synthetic", sha256: "0000000000000000000000000000000000000000000000000000000000000000" }, datasets: [{ id: "Rows", nativeName: "Rows", kind: "table" }], fields: [{ dataset: "Rows", name: "id", ordinal: 0, nativeType: "text", typeCandidate: { type: "string", origin: "declared" }, required: true }, { dataset: "Rows", name: "quantity", ordinal: 1, nativeType: "int", typeCandidate: { type: "integer", origin: "declared" }, required: true }] })
const Input = Schema.Struct({ id: Schema.String, quantity: Schema.Int })
export const Update = Norn.action({ id: "capture.update", title: "Update captured quantity", version: "1.0.0", scopeRequired: ["orgId", "environmentId"], input: Input, output: Schema.Struct({ id: Schema.String }), idempotent: true, ledgered: true, effect: { kind: "upsert_input_object", type: Row, objectIdField: "id", writeMode: { kind: "update_only" } }, writes: [{ type: Row, change: "modified" }] })
export const Create = Norn.action({ id: "capture.create", title: "Create a row by hand", version: "1.0.0", scopeRequired: ["orgId", "environmentId"], input: Input, output: Schema.Struct({ id: Schema.String }), idempotent: true, ledgered: true, effect: { kind: "upsert_input_object", type: Row, objectIdField: "id", writeMode: { kind: "create_only" } }, writes: [{ type: Row, change: "created" }] })
export const Mapping = Norn.mapping({ id: "capture.mapping", title: "Rows", version: "1.0.0", source: Source, interfaces: [Identified], maps: [{ id: "row", source: { dataset: "Rows" }, target: { type: Row, interface: Identified }, subject: Norn.expression(Input, input => input.id), sourceRecord: Norn.expression(Input, input => input.id), properties: [{ property: "id", value: Norn.expression(Input, input => input.id) }, { property: "quantity", value: Norn.expression(Input, input => input.quantity) }] }] })
"#;

fn observation_step(id: &str, quantity: i64, replayed: bool) -> TestResultValue {
    let payload = json!({"id": id, "quantity": quantity});
    let digest = norn_ir::canonical::HashProfile::Norn1.hash_json(payload.to_string())?;
    Ok(
        json!({"op":"observation","replayed":replayed,"observed":{"id":format!("delivery-{id}"),"provenance":{"source":"synthetic","sourceId":id,"mappingVersion":"fixture/1","observedAt":1_793_664_000_000_u64},"input":{"contract":"norn.raw_observation/v1","source":"synthetic","source_id":id,"event_id":format!("event-{id}"),"source_version":"1","pipeline_version":"fixture/1","kind":"upsert","extracted_at":1_793_664_000_000_u64,"payload":payload,"payload_digest":digest}},"mapping":{"mapping":"capture.mapping","dataset":"Rows","connectorInstance":"fixture","partition":"test","recordedAt":"2026-11-03T00:00:00Z"}}),
    )
}

type TestResultValue = Result<Value, Box<dyn Error>>;

fn reviewer() -> Value {
    json!({"userId":"reviewer", "roles":["admin"]})
}

fn quarantine_step(id: &str, actor: Option<&Value>, quarantined: bool, findings: u64) -> Value {
    let mut step = json!({"op":"assert_quarantine", "type":"capture.Row", "id":id,
        "quarantined":quarantined, "findingCount":findings});
    if let Some(actor) = actor {
        step["actor"] = actor.clone();
    }
    step
}

/// `(passed, error)` for every step of the only scenario in a JSON report.
fn step_results(stdout: &str) -> Result<Vec<(bool, String)>, Box<dyn Error>> {
    let report: Value = serde_json::from_str(stdout)?;
    let steps = report
        .pointer("/scenarios/0/steps")
        .and_then(Value::as_array)
        .ok_or("report has no steps")?;
    Ok(steps
        .iter()
        .map(|step| {
            (
                step.get("passed") == Some(&json!(true)),
                step.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            )
        })
        .collect())
}

#[test]
fn observation_capture_quarantine_and_replay_use_the_authoritative_cell() -> TestResult {
    let scratch = Scratch::new("observation")?;
    scratch.write("capture.ts", OBSERVATION_TS)?;
    let actor = json!({"userId":"reader", "roles":["member"]});
    let reviewer = reviewer();
    let scenario = json!({"name":"observation-boundary", "org":"org_demo", "env":"dev",
        "clockMs":1_793_664_000_000_u64, "pack":{"source":"capture.ts"}, "steps":[
        observation_step("valid", 3, false)?,
        quarantine_step("valid", Some(&reviewer), false, 0),
        {"op":"get_object", "type":"capture.Row", "id":"valid", "actor":actor,
            "expect":{"ok":true, "fields":{"id":"valid", "quantity":3}}},
        observation_step("invalid", -1, false)?,
        quarantine_step("invalid", Some(&reviewer), true, 1),
        {"op":"get_object", "type":"capture.Row", "id":"invalid", "actor":actor,
            "expect":{"ok":false, "refusalCode":"object.not_found"}},
        {"op":"list_objects", "type":"capture.Row", "actor":actor, "expect":{"ok":true, "count":1}},
        observation_step("invalid", -1, true)?, observation_step("valid", 3, true)?,
        quarantine_step("invalid", Some(&reviewer), true, 1),
        {"op":"get_object", "type":"capture.Row", "id":"valid", "actor":actor, "expect":{"ok":true,"version":1}},
        {"op":"list_objects", "type":"capture.Row", "actor":actor, "expect":{"ok":true, "count":1}},
        {"op":"action", "actionId":"capture.update", "idempotencyKey":"update-captured", "actor":actor,
            "input":{"id":"valid", "quantity":4}, "expect":{"ok":true, "assertReceipt":true, "version":2}},
        {"op":"get_object", "type":"capture.Row", "id":"valid", "actor":actor,
            "expect":{"ok":true, "version":2, "fields":{"quantity":4}}},
        quarantine_step("valid", Some(&reviewer), false, 0),
        {"op":"get_object", "type":"capture.Row", "id":"valid", "expect":{"ok":false}},
        {"op":"list_objects", "type":"capture.Row", "actor":actor, "org":"foreign", "expect":{"ok":false}}
    ]});
    let file = scratch.write("scenario.json", &scenario.to_string())?;
    let output = execute_test(&args_for(vec![file.clone()]));
    assert_eq!(output.exit_code, 0, "{output:?}");
    let mut wrong = scenario;
    wrong["steps"] = json!([
        observation_step("invalid", -1, false)?,
        quarantine_step("invalid", Some(&reviewer), false, 0)
    ]);
    scratch.write("scenario.json", &wrong.to_string())?;
    let output = execute_test_confined(&args_for(vec![file]), &scratch.0);
    assert_eq!(output.exit_code, 1, "{output:?}");
    let steps = step_results(&output.stdout)?;
    assert_eq!(steps.len(), 2, "{output:?}");
    assert_eq!(
        steps[0],
        (true, String::new()),
        "capture must succeed: {output:?}"
    );
    assert!(!steps[1].0, "{output:?}");
    assert!(
        steps[1]
            .1
            .contains("expected quarantined=false, findings=0; got quarantined=true, findings=1"),
        "{output:?}"
    );
    Ok(())
}

const LEAVE_PACK_TS: &str = r#"import { Schema } from "effect"; import { Norn } from "@norn/authoring"
export const Request = Norn.type({ name: "leave.Request", title: "Leave request", version: "1.0.0", properties: Schema.Struct({ id: Schema.String, days: Schema.Int }), identity: [{ name: "primary", properties: ["id"] }] })
export const MaxDays = Norn.law("max_days", { on: Request, must: request => request.days <= 30, because: "A leave request covers at most 30 days" })
const Input = Schema.Struct({ id: Schema.String, days: Schema.Int })
export const Submit = Norn.action({ id: "leave.submit", title: "Submit a leave request", version: "1.0.0", scopeRequired: ["orgId", "environmentId"], input: Input, output: Schema.Struct({ id: Schema.String }), idempotent: true, ledgered: true, effect: { kind: "upsert_input_object", type: Request, objectIdField: "id", writeMode: { kind: "create_only" } }, writes: [{ type: Request, change: "created" }] })
export const LeavePack = Norn.pack({ id: "leave.pack", title: "Leave", version: "1.0.0", artifacts: [Request, Submit, MaxDays] })
"#;

#[test]
fn exploration_stdio_branches_and_exports_a_replayable_counterexample() -> TestResult {
    let scratch = Scratch::new("exploration")?;
    let (prefix, tail) = LEAVE_PACK_TS
        .split_once("export const MaxDays")
        .ok_or("law fixture")?;
    let (_, action) = tail.split_once("const Input").ok_or("action fixture")?;
    scratch.write(
        "leave.ts",
        &format!("{prefix}const Input{}", action.replace(", MaxDays", "")),
    )?;
    let member = json!({"userId":"employee","roles":["member"]});
    let action = |days| {
        json!({"op":"action","actionId":"leave.submit","idempotencyKey":"same-key",
        "actor":member,"input":{"id":"r1","days":days}})
    };
    let tool = |name: &str, arguments: Value| {
        (
            "tools/call",
            json!({"name":format!("norn.explore_{name}"),"arguments":arguments}),
        )
    };
    let requests = [
        ("initialize", json!({"protocolVersion":"2025-11-25"})),
        ("tools/list", json!({})),
        tool(
            "open",
            json!({"source":"leave.ts","org":"org_demo","env":"dev","principals":[member]}),
        ),
        tool(
            "step",
            json!({"sessionId":1,"step":{"op":"advance_clock","ms":10}}),
        ),
        tool("step", json!({"sessionId":1,"step":action(45)})),
        tool("step", json!({"sessionId":1,"worldId":0,"step":action(5)})),
        tool(
            "inspect",
            json!({"sessionId":1,"worldId":2,"view":"explain_allow"}),
        ),
        tool("inspect", json!({"sessionId":1,"view":"frontier"})),
        tool(
            "search",
            json!({"sessionId":1,"worldId":0,"mode":"probe","seed":7,"maxSteps":8,
            "target":{"kind":"trigger_action","actionId":"leave.submit","role":"member"}}),
        ),
        tool(
            "search",
            json!({"sessionId":1,"worldId":2,"mode":"minimize",
            "preserve":"invariant_violated","objectType":"leave.Request","expr":"self.days <= 30"}),
        ),
    ];
    let input = requests
        .into_iter()
        .enumerate()
        .map(|(id, (method, params))| {
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let output = crate::mcp::explore_stream(&scratch.0, input.as_bytes())?;
    let replies = String::from_utf8(output)?
        .lines()
        .skip(1)
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let response = |index: usize| -> Result<&Value, Box<dyn Error>> {
        let reply = replies.get(index).ok_or("missing MCP reply")?;
        assert!(reply.get("error").is_none(), "{reply}");
        assert_ne!(
            reply.pointer("/result/isError"),
            Some(&json!(true)),
            "{reply}"
        );
        Ok(reply
            .pointer("/result/structuredContent")
            .or_else(|| reply.get("result"))
            .ok_or("missing tool result")?)
    };
    assert_eq!(
        response(0)?
            .get("tools")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(10)
    );
    assert_eq!(response(4)?.get("parentWorldId"), Some(&json!(0)));
    assert_eq!(
        response(3)?.pointer("/stateDiff/created/0/values/days"),
        Some(&json!(45))
    );
    assert_eq!(
        response(5)?.pointer("/decision/lawsAbsentForWrittenTypes"),
        Some(&json!(["leave.Request"]))
    );
    assert_eq!(
        response(6)?.get("writtenTypesWithoutLaws"),
        Some(&json!(["leave.Request"]))
    );
    assert!(response(7)?.pointer("/witnesses/0/worldId").is_some());
    let minimized = response(8)?;
    assert_eq!(minimized.pointer("/steps/0/op"), Some(&json!("action")));
    assert_eq!(
        minimized.pointer("/steps/1/op"),
        Some(&json!("assert_invariant"))
    );
    let scenario = minimized
        .get("scenario")
        .ok_or("missing exported scenario")?;
    let path = scratch.write("regression.json", &scenario.to_string())?;
    let replayed = execute_test(&args_for(vec![path]));
    assert_eq!(replayed.exit_code, 0, "{replayed:?}");
    Ok(())
}
