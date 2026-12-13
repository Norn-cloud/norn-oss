//! Admission for Widget UX documents and their artifact dependencies.

use crate::{JsonAt, TestMust};
use norn_checker::Diagnostic;
use norn_ir::ArtifactEnvelope;
use norn_ui_checker::check_artifact_set;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const WIDGET_ID: &str = "commerce.widget.orders";

fn j(raw: &str) -> Value {
    serde_json::from_str(raw).req(raw)
}

fn widget() -> Value {
    j(include_str!(
        "../../../fixtures/ir/ux-orders-customer.widget.json"
    ))
}

fn envelope(value: Value) -> ArtifactEnvelope {
    serde_json::from_value(value).req("artifact envelope")
}

fn approve_machine() -> Value {
    j(include_str!(
        "../../../fixtures/ui/orders-approve.machine.json"
    ))
}

fn machine_widget(machine: Value) -> Value {
    let mut doc = widget();
    patches(
        &mut doc,
        r#"/payload/ux/pages/0/view = {"kind":"collection","subject":{"kind":"object_type","object":{"id":"commerce.Order.entity","version":"0.1.0"}}} ; /payload/ux/pages/0/root/children/0/behaviors = ["selection/selection-model","focus/roving-focus"]"#,
    );
    doc.pointer_mut("/payload/ux/pages/0")
        .req("orders page")
        .set("machine", machine);
    doc
}

fn edit(mut machine: Value, change: impl FnOnce(&mut Value)) -> Value {
    change(&mut machine);
    machine_widget(machine)
}

fn drop_transition(machine: &mut Value, id: &str) {
    machine
        .at_mut("transitions")
        .as_array_mut()
        .req("transitions")
        .retain(|t| t.at("transitionId") != id);
}

fn artifact(id: &str, name: &str, kind: &str, payload: &Value) -> Value {
    let namespace = id.split('.').next().req("namespace");
    serde_json::json!({
        "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": namespace,
        "name": name, "version": "0.1.0", "lifecycle": "draft",
        "scope": {"orgId": "org_demo", "environmentId": "dev"},
        "dependencies": [], "provenance": {"source": "authoring_sdk"}, "payload": payload
    })
}

fn entity(id: &str, name: &str, key: &str, props: &str, links: &str) -> Value {
    artifact(
        id,
        name,
        "entity",
        &json!({
            "entityVersion": "2.0", "objectType": {
                "name": name, "properties": j(props), "links": j(links),
                "identity": [{"name": "primary", "properties": [key]}]
            }
        }),
    )
}

fn order_entity() -> Value {
    entity(
        "commerce.Order.entity",
        "commerce.Order",
        "order_id",
        r#"[
        {"id":"order_id","type":{"kind":"text"}},
        {"id":"order_number","type":{"kind":"text"},"constraints":{"maxLength":20}},
        {"id":"customer_number","type":{"kind":"text"}},
        {"id":"status","type":{"kind":"text"}},
        {"id":"revision","type":{"kind":"integer"}},
        {"id":"is_priority","type":{"kind":"boolean"}},
        {"id":"optional_note","type":{"kind":"text"},"constraints":{"nullable":true}}
    ]"#,
        r#"[{"id":"customer","target":"crm.Customer","cardinality":{"to":"one","from":"many"}}]"#,
    )
}

fn customer_entity() -> Value {
    entity(
        "crm.Customer.entity",
        "crm.Customer",
        "customer_number",
        r#"[
        {"id":"customer_number","type":{"kind":"text"}},
        {"id":"display_name","type":{"kind":"text"}},
        {"id":"revision","type":{"kind":"text"}}
    ]"#,
        "[]",
    )
}

