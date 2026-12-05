//! Admission tests for UI effect subtraction and invocation provenance.

use std::collections::BTreeSet;

use crate::{JsonAt, TestMust};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::{Diagnostic, EntityArtifactSetContext};
use norn_ir::{ActionRoot, ArtifactEnvelope};
use norn_ui_checker::{check_artifact_set, generated_transition_enabled_when};
use serde_json::{Value, json};

const WIDGET_ID: &str = "test.widget";
const ACTION_ID: &str = "test.action";
const ACTION_PATH: &str = "/payload/ux/pages/0/root/children/0";
const FORM_PATH: &str = "/payload/ux/pages/0/root/children/1";
const RUNTIME_KEY_UNSUPPORTED: &str =
    "UI law: runtime-key context parameters are not supported for transitions yet";
const GENERATED_COND_ERR: &str = "UI law: phase 1 lifecycle enabledWhen must exactly match generated source condition \"input.record.status == \\\"draft\\\" or input.record.status == \\\"review\\\"\" and inputs; extra predicates are unsupported";
const DIALOG_DISMISS_ERR: &str =
    "UI law: every dialog requires at least one terminal dismissal method";
const BLOCKING_BIND_ERR: &str = "UI law: blocking dialog must bind its actual external descendant invocation; all external descendants must use that binding";
const BLOCKING_OUTCOME_ERR: &str = "UI law: blocking dialog requires its own or descendant complete outcome surface including unknown outcome";

fn j(raw: &str) -> Value {
    serde_json::from_str(raw).req(raw)
}

fn ptr<'a>(v: &'a mut Value, p: &str) -> &'a mut Value {
    v.pointer_mut(p).req(p)
}

fn artifact(kind: &str, id: &str, payload: &Value) -> Value {
    json!({"irVersion":"0.1","artifactId":id,"kind":kind,"namespace":"test","name":id,"version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":payload})
}

