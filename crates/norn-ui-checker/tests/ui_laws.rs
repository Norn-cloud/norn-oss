//! Admission tests for UI effect subtraction and invocation provenance.

use std::collections::BTreeSet;

use crate::{JsonAt, TestMust, artifact};
use norn_checker::Diagnostic;
use norn_checker::entity_scopes::ScopedView;
use norn_ir::{ActionRoot, ArtifactEnvelope};
use norn_ui_checker::{check_artifact_set, generated_transition_enabled_when};
use serde_json::{Value, json};

const WIDGET_ID: &str = "test.widget";
const ACTION_ID: &str = "test.action";
const ACTION_PATH: &str = "/payload/ux/pages/0/root/children/0";
const FORM_PATH: &str = "/payload/ux/pages/0/root/children/1";
const RUNTIME_KEY_UNSUPPORTED: &str =
    "UI law: runtime-key context parameters are not supported for transitions yet";
const BLOCKING_BIND_ERR: &str = "UI law: blocking dialog must bind its actual external descendant invocation; all external descendants must use that binding";
fn j(raw: &str) -> Value {
    serde_json::from_str(raw).req(raw)
}

fn ptr<'a>(v: &'a mut Value, p: &str) -> &'a mut Value {
    v.pointer_mut(p).req(p)
}

fn action() -> Value {
    artifact(
        "action",
        ACTION_ID,
        "test",
        ACTION_ID,
        &j(
            r#"{"actionId":"test.invoke","scopeRequired":["orgId","environmentId"],"idempotent":false,"ledgered":true,"ledgerCategory":"test","inputSchema":{"type":"object","properties":{},"additionalProperties":false},"outputSchema":{"type":"object","properties":{},"additionalProperties":false}}"#,
        ),
    )
}