fn action_artifact() -> Value {
    artifact(
        "commerce.order.approve.action",
        "Approve order",
        "action",
        &j(r#"{
        "actionId":"commerce.order.approve","scopeRequired":["orgId","environmentId"],
        "idempotent":true,"ledgered":true,"ledgerCategory":"commerce.order",
        "inputSchema":{"type":"object","properties":{
            "orderId":{"type":"string"},"reason":{"type":"string"},"note":{"type":"string"},
            "comment":{"type":["string","null"]},"expectedVersion":{"type":"integer"},
            "metadata":{"type":"object","properties":{"source":{"type":"string"},"ticket":{"type":"string"}},"required":["source"],"additionalProperties":false}
        },"required":["orderId","reason"],"additionalProperties":false},
        "outputSchema":{"type":"object","properties":{},"additionalProperties":false}
    }"#),
    )
}

fn support_artifacts() -> Vec<Value> {
    vec![order_entity(), customer_entity(), action_artifact()]
}

fn diagnose(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    check_artifact_set(artifacts, &crate::context(base, &BTreeSet::new()))
}

fn findings_with_support(
    widget: Value,
    mut support: Vec<Value>,
    base: &[Value],
) -> Vec<Diagnostic> {
    support.push(widget);
    let inputs: Vec<_> = support.into_iter().map(envelope).collect();
    let imports: Vec<_> = base.iter().cloned().map(envelope).collect();
    diagnose(&inputs, &imports)
}

fn widget_findings(widget: Value) -> Vec<Diagnostic> {
    findings_with_support(widget, support_artifacts(), &[])
        .into_iter()
        .filter(|f| f.artifact_id.as_deref() == Some(WIDGET_ID))
        .collect()
}

fn patches(doc: &mut Value, edits: &str) {
    for spec in edits
        .lines()
        .flat_map(|line| line.split(" ; "))
        .filter(|s| !s.is_empty())
    {
        let (path, raw) = spec.split_once(" = ").req(spec);
        let (parent, member) = path.rsplit_once('/').req(path);
        let target = doc.pointer_mut(parent).req(path);
        let value = || j(raw);
        if let Some(items) = target.as_array_mut() {
            if member == "-" {
                items.push(value());
            } else {
                let index = member.parse::<usize>().req(path);
                if raw == "-" {
                    drop(items.remove(index));
                } else {
                    *items.get_mut(index).req(path) = value();
                }
            }
        } else {
            let key = member.replace("~1", "/").replace("~0", "~");
            if raw == "-" {
                drop(target.as_object_mut().req(path).remove(&key).req(path));
            } else {
                target.set(&key, value());
            }
        }
    }
}

fn pointer(diagnostic: &Diagnostic) -> &str {
    diagnostic.span.as_ref().map_or("", |span| &span.pointer)
}

fn matches_diagnostic(d: &Diagnostic, spec: &str) -> bool {
    let (location, message) = spec.split_once(" ~ ").unwrap_or((spec, ""));
    let (code, at) = location.split_once(' ').unwrap_or((location, "*"));
    let (code, artifact) = code.split_once('@').unwrap_or((code, ""));
    let code = if code == "invalid" {
        "widget.validation.invalid_payload"
    } else {
        code
    };
    let path = pointer(d);
    let at_matches = at == "*" || path == at || path.strip_prefix("/payload") == Some(at);
    d.is_error()
        && d.code.as_str() == code
        && at_matches
        && d.message.contains(message)
        && (artifact.is_empty() || d.artifact_id.as_deref() == Some(artifact))
}

