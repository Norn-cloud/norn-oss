//! `norn test --schema`, did-you-mean scenario errors, and confined (MCP) scenario runs.

use crate::test_support::TempWorkspace;
use std::error::Error;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::scenario::{TestArgs, execute_test, execute_test_confined};

type TestResult = Result<(), Box<dyn Error>>;

fn args_for(scenarios: Vec<PathBuf>) -> TestArgs {
    TestArgs {
        selection: super::scenario::ScenarioSelection {
            scenarios,
            schema: false,
        },
        explore: super::explore::ExploreArgs::default(),
        pack: super::scenario::TestPack::default(),
        scope: super::scenario::ScenarioScope::default(),
        json: true,
    }
}

fn run_one(scratch: &TempWorkspace, scenario: &Value) -> Result<String, Box<dyn Error>> {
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
    let scratch = TempWorkspace::new("upload-ingest")?;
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
            quarantine_step("invalid", &reviewer(), true, 1),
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

#[test]
#[rustfmt::skip]
fn projection_and_v2_action_scenarios_run_live_through_the_cell() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for scenario in ["projection/stock", "v2/stock", "v2/treasury", "v2/vault", "v2/sealed", "v2/till", "v2/rows"] {
        let output = execute_test(&args_for(vec![dir.join(format!("{scenario}.scenario.json"))]));
        assert_eq!(output.exit_code, 0, "{scenario}: {output:?}");
    }
}

fn confined(root: &Path, scenarios: Vec<PathBuf>) -> crate::authoring::CommandOutput {
    execute_test_confined(&args_for(scenarios), root)
}

