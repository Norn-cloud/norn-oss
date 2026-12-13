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

fn edit(mut machine: Value, change: impl FnOnce(&mut Value)) -> Value {
    change(&mut machine);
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

fn widget_findings(widget: Value) -> Vec<Diagnostic> {
    let mut inputs = support_artifacts();
    inputs.push(widget);
    let inputs: Vec<_> = inputs.into_iter().map(envelope).collect();
    check_artifact_set(&inputs, &crate::context(&[], &BTreeSet::new()))
        .into_iter()
        .filter(|f| f.artifact_id.as_deref() == Some(WIDGET_ID))
        .collect()
}

fn patches(doc: &mut Value, edits: &str) {
    for spec in edits.split(" ; ") {
        let (path, raw) = spec.split_once(" = ").req(spec);
        let (parent, key) = path.rsplit_once('/').req(path);
        doc.pointer_mut(parent).req(path).set(key, j(raw));
    }
}

fn pointer(diagnostic: &Diagnostic) -> &str {
    diagnostic.span.as_ref().map_or("", |span| &span.pointer)
}

fn invalid_at(found: &[Diagnostic], at: &str, message: &str) -> bool {
    found.iter().any(|d| {
        d.is_error()
            && d.code.as_str() == "widget.validation.invalid_payload"
            && (pointer(d) == at || pointer(d).strip_prefix("/payload") == Some(at))
            && d.message.contains(message)
    })
}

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
            assert_eq!(found.is_empty(), valid, "{found:?}");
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
        let dec = format!("{whole}.{digits:02}{nonzero}");
        patches(
            &mut doc,
            &format!(
                "{pointer} = {}",
                json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":whole,"hi":whole},"op":{"kind":"const","value":{"kind":"int","value":whole}}}],"result":0}})
            ),
        );
        assert_eq!(widget_findings(doc.clone()), Vec::new());
        patches(
            &mut doc,
            &format!(
                "{pointer} = {}",
                json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":3,"lo":dec,"hi":dec},"op":{"kind":"const","value":{"kind":"decimal","value":dec}}}],"result":0}})
            ),
        );
        let found = widget_findings(doc);
        assert!(
            found
                .iter()
                .any(|d| self::pointer(d) == pointer && d.message.contains("integer")),
            "{found:?}"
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
        let found = widget_findings(doc);
        let at = "/ux/navigationItems/0/requiredCapability";
        assert!(invalid_at(&found, at, "must not be blank"), "{found:#?}");
        let mut doc = widget();
        patches(
            &mut doc,
            &format!("/payload/ux/fields/0/target/property/propertyId = \"unknown_{suffix}\""),
        );
        let found = widget_findings(doc);
        let at = "/ux/fields/0/target/property/propertyId";
        assert!(invalid_at(&found, at, "property"), "{found:#?}");
    });
}

#[path = "widget_ux/verified_receipt.rs"]
mod verified_receipt;
