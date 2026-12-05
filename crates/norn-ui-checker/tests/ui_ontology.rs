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
        "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": "shop", "name": id,
        "version": "0.1.0", "lifecycle": "draft",
        "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "dependencies": deps, "provenance": { "source": "authoring_sdk" }, "payload": payload
    }))?)
}

fn dep(id: &str, kind: &str) -> Value {
    json!({ "artifactId": id, "version": "0.1.0", "kind": kind, "required": true })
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
        &json!([dep(&format!("{implements}.interface"), "entity")]),
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": name, "implements": [implements],
                "properties": [{ "id": "id", "type": { "kind": "text" } }],
                "identity": [{ "name": "primary", "properties": ["id"] }]
            }
        }),
    )
}

fn fire_action(
    id: &str,
    action_id: &str,
    object_kind: &str,
    id_field: &str,
    transition: &str,
    with_writes: bool,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let entity_id = format!("{object_kind}.entity");
    let mut payload = json!({
        "actionId": action_id, "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true, "ledgered": true, "ledgerCategory": "shop",
        "inputSchema": { "type": "object", "properties": { id_field: { "type": "string" } }, "required": [id_field], "additionalProperties": false },
        "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "effectProgram": { "kind": "fire_transition", "objectIdField": id_field, "objectKind": object_kind, "entityArtifactId": entity_id, "entityArtifactVersion": "0.1.0", "lifecycle": "status", "transition": transition }
    });
    if with_writes && let Some(map) = payload.as_object_mut() {
        map.insert(
            "writes".to_owned(),
            json!([{ "entityKind": object_kind, "change": "modified" }]),
        );
    }
    env("action", id, &json!([dep(&entity_id, "entity")]), &payload)
}

