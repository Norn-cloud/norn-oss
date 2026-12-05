//! Ring-0 substructural `affine` and `linear` consumption tests (`#141`).

use std::collections::BTreeSet;

use norn_checker::consumption::codes;
use norn_checker::{EntityArtifactSetContext, check_artifact_set};
use norn_ir::{
    ArtifactEnvelope, ConsumptionMode, InterfaceDef, ObjectTypeDef, UiSemanticAnchor, WidgetUx,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn envelope(
    kind: &str,
    id: &str,
    deps: &Value,
    payload: &Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": id,
        "kind": kind,
        "namespace": "shop",
        "name": id,
        "version": "0.1.0",
        "lifecycle": "draft",
        "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "dependencies": deps,
        "provenance": { "source": "authoring_sdk" },
        "payload": payload
    }))?)
}

fn iface(
    name: &str,
    consumption: Option<&str>,
    extends: &[&str],
    deps: &Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let mut body = json!({
        "name": name,
        "properties": [{ "id": "id", "type": { "kind": "text" } }]
    });
    if let Some(map) = body.as_object_mut() {
        if let Some(mode) = consumption {
            map.insert("consumption".to_owned(), json!(mode));
        }
        if !extends.is_empty() {
            map.insert("extends".to_owned(), json!(extends));
        }
    }
    envelope(
        "entity",
        &format!("{name}.interface"),
        deps,
        &json!({ "entityVersion": "2.0", "interface": body }),
    )
}

fn object(
    name: &str,
    consumption: Option<&str>,
    extends: Option<&str>,
    implements: &[&str],
    status_values: &[&str],
    lifecycles: &Value,
    deps: &Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let mut props = vec![json!({ "id": "id", "type": { "kind": "text" } })];
    if let Some(first) = status_values.first() {
        let vals: Vec<Value> = status_values
            .iter()
            .map(|v| json!({ "value": v }))
            .collect();
        props.push(
            json!({ "id": "status", "type": { "kind": "enum", "values": vals }, "default": first }),
        );
    }
    let mut body = json!({
        "name": name,
        "properties": props,
        "identity": [{ "name": "primary", "properties": ["id"] }]
    });
    if let Some(map) = body.as_object_mut() {
        if let Some(mode) = consumption {
            map.insert("consumption".to_owned(), json!(mode));
        }
        if let Some(parent) = extends {
            map.insert("extends".to_owned(), json!(parent));
        }
        if !implements.is_empty() {
            map.insert("implements".to_owned(), json!(implements));
        }
        if !lifecycles.as_array().is_none_or(Vec::is_empty) {
            map.insert("lifecycles".to_owned(), lifecycles.clone());
        }
    }
    envelope(
        "entity",
        &format!("{name}.entity"),
        deps,
        &json!({ "entityVersion": "2.0", "objectType": body }),
    )
}

fn fire_action(
    id: &str,
    object_kind: &str,
    transition: &str,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let entity_id = format!("{object_kind}.entity");
    envelope(
        "action",
        id,
        &json!([{ "artifactId": entity_id, "version": "0.1.0", "kind": "entity", "required": true }]),
        &json!({
            "actionId": id,
            "scopeRequired": ["orgId", "environmentId"],
            "idempotent": true,
            "ledgered": true,
            "ledgerCategory": "shop",
            "inputSchema": {
                "type": "object",
                "properties": { "targetId": { "type": "string" } },
                "required": ["targetId"],
                "additionalProperties": false
            },
            "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "effectProgram": {
                "kind": "fire_transition",
                "objectIdField": "targetId",
                "objectKind": object_kind,
                "entityArtifactId": entity_id,
                "entityArtifactVersion": "0.1.0",
                "lifecycle": "status",
                "transition": transition
            }
        }),
    )
}

fn dep(id: &str) -> Value {
    json!([{ "artifactId": id, "version": "0.1.0", "kind": "entity", "required": true }])
}

fn run(artifacts: &[ArtifactEnvelope]) -> Vec<String> {
    let registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        base: &[],
        registry: &registry,
        tenant: None,
    };
    check_artifact_set(artifacts, &ctx)
        .into_iter()
        .map(|d| d.code.as_str().to_owned())
        .collect()
}

#[test]
fn valid_affine_and_linear_objects_admit_cleanly() -> TestResult {
    let lc = json!([{
        "property": "status",
        "initial": ["open"],
        "terminal": ["redeemed", "expired"],
        "transitions": [
            { "id": "redeem", "from": ["open"], "to": "redeemed" },
            { "id": "expire", "from": ["open"], "to": "expired", "trigger": { "kind": "timer", "millis": "60000" } }
        ]
    }]);
    let voucher = object(
        "shop.Voucher",
        Some("affine"),
        None,
        &[],
        &["open", "redeemed", "expired"],
        &lc,
        &json!([]),
    )?;
    let hold = object(
        "shop.Hold",
        Some("linear"),
        None,
        &[],
        &["open", "redeemed", "expired"],
        &lc,
        &json!([]),
    )?;
    let action = fire_action("shop.redeem_hold.action", "shop.Hold", "redeem")?;
    let codes_out = run(&[voucher, hold, action]);
    assert!(
        !codes_out.iter().any(|c| c.starts_with("consumption.")),
        "unexpected consumption findings: {codes_out:?}"
    );
    Ok(())
}

