//! Ring-1 capability-gated UI-to-backend ontology anchoring tests (`#142`).

use std::collections::BTreeSet;

use norn_checker::EntityArtifactSetContext;
use norn_ir::ArtifactEnvelope;
use norn_ui_checker::check_artifact_set;
use norn_ui_checker::ui_ontology::codes;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn env(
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

fn iface(name: &str) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    env(
        "entity",
        &format!("{name}.interface"),
        &json!([]),
        &json!({ "entityVersion": "2.0", "interface": { "name": name } }),
    )
}

fn simple_object(
    name: &str,
    implements: &str,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    env(
        "entity",
        &format!("{name}.entity"),
        &json!([{ "artifactId": format!("{implements}.interface"), "version": "0.1.0", "kind": "entity", "required": true }]),
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": name,
                "implements": [implements],
                "properties": [{ "id": "id", "type": { "kind": "text" } }],
                "identity": [{ "name": "primary", "properties": ["id"] }]
            }
        }),
    )
}

fn base_ontology() -> Result<Vec<ArtifactEnvelope>, Box<dyn std::error::Error>> {
    let hold = env(
        "entity",
        "shop.Hold.entity",
        &json!([
            { "artifactId": "core.Measure.interface", "version": "0.1.0", "kind": "entity", "required": true }
        ]),
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "shop.Hold",
                "consumption": "linear",
                "implements": ["core.Measure"],
                "properties": [
                    { "id": "id", "type": { "kind": "text" } },
                    { "id": "currency", "type": { "kind": "text" } },
                    { "id": "amount", "type": { "kind": "decimal", "scale": 2, "currencySource": { "links": [], "property": "currency" } } },
                    { "id": "status", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "settled" }] }, "default": "open" }
                ],
                "identity": [{ "name": "primary", "properties": ["id"] }],
                "lifecycles": [{
                    "property": "status",
                    "initial": ["open"],
                    "terminal": ["settled"],
                    "transitions": [{ "id": "settle", "from": ["open"], "to": "settled" }]
                }]
            }
        }),
    )?;
    let settle_action = env(
        "action",
        "shop.settle_hold.action",
        &json!([{ "artifactId": "shop.Hold.entity", "version": "0.1.0", "kind": "entity", "required": true }]),
        &json!({
            "actionId": "shop.settle_hold",
            "scopeRequired": ["orgId", "environmentId"],
            "idempotent": true,
            "ledgered": true,
            "ledgerCategory": "shop",
            "inputSchema": {
                "type": "object",
                "properties": { "holdId": { "type": "string" } },
                "required": ["holdId"],
                "additionalProperties": false
            },
            "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "effectProgram": {
                "kind": "fire_transition",
                "objectIdField": "holdId",
                "objectKind": "shop.Hold",
                "entityArtifactId": "shop.Hold.entity",
                "entityArtifactVersion": "0.1.0",
                "lifecycle": "status",
                "transition": "settle"
            }
        }),
    )?;
    Ok(vec![
        iface("core.Measure")?,
        iface("core.TimeInterval")?,
        iface("gov.Approval")?,
        iface("core.Observation")?,
        hold,
        simple_object("shop.Shift", "core.TimeInterval")?,
        simple_object("shop.SignOff", "gov.Approval")?,
        simple_object("shop.Reading", "core.Observation")?,
        settle_action,
    ])
}

fn widget_with_anchors(anchors: &Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    env(
        "widget",
        "shop.hold_workbench.widget",
        &json!([
            { "artifactId": "shop.Hold.entity", "version": "0.1.0", "kind": "entity", "required": true },
            { "artifactId": "shop.Shift.entity", "version": "0.1.0", "kind": "entity", "required": true },
            { "artifactId": "shop.SignOff.entity", "version": "0.1.0", "kind": "entity", "required": true },
            { "artifactId": "shop.Reading.entity", "version": "0.1.0", "kind": "entity", "required": true },
            { "artifactId": "shop.settle_hold.action", "version": "0.1.0", "kind": "action", "required": true }
        ]),
        &json!({
            "widgetVersion": "0.1",
            "widgetId": "shop.hold_workbench.widget",
            "dataDependencies": [],
            "viewStates": [{ "stateId": "ready", "kind": "ready" }],
            "actionBindings": [],
            "permissions": [],
            "ux": {
                "uxVersion": "0.1",
                "pages": [],
                "dataBindings": [],
                "actionBindings": [],
                "fields": [],
                "forms": [],
                "actionPlacements": [],
                "navigationItems": [],
                "overrides": [],
                "semanticAnchors": anchors
            }
        }),
    )
}