fn base_ontology() -> Result<Vec<ArtifactEnvelope>, Box<dyn std::error::Error>> {
    let hold = env(
        "entity",
        "shop.Hold.entity",
        &json!([dep("core.Measure.interface", "entity")]),
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "shop.Hold", "consumption": "linear", "implements": ["core.Measure"],
                "properties": [
                    { "id": "id", "type": { "kind": "text" } },
                    { "id": "currency", "type": { "kind": "text" } },
                    { "id": "amount", "type": { "kind": "decimal", "scale": 2, "currencySource": { "links": [], "property": "currency" } } },
                    { "id": "status", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "settled" }] }, "default": "open" }
                ],
                "identity": [{ "name": "primary", "properties": ["id"] }],
                "lifecycles": [{ "property": "status", "initial": ["open"], "terminal": ["settled"], "transitions": [{ "id": "settle", "from": ["open"], "to": "settled" }] }]
            }
        }),
    )?;
    let settle_action = fire_action(
        "shop.settle_hold.action",
        "shop.settle_hold",
        "shop.Hold",
        "holdId",
        "settle",
        false,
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
            dep("shop.Hold.entity", "entity"),
            dep("shop.Shift.entity", "entity"),
            dep("shop.SignOff.entity", "entity"),
            dep("shop.Reading.entity", "entity"),
            dep("shop.settle_hold.action", "action")
        ]),
        &json!({
            "widgetVersion": "0.1", "widgetId": "shop.hold_workbench.widget",
            "dataDependencies": [], "viewStates": [{ "stateId": "ready", "kind": "ready" }],
            "actionBindings": [], "permissions": [],
            "ux": {
                "uxVersion": "0.1", "pages": [], "dataBindings": [], "actionBindings": [],
                "fields": [], "forms": [], "actionPlacements": [], "navigationItems": [],
                "overrides": [], "semanticAnchors": anchors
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

fn trigger(slot: &str, action_id: &str, object_type: &str, safe: bool) -> Value {
    json!({
        "kind": "action_trigger", "slot": slot, "actionId": action_id, "objectType": object_type,
        "bindsIdempotencyKey": safe, "locksOnPending": safe, "locksOnTerminal": safe,
        "resetsToIdleAfterSuccess": !safe
    })
}

fn badge(object_type: &str, prop: &str, states: &[&str]) -> Value {
    json!({ "kind": "lifecycle_badge", "slot": "st", "objectType": object_type, "lifecycleProperty": prop, "coveredStates": states })
}

#[test]
fn all_seven_ui_ontology_laws_fire_on_violations_and_pass_when_anchored() -> TestResult {
    let base = base_ontology()?;
    let bad = widget_with_anchors(&json!([
        { "kind": "measure_display", "slot": "amt", "objectType": "shop.Hold", "property": "amount", "bindsUnitOrCurrency": false },
        { "kind": "interval_view", "slot": "win", "objectType": "shop.Shift", "bindsStart": true, "bindsEnd": false, "bindsTimezone": false, "validatesOrder": false },
        { "kind": "approval_gate", "slot": "apr", "objectType": "shop.SignOff", "enforcesSodInEnabledWhen": false, "exposesApprove": true, "exposesRefuseOrReturn": false },
        trigger("act", "other.action", "shop.Hold", false),
        badge("shop.Hold", "status", &["open"]),
        { "kind": "provenance_trigger", "slot": "obs", "objectType": "shop.Reading", "exposesLineageAffordance": false }
    ]))?;
    let mut bad_codes = ontology_codes(&base, bad);
    bad_codes.sort();
    for code in [
        codes::UNANCHORED_MEASURE,
        codes::UNANCHORED_INTERVAL,
        codes::APPROVAL_SOD_BYPASS,
        codes::SUBSTRUCTURAL_DOUBLE_FIRE,
        codes::LIFECYCLE_INCOMPLETE,
        codes::PROVENANCE_MISSING,
    ] {
        assert!(bad_codes.contains(&code.to_owned()));
    }

    let orphan = widget_with_anchors(&json!([badge("shop.Hold", "status", &["open", "settled"])]))?;
    assert_eq!(
        ontology_codes(&base, orphan),
        vec![codes::LINEAR_ORPHAN.to_owned()]
    );

    let good = widget_with_anchors(&json!([
        { "kind": "measure_display", "slot": "amt", "objectType": "shop.Hold", "property": "amount", "bindsUnitOrCurrency": true },
        { "kind": "interval_view", "slot": "win", "objectType": "shop.Shift", "bindsStart": true, "bindsEnd": true, "bindsTimezone": true, "validatesOrder": true },
        { "kind": "approval_gate", "slot": "apr", "objectType": "shop.SignOff", "enforcesSodInEnabledWhen": true, "exposesApprove": true, "exposesRefuseOrReturn": true },
        trigger("act", "shop.settle_hold.action", "shop.Hold", true),
        badge("shop.Hold", "status", &["open", "settled"]),
        { "kind": "provenance_trigger", "slot": "obs", "objectType": "shop.Reading", "exposesLineageAffordance": true }
    ]))?;
    assert_eq!(ontology_codes(&base, good), Vec::<String>::new());
    Ok(())
}

fn soundness_base() -> Result<Vec<ArtifactEnvelope>, Box<dyn std::error::Error>> {
    let mut base = base_ontology()?;
    let empty = json!([]);
    let cycle_obj = env(
        "entity",
        "shop.CycleHold.entity",
        &empty,
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "shop.CycleHold", "consumption": "linear",
                "properties": [{ "id": "id", "type": { "kind": "text" } }, { "id": "status", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "review" }, { "value": "closed" }] }, "default": "open" }],
                "identity": [{ "name": "primary", "properties": ["id"] }],
                "lifecycles": [{ "property": "status", "initial": ["open"], "terminal": ["closed"], "transitions": [{ "id": "to_review", "from": ["open"], "to": "review" }, { "id": "back_open", "from": ["review"], "to": "open" }, { "id": "close", "from": ["review"], "to": "closed" }] }]
            }
        }),
    )?;
    let event_obj = env(
        "entity",
        "shop.EventHold.entity",
        &empty,
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "shop.EventHold", "consumption": "linear",
                "properties": [{ "id": "id", "type": { "kind": "text" } }, { "id": "status", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "waiting" }, { "value": "closed" }] }, "default": "open" }],
                "identity": [{ "name": "primary", "properties": ["id"] }],
                "lifecycles": [{ "property": "status", "initial": ["open"], "terminal": ["closed"], "events": [{ "id": "settled_evt" }], "transitions": [{ "id": "submit", "from": ["open"], "to": "waiting" }, { "id": "finish", "from": ["waiting"], "to": "closed", "trigger": { "kind": "event", "event": "settled_evt" } }] }]
            }
        }),
    )?;
    let text_endpoints = env(
        "entity",
        "shop.Route.entity",
        &empty,
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "shop.Route",
                "properties": [{ "id": "id", "type": { "kind": "text" } }, { "id": "start_at", "type": { "kind": "text" } }, { "id": "end_at", "type": { "kind": "text" } }],
                "identity": [{ "name": "primary", "properties": ["id"] }]
            }
        }),
    )?;
    base.extend([cycle_obj, event_obj, text_endpoints]);
    for (id, kind, tr) in [
        ("shop.to_review.action", "shop.CycleHold", "to_review"),
        ("shop.back_open.action", "shop.CycleHold", "back_open"),
        ("shop.close_cycle.action", "shop.CycleHold", "close"),
        ("shop.submit_evt.action", "shop.EventHold", "submit"),
    ] {
        base.push(fire_action(id, id, kind, "id", tr, true)?);
    }
    Ok(base)
}