fn external_action() -> Value {
    let mut v = action();
    v.at_mut("payload").set(
        "commands",
        j(r#"[{"connector":"test.remote","operation":"create","doctype":"Order","fields":{}}]"#),
    );
    v
}

fn confirmation(strength: &str) -> Value {
    let mut v = json!({"severity": "safe", "strength": strength});
    if strength == "typed" {
        v.set("phrase", json!({"en": "DELETE"}));
    }
    v
}

fn outcome() -> Value {
    j(r#"{"kind":"outcome_surface","states":["pending","success","failure","unknown_outcome"]}"#)
}

fn node(id: &str, component: &Value, children: &Value) -> Value {
    json!({"nodeId": id, "semanticId": id, "component": component, "children": children})
}

fn widget() -> Value {
    let mut v = artifact(
        "widget",
        WIDGET_ID,
        "test",
        WIDGET_ID,
        &j(
            r#"{"widgetVersion":"0.1","widgetId":"test.widget","dataDependencies":[],"viewStates":[{"stateId":"ready","kind":"ready"}],"actionBindings":[],"permissions":[],"ux":{"uxVersion":"0.1","pages":[{"pageId":"main","name":"Main","contextParams":[],"root":{"nodeId":"root","semanticId":"root","component":{"kind":"section","section":{"sectionId":"main","kind":"section","label":{"en":"Main"},"fields":[],"order":1}},"children":[{"nodeId":"invoke","semanticId":"invoke","component":{"kind":"action","placementId":"invoke"},"children":[]}]}}],"dataBindings":[],"fields":[],"forms":[],"navigationItems":[],"overrides":[],"actionBindings":[{"bindingId":"invoke","action":{"id":"test.action","version":"0.1.0"},"inputMapping":{},"inputs":{},"requiredCapability":"test.invoke"}],"actionPlacements":[{"placementId":"invoke","bindingId":"invoke","label":{"en":"Invoke"},"location":"toolbar","order":1,"selectionInputMapping":{},"confirmation":{"severity":"safe","strength":"none"}}]}}"#,
        ),
    );
    v.set(
        "dependencies",
        j(r#"[{"artifactId":"test.action","kind":"action","version":"0.1.0","required":true}]"#),
    );
    v
}

fn decode(value: Value) -> ArtifactEnvelope {
    serde_json::from_value(value).req("artifact should decode")
}

fn findings(w: Value, a: Value) -> Vec<Diagnostic> {
    findings_with(w, vec![a], &[])
}

fn findings_with(w: Value, mut support: Vec<Value>, base: &[Value]) -> Vec<Diagnostic> {
    support.push(w);
    let artifacts: Vec<_> = support.into_iter().map(decode).collect();
    let base: Vec<_> = base.iter().cloned().map(decode).collect();
    check_artifact_set(&artifacts, &crate::context(&base, &BTreeSet::new()))
}

fn tf(w: Value) -> Vec<Diagnostic> {
    findings_with(w, vec![transition_action(), transition_entity()], &[])
}

fn assert_clean(found: &[Diagnostic]) {
    assert_eq!(found, [], "unexpected findings: {found:#?}");
}

fn assert_exact(found: &[Diagnostic], ptr: &str, msg: &str) {
    assert!(
        found.iter().any(|f| {
            f.code.as_str() == "widget.validation.invalid_payload"
                && f.artifact_id.as_deref() == Some(WIDGET_ID)
                && f.span.as_ref().is_some_and(|s| s.pointer == ptr)
                && f.message == msg
        }),
        "expected {ptr}: {msg}; got {found:#?}"
    );
}

fn assert_residual(found: &[Diagnostic], ptr: &str, effect: &str) {
    if matches!(effect, "irreversible" | "destructive") {
        let consume = |f: &Diagnostic| f.code.as_str() == "ui.claim.unconfirmed_consume";
        let at = |f: &Diagnostic| f.span.as_ref().is_some_and(|s| s.pointer == ptr);
        assert!(found.iter().any(|f| consume(f) && at(f)), "{found:#?}");
        return;
    }
    assert_exact(
        found,
        ptr,
        &format!("UI law: action {ACTION_ID:?} has unhandled {effect} at render path {ptr}"),
    );
}

fn dialog(w: &mut Value, blocking: bool, binding: Option<&str>, methods: &Value) {
    let root = ptr(w, "/payload/ux/pages/0/root");
    root.set(
        "component",
        json!({"kind": "dialog", "blocking": blocking, "dismissalMethods": methods}),
    );
    if let Some(b) = binding {
        root.at_mut("component").set("bindingId", json!(b));
    }
}

fn with_form(mut w: Value) -> Value {
    ptr(&mut w, "/payload/ux/actionPlacements/0").set("formId", json!("input"));
    ptr(&mut w, "/payload/ux").set("forms", j(r#"[{"formId":"input","mode":"action_input","inputNames":[],"submitBindingId":"invoke","submit":{"label":{"en":"Submit"},"confirmation":{"severity":"safe","strength":"none"}}}]"#));
    ptr(&mut w, "/payload/ux/pages/0/root/children")
        .as_array_mut()
        .req("children")
        .push(node(
            "form",
            &json!({"kind":"form","formId":"input"}),
            &json!([]),
        ));
    w
}

fn composing_widget(base: &Value) -> Value {
    let mut host = widget();
    host.at_mut("dependencies").as_array_mut().req("deps").push(json!({"artifactId":base.at("artifactId"),"kind":"widget","version":"0.1.0","required":true}));
    let ux = ptr(&mut host, "/payload/ux");
    ux.set("actionBindings", json!([]));
    ux.set("actionPlacements", json!([]));
    ptr(&mut host, "/payload/ux/pages/0/root").set("children", json!([node("composed", &json!({"kind":"composition","widget":{"id":base.at("artifactId"),"version":"0.1.0"},"pageId":"main"}), &json!([]))]));
    host
}

fn baseline() -> Value {
    let mut b = widget();
    b.set("artifactId", json!("test.baseline"));
    b.at_mut("payload").set("widgetId", json!("test.baseline"));
    let root = ptr(&mut b, "/payload/ux/pages/0/root");
    root.set("nodeId", json!("baseline-root"));
    root.set("semanticId", json!("baseline-root"));
    b
}

fn transition_entity() -> Value {
    artifact(
        "entity",
        "test.Record.entity",
        "test",
        "test.Record.entity",
        &j(
            r#"{"entityVersion":"2.0","objectType":{"name":"test.Record","properties":[{"id":"id","type":{"kind":"text"}},{"id":"business_key","type":{"kind":"text"}},{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"review"},{"value":"done"}]},"default":"draft"}],"identity":[{"name":"primary","properties":["id"]},{"name":"business","properties":["business_key"]}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["done"],"transitions":[{"id":"review_enter","from":["draft"],"to":"review"},{"id":"finish","from":["draft","review"],"to":"done"}]}]}}"#,
        ),
    )
}

fn transition_action() -> Value {
    let mut a = action();
    let p = a.at_mut("payload");
    p.set("inputSchema", j(r#"{"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false}"#));
    p.set(
        "writes",
        j(r#"[{"entityKind":"test.Record","change":"modified"}]"#),
    );
    p.set("effectProgram", j(r#"{"kind":"fire_transition","objectIdField":"id","objectKind":"test.Record","entityArtifactId":"test.Record.entity","entityArtifactVersion":"0.1.0","lifecycle":"status","transition":"finish"}"#));
    a
}

fn transition_widget() -> Value {
    let mut w = widget();
    w.at_mut("dependencies").as_array_mut().req("deps").push(j(
        r#"{"artifactId":"test.Record.entity","kind":"entity","version":"0.1.0","required":true}"#,
    ));
    ptr(&mut w, "/payload/ux/pages/0/root").set(
        "component",
        j(r#"{"kind":"detail","dataBindingId":"record"}"#),
    );
    ptr(&mut w, "/payload/ux/actionPlacements/0").set("location", json!("detail"));
    ptr(&mut w, "/payload/ux").set("dataBindings", j(r#"[{"bindingId":"record","object":{"id":"test.Record.entity","version":"0.1.0"},"query":{"kind":"object_detail","key":[{"propertyId":"id","value":{"kind":"literal","value":"1"}}]}}]"#));
    ptr(&mut w, "/payload/ux").set("semanticAnchors", j(r#"[{"kind":"lifecycle_badge","slot":"st","objectType":"test.Record","lifecycleProperty":"status","coveredStates":["draft","review","done"]}]"#));
    let ab = ptr(&mut w, "/payload/ux/actionBindings/0");
    ab.set("inputMapping", json!({"id": "input.recordKey"}));
    ab.set("inputs", json!({"recordBindingId": "record"}));
    w
}

fn set_runtime_ctx(ux: &mut Value) {
    ptr(ux, "/pages/0").set("contextParams", j(r#"[{"paramId":"runtimeId","type":"text","required":true,"runtimeKeyOf":{"id":"test.Record.entity","version":"0.1.0"}}]"#));
    ptr(ux, "/actionBindings/0/inputs").set("contextPageId", json!("main"));
    ptr(ux, "/actionBindings/0/inputMapping").set("id", json!("input.context.runtimeId"));
}

fn transition_context_widget() -> Value {
    let mut w = transition_widget();
    set_runtime_ctx(ptr(&mut w, "/payload/ux"));
    w
}

#[test]
fn irreversible_requires_a_valid_typed_phrase_at_the_invocation() {
    let mut a = action();
    a["payload"]["uiEffects"] = json!({"effectsVersion": "0.1", "irreversible": true});
    let mut w = widget();
    assert_residual(&findings(w.clone(), a.clone()), ACTION_PATH, "irreversible");
    w["payload"]["ux"]["actionPlacements"][0]["confirmation"] = confirmation("click");
    assert_residual(&findings(w.clone(), a.clone()), ACTION_PATH, "irreversible");
    w["payload"]["ux"]["actionPlacements"][0]["confirmation"] = confirmation("typed");
    assert_clean(&findings(w.clone(), a.clone()));
    w["payload"]["ux"]["actionPlacements"][0]["confirmation"]["phrase"] = json!({"en": " "});
    assert_residual(&findings(w, a), ACTION_PATH, "irreversible");
}

#[test]
fn form_submission_owns_effects_and_opener_handlers_do_not_cover_it() {
    let mut w = with_form(widget());
    w["payload"]["ux"]["actionPlacements"][0]["handlers"] = json!([outcome()]);
    assert_residual(
        &findings(w.clone(), external_action()),
        FORM_PATH,
        "external",
    );
    w["payload"]["ux"]["forms"][0]["submit"]["handlers"] = json!([outcome()]);
    assert_clean(&findings(w.clone(), external_action()));
    w["payload"]["ux"]["actionPlacements"][0]["retry"] = json!(true);
    let mut a = external_action();
    a["payload"]["idempotent"] = json!(true);
    assert_exact(
        &findings(w, a),
        ACTION_PATH,
        "UI law: a form opener cannot expose retry because it invokes no action",
    );
}

#[test]
fn lifecycle_target_rejects_context_parameter_even_when_its_runtime_key_marker_matches() {
    type CtxCase = (&'static str, &'static str, fn(&mut Value));
    let cases: [CtxCase; 5] = [
        (ACTION_PATH, RUNTIME_KEY_UNSUPPORTED, |_| {}),
        (
            "/payload/ux/pages/0/contextParams/0/runtimeKeyOf",
            "runtimeKeyOf requires a required text context parameter",
            |w| {
                w["payload"]["ux"]["pages"][0]["contextParams"][0]["type"] = json!("integer");
            },
        ),
        (
            "/payload/ux/pages/0/contextParams/0/runtimeKeyOf",
            "runtimeKeyOf requires a required text context parameter",
            |w| {
                w["payload"]["ux"]["pages"][0]["contextParams"][0]["required"] = json!(false);
            },
        ),
        (ACTION_PATH, RUNTIME_KEY_UNSUPPORTED, |w| {
            w["payload"]["ux"]["actionBindings"][0]["inputMapping"]["id"] =
                json!("input.context.missing");
        }),
        (ACTION_PATH, RUNTIME_KEY_UNSUPPORTED, |w| {
            w["payload"]["ux"]["pages"][0]["contextParams"][0]["runtimeKeyOf"]["id"] =
                json!("crm.Customer.entity");
        }),
    ];
    for (ptr, msg, mutate) in cases {
        let mut w = transition_context_widget();
        mutate(&mut w);
        assert_exact(&tf(w), ptr, msg);
    }
}

#[test]
fn lifecycle_transition_fails_closed_without_an_explicit_record_binding() {
    let mut w = transition_widget();
    w["payload"]["ux"]["actionBindings"][0]["inputs"] = json!({});
    assert_exact(
        &tf(w),
        ACTION_PATH,
        "UI law: lifecycle transition requires an explicit record binding at its invocation",
    );
}

#[test]
fn composed_dialog_cannot_bind_a_host_override_by_coincident_binding_id() {
    let mut base = baseline();
    dialog(&mut base, true, Some("invoke"), &json!(["visible_close"]));
    base["payload"]["ux"]["pages"][0]["root"]["handlers"] = json!([outcome()]);
    let mut host = composing_widget(&base);
    let local = widget();
    host["payload"]["ux"]["actionBindings"] = local["payload"]["ux"]["actionBindings"].clone();
    host["payload"]["ux"]["actionPlacements"] = local["payload"]["ux"]["actionPlacements"].clone();
    host["payload"]["ux"]["overrides"] = j(
        r#"[{"targetSemanticId":"invoke","value":{"kind":"action_placement","placementId":"invoke"}}]"#,
    );
    assert_exact(
        &findings_with(host, vec![external_action()], &[base]),
        ACTION_PATH,
        BLOCKING_BIND_ERR,
    );
}

#[test]
fn malformed_base_action_roots_fail_closed_at_the_widget_binding() {
    let mut a = action();
    a["payload"]["uiEffects"] = json!({"effectsVersion": "0.1", "errorCodes": ["*"]});
    assert_exact(
        &findings_with(widget(), vec![], &[a]),
        "/payload/ux/actionBindings/0/action",
        "UI law: referenced ActionIR \"test.action\" is malformed; effect admission fails closed",
    );
}

#[test]
fn a_shell_cannot_subtract_irreversibility_or_external_outcomes() {
    let mut w = widget();
    w["payload"]["ux"]["shellHandlers"] =
        json!({"handlersVersion": "0.1", "handlers": [outcome()]});
    let found = findings(w, external_action());
    assert_exact(
        &found,
        "/payload/ux/shellHandlers/handlers/0",
        "UI law: shell handlers may handle only exact error and result codes",
    );
    assert_residual(&found, ACTION_PATH, "external");
}

#[test]
fn generated_lifecycle_conditions_use_effective_inherited_narrowing() {
    let base = transition_entity();
    let child = artifact(
        "entity",
        "test.NarrowRecord.entity",
        "test",
        "test.NarrowRecord.entity",
        &j(
            r#"{"entityVersion":"2.0","objectType":{"name":"test.NarrowRecord","extends":"test.Record","properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"done"}]},"default":"draft"}]}}"#,
        ),
    );
    let artifacts = vec![decode(base.clone()), decode(child.clone())];
    let catalog = ScopedView::uniform(&artifacts, &BTreeSet::new()).into_catalog();
    let obj = catalog
        .object_type("test.NarrowRecord.entity")
        .expect("lookup")
        .expect("effective child");
    let typed: ActionRoot =
        serde_json::from_value(transition_action()["payload"].clone()).expect("action");
    let generated = generated_transition_enabled_when(&typed, obj, "record")
        .expect("gen")
        .expect("transition");
    assert_eq!(
        generated.expression.as_str(),
        "input.record.status == \"draft\""
    );
    let mut w = transition_widget();
    w["dependencies"].as_array_mut().req("deps").push(j(r#"{"artifactId":"test.NarrowRecord.entity","kind":"entity","version":"0.1.0","required":true}"#));
    w["payload"]["ux"]["dataBindings"][0]["object"]["id"] = json!("test.NarrowRecord.entity");
    assert_clean(&findings_with(
        w,
        vec![transition_action(), base, child],
        &[],
    ));
}