fn assert_case(found: &[Diagnostic], expected: &str, case: &str) {
    for spec in expected.split(" ; ") {
        let (rule, argument) = spec.split_once(' ').unwrap_or((spec, ""));
        let ok = match rule {
            "clean" => found.is_empty(),
            "count" => found.len() == argument.parse::<usize>().req(spec),
            "only" => found.iter().all(|d| {
                argument
                    .split_whitespace()
                    .any(|code| d.code.as_str() == code)
            }),
            "no-prefix" => !found.iter().any(|d| {
                argument
                    .split_whitespace()
                    .any(|code| d.code.as_str().starts_with(code))
            }),
            "no-code" => !found.iter().any(|d| d.code.as_str() == argument),
            "no-message" => !found.iter().any(|d| d.message.contains(argument)),
            "no-pointer" => !found.iter().any(|d| pointer(d).contains(argument)),
            "code-count" => {
                let (code, count) = argument.split_once(' ').req(spec);
                found.iter().filter(|d| d.code.as_str() == code).count()
                    == count.parse::<usize>().req(spec)
            }
            _ => found.iter().any(|d| matches_diagnostic(d, spec)),
        };
        assert!(ok, "{case}: expected {spec:?}, got {found:#?}");
    }
}

const BLANK_CAPABILITY: &str =
    "invalid /ux/navigationItems/0/requiredCapability ~ must not be blank";
const UNKNOWN_PROPERTY: &str = "invalid /ux/fields/0/target/property/propertyId ~ property";

#[test]
fn page_bounds() {
    norn_testkit::assert_hegel(32, |tc| {
        use norn_testkit::hegel::generators as gs;
        let size = tc.draw(gs::integers::<u32>().min_value(0).max_value(20));
        let max = tc.draw(gs::integers::<u32>().min_value(0).max_value(20));
        let rows = tc.draw(gs::integers::<u32>().min_value(0).max_value(20));

        let page = json!({"size": size, "maxSize": max});
        for (binding, valid) in [
            (0, 0 < size && size <= max),
            (1, 0 < size && size <= max && max <= rows),
        ] {
            let mut doc = widget();
            let query = format!("/payload/ux/dataBindings/{binding}/query");
            patches(&mut doc, &format!("{query}/page = {page}"));
            if binding == 1 {
                patches(&mut doc, &format!("{query}/maxRows = {rows}"));
            }
            let found = widget_findings(doc);
            assert_eq!(found.is_empty(), valid, "{:?}", found);
        }
    });
}

#[test]
fn integer_literals() {
    norn_testkit::assert_hegel(32, |tc| {
        use norn_testkit::hegel::generators as gs;
        let whole = tc.draw(gs::integers::<u32>().min_value(0).max_value(100_000));
        let digits = tc.draw(gs::integers::<u32>().min_value(0).max_value(99));
        let nonzero = tc.draw(gs::integers::<u32>().min_value(1).max_value(9));

        let mut doc = widget();
        let pointer = "/payload/ux/actionBindings/0/inputMapping/expectedVersion";
        patches(&mut doc, &format!("{pointer} = \"{whole}\""));
        assert!(widget_findings(doc.clone()).is_empty());
        patches(
            &mut doc,
            &format!("{pointer} = \"{whole}.{digits:02}{nonzero}\""),
        );
        let found = widget_findings(doc);
        assert!(
            found
                .iter()
                .any(|d| self::pointer(d) == pointer && d.message.contains("integer")),
            "{:?}",
            found
        );
    });
}

#[test]
fn blank_capabilities_and_unknown_properties() {
    norn_testkit::assert_hegel(32, |tc| {
        use norn_testkit::hegel::generators as gs;
        let blank = tc.draw(gs::from_regex("[ \t\r\n]{0,8}"));
        let suffix = tc.draw(gs::from_regex("[a-z]{1,10}"));

        let mut doc = widget();
        patches(
            &mut doc,
            &format!(
                "/payload/ux/navigationItems/0/requiredCapability = {}",
                json!(blank)
            ),
        );
        assert_case(&widget_findings(doc), BLANK_CAPABILITY, "blank capability");
        let mut doc = widget();
        patches(
            &mut doc,
            &format!("/payload/ux/fields/0/target/property/propertyId = \"unknown_{suffix}\""),
        );
        assert_case(&widget_findings(doc), UNKNOWN_PROPERTY, "unknown property");
    });
}

#[path = "widget_ux/verified_receipt.rs"]
mod verified_receipt;