#[test]
fn inheritance_weakening_and_implicit_inheritance_enforced() -> TestResult {
    let lin_iface = iface("shop.LinearContract", Some("linear"), &[], &json!([]))?;
    let weak_iface = iface(
        "shop.WeakChild",
        Some("affine"),
        &["shop.LinearContract"],
        &dep("shop.LinearContract.interface"),
    )?;
    let weak_obj = object(
        "shop.WeakHold",
        Some("affine"),
        None,
        &["shop.LinearContract"],
        &["open", "done"],
        &json!([{
            "property": "status",
            "initial": ["open"],
            "terminal": ["done"],
            "transitions": [{ "id": "finish", "from": ["open"], "to": "done" }]
        }]),
        &dep("shop.LinearContract.interface"),
    )?;
    let inherited_no_terminal = object(
        "shop.InheritedNoTerminal",
        None,
        None,
        &["shop.LinearContract"],
        &[],
        &json!([]),
        &dep("shop.LinearContract.interface"),
    )?;
    let found = run(&[lin_iface, weak_iface, weak_obj, inherited_no_terminal]);
    assert!(
        found
            .iter()
            .filter(|c| c.as_str() == codes::INHERITANCE_WEAKENED)
            .count()
            >= 2
    );
    assert!(found.iter().any(|c| c == codes::MISSING_TERMINAL));
    Ok(())
}

#[test]
fn missing_terminal_resurrection_and_linear_stranding_refused() -> TestResult {
    let no_term = object(
        "shop.NoTerm",
        Some("affine"),
        None,
        &[],
        &[],
        &json!([]),
        &json!([]),
    )?;
    let resurrect = object(
        "shop.Resurrect",
        Some("affine"),
        None,
        &[],
        &["open", "done"],
        &json!([{
            "property": "status",
            "initial": ["open"],
            "terminal": ["done"],
            "transitions": [
                { "id": "close", "from": ["open"], "to": "done" },
                { "id": "reopen", "from": ["done"], "to": "open" }
            ]
        }]),
        &json!([]),
    )?;
    let graph_stranded = object(
        "shop.StrandedCycle",
        Some("linear"),
        None,
        &[],
        &["open", "loop_a", "loop_b", "done"],
        &json!([{
            "property": "status",
            "initial": ["open"],
            "terminal": ["done"],
            "transitions": [
                { "id": "finish", "from": ["open"], "to": "done" },
                { "id": "enter_loop", "from": ["open"], "to": "loop_a" },
                { "id": "ping", "from": ["loop_a"], "to": "loop_b" },
                { "id": "pong", "from": ["loop_b"], "to": "loop_a" }
            ]
        }]),
        &json!([]),
    )?;
    let found = run(&[no_term, resurrect, graph_stranded]);
    assert!(found.iter().any(|c| c == codes::MISSING_TERMINAL));
    assert!(found.iter().any(|c| c == codes::TERMINAL_RESURRECTION));
    assert!(found.iter().any(|c| c == codes::STRANDED_STATE));

    let unwired_hold = object(
        "shop.UnwiredHold",
        Some("linear"),
        None,
        &[],
        &["open", "review", "settled"],
        &json!([{
            "property": "status",
            "initial": ["open"],
            "terminal": ["settled"],
            "transitions": [
                { "id": "to_review", "from": ["open"], "to": "review" },
                { "id": "settle", "from": ["review"], "to": "settled" }
            ]
        }]),
        &json!([]),
    )?;
    let partial_action = fire_action("shop.to_review.action", "shop.UnwiredHold", "to_review")?;
    let partial_found = run(&[unwired_hold, partial_action]);
    assert!(partial_found.iter().any(|c| c == codes::STRANDED_STATE));
    Ok(())
}

#[test]
fn consumption_and_semantic_anchors_wire_contract() -> TestResult {
    assert!(ConsumptionMode::Unrestricted < ConsumptionMode::Affine);
    assert!(ConsumptionMode::Affine < ConsumptionMode::Linear);
    let obj: ObjectTypeDef = serde_json::from_value(json!({
        "name": "shop.DefaultItem",
        "properties": [{ "id": "id", "type": { "kind": "text" } }]
    }))?;
    assert!(obj.consumption.is_unrestricted());
    assert!(serde_json::to_value(&obj)?.get("consumption").is_none());
    let lin: InterfaceDef =
        serde_json::from_value(json!({ "name": "shop.LinearIface", "consumption": "linear" }))?;
    assert_eq!(
        serde_json::to_value(&lin)?.get("consumption"),
        Some(&json!("linear"))
    );
    let ux: WidgetUx = serde_json::from_value(json!({
        "uxVersion": "0.1", "pages": [], "dataBindings": [], "actionBindings": [],
        "fields": [], "forms": [], "actionPlacements": [], "navigationItems": [], "overrides": []
    }))?;
    assert_eq!(ux.semantic_anchors, Vec::<UiSemanticAnchor>::new());
    assert!(serde_json::to_value(&ux)?.get("semanticAnchors").is_none());
    Ok(())
}