#[rustfmt::skip]
#[test]
fn confined_runs_compile_inside_the_workspace_and_refuse_escapes() -> TestResult {
    let parent = TempWorkspace::new("confined")?;
    let ws = parent.path().join("ws");
    parent.write("ws/src/model.ts", TICKET_TS)?;
    parent.write("outside.ts", TICKET_TS)?;
    parent.write("ws/scenarios/ok.json", r#"{"name":"boots","org":"org_ops","env":"dev","pack":{"source":"../src/model.ts"},"steps":[{"op":"advance_clock","ms":5}]}"#)?;
    let ok = confined(&ws, vec![PathBuf::from("scenarios")]);
    assert!(ok.exit_code == 0 && serde_json::from_str::<Value>(&ok.stdout)?.get("ok") == Some(&json!(true)), "{ok:?}");
    parent.write("ws/escape.json", r#"{"name":"escape","org":"org_ops","env":"dev","pack":{"source":"../outside.ts"},"steps":[]}"#)?;
    let escaped = confined(&ws, vec![PathBuf::from("escape.json")]);
    assert!(escaped.exit_code == 2 && escaped.stderr.contains("working directory"), "{escaped:?}");
    assert_eq!(confined(&ws, vec![PathBuf::from("../outside.ts")]).exit_code, 2);
    #[cfg(unix)]
    {
        let outside = parent.write("outside.json", r#"{"name":"o","org":"o","env":"e","steps":[]}"#)?;
        std::os::unix::fs::symlink(&outside, ws.join("link.json"))?;
        let linked = confined(&ws, vec![PathBuf::from("link.json")]);
        assert!(linked.exit_code == 2 && linked.stderr.contains("symlink"), "{linked:?}");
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

fn quarantine_step(id: &str, actor: &Value, quarantined: bool, findings: u64) -> Value {
    json!({"op":"assert_quarantine", "type":"capture.Row", "id":id, "actor":actor, "quarantined":quarantined, "findingCount":findings})
}

#[rustfmt::skip]
fn step_results(stdout: &str) -> Result<Vec<(bool, String)>, Box<dyn Error>> {
    let report: Value = serde_json::from_str(stdout)?;
    let steps = report.pointer("/scenarios/0/steps").and_then(Value::as_array).ok_or("report has no steps")?;
    Ok(steps.iter().map(|s| (s.get("passed") == Some(&json!(true)), s.get("error").and_then(Value::as_str).unwrap_or_default().to_owned())).collect())
}

#[test]
fn observation_capture_quarantine_and_replay_use_the_authoritative_cell() -> TestResult {
    let scratch = TempWorkspace::new("observation")?;
    scratch.write("capture.ts", OBSERVATION_TS)?;
    let (actor, rev) = (json!({"userId":"reader", "roles":["member"]}), reviewer());
    let scenario = json!({"name":"observation-boundary", "org":"org_demo", "env":"dev",
        "clockMs":1_793_664_000_000_u64, "pack":{"source":"capture.ts"}, "steps":[
        observation_step("valid", 3, false)?, quarantine_step("valid", &rev, false, 0),
        {"op":"get_object", "type":"capture.Row", "id":"valid", "actor":actor, "expect":{"ok":true, "fields":{"id":"valid", "quantity":3}}},
        observation_step("invalid", -1, false)?, quarantine_step("invalid", &rev, true, 1),
        {"op":"get_object", "type":"capture.Row", "id":"invalid", "actor":actor, "expect":{"ok":false, "refusalCode":"object.not_found"}},
        {"op":"list_objects", "type":"capture.Row", "actor":actor, "expect":{"ok":true, "count":1}},
        observation_step("invalid", -1, true)?, observation_step("valid", 3, true)?, quarantine_step("invalid", &rev, true, 1),
        {"op":"get_object", "type":"capture.Row", "id":"valid", "actor":actor, "expect":{"ok":true,"version":1}},
        {"op":"list_objects", "type":"capture.Row", "actor":actor, "expect":{"ok":true, "count":1}},
        {"op":"action", "actionId":"capture.update", "idempotencyKey":"update-captured", "actor":actor, "input":{"id":"valid", "quantity":4}, "expect":{"ok":true, "assertReceipt":true, "version":2}},
        {"op":"get_object", "type":"capture.Row", "id":"valid", "actor":actor, "expect":{"ok":true, "version":2, "fields":{"quantity":4}}},
        quarantine_step("valid", &rev, false, 0),
        {"op":"get_object", "type":"capture.Row", "id":"valid", "expect":{"ok":false}},
        {"op":"list_objects", "type":"capture.Row", "actor":actor, "org":"foreign", "expect":{"ok":false}}
    ]});
    let file = scratch.write("scenario.json", &scenario.to_string())?;
    let output = execute_test(&args_for(vec![file.clone()]));
    assert_eq!(output.exit_code, 0, "{output:?}");
    let mut wrong = scenario;
    wrong["steps"] = json!([
        observation_step("invalid", -1, false)?,
        quarantine_step("invalid", &rev, false, 0)
    ]);
    scratch.write("scenario.json", &wrong.to_string())?;
    let output = execute_test_confined(&args_for(vec![file]), scratch.path());
    assert_eq!(output.exit_code, 1, "{output:?}");
    let steps = step_results(&output.stdout)?;
    assert_eq!(
        (steps.len(), &steps[0]),
        (2, &(true, String::new())),
        "{output:?}"
    );
    let want = "expected quarantined=false, findings=0; got quarantined=true, findings=1";
    assert!(!steps[1].0 && steps[1].1.contains(want), "{output:?}");
    Ok(())
}

const LEAVE_PACK_WITHOUT_LAW_TS: &str = r#"import { Schema } from "effect"; import { Norn } from "@norn/authoring"
export const Request = Norn.type({ name: "leave.Request", title: "Leave request", version: "1.0.0", properties: Schema.Struct({ id: Schema.String, days: Schema.Int }), identity: [{ name: "primary", properties: ["id"] }] })
const Input = Schema.Struct({ id: Schema.String, days: Schema.Int })
export const Submit = Norn.action({ id: "leave.submit", title: "Submit a leave request", version: "1.0.0", scopeRequired: ["orgId", "environmentId"], input: Input, output: Schema.Struct({ id: Schema.String }), idempotent: true, ledgered: true, effect: { kind: "upsert_input_object", type: Request, objectIdField: "id", writeMode: { kind: "create_only" } }, writes: [{ type: Request, change: "created" }] })
export const LeavePack = Norn.pack({ id: "leave.pack", title: "Leave", version: "1.0.0", artifacts: [Request, Submit] })
"#;

#[rustfmt::skip]
fn exploration_result(replies: &[Value], index: usize) -> Result<&Value, Box<dyn Error>> {
    let reply = replies.get(index).ok_or("missing MCP reply")?;
    assert!(reply.get("error").is_none() && reply.pointer("/result/isError") != Some(&json!(true)), "{reply}");
    reply.pointer("/result/structuredContent").or_else(|| reply.get("result")).ok_or_else(|| "missing tool result".into())
}

#[rustfmt::skip]
#[test]
fn exploration_stdio_branches_and_exports_a_replayable_counterexample() -> TestResult {
    let scratch = TempWorkspace::new("exploration")?;
    scratch.write("leave.ts", LEAVE_PACK_WITHOUT_LAW_TS)?;
    let member = json!({"userId":"employee","roles":["member"]});
    let action = |days| json!({"op":"action","actionId":"leave.submit","idempotencyKey":"same-key","actor":member,"input":{"id":"r1","days":days}});
    let tool = |name: &str, arguments: Value| ("tools/call", json!({"name":format!("norn.explore_{name}"),"arguments":arguments}));
    let requests = [
        ("initialize", json!({"protocolVersion":"2025-11-25"})),
        ("tools/list", json!({})),
        tool("open", json!({"source":"leave.ts","org":"org_demo","env":"dev","principals":[member]})),
        tool("step", json!({"sessionId":1,"step":{"op":"advance_clock","ms":10}})),
        tool("step", json!({"sessionId":1,"step":action(45)})),
        tool("step", json!({"sessionId":1,"worldId":0,"step":action(5)})),
        tool("inspect", json!({"sessionId":1,"worldId":2,"view":"explain_allow"})),
        tool("inspect", json!({"sessionId":1,"view":"frontier"})),
        tool("search", json!({"sessionId":1,"worldId":0,"mode":"probe","seed":7,"maxSteps":8,"target":{"kind":"trigger_action","actionId":"leave.submit","role":"member"}})),
        tool("search", json!({"sessionId":1,"worldId":2,"mode":"minimize","preserve":"invariant_violated","objectType":"leave.Request","expr":"self.days <= 30"})),
        tool("search", json!({"sessionId":1,"worldId":2,"mode":"minimize","exportMode":"regression","preserve":"invariant_violated","objectType":"leave.Request","expr":"self.days <= 30"})),
        tool("inspect", json!({"sessionId":1,"worldId":2,"view":"export_test","mode":"regression"})),
    ];
    let input = requests.into_iter().enumerate().map(|(id, (m, p))| json!({"jsonrpc":"2.0","id":id,"method":m,"params":p}).to_string()).collect::<Vec<_>>().join("\n");
    let output = crate::mcp::explore_stream(scratch.path(), input.as_bytes())?;
    let replies = String::from_utf8(output)?.lines().skip(1).map(serde_json::from_str::<Value>).collect::<Result<Vec<_>, _>>()?;
    let response = |i| exploration_result(&replies, i);
    assert_eq!(response(0)?.get("tools").and_then(Value::as_array).ok_or("missing tools")?.len(), 12);
    for (i, ptr, expected) in [
        (4, "/parentWorldId", json!(0)),
        (3, "/stateDiff/created/0/values/days", json!(45)),
        (5, "/decision/lawsAbsentForWrittenTypes", json!(["leave.Request"])),
        (6, "/writtenTypesWithoutLaws", json!(["leave.Request"])),
        (8, "/steps/0/op", json!("action")),
        (8, "/steps/1/op", json!("assert_invariant")),
        (8, "/steps/1/holds", json!(false)),
        (9, "/steps/1/holds", json!(true)),
        (9, "/exportMode", json!("regression")),
        (10, "/steps/1/expect/ok", json!(false)),
    ] {
        assert_eq!(response(i)?.pointer(ptr), Some(&expected), "reply {i}: {ptr}");
    }
    assert!(response(7)?.pointer("/witnesses/0/worldId").is_some());
    let repro_path = scratch.write("repro.json", &response(8)?.get("scenario").ok_or("missing repro")?.to_string())?;
    assert_eq!(execute_test(&args_for(vec![repro_path])).exit_code, 0);
    let reg_path = scratch.write("regression.json", &response(9)?.get("scenario").ok_or("missing reg")?.to_string())?;
    assert_eq!(execute_test(&args_for(vec![reg_path])).exit_code, 1);
    Ok(())
}

const ADVERSARIAL_EXPLORE_PACK: &str = concat!(
    r#"[{"irVersion":"0.1","artifactId":"adv.Order.entity","kind":"entity","namespace":"adv","name":"Order","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"adv.Order","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"status","type":{"kind":"enum","values":[{"value":"pending"},{"value":"approved"},{"value":"a"},{"value":"b"},{"value":"closed"}]},"default":"pending"}],"lifecycles":[{"property":"status","initial":["pending"],"terminal":["closed"],"transitions":[{"id":"approve","from":["pending"],"to":"approved"},{"id":"mark_a","from":["pending","approved","b"],"to":"a"},{"id":"mark_b","from":["pending","approved","a"],"to":"b"},{"id":"close","from":["approved","a","b"],"to":"closed"}]}]}}},"#,
    r#"{"irVersion":"0.1","artifactId":"adv.access.policy","kind":"policy","namespace":"adv","name":"Access","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"accessVersion":"0.1","policyId":"adv.access","rules":[{"ruleId":"allow_all","actions":["norn.read","adv.create","adv.approve","adv.mark_a","adv.mark_b"],"resourceType":"adv.Order","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member","owner"]}}]}]}},"#,
    r#"{"irVersion":"0.1","artifactId":"adv.create.action","kind":"action","namespace":"adv","name":"Create","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"adv.Order.entity","version":"1.0.0","kind":"entity","required":true},{"artifactId":"adv.access.policy","version":"1.0.0","kind":"policy","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"actionId":"adv.create","scopeRequired":["orgId","environmentId"],"access":{"artifactId":"adv.access.policy","version":"1.0.0"},"inputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"}},"required":["id"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"}},"required":["id"]},"writes":[{"entityKind":"adv.Order","change":"created"}],"effectProgram":{"kind":"upsert_input_object","objectIdField":"id","objectKind":"adv.Order","entityArtifactId":"adv.Order.entity","entityArtifactVersion":"1.0.0","writeMode":{"kind":"create_only"}},"idempotent":true,"ledgered":true}},"#,
    r#"{"irVersion":"0.1","artifactId":"adv.approve.action","kind":"action","namespace":"adv","name":"Approve","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"adv.Order.entity","version":"1.0.0","kind":"entity","required":true},{"artifactId":"adv.access.policy","version":"1.0.0","kind":"policy","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"actionId":"adv.approve","scopeRequired":["orgId","environmentId"],"access":{"artifactId":"adv.access.policy","version":"1.0.0"},"inputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"}},"required":["id"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"}},"required":["id"]},"writes":[{"entityKind":"adv.Order","change":"modified"}],"effectProgram":{"kind":"fire_transition","objectIdField":"id","objectKind":"adv.Order","entityArtifactId":"adv.Order.entity","entityArtifactVersion":"1.0.0","lifecycle":"status","transition":"approve"},"idempotent":true,"ledgered":true}},"#,
    r#"{"irVersion":"0.1","artifactId":"adv.mark_a.action","kind":"action","namespace":"adv","name":"MarkA","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"adv.Order.entity","version":"1.0.0","kind":"entity","required":true},{"artifactId":"adv.access.policy","version":"1.0.0","kind":"policy","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"actionId":"adv.mark_a","scopeRequired":["orgId","environmentId"],"access":{"artifactId":"adv.access.policy","version":"1.0.0"},"inputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"}},"required":["id"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"}},"required":["id"]},"writes":[{"entityKind":"adv.Order","change":"modified"}],"effectProgram":{"kind":"fire_transition","objectIdField":"id","objectKind":"adv.Order","entityArtifactId":"adv.Order.entity","entityArtifactVersion":"1.0.0","lifecycle":"status","transition":"mark_a"},"idempotent":true,"ledgered":true}},"#,
    r#"{"irVersion":"0.1","artifactId":"adv.mark_b.action","kind":"action","namespace":"adv","name":"MarkB","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"adv.Order.entity","version":"1.0.0","kind":"entity","required":true},{"artifactId":"adv.access.policy","version":"1.0.0","kind":"policy","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"actionId":"adv.mark_b","scopeRequired":["orgId","environmentId"],"access":{"artifactId":"adv.access.policy","version":"1.0.0"},"inputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"}},"required":["id"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"}},"required":["id"]},"writes":[{"entityKind":"adv.Order","change":"modified"}],"effectProgram":{"kind":"fire_transition","objectIdField":"id","objectKind":"adv.Order","entityArtifactId":"adv.Order.entity","entityArtifactVersion":"1.0.0","lifecycle":"status","transition":"mark_b"},"idempotent":true,"ledgered":true}}]"#,
);

#[rustfmt::skip]
#[test]
fn explore_cli_adversarial_generators_and_connector_chaos_step() -> TestResult {
    use super::explore::{ExploreArgs, ExploreExportMode as Mode};
    let scratch = TempWorkspace::new("explore-404")?;
    let pack = scratch.write("adv.json", ADVERSARIAL_EXPLORE_PACK)?;
    let steps: Vec<Value> = ["commitThenTimeout", "duplicateDelivery", "reorder", "staleGenerationAck"].iter().enumerate().map(|(i, f)| json!({"op":"connector_fault","commandId":format!("c-{i}"),"fault":f,"expect":{"ok":true,"remoteEffects":1,"localSettlements":1}})).collect();
    let chaos_path = scratch.write("chaos.json", &json!({"name":"connector-chaos","org":"org_demo","env":"dev","pack":{"artifacts":"adv.json"},"steps":steps}).to_string())?;
    let chaos_out = execute_test(&args_for(vec![chaos_path]));
    assert_eq!(chaos_out.exit_code, 0, "chaos: {chaos_out:?}");
    for (target, mode, export_name, ptr) in [
        ("sod:adv.create:adv.approve", Mode::Regression, Some("sod-reg.json"), None),
        ("race:adv.mark_a:adv.mark_b:adv.Order", Mode::Repro, None, Some("/search/witnesses/0/evidence/diverged")),
        ("sla:adv.Order:1000", Mode::Regression, Some("sla-reg.json"), None),
    ] {
        let export = export_name.map(|name| scratch.path().join(name));
        let mut args = args_for(Vec::new());
        (args.pack.artifacts, args.scope.org, args.scope.env) = (Some(pack.clone()), Some("org_demo".into()), Some("dev".into()));
        args.explore = ExploreArgs { explore: Some(target.into()), mode, seed: 3, max_steps: 48, export: export.clone() };
        let out = execute_test(&args);
        assert_eq!(out.exit_code, 1, "{target}: {out:?}");
        if let Some(p) = ptr {
            assert_eq!(serde_json::from_str::<Value>(&out.stdout)?.pointer(p), Some(&json!(true)));
        }
        if let Some(path) = export {
            assert_eq!(execute_test(&args_for(vec![path])).exit_code, 1, "exported {target}");
        }
    }
    Ok(())
}

#[rustfmt::skip]
#[test]
fn pack_json_bundle_questions_and_actor_attributes_work_end_to_end() -> TestResult {
    let scratch = TempWorkspace::new("pack-json-attrs")?;
    let ts = concat!(
        "import { Schema } from \"effect\"; import { Norn } from \"@norn/authoring\"\n",
        "export const StaffRecord = Norn.type({ name: \"hr.StaffRecord\", title: \"Staff Record\", version: \"1.0.0\", properties: Schema.Struct({ id: Schema.String, party_id: Schema.String, branch_code: Schema.String, hours: Norn.decimal(2, { additivity: { kind: \"additive\" } }), recorded_at: Norn.timestamp(\"utc\") }), identity: [{ name: \"primary\", properties: [\"id\"] }] })\n",
        "export const Access = Norn.access({ id: \"hr.staff.access\", title: \"Staff access\", version: \"1.0.0\", rules: [",
        "{ ruleId: \"admin_all\", actions: [\"norn.read\", \"hr.staff.upsert\"], resourceType: StaffRecord, scope: { dimensions: [\"org\", \"environment\"] }, allOf: [{ role: { anyOf: [\"hr_admin\"] } }] },",
        "{ ruleId: \"self_read\", actions: [\"norn.read\"], resourceType: StaffRecord, scope: { dimensions: [\"org\", \"environment\"] }, allOf: [{ role: { anyOf: [\"employee\"] } }, { resource: { name: \"party_id\", op: \"eq\", value: { principalAttribute: \"party_id\" } } }] },",
        "{ ruleId: \"branch_read\", actions: [\"norn.read\"], resourceType: StaffRecord, scope: { dimensions: [\"org\", \"environment\"] }, allOf: [{ role: { anyOf: [\"branch_manager\"] } }, { resource: { name: \"branch_code\", op: \"eq\", value: { principalAttribute: \"branch_code\" } } }] },",
        "{ ruleId: \"region_read\", actions: [\"norn.read\"], resourceType: StaffRecord, scope: { dimensions: [\"org\", \"environment\"] }, allOf: [{ role: { anyOf: [\"regional_manager\"] } }, { resource: { name: \"branch_code\", op: \"in\", value: { principalAttribute: \"branch_codes\" } } }] }",
        "] })\n",
        "export const Upsert = Norn.action({ id: \"hr.staff.upsert\", title: \"Upsert staff\", version: \"1.0.0\", scopeRequired: [\"orgId\", \"environmentId\"], idempotent: true, ledgered: true, input: Schema.Struct({ id: Schema.String, party_id: Schema.String, branch_code: Schema.String, hours: Norn.decimal(2), recorded_at: Norn.timestamp(\"utc\") }), output: Schema.Struct({ id: Schema.String }), writes: [{ type: StaffRecord, change: \"created\" }, { type: StaffRecord, change: \"modified\" }], effect: { kind: \"upsert_input_object\", type: StaffRecord, objectIdField: \"id\" } })\n",
        "export const TotalHours = Norn.question({ name: \"hr.total_hours\", of: StaffRecord, measure: Norn.metricId({ kind: \"sum\", of: StaffRecord, property: \"hours\", time: \"recorded_at\" }), by: [], where: [], population: { kind: \"authorized_objects\" }, asOf: { basis: \"effective\", from: \"2026-01-01T00:00:00Z\", to: \"2027-01-01T00:00:00Z\", freshness: { kind: \"live\", maxAgeMs: 86400000 } } })\n",
        "export const View = Norn.projection({ id: \"hr.staff_view\", title: \"Staff view\", version: \"1.0.0\", inputs: { s: StaffRecord }, nodes: { all: { op: \"scan\", input: \"s\" } }, output: \"all\", questions: [TotalHours], drillTo: \"s\" })\n",
    );
    scratch.write("src/hr.ts", ts)?;
    let bundle = scratch.path().join("bundle.json");
    let mut compile_args = crate::authoring::CompileArgs { path: scratch.path().join("src"), out: Some(bundle.clone()), ..Default::default() };
    (compile_args.scope.org, compile_args.scope.env, compile_args.scope.tool_root, compile_args.metadata.pack_json) = (Some("org_demo".into()), Some("dev".into()), Some(crate::test_support::tools_norn_ts_root()), true);
    let compile = crate::authoring::execute_compile(&compile_args);
    assert_eq!(compile.exit_code, 0, "compile failed: {compile:?}");
    let mut check_args = crate::CheckArgs::default();
    (check_args.artifact_input.artifacts, check_args.scope.org, check_args.scope.env) = (Some(bundle.clone()), Some("org_demo".into()), Some("dev".into()));
    let checked = crate::run_check_args(&check_args);
    assert_eq!(checked.exit_code, 0, "check --artifacts on pack-json failed: {checked:?}");
    let (admin, hr_reader, guest) = (json!({"userId": "u-admin", "roles": ["member", "hr_admin"]}), json!({"userId": "u-hr", "roles": ["hr_admin"]}), json!({"userId": "u-guest", "roles": ["guest"]}));
    let mut steps = vec![
        json!({"op":"action","actionId":"hr.staff.upsert","idempotencyKey":"k1","actor":admin,"input":{"id":"s1","party_id":"p-1","branch_code":"north","hours":"8.00","recorded_at":"2026-06-01T00:00:00Z"},"expect":{"ok":true}}),
        json!({"op":"action","actionId":"hr.staff.upsert","idempotencyKey":"k2","actor":admin,"input":{"id":"s2","party_id":"p-2","branch_code":"south","hours":"4.00","recorded_at":"2026-06-01T00:00:00Z"},"expect":{"ok":true}}),
        json!({"op":"question","question":"hr.total_hours","actor":hr_reader,"expect":{"ok":true}}),
        json!({"op":"question","question":"hr.total_hours","actor":guest,"expect":{"ok":false,"refusalCode":"authz.denied"}}),
    ];
    let (emp, mgr, mgr_none, reg) = (json!({"userId":"e1","roles":["employee"],"attributes":{"party_id":"p-1"}}), json!({"userId":"m1","roles":["branch_manager"],"attributes":{"branch_code":"north"}}), json!({"userId":"m0","roles":["branch_manager"]}), json!({"userId":"r1","roles":["regional_manager"],"attributes":{"branch_codes":["north","east"]}}));
    for (actor, id, ok) in [(&emp, "s1", true), (&emp, "s2", false), (&mgr, "s1", true), (&mgr, "s2", false), (&mgr_none, "s1", false), (&reg, "s1", true), (&reg, "s2", false)] {
        steps.push(json!({"op":"get_object","type":"hr.StaffRecord","id":id,"actor":actor,"expect":{"ok":ok}}));
    }
    let path = scratch.write("scenario.json", &json!({"name":"pack-json-attrs","org":"org_demo","env":"dev","pack":{"artifacts":bundle.to_string_lossy()},"steps":steps}).to_string())?;
    let ran = execute_test(&args_for(vec![path]));
    assert_eq!(ran.exit_code, 0, "scenario failed: {ran:?}");
    Ok(())
}

#[rustfmt::skip]
#[test]
fn pack_json_manifest_scope_and_lazy_standalone_questions() -> TestResult {
    let scratch = TempWorkspace::new("pack-json-lazy-q")?;
    scratch.write("norn.json", r#"{"format":"norn-project/1","name":"demo-app","sources":["src"],"scope":{"orgId":"org_demo","environmentId":"dev"}}"#)?;
    scratch.write("src/ticket.ts", TICKET_TS)?;
    let bundle_path = scratch.path().join("bundle.json");
    let mut args = crate::authoring::CompileArgs { path: scratch.path().to_path_buf(), out: Some(bundle_path.clone()), ..Default::default() };
    (args.scope.tool_root, args.metadata.pack_json) = (Some(crate::test_support::tools_norn_ts_root()), true);
    assert_eq!(crate::authoring::execute_compile(&args).exit_code, 0);
    let mut bundle: Value = serde_json::from_str(&std::fs::read_to_string(&bundle_path)?)?;
    assert_eq!(bundle.pointer("/artifacts/0/scope/orgId").and_then(Value::as_str), Some("org_demo"));
    bundle["questions"] = json!([{"file":"src/ticket.ts","payload":{"name":"ops.broken_standalone","objectSet":{"kind":"object_type","objectType":"ops.Ticket"},"aggregate":{"kind":"metric","metric":"ops.nonexistent_metric"},"window":{"basis":"effective","from":"2026-01-01T00:00:00Z","to":"2027-01-01T00:00:00Z","freshness":{"kind":"live","maxAgeMs":86_400_000}}}}]);
    std::fs::write(&bundle_path, bundle.to_string())?;
    let reader = json!({"userId": "u1", "roles": ["member"]});
    for (name, step, exit) in [("unreferenced-standalone", json!({"op": "advance_clock", "ms": 10}), 0), ("referenced-standalone", json!({"op": "question", "question": "ops.broken_standalone", "actor": reader, "expect": {"ok": true}}), 1)] {
        let p = scratch.write(&format!("{name}.json"), &json!({"name": name, "org": "org_demo", "env": "dev", "pack": {"artifacts": bundle_path.to_string_lossy()}, "steps": [step]}).to_string())?;
        assert_eq!(execute_test(&args_for(vec![p])).exit_code, exit, "{name}");
    }
    Ok(())
}

#[rustfmt::skip]
#[test]
fn seed_lifecycle_and_reveal_step_end_to_end() -> TestResult {
    let scratch = TempWorkspace::new("seed-lifecycle-reveal")?;
    let pack = scratch.write("pack.json", concat!(r#"[{"irVersion":"0.1","artifactId":"sr.labels.entity","kind":"entity","namespace":"sr","name":"Labels","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.secret","label":"Secret","category":"pii","severity":"high","mask":{"kind":"redacted"}}]}},"#, r#"{"irVersion":"0.1","artifactId":"sr.Order.entity","kind":"entity","namespace":"sr","name":"Order","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"sr.labels.entity","version":"1.0.0","kind":"entity","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"sr.Order","identity":[{"name":"primary","properties":["order_id"]}],"properties":[{"id":"order_id","type":{"kind":"text"}},{"id":"secret","type":{"kind":"text"},"markings":["pii.secret"]},{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"approved"},{"value":"fulfilled"}]},"default":"draft"}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["fulfilled"],"transitions":[{"id":"approve","from":["draft"],"to":"approved"},{"id":"fulfill","from":["approved"],"to":"fulfilled"}],"endings":[{"state":"fulfilled","outcome":"completed"}]}]}}},"#, r#"{"irVersion":"0.1","artifactId":"sr.access.policy","kind":"policy","namespace":"sr","name":"Access","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"accessVersion":"0.1","policyId":"sr.access","rules":[{"ruleId":"read_order","actions":["norn.read"],"resourceType":"sr.Order","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["cleared","member"]}}]},{"ruleId":"reveal_secret","actions":["norn.reveal"],"resourceType":"norn.Marking","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["cleared"]}},{"marking":{"anyOf":["pii.secret"]}}]}]}}]"#))?;
    let (cleared, member) = (json!({"userId":"c1","roles":["cleared"]}), json!({"userId":"m1","roles":["member"]}));
    for (file, steps, code) in [("ok.json", json!([{"op":"seed","type":"sr.Order","id":"o-draft","values":{"status":"draft","secret":"s-draft"}},{"op":"get_object","type":"sr.Order","id":"o-draft","actor":member,"expect":{"ok":true,"fields":{"status":"draft"}}},{"op":"seed","type":"sr.Order","id":"o-done","values":{"status":"fulfilled","secret":"s-done"}},{"op":"get_object","type":"sr.Order","id":"o-done","actor":member,"expect":{"ok":true,"fields":{"status":"fulfilled"}}},{"op":"reveal","type":"sr.Order","id":"o-done","property":"secret","purpose":"audit","idempotencyKey":"rev-1","actor":cleared,"expectStatus":200,"expectValue":"s-done","expectMarkings":["pii.secret"]},{"op":"reveal","type":"sr.Order","id":"o-done","property":"secret","actor":member,"expectStatus":403},{"op":"reveal","type":"sr.Order","id":"o-missing","property":"secret","actor":cleared,"expectStatus":404},{"op":"reveal","type":"sr.Order","id":"o-done","property":"status","actor":cleared,"expectStatus":404}]), 0), ("bad.json", json!([{"op":"seed","type":"sr.Order","id":"o-bad","values":{"status":"fulfilled","secret":"s-bad"}},{"op":"reveal","type":"sr.Order","id":"o-bad","property":"secret","actor":cleared,"expectStatus":200,"expectValue":"wrong"}]), 1)] {
        let scenario = json!({"name":"seed-reveal","org":"org_demo","env":"dev","pack":{"artifacts":pack.to_string_lossy()},"steps":steps});
        assert_eq!(execute_test(&args_for(vec![scratch.write(file, &scenario.to_string())?])).exit_code, code);
    }
    Ok(())
}