fn action() -> Value {
    artifact(
        "action",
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
    let ctx = EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base: &base,
        tenant: None,
    };
    check_artifact_set(&artifacts, &ctx)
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

fn transition_form_widget(location: &str) -> Value {
    let mut w = transition_widget();
    let ux = ptr(&mut w, "/payload/ux");
    ux.set("forms", j(r#"[{"formId":"transition-form","mode":"action_input","inputNames":[],"dataBindingId":"record","submitBindingId":"invoke","submit":{"label":{"en":"Submit transition"},"confirmation":{"severity":"safe","strength":"none"}}}]"#));
    ux.set("actionPlacements", json!([{"placementId":"open-transition-form","bindingId":"invoke","label":{"en":"Open transition form"},"formId":"transition-form","location":location,"order":1,"selectionBindingId":"record","selectionInputMapping":{},"confirmation":{"severity":"safe","strength":"none"}}]));
    ptr(ux, "/dataBindings/0").set(
        "query",
        j(r#"{"kind":"object_list","filters":[],"sort":[],"page":{"size":10,"maxSize":10}}"#),
    );
    let sel = if location == "selection" {
        "single"
    } else {
        "none"
    };
    let root = ptr(ux, "/pages/0/root");
    root.set("component", j(r#"{"kind":"section","section":{"sectionId":"transition-section","kind":"section","label":{"en":"Transition"},"fields":[],"order":1}}"#));
    root.set("children", json!([
        {"nodeId":"transition-list-node","semanticId":"transition-list","component":{"kind":"list","dataBindingId":"record","fields":[],"selection":sel},"children":[node("open-transition-form-node", &json!({"kind":"action","placementId":"open-transition-form"}), &json!([]))]},
        node("transition-form-node", &json!({"kind":"form","formId":"transition-form"}), &json!([]))
    ]));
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
fn destructive_requires_click_confirmation_and_ancestors_can_guard_irreversibility() {
    let mut a = action();
    a["payload"]["uiEffects"] = json!({"effectsVersion": "0.1", "destructive": true});
    let mut w = widget();
    assert_residual(&findings(w.clone(), a.clone()), ACTION_PATH, "destructive");
    w["payload"]["ux"]["actionPlacements"][0]["confirmation"] = confirmation("click");
    assert_clean(&findings(w.clone(), a.clone()));
    a["payload"]["uiEffects"]["irreversible"] = json!(true);
    assert_residual(&findings(w.clone(), a.clone()), ACTION_PATH, "irreversible");
    w["payload"]["ux"]["pages"][0]["root"]["handlers"] =
        json!([{"kind": "confirm_guard", "confirmation": confirmation("typed")}]);
    assert_clean(&findings(w, a));
}

#[test]
fn retry_requires_the_action_idempotency_capability() {
    let mut w = widget();
    w["payload"]["ux"]["actionPlacements"][0]["retry"] = json!(true);
    let mut a = action();
    assert_exact(
        &findings(w.clone(), a.clone()),
        ACTION_PATH,
        "UI law: retry requires idempotent capability for action \"test.action\"",
    );
    a["payload"]["idempotent"] = json!(true);
    assert_clean(&findings(w, a));
}

#[test]
fn external_requires_one_complete_surface_and_pending() {
    let mut w = widget();
    w["payload"]["ux"]["pages"][0]["root"]["handlers"] = j(
        r#"[{"kind":"outcome_surface","states":["success","failure"]},{"kind":"outcome_surface","states":["pending","unknown_outcome"]}]"#,
    );
    assert_residual(
        &findings(w.clone(), external_action()),
        ACTION_PATH,
        "external",
    );
    w["payload"]["ux"]["pages"][0]["root"]["handlers"] = json!([outcome()]);
    assert_clean(&findings(w, external_action()));
}

#[test]
fn siblings_do_not_discharge_each_others_effects() {
    let mut w = widget();
    let mut sib = node(
        "sibling",
        &j(
            r#"{"kind":"section","section":{"sectionId":"sibling","kind":"section","label":{"en":"Sibling"},"fields":[],"order":2}}"#,
        ),
        &json!([]),
    );
    sib["handlers"] = json!([outcome()]);
    w["payload"]["ux"]["pages"][0]["root"]["children"]
        .as_array_mut()
        .req("children")
        .push(sib);
    assert_residual(
        &findings(w.clone(), external_action()),
        ACTION_PATH,
        "external",
    );
    w["payload"]["ux"]["pages"][0]["root"]["handlers"] = json!([outcome()]);
    assert_clean(&findings(w, external_action()));
}

#[test]
fn currencies_and_shell_codes_match_exactly() {
    let mut a = action();
    a["payload"]["uiEffects"] = j(
        r#"{"effectsVersion":"0.1","money":["currency.USD"],"errorCodes":["Denied"],"resultCodes":["Saved"]}"#,
    );
    let mut w = widget();
    w["payload"]["ux"]["shellHandlers"] = j(
        r#"{"handlersVersion":"0.1","handlers":[{"kind":"error_banner","codes":["denied"]},{"kind":"result_surface","codes":["Saved"]}]}"#,
    );
    w["payload"]["ux"]["pages"][0]["root"]["handlers"] =
        j(r#"[{"kind":"outcome_surface","states":["success"],"currencyRefs":["currency.EUR"]}]"#);
    let found = findings(w.clone(), a.clone());
    assert_residual(&found, ACTION_PATH, "money(\"currency.USD\")");
    assert_residual(&found, ACTION_PATH, "error(\"Denied\")");
    w["payload"]["ux"]["shellHandlers"]["handlers"][0]["codes"] = json!(["Denied"]);
    w["payload"]["ux"]["pages"][0]["root"]["handlers"][0]["currencyRefs"] = json!(["currency.USD"]);
    assert_clean(&findings(w.clone(), a.clone()));
    w["payload"]["ux"]["shellHandlers"]["handlers"][0]["codes"] = json!(["*", "Denied", "Denied"]);
    assert_exact(
        &findings(w, a),
        "/payload/ux/shellHandlers/handlers/0/codes/0",
        "UI law: references must be exact, nonblank, unique, and contain no wildcard, whitespace, or control characters",
    );
}

#[test]
fn ordinary_dialogs_need_dismissal_and_external_dialogs_block() {
    let mut w = widget();
    dialog(&mut w, false, None, &json!([]));
    assert_exact(
        &findings(w.clone(), action()),
        "/payload/ux/pages/0/root/component/dismissalMethods",
        DIALOG_DISMISS_ERR,
    );
    dialog(&mut w, false, None, &json!(["escape"]));
    assert_clean(&findings(w.clone(), action()));
    w["payload"]["ux"]["pages"][0]["root"]["handlers"] = json!([outcome()]);
    assert_exact(
        &findings(w.clone(), external_action()),
        "/payload/ux/pages/0/root/component/blocking",
        "UI law: a dialog containing an external invocation must be blocking",
    );
    dialog(&mut w, true, Some("invoke"), &json!(["visible_close"]));
    assert_clean(&findings(w, external_action()));
}

#[test]
fn blocking_dialog_requires_a_real_external_invocation_and_local_unknown_surface() {
    let mut w = widget();
    dialog(&mut w, true, Some("invoke"), &json!(["visible_close"]));
    assert_exact(
        &findings(w.clone(), action()),
        "/payload/ux/pages/0/root/component/bindingId",
        BLOCKING_BIND_ERR,
    );
    assert_exact(
        &findings(w.clone(), external_action()),
        "/payload/ux/pages/0/root/handlers",
        BLOCKING_OUTCOME_ERR,
    );
    let dialog_node = w["payload"]["ux"]["pages"][0]["root"].clone();
    let mut root = node(
        "outer",
        &j(
            r#"{"kind":"section","section":{"sectionId":"outer","kind":"section","label":{"en":"Outer"},"fields":[],"order":1}}"#,
        ),
        &json!([dialog_node]),
    );
    root["handlers"] = json!([outcome()]);
    w["payload"]["ux"]["pages"][0]["root"] = root;
    assert_exact(
        &findings(w.clone(), external_action()),
        "/payload/ux/pages/0/root/children/0/handlers",
        BLOCKING_OUTCOME_ERR,
    );
    w["payload"]["ux"]["pages"][0]["root"]["children"][0]["children"][0]["handlers"] =
        json!([outcome()]);
    assert_clean(&findings(w, external_action()));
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
fn form_submit_confirmation_cannot_be_supplied_by_the_opener() {
    let mut a = action();
    a["payload"]["uiEffects"] = json!({"effectsVersion": "0.1", "irreversible": true});
    let mut w = with_form(widget());
    w["payload"]["ux"]["actionPlacements"][0]["handlers"] =
        json!([{"kind": "confirm_guard", "confirmation": confirmation("typed")}]);
    assert_residual(&findings(w.clone(), a.clone()), FORM_PATH, "irreversible");
    w["payload"]["ux"]["forms"][0]["submit"]["confirmation"] = confirmation("typed");
    assert_clean(&findings(w, a));
}

#[test]
fn composed_invocations_use_the_host_shell_and_real_render_path() {
    let mut a = action();
    a["payload"]["uiEffects"] = json!({"effectsVersion": "0.1", "errorCodes": ["Denied"]});
    let mut base = baseline();
    base["payload"]["ux"]["shellHandlers"] =
        j(r#"{"handlersVersion":"0.1","handlers":[{"kind":"error_banner","codes":["Denied"]}]}"#);
    let mut host = composing_widget(&base);
    let path = "/payload/ux/pages/0/root/children/0/composed/main/root/children/0";
    assert_exact(
        &findings_with(host.clone(), vec![a.clone()], &[base.clone()]),
        ACTION_PATH,
        &format!(
            "UI law: action {ACTION_ID:?} has unhandled error(\"Denied\") at render path {path}"
        ),
    );
    host["payload"]["ux"]["shellHandlers"] = base["payload"]["ux"]["shellHandlers"].clone();
    assert_clean(&findings_with(host, vec![a], &[base]));
}

#[test]
fn host_action_override_replaces_the_composed_invocation() {
    let mut dangerous = action();
    dangerous["artifactId"] = json!("test.dangerous.action");
    dangerous["payload"]["actionId"] = json!("test.dangerous");
    dangerous["payload"]["uiEffects"] = json!({"effectsVersion": "0.1", "irreversible": true});
    let mut base = baseline();
    base["dependencies"][0]["artifactId"] = json!("test.dangerous.action");
    base["payload"]["ux"]["actionBindings"][0]["action"]["id"] = json!("test.dangerous.action");
    let mut host = composing_widget(&base);
    let safe = widget();
    host["payload"]["ux"]["actionBindings"] = safe["payload"]["ux"]["actionBindings"].clone();
    host["payload"]["ux"]["actionPlacements"] = safe["payload"]["ux"]["actionPlacements"].clone();
    host["payload"]["ux"]["overrides"] = j(
        r#"[{"targetSemanticId":"invoke","value":{"kind":"action_placement","placementId":"invoke"}}]"#,
    );
    assert_clean(&findings_with(
        host.clone(),
        vec![action(), dangerous.clone()],
        &[base.clone()],
    ));
    host["payload"]["ux"]["overrides"] = json!([]);
    assert_exact(
        &findings_with(host, vec![action(), dangerous], &[base]),
        ACTION_PATH,
        "UI law: action \"test.dangerous.action\" has unhandled irreversible at render path /payload/ux/pages/0/root/children/0/composed/main/root/children/0",
    );
}

#[test]
fn lifecycle_conditions_and_authoritative_runtime_targets_are_admitted() {
    let (a, e, mut w) = (
        transition_action(),
        transition_entity(),
        transition_widget(),
    );
    assert_clean(&findings_with(w.clone(), vec![a.clone(), e.clone()], &[]));
    w["payload"]["ux"]["actionPlacements"][0]["enabledWhen"] = json!({"expression": "input.record.status == \"done\"", "inputs": {"recordBindingId": "record"}});
    let found = findings_with(w.clone(), vec![a.clone(), e.clone()], &[]);
    assert_exact(&found, ACTION_PATH, GENERATED_COND_ERR);
    assert!(
        !found
            .iter()
            .any(|f| f.message.contains("objectIdField must map directly"))
    );
    w["payload"]["ux"]["actionPlacements"][0]["enabledWhen"]["expression"] =
        json!("  input.record.status == \"draft\" or input.record.status == \"review\"  ");
    let found = findings_with(w, vec![a.clone(), e.clone()], &[]);
    assert_clean(&found);
    assert!(
        !found
            .iter()
            .any(|f| f.message.contains("enabledWhen must exactly match"))
    );
    let artifacts = vec![decode(e)];
    let catalog = ScopedView::uniform(&artifacts, &BTreeSet::new()).into_catalog();
    let obj = catalog
        .object_type("test.Record.entity")
        .expect("lookup")
        .expect("effective object");
    let typed: ActionRoot = serde_json::from_value(a["payload"].clone()).expect("typed action");
    let cond = generated_transition_enabled_when(&typed, obj, "record")
        .expect("gen")
        .expect("transition");
    assert_eq!(
        cond.expression.as_str(),
        "input.record.status == \"draft\" or input.record.status == \"review\""
    );
    assert_eq!(cond.inputs.record_binding_id.as_deref(), Some("record"));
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
fn lifecycle_form_submit_and_openers_keep_the_same_runtime_record_context() {
    for loc in ["row", "selection"] {
        assert_clean(&tf(transition_form_widget(loc)));
    }
}

#[test]
fn lifecycle_form_submit_rejects_a_runtime_key_context_parameter() {
    let mut w = transition_form_widget("row");
    set_runtime_ctx(&mut w["payload"]["ux"]);
    assert_exact(&tf(w), FORM_PATH, RUNTIME_KEY_UNSUPPORTED);
}

#[test]
fn lifecycle_form_cannot_capture_a_row_without_an_opener() {
    let mut w = transition_form_widget("row");
    w["payload"]["ux"]["actionPlacements"] = json!([]);
    w["payload"]["ux"]["pages"][0]["root"]["children"][0]["children"] = json!([]);
    assert_exact(
        &tf(w),
        "/payload/ux/forms/0/inputs/recordBindingId",
        "record input requires a detail record, list row, or single-selection context",
    );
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

/// A lifecycle target maps its id only from `input.recordKey`, the runtime `ObjectRecord` id.
#[test]
fn lifecycle_target_identity_maps_only_from_the_runtime_key() {
    const ERR: &str =
        "UI law: lifecycle transition objectIdField must map directly from input.recordKey";
    for (key, mapping, expected) in [
        (Some(("id", "business-B")), "input.recordKey", None),
        (Some(("id", "business-B")), "input.record.id", Some(ERR)),
        (
            Some(("business_key", "external-B")),
            "input.record.business_key",
            Some(ERR),
        ),
        (None, "\"another-record\"", Some(ERR)),
    ] {
        let mut w = transition_widget();
        if let Some((prop, val)) = key {
            let qk = &mut w["payload"]["ux"]["dataBindings"][0]["query"]["key"][0];
            qk["propertyId"] = json!(prop);
            qk["value"]["value"] = json!(val);
        }
        w["payload"]["ux"]["actionBindings"][0]["inputMapping"]["id"] = json!(mapping);
        match expected {
            None => assert_clean(&tf(w)),
            Some(msg) => assert_exact(&tf(w), ACTION_PATH, msg),
        }
    }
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
fn every_invocation_starts_with_a_fresh_requirement_set() {
    let mut w = widget();
    let mut guarded = w["payload"]["ux"]["actionPlacements"][0].clone();
    guarded["placementId"] = json!("guarded");
    guarded["handlers"] = json!([outcome()]);
    w["payload"]["ux"]["actionPlacements"]
        .as_array_mut()
        .req("placements")
        .push(guarded);
    w["payload"]["ux"]["pages"][0]["root"]["children"]
        .as_array_mut()
        .req("children")
        .insert(
            0,
            node(
                "guarded",
                &json!({"kind": "action", "placementId": "guarded"}),
                &json!([]),
            ),
        );
    assert_residual(&findings(w, external_action()), FORM_PATH, "external");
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

#[test]
fn lifecycle_extra_predicates_and_unrelated_record_surfaces_fail_closed() {
    let mut w = transition_widget();
    w["payload"]["ux"]["actionPlacements"][0]["enabledWhen"] = json!({"expression": "(input.record.status == \"draft\" or input.record.status == \"review\") and input.record.id != \"\"", "inputs": {"recordBindingId": "record"}});
    let found = tf(w.clone());
    assert_exact(&found, ACTION_PATH, GENERATED_COND_ERR);
    assert!(
        !found
            .iter()
            .any(|f| f.message.contains("objectIdField must map directly"))
    );
    let mut other = w["payload"]["ux"]["dataBindings"][0].clone();
    other["bindingId"] = json!("other");
    w["payload"]["ux"]["dataBindings"]
        .as_array_mut()
        .req("bindings")
        .push(other);
    w["payload"]["ux"]["pages"][0]["root"]["component"]["dataBindingId"] = json!("other");
    assert_exact(
        &tf(w),
        ACTION_PATH,
        "UI law: lifecycle transition record binding must match the actual record surface",
    );
}

#[test]
fn only_the_selected_composed_page_emits_effect_requirements() {
    let mut base = baseline();
    let mut hidden = base["payload"]["ux"]["pages"][0].clone();
    hidden["pageId"] = json!("hidden");
    hidden["root"]["nodeId"] = json!("hidden-root");
    hidden["root"]["semanticId"] = json!("hidden-root");
    hidden["root"]["component"]["section"]["sectionId"] = json!("hidden");
    hidden["root"]["children"][0]["nodeId"] = json!("hidden-action");
    hidden["root"]["children"][0]["semanticId"] = json!("hidden-action");
    base["payload"]["ux"]["pages"][0]["root"]["children"][0]["handlers"] = json!([outcome()]);
    base["payload"]["ux"]["pages"]
        .as_array_mut()
        .req("pages")
        .push(hidden);
    let host = composing_widget(&base);
    assert_clean(&findings_with(
        host.clone(),
        vec![external_action()],
        &[base.clone()],
    ));
    base["payload"]["ux"]["pages"][1]["root"]["children"][0]["component"]["placementId"] =
        json!("missing-placement");
    assert_exact(
        &findings_with(host, vec![external_action()], &[base]),
        "/payload/ux/pages/0/root/children/0/component",
        "composed widget page or one of its referenced pages fails typed UX validation",
    );
}

#[test]
fn a_blocking_dialog_still_requires_a_terminal_dismissal_method() {
    let mut w = widget();
    dialog(&mut w, true, Some("invoke"), &json!([]));
    w["payload"]["ux"]["pages"][0]["root"]["handlers"] = json!([outcome()]);
    assert_exact(
        &findings(w.clone(), external_action()),
        "/payload/ux/pages/0/root/component/dismissalMethods",
        DIALOG_DISMISS_ERR,
    );
    w["payload"]["ux"]["pages"][0]["root"]["component"]["dismissalMethods"] =
        json!(["visible_close"]);
    assert_clean(&findings(w, external_action()));
}

#[test]
fn currencies_require_one_surface_covering_the_original_full_set() {
    let mut a = action();
    a["payload"]["uiEffects"] =
        j(r#"{"effectsVersion":"0.1","money":["currency.USD","currency.EUR"]}"#);
    let mut w = widget();
    w["payload"]["ux"]["pages"][0]["root"]["children"][0]["handlers"] =
        j(r#"[{"kind":"outcome_surface","states":["success"],"currencyRefs":["currency.USD"]}]"#);
    w["payload"]["ux"]["pages"][0]["root"]["handlers"] =
        j(r#"[{"kind":"outcome_surface","states":["success"],"currencyRefs":["currency.EUR"]}]"#);
    let found = findings(w.clone(), a.clone());
    assert_residual(&found, ACTION_PATH, "money(\"currency.USD\")");
    assert_residual(&found, ACTION_PATH, "money(\"currency.EUR\")");
    w["payload"]["ux"]["pages"][0]["root"]["handlers"][0]["currencyRefs"] =
        json!(["currency.USD", "currency.EUR"]);
    assert_clean(&findings(w, a));
}

#[test]
fn external_currencies_and_terminal_states_must_share_one_surface() {
    let mut a = external_action();
    a["payload"]["uiEffects"] =
        j(r#"{"effectsVersion":"0.1","money":["currency.USD","currency.EUR"]}"#);
    let mut w = widget();
    let (mut usd, mut eur) = (outcome(), outcome());
    usd["currencyRefs"] = json!(["currency.USD"]);
    eur["currencyRefs"] = json!(["currency.EUR"]);
    w["payload"]["ux"]["pages"][0]["root"]["children"][0]["handlers"] = json!([usd]);
    w["payload"]["ux"]["pages"][0]["root"]["handlers"] = json!([eur]);
    for f in [findings(w.clone(), a.clone()), {
        w["payload"]["ux"]["pages"][0]["root"]["children"][0]["handlers"] = json!([outcome()]);
        w["payload"]["ux"]["pages"][0]["root"]["handlers"] = j(
            r#"[{"kind":"outcome_surface","states":["pending"],"currencyRefs":["currency.USD","currency.EUR"]}]"#,
        );
        findings(w.clone(), a.clone())
    }] {
        assert_residual(&f, ACTION_PATH, "external");
        assert_residual(&f, ACTION_PATH, "money(\"currency.USD\")");
        assert_residual(&f, ACTION_PATH, "money(\"currency.EUR\")");
    }
    let mut complete = outcome();
    complete["currencyRefs"] = json!(["currency.USD", "currency.EUR"]);
    w["payload"]["ux"]["pages"][0]["root"]["handlers"] = json!([complete]);
    assert_clean(&findings(w, a));
}

#[test]
fn a_malformed_action_is_reported_once_at_each_render_site() {
    let mut a = action();
    a["payload"]["uiEffects"] = json!({"effectsVersion": "0.1", "errorCodes": ["*"]});
    let found = findings_with(widget(), vec![], &[a]);
    let count = found
        .iter()
        .filter(|f| {
            f.artifact_id.as_deref() == Some(WIDGET_ID)
                && f.span.as_ref().is_some_and(|s| s.pointer == ACTION_PATH)
                && f.message.contains("referenced ActionIR")
        })
        .count();
    assert_eq!(count, 1);
}
