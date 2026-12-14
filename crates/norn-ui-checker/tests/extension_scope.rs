use crate::JsonAt;
use std::collections::BTreeSet;

use norn_checker::EntityArtifactSetContext;
use norn_ir::ArtifactEnvelope;
use norn_ui_checker::check_artifact_set;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;
const WIDGET_FIXTURE: &str = include_str!("../../../fixtures/ir/ux-orders-customer.widget.json");

fn decode(value: Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(value)?)
}

fn entity(
    artifact_id: &str,
    object_name: &str,
    properties: &Value,
    identity: &str,
    links: &Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let namespace = artifact_id.split('.').next().unwrap_or("commerce");
    decode(json!({
        "irVersion": "0.1", "artifactId": artifact_id, "kind": "entity", "namespace": namespace,
        "name": object_name, "version": "0.1.0", "lifecycle": "draft",
        "scope": { "orgId": "org_demo", "environmentId": "dev" }, "dependencies": [],
        "provenance": { "source": "authoring_sdk" },
        "payload": { "entityVersion": "2.0", "objectType": { "name": object_name, "properties": properties, "links": links, "identity": [{ "name": "primary", "properties": [identity] }] } }
    }))
}

fn base_artifacts() -> Result<Vec<ArtifactEnvelope>, Box<dyn std::error::Error>> {
    let order = entity(
        "commerce.Order.entity",
        "commerce.Order",
        &json!([
            { "id": "order_id", "type": { "kind": "text" } }, { "id": "order_number", "type": { "kind": "text" } },
            { "id": "customer_number", "type": { "kind": "text" } }, { "id": "status", "type": { "kind": "text" } },
            { "id": "revision", "type": { "kind": "integer" } }, { "id": "is_priority", "type": { "kind": "boolean" } },
            { "id": "optional_note", "type": { "kind": "text" }, "constraints": { "nullable": true } }
        ]),
        "order_id",
        &json!([{ "id": "customer", "target": "crm.Customer", "cardinality": { "to": "one", "from": "many" } }]),
    )?;
    let customer = entity(
        "crm.Customer.entity",
        "crm.Customer",
        &json!([
            { "id": "customer_number", "type": { "kind": "text" } },
            { "id": "display_name", "type": { "kind": "text" } },
            { "id": "revision", "type": { "kind": "text" } }
        ]),
        "customer_number",
        &json!([]),
    )?;
    let action = decode(json!({
        "irVersion": "0.1", "artifactId": "commerce.order.approve.action", "kind": "action",
        "namespace": "commerce", "name": "Approve order", "version": "0.1.0", "lifecycle": "draft",
        "scope": { "orgId": "org_demo", "environmentId": "dev" }, "dependencies": [],
        "provenance": { "source": "authoring_sdk" },
        "payload": {
            "actionId": "commerce.order.approve", "scopeRequired": ["orgId", "environmentId"],
            "idempotent": true, "ledgered": true, "ledgerCategory": "commerce.order",
            "inputSchema": { "type": "object", "properties": { "orderId": { "type": "string" }, "reason": { "type": "string" } }, "required": ["orderId", "reason"], "additionalProperties": false },
            "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false }, "writes": []
        }
    }))?;
    Ok(vec![order, customer, action])
}

fn order_extension(scope: &Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    decode(json!({
        "irVersion": "0.1", "artifactId": "acme.Order.extension", "kind": "entity",
        "namespace": "acme", "name": "Order extension", "version": "0.1.0", "lifecycle": "draft",
        "scope": scope, "dependencies": [], "provenance": { "source": "authoring_sdk" },
        "payload": { "entityVersion": "2.0", "objectTypeExtension": { "namespace": "acme", "target": "commerce.Order", "properties": [{ "id": "acme__internal_note", "type": { "kind": "text" }, "constraints": { "nullable": true } }] } }
    }))
}

fn widget_displaying_extension(
    scope: Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let mut doc: Value = serde_json::from_str(WIDGET_FIXTURE)?;
    if let Some(root) = doc.as_object_mut() {
        root.insert("scope".to_owned(), scope);
    }
    for pointer in [
        "/payload/ux/fields/1/target/property/propertyId",
        "/payload/ux/pages/0/root/children/0/component/fields/1/propertyId",
    ] {
        let field = doc
            .pointer_mut(pointer)
            .ok_or_else(|| format!("fixture missing {pointer}"))?;
        *field = json!("acme__internal_note");
    }
    decode(doc)
}

fn host_composing_orders(scope: &Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let fixture: Value = serde_json::from_str(WIDGET_FIXTURE)?;
    let id = fixture.get("artifactId").ok_or("fixture id")?;
    let version = fixture.get("version").ok_or("fixture version")?;
    let compose = json!({ "nodeId": "host-compose", "semanticId": "host-compose", "component": { "kind": "composition", "widget": { "id": id, "version": version }, "pageId": "orders" }, "children": [] });
    decode(json!({
        "irVersion": "0.1", "artifactId": "commerce.widget.alpha_host", "kind": "widget",
        "namespace": "commerce", "name": "Alpha host", "version": "1.0.0", "lifecycle": "draft",
        "scope": scope, "dependencies": [{ "artifactId": id, "kind": "widget", "version": version, "required": true }],
        "provenance": { "source": "authoring_sdk" },
        "payload": {
            "widgetVersion": "0.1", "widgetId": "commerce.widget.alpha_host",
            "dataDependencies": [], "viewStates": [{ "stateId": "ready", "kind": "ready" }],
            "actionBindings": [], "permissions": [],
            "ux": {
                "uxVersion": "0.1",
                "pages": [{ "pageId": "host-home", "name": "Host", "contextParams": [], "root": { "nodeId": "host-root", "semanticId": "host-root", "component": { "kind": "section", "section": { "sectionId": "host", "kind": "section", "label": { "en": "Host" }, "fields": [], "order": 1 } }, "children": [compose] } }],
                "dataBindings": [], "actionBindings": [], "fields": [], "forms": [],
                "actionPlacements": [], "navigationItems": [], "overrides": []
            }
        }
    }))
}