fn ontology_codes(base: &[ArtifactEnvelope], widget: ArtifactEnvelope) -> Vec<String> {
    let registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        base,
        registry: &registry,
        tenant: None,
    };
    check_artifact_set(&[widget], &ctx)
        .into_iter()
        .map(|d| d.code.as_str().to_owned())
        .filter(|code| code.starts_with("widget.ontology."))
        .collect()
}

#[test]
fn all_seven_ui_ontology_laws_fire_on_violations_and_pass_when_anchored() -> TestResult {
    let base = base_ontology()?;

    let bad = widget_with_anchors(&json!([
        { "kind": "measure_display", "slot": "amt", "objectType": "shop.Hold", "property": "amount", "bindsUnitOrCurrency": false },
        { "kind": "interval_view", "slot": "win", "objectType": "shop.Shift", "bindsStart": true, "bindsEnd": false, "bindsTimezone": false, "validatesOrder": false },
        { "kind": "approval_gate", "slot": "apr", "objectType": "shop.SignOff", "enforcesSodInEnabledWhen": false, "exposesApprove": true, "exposesRefuseOrReturn": false },
        { "kind": "action_trigger", "slot": "act", "actionId": "other.action", "objectType": "shop.Hold", "bindsIdempotencyKey": false, "locksOnPending": false, "locksOnTerminal": false, "resetsToIdleAfterSuccess": true },
        { "kind": "lifecycle_badge", "slot": "st", "objectType": "shop.Hold", "lifecycleProperty": "status", "coveredStates": ["open"] },
        { "kind": "provenance_trigger", "slot": "obs", "objectType": "shop.Reading", "exposesLineageAffordance": false }
    ]))?;
    let mut bad_codes = ontology_codes(&base, bad);
    bad_codes.sort();
    assert!(bad_codes.contains(&codes::UNANCHORED_MEASURE.to_owned()));
    assert!(bad_codes.contains(&codes::UNANCHORED_INTERVAL.to_owned()));
    assert!(bad_codes.contains(&codes::APPROVAL_SOD_BYPASS.to_owned()));
    assert!(bad_codes.contains(&codes::SUBSTRUCTURAL_DOUBLE_FIRE.to_owned()));
    assert!(bad_codes.contains(&codes::LIFECYCLE_INCOMPLETE.to_owned()));
    assert!(bad_codes.contains(&codes::PROVENANCE_MISSING.to_owned()));

    let orphan_widget = widget_with_anchors(&json!([
        { "kind": "lifecycle_badge", "slot": "st", "objectType": "shop.Hold", "lifecycleProperty": "status", "coveredStates": ["open", "settled"] }
    ]))?;
    let orphan_codes = ontology_codes(&base, orphan_widget);
    assert_eq!(orphan_codes, vec![codes::LINEAR_ORPHAN.to_owned()]);

    let good = widget_with_anchors(&json!([
        { "kind": "measure_display", "slot": "amt", "objectType": "shop.Hold", "property": "amount", "bindsUnitOrCurrency": true },
        { "kind": "interval_view", "slot": "win", "objectType": "shop.Shift", "bindsStart": true, "bindsEnd": true, "bindsTimezone": true, "validatesOrder": true },
        { "kind": "approval_gate", "slot": "apr", "objectType": "shop.SignOff", "enforcesSodInEnabledWhen": true, "exposesApprove": true, "exposesRefuseOrReturn": true },
        { "kind": "action_trigger", "slot": "act", "actionId": "shop.settle_hold.action", "objectType": "shop.Hold", "bindsIdempotencyKey": true, "locksOnPending": true, "locksOnTerminal": true, "resetsToIdleAfterSuccess": false },
        { "kind": "lifecycle_badge", "slot": "st", "objectType": "shop.Hold", "lifecycleProperty": "status", "coveredStates": ["open", "settled"] },
        { "kind": "provenance_trigger", "slot": "obs", "objectType": "shop.Reading", "exposesLineageAffordance": true }
    ]))?;
    let good_codes = ontology_codes(&base, good);
    assert_eq!(good_codes, Vec::<String>::new());
    Ok(())
}
