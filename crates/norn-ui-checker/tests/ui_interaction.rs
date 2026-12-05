//! Interaction rules over server-driven UI documents: accessible names,
//! dialog close paths and restore targets, transition/control correspondence and
//! keyboard reachability.

use std::collections::BTreeSet;

use crate::{JsonAt, TestMust};
use norn_checker::{Diagnostic, EntityArtifactSetContext};
use norn_ir::ArtifactEnvelope;
use norn_ui_checker::check_artifact_set;
use serde_json::{Value, json};

const WIDGET_ID: &str = "test.widget";
const ACTION_ID: &str = "test.action";
const BASELINE_ID: &str = "test.baseline";
const CHILD0: &str = "/payload/ux/pages/0/root/children/0";

fn j(raw: &str) -> Value {
    serde_json::from_str(raw).req(raw)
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

fn section(id: &str, label: &str) -> Value {
    json!({"kind":"section","section":{"sectionId":id,"kind":"section","label":{"en":label},"fields":[],"order":1}})
}

fn node(id: &str, component: &Value, children: &Value) -> Value {
    json!({"nodeId": id, "semanticId": id, "component": component, "children": children})
}

fn invoke_node() -> Value {
    node(
        "invoke",
        &j(r#"{"kind":"action","placementId":"invoke"}"#),
        &json!([]),
    )
}

fn page(id: &str, name: &str, root: &Value) -> Value {
    json!({"pageId": id, "name": name, "contextParams": [], "root": root})
}

fn widget() -> Value {
    let mut v = artifact(
        "widget",
        WIDGET_ID,
        &json!({"widgetVersion":"0.1","widgetId":WIDGET_ID,"dataDependencies":[],"viewStates":[{"stateId":"ready","kind":"ready"}],"actionBindings":[],"permissions":[],"ux":{"uxVersion":"0.1","pages":[page("main","Main",&node("root",&section("main","Main"),&json!([invoke_node()])))],"dataBindings":[],"fields":[],"forms":[],"navigationItems":[],"overrides":[],"actionBindings":[{"bindingId":"invoke","action":{"id":ACTION_ID,"version":"0.1.0"},"inputMapping":{},"inputs":{},"requiredCapability":"test.invoke"}],"actionPlacements":[{"placementId":"invoke","bindingId":"invoke","label":{"en":"Invoke"},"location":"toolbar","order":1,"selectionInputMapping":{},"confirmation":{"severity":"safe","strength":"none"}}]}}),
    );
    v.set(
        "dependencies",
        json!([{"artifactId":ACTION_ID,"kind":"action","version":"0.1.0","required":true}]),
    );
    v
}

fn findings(w: Value) -> Vec<Diagnostic> {
    findings_of([action(), w])
}

fn findings_of(values: impl IntoIterator<Item = Value>) -> Vec<Diagnostic> {
    let artifacts: Vec<ArtifactEnvelope> = values
        .into_iter()
        .map(|v| serde_json::from_value(v).req("artifact should decode"))
        .collect();
    let ctx = EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base: &[],
        tenant: None,
    };
    check_artifact_set(&artifacts, &ctx)
}

fn interaction(found: &[Diagnostic]) -> Vec<(&str, &str)> {
    found
        .iter()
        .filter(|f| f.code.as_str().starts_with("widget.interaction."))
        .map(|f| {
            (
                f.code.as_str(),
                f.span.as_ref().map_or("", |s| s.pointer.as_str()),
            )
        })
        .collect()
}

fn has(found: &[Diagnostic], code: &str, ptr: &str) -> bool {
    interaction(found).contains(&(code, ptr))
}

fn assert_none(found: &[Diagnostic]) {
    let got = interaction(found);
    assert_eq!(got, [], "unexpected interaction findings: {got:#?}");
}

fn ux(w: &mut Value) -> &mut Value {
    w.at_mut("payload").at_mut("ux")
}

fn dialog(methods: &Value, children: &Value) -> Value {
    node(
        "dialog",
        &json!({"kind": "dialog", "blocking": false, "dismissalMethods": methods}),
        children,
    )
}

fn nested_dialogs(depth: usize) -> Value {
    let mut inner = invoke_node();
    for level in (0..depth).rev() {
        let mut layer = dialog(&json!(["escape"]), &json!([inner]));
        layer.set("nodeId", json!(format!("dialog{level}")));
        layer.set("semanticId", json!(format!("dialog{level}")));
        inner = layer;
    }
    inner
}

fn two_page_app(w: &mut Value) {
    let ux = ux(w);
    let first = ux.at("pages").at(0).clone();
    ux.set(
        "pages",
        json!([
            first,
            page(
                "other",
                "Other",
                &node("other_root", &section("other", "Other"), &json!([]))
            )
        ]),
    );
    ux.set("app", j(r#"{"appId":"demo","entryPageId":"main","pageRefs":[{"pageId":"main"},{"pageId":"other"}],"routes":[],"navigationItemIds":[]}"#));
    ux.set("navigationItems", j(r#"[{"itemId":"go_other","label":{"en":"Other"},"destination":{"kind":"page","pageId":"other","parameters":{}},"requiredCapability":"test.nav"}]"#));
}

fn with_unnamed_display_field(v: &mut Value) {
    ux(v).set("fields", j(r#"[{"fieldId":"note","target":{"kind":"property","property":{"bindingId":"rows","propertyId":"note"}},"label":{"en":"…"},"control":"display"}]"#));
    v.pointer_mut("/payload/ux/pages/0/root/children")
        .req("children")
        .as_array_mut()
        .req("children")
        .push(node(
            "note",
            &j(r#"{"kind":"field","fieldId":"note"}"#),
            &json!([]),
        ));
}

fn composing_host(base: &Value, overrides: &Value) -> Value {
    let mut host = artifact(
        "widget",
        "test.host",
        &json!({"widgetVersion":"0.1","widgetId":"test.host","dataDependencies":[],"viewStates":[{"stateId":"ready","kind":"ready"}],"actionBindings":[],"permissions":[],"ux":{"uxVersion":"0.1","pages":[page("host","Host",&node("host_root",&json!({"kind":"composition","widget":{"id":BASELINE_ID,"version":"0.1.0"},"pageId":"main"}),&json!([])))],"dataBindings":[],"fields":[],"forms":[],"navigationItems":[],"overrides":overrides,"actionBindings":[],"actionPlacements":[]}}),
    );
    host.set("dependencies", json!([{"artifactId":base.at("artifactId"),"kind":"widget","version":"0.1.0","required":true}]));
    host
}

fn baseline() -> Value {
    let mut v = widget();
    v.set("artifactId", json!(BASELINE_ID));
    v.at_mut("payload").set("widgetId", json!(BASELINE_ID));
    v
}

#[test]
fn the_baseline_document_has_no_interaction_findings() {
    assert_none(&findings(widget()));
}

#[test]
fn a_control_label_without_a_letter_or_digit_is_unnamed() {
    let mut v = widget();
    ux(&mut v)["actionPlacements"][0]["label"] = json!({"en": "…", "ar": "Run"});
    assert!(has(
        &findings(v),
        "widget.interaction.unnamed_control",
        CHILD0
    ));
}

#[test]
fn a_tab_is_an_interactive_control_that_needs_a_name() {
    let mut v = widget();
    ux(&mut v)["pages"][0]["root"]["children"] = json!([
        node(
            "tab",
            &j(
                r#"{"kind":"section","section":{"sectionId":"tab","kind":"tab","label":{"en":"--"},"fields":[],"order":1}}"#
            ),
            &json!([])
        ),
        invoke_node()
    ]);
    assert!(has(
        &findings(v),
        "widget.interaction.unnamed_control",
        CHILD0
    ));
}

#[test]
fn a_pointer_only_dialog_traps_keyboard_users() {
    let mut v = widget();
    ux(&mut v)["pages"][0]["root"]["children"] =
        json!([dialog(&json!(["scrim", "swipe"]), &json!([invoke_node()]))]);
    let found = findings(v.clone());
    assert!(has(
        &found,
        "widget.interaction.dialog_no_keyboard_close",
        CHILD0
    ));
    assert!(has(
        &found,
        "widget.interaction.keyboard_unreachable_control",
        "/payload/ux/pages/0/root/children/0/children/0"
    ));
    ux(&mut v)["pages"][0]["root"]["children"][0]["component"]["dismissalMethods"] =
        json!(["scrim", "escape"]);
    assert_none(&findings(v));
}

#[test]
fn a_dialog_needs_an_invoker_or_a_named_container() {
    let layout = |name: &str, label: &str, inside: &Value| {
        page(
            "main",
            name,
            &node(
                "root",
                &section("main", label),
                &json!([dialog(&json!(["escape"]), inside), invoke_node()]),
            ),
        )
    };
    let mut v = widget();
    ux(&mut v)["pages"][0] = layout("   ", "-", &json!([]));
    assert!(has(
        &findings(v.clone()),
        "widget.interaction.dialog_no_restore_target",
        CHILD0
    ));
    for (name, label, inside) in [
        ("Main", "-", json!([])),
        ("   ", "Region", json!([])),
        (
            "   ",
            "-",
            json!([node(
                "inner",
                &j(r#"{"kind":"action","placementId":"invoke"}"#),
                &json!([])
            )]),
        ),
    ] {
        ux(&mut v)["pages"][0] = layout(name, label, &inside);
        assert_none(&findings(v.clone()));
    }
}

#[test]
fn dialogs_must_stay_within_the_verified_stack_depth() {
    let mut v = widget();
    ux(&mut v)["pages"][0]["root"]["children"] = json!([nested_dialogs(3)]);
    assert_none(&findings(v.clone()));
    ux(&mut v)["pages"][0]["root"]["children"] = json!([nested_dialogs(4)]);
    assert!(has(
        &findings(v),
        "widget.interaction.dialog_depth_exceeds_verified_bound",
        "/payload/ux/pages/0/root/children/0/children/0/children/0/children/0"
    ));
}

#[test]
fn every_app_page_needs_a_control_that_reaches_it() {
    let mut v = widget();
    two_page_app(&mut v);
    let found = findings(v.clone());
    assert!(has(
        &found,
        "widget.interaction.unreachable_page",
        "/payload/ux/pages/1"
    ));
    assert!(has(
        &found,
        "widget.interaction.control_missing_for_transition",
        "/payload/ux/navigationItems/0"
    ));
    ux(&mut v)["app"]["navigationItemIds"] = json!(["go_other"]);
    assert_none(&findings(v.clone()));
    ux(&mut v)["app"]["navigationItemIds"] = json!([]);
    ux(&mut v)["pages"][0]["root"]["children"] = json!([
        invoke_node(),
        node(
            "go",
            &j(r#"{"kind":"navigation","itemId":"go_other"}"#),
            &json!([])
        )
    ]);
    assert_none(&findings(v));
}

#[test]
fn a_navigation_control_may_not_lead_outside_the_declared_app_pages() {
    let mut v = widget();
    two_page_app(&mut v);
    ux(&mut v)["app"]["navigationItemIds"] = json!(["go_other"]);
    ux(&mut v)["app"]["pageRefs"] = json!([{"pageId": "main"}]);
    assert!(has(
        &findings(v),
        "widget.interaction.control_without_legal_transition",
        "/payload/ux/navigationItems/0"
    ));
}

#[test]
fn a_declared_action_binding_needs_a_control() {
    let mut v = widget();
    ux(&mut v)["actionBindings"].as_array_mut().req("bindings").push(json!({"bindingId":"orphan","action":{"id":ACTION_ID,"version":"0.1.0"},"inputMapping":{},"inputs":{},"requiredCapability":"test.invoke"}));
    assert!(has(
        &findings(v),
        "widget.interaction.control_missing_for_transition",
        "/payload/ux/actionBindings/1"
    ));
}

#[test]
fn a_page_reachable_only_by_a_route_is_a_host_entry_not_an_orphan() {
    let mut v = widget();
    two_page_app(&mut v);
    ux(&mut v)["navigationItems"] = json!([]);
    assert!(has(
        &findings(v.clone()),
        "widget.interaction.unreachable_page",
        "/payload/ux/pages/1"
    ));
    ux(&mut v)["app"]["routes"] =
        j(r#"[{"routeId":"other","path":"/other","pageId":"other","parameters":[]}]"#);
    assert_none(&findings(v));
}

#[test]
fn a_shell_navigation_item_needs_an_accessible_name() {
    let mut v = widget();
    two_page_app(&mut v);
    ux(&mut v)["app"]["navigationItemIds"] = json!(["go_other"]);
    ux(&mut v)["navigationItems"][0]["label"] = json!({"en": "…"});
    assert!(has(
        &findings(v),
        "widget.interaction.unnamed_control",
        "/payload/ux/navigationItems/0"
    ));
}

#[test]
fn a_permanently_hidden_navigation_item_is_not_a_control() {
    let mut v = widget();
    two_page_app(&mut v);
    ux(&mut v)["app"]["navigationItemIds"] = json!(["go_other"]);
    ux(&mut v)["navigationItems"][0]["visibleWhen"] = json!({"expression": "false", "inputs": {}});
    let found = findings(v);
    assert!(has(
        &found,
        "widget.interaction.control_missing_for_transition",
        "/payload/ux/navigationItems/0"
    ));
    assert!(has(
        &found,
        "widget.interaction.unreachable_page",
        "/payload/ux/pages/1"
    ));
}

#[test]
fn a_label_override_is_the_name_the_user_gets() {
    let mut v = widget();
    ux(&mut v)["overrides"] =
        j(r#"[{"targetSemanticId":"invoke","value":{"kind":"label","value":{"en":"…"}}}]"#);
    assert!(has(
        &findings(v),
        "widget.interaction.unnamed_control",
        CHILD0
    ));
}

#[test]
fn a_control_override_decides_whether_a_field_is_an_input() {
    let ptr = "/payload/ux/pages/0/root/children/1";
    let mut display = widget();
    with_unnamed_display_field(&mut display);
    assert!(!has(
        &findings(display.clone()),
        "widget.interaction.unnamed_control",
        ptr
    ));
    ux(&mut display)["overrides"] =
        j(r#"[{"targetSemanticId":"note","value":{"kind":"control","control":"text"}}]"#);
    assert!(has(
        &findings(display),
        "widget.interaction.unnamed_control",
        ptr
    ));
}

#[test]
fn a_host_label_override_of_a_composed_control_is_checked() {
    let base = baseline();
    let label =
        |t: &str| json!([{"targetSemanticId":"invoke","value":{"kind":"label","value":{"en":t}}}]);
    let clean = findings_of([action(), base.clone(), composing_host(&base, &label("Run"))]);
    assert!(
        !clean
            .iter()
            .any(|f| f.code.as_str() == "widget.interaction.unnamed_control"
                && f.artifact_id.as_deref() == Some("test.host"))
    );
    let host: Vec<_> = findings_of([action(), base.clone(), composing_host(&base, &label("…"))])
        .into_iter()
        .filter(|f| f.artifact_id.as_deref() == Some("test.host"))
        .collect();
    assert!(
        has(
            &host,
            "widget.interaction.unnamed_control",
            "/payload/ux/pages/0/root"
        ),
        "{host:#?}"
    );
}

#[test]
fn a_reusable_page_outside_the_app_is_not_stranded() {
    let mut v = widget();
    two_page_app(&mut v);
    ux(&mut v)["app"]["navigationItemIds"] = json!(["go_other"]);
    ux(&mut v)["pages"].as_array_mut().req("pages").push(page(
        "shared",
        "Shared",
        &node(
            "shared_root",
            &section("shared", "Shared"),
            &json!([node(
                "shared_invoke",
                &j(r#"{"kind":"action","placementId":"invoke"}"#),
                &json!([])
            )]),
        ),
    ));
    assert_none(&findings(v));
}