#[test]
fn ui_ontology_soundness_regressions() -> TestResult {
    let base = soundness_base()?;

    let spoofed = widget_with_anchors(&json!([trigger(
        "act",
        "shop.settle_hold.action",
        "shop.Shift",
        false
    )]))?;
    assert!(ontology_codes(&base, spoofed).contains(&codes::SUBSTRUCTURAL_DOUBLE_FIRE.to_owned()));

    let typo_and_bare = widget_with_anchors(&json!([
        badge("shop.Hold", "status", &["open", "settled"]),
        trigger("typo", "shop.setle_hold.action", "shop.Hold", true),
        trigger("bare", "settle", "shop.Hold", true)
    ]))?;
    assert!(ontology_codes(&base, typo_and_bare).contains(&codes::LINEAR_ORPHAN.to_owned()));

    let evt_widget = widget_with_anchors(&json!([
        badge("shop.EventHold", "status", &["open", "waiting", "closed"]),
        trigger("sub", "shop.submit_evt.action", "shop.EventHold", true)
    ]))?;
    assert!(ontology_codes(&base, evt_widget).contains(&codes::LINEAR_ORPHAN.to_owned()));

    let cycle_orphan = widget_with_anchors(&json!([
        badge("shop.CycleHold", "status", &["open", "review", "closed"]),
        trigger("a", "shop.to_review.action", "shop.CycleHold", true),
        trigger("b", "shop.back_open.action", "shop.CycleHold", true)
    ]))?;
    assert!(ontology_codes(&base, cycle_orphan).contains(&codes::LINEAR_ORPHAN.to_owned()));

    let cycle_ok = widget_with_anchors(&json!([
        badge("shop.CycleHold", "status", &["open", "review", "closed"]),
        trigger("a", "shop.to_review.action", "shop.CycleHold", true),
        trigger("b", "shop.back_open.action", "shop.CycleHold", true),
        trigger("c", "shop.close_cycle.action", "shop.CycleHold", true)
    ]))?;
    assert_eq!(ontology_codes(&base, cycle_ok), Vec::<String>::new());

    let unknown_lc = widget_with_anchors(&json!([
        badge("shop.Hold", "stats", &["open"]),
        trigger("act", "shop.settle_hold.action", "shop.Hold", true)
    ]))?;
    assert!(ontology_codes(&base, unknown_lc).contains(&codes::LIFECYCLE_INCOMPLETE.to_owned()));

    let route_view = widget_with_anchors(&json!([
        { "kind": "interval_view", "slot": "r", "objectType": "shop.Route", "bindsStart": true, "bindsEnd": true, "bindsTimezone": false, "validatesOrder": false }
    ]))?;
    assert_eq!(ontology_codes(&base, route_view), Vec::<String>::new());
    Ok(())
}
