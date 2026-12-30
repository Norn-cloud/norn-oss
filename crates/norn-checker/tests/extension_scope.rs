use std::collections::BTreeSet;

use norn_checker::{
    EntityArtifactSetContext, check_artifact_set, check_artifact_set_with_receipt,
    entity_scopes::ScopedViews, envelope::WIDGET_RING1_REQUIRED,
};
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;
const WIDGET_FIXTURE: &str = include_str!("../../../fixtures/ir/ux-orders-customer.widget.json");

fn set_field(target: &mut Value, key: &str, value: Value) {
    if let Some(object) = target.as_object_mut() {
        object.insert(key.to_owned(), value);
    }
}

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

fn sees_extension(
    views: &mut ScopedViews<'_>,
    consumer: &ArtifactEnvelope,
) -> Result<bool, Box<dyn std::error::Error>> {
    let order = views
        .of(consumer)
        .catalog()
        .object_type_named("commerce.Order")
        .ok_or("missing commerce.Order")?
        .map_err(|d| format!("{d:?}"))?;
    assert!(order.property("order_number").is_some());
    Ok(order.property("acme__internal_note").is_some())
}

fn widget_cannot_bind_out_of_scope_extension_property(
    owner: &str,
    reader: Option<&str>,
    workspace: bool,
) -> TestResult {
    let ext_scope = json!({ "orgId": "org_demo", "environmentId": "dev", "tenantId": owner });
    let mut scope = json!({"orgId":"org_demo","environmentId":"dev"});
    if let Some(tenant) = reader {
        set_field(&mut scope, "tenantId", json!(tenant));
    }
    if workspace {
        set_field(&mut scope, "workspaceId", json!("ws_1"));
    }
    let ext = order_extension(&ext_scope)?;
    let shared = base_artifacts()?;

    for in_base in [false, true] {
        let mut base = shared.clone();
        if in_base {
            base.push(ext.clone());
        }
        let widget = widget_displaying_extension(scope.clone())?;
        let candidates = if in_base {
            vec![widget.clone()]
        } else {
            vec![ext.clone(), widget.clone()]
        };
        let reg = BTreeSet::new();
        let mut views = ScopedViews::new(&candidates, &base, &reg);
        assert_eq!(
            sees_extension(&mut views, &widget)?,
            reader == Some(owner),
            "{scope}"
        );
        let ctx = EntityArtifactSetContext {
            registry: &reg,
            base: &base,
            tenant: None,
        };
        let findings = check_artifact_set(&candidates, &ctx);
        assert!(
            findings.iter().any(|d| d.is_error()
                && d.code.as_str() == WIDGET_RING1_REQUIRED
                && d.artifact_id.as_deref() == Some("commerce.widget.orders")),
            "{findings:?}"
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
        let mut base = base_artifacts()?;
        base.push(order_extension(&ext_scope)?);
        let child = widget_displaying_extension(retained_scope)?;
        base.push(child.clone());
        let reg = BTreeSet::new();
        let ctx = EntityArtifactSetContext {
            registry: &reg,
            base: &base,
            tenant: None,
        };
        let host = host_composing_orders(&ext_scope)?;
        let candidates = std::slice::from_ref(&host);
        let mut views = ScopedViews::new(candidates, &base, &reg);
        assert!(sees_extension(&mut views, &host)?);
        assert_eq!(sees_extension(&mut views, &child)?, retained);
        assert!(sees_extension(&mut views, &host)?);
        let findings = check_artifact_set(candidates, &ctx);
        assert!(
            findings.iter().any(|d| d.is_error()
                && d.code.as_str() == WIDGET_RING1_REQUIRED
                && d.artifact_id.as_deref() == Some("commerce.widget.alpha_host")),
            "{findings:#?}"
        );
    }
    Ok(())
}
fn receipt_binds_extension_workspace(a: &str, b: &str) -> TestResult {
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
    let checked_a = check_artifact_set_with_receipt(
        &norn_checker::ReceiptSources::new(&[to_rv(&ext_a)?], &base_rv)?,
        &ctx,
        &limits,
    )?;
    let checked_b = check_artifact_set_with_receipt(
        &norn_checker::ReceiptSources::new(&[to_rv(&ext_b)?], &base_rv)?,
        &ctx,
        &limits,
    )?;
    assert!(checked_a.receipt.admitted, "{:#?}", checked_a.diagnostics);
    assert!(checked_b.receipt.admitted, "{:#?}", checked_b.diagnostics);
    assert_eq!(
        checked_a.receipt.artifact_set == checked_b.receipt.artifact_set,
        a == b
    );
    let receipt = String::from_utf8(checked_a.receipt.canonical_json()?)?;
    let digest = checked_a.receipt.content_sha256()?;
    let verify = |candidate: &ArtifactEnvelope| {
        norn_checker::receipt::verify_admission_receipt(
            &receipt,
            &digest,
            std::slice::from_ref(candidate),
            &base,
            &limits,
        )
    };
    verify(&ext_a)?;
    assert_eq!(verify(&ext_b).is_ok(), a == b);
    Ok(())
}
#[test]
fn extension_visibility_is_bound_to_each_reader_and_receipt() -> TestResult {
    for reader in [None, Some("north"), Some("south")] {
        widget_cannot_bind_out_of_scope_extension_property("north", reader, true)?;
    }
    for retained in [true, false] {
        a_composed_retained_widget_is_read_under_its_own_scope("north", retained)?;
    }
    receipt_binds_extension_workspace("north", "north")?;
    receipt_binds_extension_workspace("north", "south")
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
        receipt_binds_extension_workspace(&owner, reader.unwrap_or("absent")).unwrap();
    });
}