fn widget_cannot_bind_out_of_scope_extension_property(
    owner: &str,
    reader: Option<&str>,
    workspace: bool,
) -> TestResult {
    let ext_scope = json!({ "orgId": "org_demo", "environmentId": "dev", "tenantId": owner });
    let mut scope = json!({"orgId":"org_demo","environmentId":"dev"});
    if let Some(tenant) = reader {
        scope.set("tenantId", json!(tenant));
    }
    if workspace {
        scope.set("workspaceId", json!("ws_1"));
    }
    let ext = order_extension(&ext_scope)?;
    let shared = base_artifacts()?;

    for in_base in [false, true] {
        let mut base = shared.clone();
        if in_base {
            base.push(ext.clone());
        }
        let check = |scope: Value| -> Result<Vec<_>, Box<dyn std::error::Error>> {
            let widget = widget_displaying_extension(scope)?;
            let candidates = if in_base {
                vec![widget]
            } else {
                vec![ext.clone(), widget]
            };
            let reg = BTreeSet::new();
            let ctx = EntityArtifactSetContext {
                registry: &reg,
                base: &base,
                tenant: None,
            };
            Ok(check_artifact_set(&candidates, &ctx)
                .into_iter()
                .filter(|d| {
                    d.is_error() && d.artifact_id.as_deref() == Some("commerce.widget.orders")
                })
                .collect())
        };
        let errors = check(scope.clone())?;
        assert_eq!(
            errors.is_empty(),
            reader == Some(owner),
            "{scope}: {errors:?}"
        );
    }
    Ok(())
}
fn a_composed_retained_widget_is_read_under_its_own_scope(
    owner: &str,
    retained: bool,
) -> TestResult {
    let ext_scope = json!({ "orgId": "org_demo", "environmentId": "dev", "tenantId": owner });
    let broader_scope = json!({ "orgId": "org_demo", "environmentId": "dev" });
    {
        let retained_scope = if retained {
            ext_scope.clone()
        } else {
            broader_scope
        };
        let refused = !retained;
        let mut base = base_artifacts()?;
        base.push(order_extension(&ext_scope)?);
        base.push(widget_displaying_extension(retained_scope)?);
        let reg = BTreeSet::new();
        let ctx = EntityArtifactSetContext {
            registry: &reg,
            base: &base,
            tenant: None,
        };
        let findings = check_artifact_set(&[host_composing_orders(&ext_scope)?], &ctx);
        let host_refused = findings.iter().any(|d| {
            d.is_error() && d.artifact_id.as_deref() == Some("commerce.widget.alpha_host")
        });
        assert_eq!(host_refused, refused, "{findings:#?}");
    }
    Ok(())
}
fn ui_receipt_binds_scope_keyed_type_env_for_narrower_extension(a: &str, b: &str) -> TestResult {
    let ext_a =
        order_extension(&json!({ "orgId": "org_demo", "environmentId": "dev", "workspaceId": a }))?;
    let ext_b =
        order_extension(&json!({ "orgId": "org_demo", "environmentId": "dev", "workspaceId": b }))?;
    let base = base_artifacts()?;
    let to_rv =
        |a: &ArtifactEnvelope| -> Result<norn_ir::RuntimeValue, Box<dyn std::error::Error>> {
            Ok(norn_ir::RuntimeValue::from_json(serde_json::to_value(a)?)?)
        };
    let base_rv: Vec<_> = base.iter().map(to_rv).collect::<Result<_, _>>()?;
    let reg = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        registry: &reg,
        base: &base,
        tenant: None,
    };
    let limits = norn_ir::ResourceLimitProfile::norn_limits_v1();
    let checked_a = norn_ui_checker::check_artifact_set_with_receipt(
        &norn_checker::ReceiptSources::new(&[to_rv(&ext_a)?], &base_rv)?,
        &ctx,
        &limits,
    )?;
    let checked_b = norn_ui_checker::check_artifact_set_with_receipt(
        &norn_checker::ReceiptSources::new(&[to_rv(&ext_b)?], &base_rv)?,
        &ctx,
        &limits,
    )?;
    assert!(checked_a.receipt.admitted, "{:#?}", checked_a.diagnostics);
    assert!(checked_b.receipt.admitted, "{:#?}", checked_b.diagnostics);
    assert_eq!(
        checked_a.receipt.type_env == checked_b.receipt.type_env,
        a == b
    );
    Ok(())
}
#[test]
fn scope_controls_binding_composition_and_receipt() {
    norn_testkit::assert_hegel(256, |tc| {
        use norn_testkit::hegel::generators as gs;
        let owner = tc.draw(gs::from_regex("[a-z]{1,8}"));
        let other = tc.draw(gs::optional(gs::from_regex("[a-z]{1,8}")));
        let same = tc.draw(gs::booleans());
        let workspace = tc.draw(gs::booleans());
        let reader = if same {
            Some(owner.as_str())
        } else {
            other.as_deref()
        };
        widget_cannot_bind_out_of_scope_extension_property(&owner, reader, workspace).unwrap();
        a_composed_retained_widget_is_read_under_its_own_scope(&owner, same).unwrap();
        ui_receipt_binds_scope_keyed_type_env_for_narrower_extension(
            &owner,
            reader.unwrap_or("absent"),
        )
        .unwrap();
    });
}
