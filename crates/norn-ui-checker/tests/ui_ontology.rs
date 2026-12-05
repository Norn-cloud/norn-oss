//! Ring-1 capability-gated UI-to-backend ontology anchoring tests (`#142`).

use std::collections::BTreeSet;

use norn_checker::EntityArtifactSetContext;
use norn_ir::ArtifactEnvelope;
use norn_ui_checker::check_artifact_set;
use norn_ui_checker::ui_ontology::codes;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type EnvResult = Result<ArtifactEnvelope, Box<dyn std::error::Error>>;
const NONE: &[&str] = &[];

fn env_ver(kind: &str, id: &str, ver: &str, deps: &Value, payload: &Value) -> EnvResult {
    Ok(serde_json::from_value(json!({
        "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": "shop", "name": id,
        "version": ver, "lifecycle": "draft", "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "dependencies": deps, "provenance": { "source": "authoring_sdk" }, "payload": payload
    }))?)
}

fn env(kind: &str, id: &str, deps: &Value, payload: &Value) -> EnvResult {
    env_ver(kind, id, "0.1.0", deps, payload)
}

fn iface(name: &str) -> EnvResult {
    let p = json!({ "entityVersion": "2.0", "interface": { "name": name } });
    env("entity", &format!("{name}.interface"), &json!([]), &p)
}

fn simple_obj(name: &str, implements: &str) -> EnvResult {
    let d = json!([{ "artifactId": format!("{implements}.interface"), "version": "0.1.0", "kind": "entity", "required": true }]);
    let p = json!({
        "entityVersion": "2.0", "objectType": {
            "name": name, "implements": [implements],
            "properties": [{ "id": "id", "type": { "kind": "text" } }],
            "identity": [{ "name": "primary", "properties": ["id"] }]
        }
    });
    env("entity", &format!("{name}.entity"), &d, &p)
}

fn fire_ver(id: &str, ver: &str, kind: &str, tr: &str) -> EnvResult {
    let eid = format!("{kind}.entity");
    let d = json!([{ "artifactId": eid, "version": "0.1.0", "kind": "entity", "required": true }]);
    let p = json!({
        "actionId": id, "scopeRequired": ["orgId", "environmentId"], "idempotent": true,
        "ledgered": true, "ledgerCategory": "shop",
        "inputSchema": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"], "additionalProperties": false },
        "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "writes": [{ "entityKind": kind, "change": "modified" }],
        "effectProgram": { "kind": "fire_transition", "objectIdField": "id", "objectKind": kind, "entityArtifactId": eid, "entityArtifactVersion": "0.1.0", "lifecycle": "status", "transition": tr }
    });
    env_ver("action", id, ver, &d, &p)
}

fn fire(id: &str, kind: &str, tr: &str) -> EnvResult {
    fire_ver(id, "0.1.0", kind, tr)
}

fn base_ontology() -> Result<Vec<ArtifactEnvelope>, Box<dyn std::error::Error>> {
    let d = json!([{ "artifactId": "core.Measure.interface", "version": "0.1.0", "kind": "entity", "required": true }]);
    let p = json!({
        "entityVersion": "2.0",
        "objectType": {
            "name": "shop.Hold", "consumption": "linear", "implements": ["core.Measure"],
            "properties": [
                { "id": "id", "type": { "kind": "text" } }, { "id": "currency", "type": { "kind": "text" } },
                { "id": "amount", "type": { "kind": "decimal", "scale": 2, "currencySource": { "links": [], "property": "currency" } } },
                { "id": "status", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "settled" }] }, "default": "open" }
            ],
            "identity": [{ "name": "primary", "properties": ["id"] }],
            "lifecycles": [{ "property": "status", "initial": ["open"], "terminal": ["settled"], "transitions": [{ "id": "settle", "from": ["open"], "to": "settled" }] }]
        }
    });
    Ok(vec![
        iface("core.Measure")?,
        iface("core.TimeInterval")?,
        iface("gov.Approval")?,
        iface("core.Observation")?,
        env("entity", "shop.Hold.entity", &d, &p)?,
        simple_obj("shop.Shift", "core.TimeInterval")?,
        simple_obj("shop.SignOff", "gov.Approval")?,
        simple_obj("shop.Reading", "core.Observation")?,
        fire("shop.settle_hold.action", "shop.Hold", "settle")?,
    ])
}

fn widget_named(id: &str, deps: &Value, ux_parts: (&Value, &Value, &Value, &Value)) -> EnvResult {
    let (dbs, abs, nav, a) = ux_parts;
    let p = json!({
        "widgetVersion": "0.1", "widgetId": id, "dataDependencies": [],
        "viewStates": [{ "stateId": "ready", "kind": "ready" }], "actionBindings": [], "permissions": [],
        "ux": {
            "uxVersion": "0.1", "pages": [], "dataBindings": dbs, "actionBindings": abs,
            "fields": [], "forms": [], "actionPlacements": [], "navigationItems": nav, "overrides": [], "semanticAnchors": a
        }
    });
    env("widget", id, deps, &p)
}

fn w_ux(deps: &Value, dbs: &Value, abs: &Value, anchors: &Value) -> EnvResult {
    widget_named(
        "shop.hold_workbench.widget",
        deps,
        (dbs, abs, &json!([]), anchors),
    )
}

fn anchored(anchors: &Value) -> EnvResult {
    let deps = json!([
        { "artifactId": "shop.Hold.entity", "version": "0.1.0", "kind": "entity", "required": true },
        { "artifactId": "shop.Shift.entity", "version": "0.1.0", "kind": "entity", "required": true },
        { "artifactId": "shop.SignOff.entity", "version": "0.1.0", "kind": "entity", "required": true },
        { "artifactId": "shop.Reading.entity", "version": "0.1.0", "kind": "entity", "required": true },
        { "artifactId": "shop.settle_hold.action", "version": "0.1.0", "kind": "action", "required": true }
    ]);
    w_ux(&deps, &json!([]), &json!([]), anchors)
}

fn trig(slot: &str, action_id: &str, object_type: Option<&str>) -> Value {
    let mut obj = json!({
        "kind": "action_trigger", "slot": slot, "actionId": action_id,
        "bindsIdempotencyKey": true, "locksOnPending": true, "locksOnTerminal": true, "resetsToIdleAfterSuccess": false
    });
    if let (Some(map), Some(ot)) = (obj.as_object_mut(), object_type) {
        map.insert("objectType".to_owned(), json!(ot));
    }
    obj
}

fn codes_of(base: &[ArtifactEnvelope], widget: ArtifactEnvelope) -> Vec<String> {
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

fn has(found: &[String], code: &str) -> bool {
    found.iter().any(|c| c == code)
}

#[test]
fn all_seven_ui_ontology_laws_fire_on_violations_and_pass_when_anchored() -> TestResult {
    let base = base_ontology()?;
    let bad = anchored(&json!([
        { "kind": "measure_display", "slot": "amt", "objectType": "shop.Hold", "property": "amount", "bindsUnitOrCurrency": false },
        { "kind": "interval_view", "slot": "win", "objectType": "shop.Shift", "bindsStart": true, "bindsEnd": false, "bindsTimezone": false, "validatesOrder": false },
        { "kind": "approval_gate", "slot": "apr", "objectType": "shop.SignOff", "enforcesSodInEnabledWhen": false, "exposesApprove": true, "exposesRefuseOrReturn": false },
        { "kind": "action_trigger", "slot": "act", "actionId": "other.action", "objectType": "shop.Hold", "bindsIdempotencyKey": false, "locksOnPending": false, "locksOnTerminal": false, "resetsToIdleAfterSuccess": true },
        { "kind": "lifecycle_badge", "slot": "st", "objectType": "shop.Hold", "lifecycleProperty": "status", "coveredStates": ["open"] },
        { "kind": "provenance_trigger", "slot": "obs", "objectType": "shop.Reading", "exposesLineageAffordance": false }
    ]))?;
    let bad_codes = codes_of(&base, bad);
    let expected = [
        codes::UNANCHORED_MEASURE,
        codes::UNANCHORED_INTERVAL,
        codes::APPROVAL_SOD_BYPASS,
        codes::SUBSTRUCTURAL_DOUBLE_FIRE,
        codes::LIFECYCLE_INCOMPLETE,
        codes::PROVENANCE_MISSING,
    ];
    for code in expected {
        assert!(bad_codes.iter().any(|c| c == code), "missing {code}");
    }
    let badge = json!({ "kind": "lifecycle_badge", "slot": "st", "objectType": "shop.Hold", "lifecycleProperty": "status", "coveredStates": ["open", "settled"] });
    assert_eq!(
        codes_of(&base, anchored(&json!([badge]))?),
        vec![codes::LINEAR_ORPHAN]
    );
    let good = anchored(&json!([
        { "kind": "measure_display", "slot": "amt", "objectType": "shop.Hold", "property": "amount", "bindsUnitOrCurrency": true },
        { "kind": "interval_view", "slot": "win", "objectType": "shop.Shift", "bindsStart": true, "bindsEnd": true, "bindsTimezone": true, "validatesOrder": true },
        { "kind": "approval_gate", "slot": "apr", "objectType": "shop.SignOff", "enforcesSodInEnabledWhen": true, "exposesApprove": true, "exposesRefuseOrReturn": true },
        trig("act", "shop.settle_hold.action", Some("shop.Hold")),
        badge,
        { "kind": "provenance_trigger", "slot": "obs", "objectType": "shop.Reading", "exposesLineageAffordance": true }
    ]))?;
    assert_eq!(codes_of(&base, good), NONE);
    Ok(())
}

#[test]
fn ui_ontology_soundness_regressions() -> TestResult {
    let mut base = base_ontology()?;
    let empty = json!([]);
    let cyc_p = json!({
        "entityVersion": "2.0", "objectType": {
            "name": "shop.CycleHold", "consumption": "linear",
            "properties": [{ "id": "id", "type": { "kind": "text" } }, { "id": "status", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "review" }, { "value": "closed" }] }, "default": "open" }],
            "identity": [{ "name": "primary", "properties": ["id"] }],
            "lifecycles": [{ "property": "status", "initial": ["open"], "terminal": ["closed"], "transitions": [{ "id": "to_review", "from": ["open"], "to": "review" }, { "id": "back_open", "from": ["review"], "to": "open" }, { "id": "close", "from": ["review"], "to": "closed" }] }]
        }
    });
    let evt_p = json!({
        "entityVersion": "2.0", "objectType": {
            "name": "shop.EventHold", "consumption": "linear",
            "properties": [{ "id": "id", "type": { "kind": "text" } }, { "id": "status", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "waiting" }, { "value": "closed" }] }, "default": "open" }],
            "identity": [{ "name": "primary", "properties": ["id"] }],
            "lifecycles": [{ "property": "status", "initial": ["open"], "terminal": ["closed"], "events": [{ "id": "settled_evt" }], "transitions": [{ "id": "submit", "from": ["open"], "to": "waiting" }, { "id": "finish", "from": ["waiting"], "to": "closed", "trigger": { "kind": "event", "event": "settled_evt" } }] }]
        }
    });
    let route_p = json!({
        "entityVersion": "2.0", "objectType": {
            "name": "shop.Route",
            "properties": [{ "id": "id", "type": { "kind": "text" } }, { "id": "start_at", "type": { "kind": "text" } }, { "id": "end_at", "type": { "kind": "text" } }],
            "identity": [{ "name": "primary", "properties": ["id"] }]
        }
    });
    base.extend([
        env("entity", "shop.CycleHold.entity", &empty, &cyc_p)?,
        env("entity", "shop.EventHold.entity", &empty, &evt_p)?,
        env("entity", "shop.Route.entity", &empty, &route_p)?,
        fire("shop.to_review.action", "shop.CycleHold", "to_review")?,
        fire("shop.back_open.action", "shop.CycleHold", "back_open")?,
        fire("shop.close_cycle.action", "shop.CycleHold", "close")?,
        fire("shop.submit_evt.action", "shop.EventHold", "submit")?,
    ]);

    let spoofed = anchored(
        &json!([{ "kind": "action_trigger", "slot": "act", "actionId": "shop.settle_hold.action", "objectType": "shop.Shift", "bindsIdempotencyKey": false, "locksOnPending": false, "locksOnTerminal": false, "resetsToIdleAfterSuccess": true }]),
    )?;
    assert!(has(
        &codes_of(&base, spoofed),
        codes::SUBSTRUCTURAL_DOUBLE_FIRE
    ));

    let typo_w = anchored(&json!([
        { "kind": "lifecycle_badge", "slot": "st", "objectType": "shop.Hold", "lifecycleProperty": "status", "coveredStates": ["open", "settled"] },
        trig("typo", "shop.setle_hold.action", Some("shop.Hold")),
        trig("bare", "settle", Some("shop.Hold"))
    ]))?;
    let typo_c = codes_of(&base, typo_w);
    assert!(has(&typo_c, codes::LINEAR_ORPHAN) && has(&typo_c, codes::SUBSTRUCTURAL_DOUBLE_FIRE));

    let evt_w = anchored(&json!([
        { "kind": "lifecycle_badge", "slot": "st", "objectType": "shop.EventHold", "lifecycleProperty": "status", "coveredStates": ["open", "waiting", "closed"] },
        trig("sub", "shop.submit_evt.action", Some("shop.EventHold"))
    ]))?;
    assert!(has(&codes_of(&base, evt_w), codes::LINEAR_ORPHAN));

    let cb = json!({ "kind": "lifecycle_badge", "slot": "st", "objectType": "shop.CycleHold", "lifecycleProperty": "status", "coveredStates": ["open", "review", "closed"] });
    let t_a = trig("a", "shop.to_review.action", Some("shop.CycleHold"));
    let t_b = trig("b", "shop.back_open.action", Some("shop.CycleHold"));
    let t_c = trig("c", "shop.close_cycle.action", Some("shop.CycleHold"));
    assert!(has(
        &codes_of(&base, anchored(&json!([cb, t_a, t_b]))?),
        codes::LINEAR_ORPHAN
    ));
    assert_eq!(
        codes_of(&base, anchored(&json!([cb, t_a, t_b, t_c]))?),
        NONE
    );

    let bad_lc = anchored(&json!([
        { "kind": "lifecycle_badge", "slot": "st", "objectType": "shop.Hold", "lifecycleProperty": "stats", "coveredStates": ["open"] },
        trig("act", "shop.settle_hold.action", Some("shop.Hold"))
    ]))?;
    assert!(has(&codes_of(&base, bad_lc), codes::LIFECYCLE_INCOMPLETE));

    let cases: &[(Value, &[&str])] = &[
        (
            json!([{ "kind": "interval_view", "slot": "r", "objectType": "shop.Route", "bindsStart": true, "bindsEnd": true, "bindsTimezone": false, "validatesOrder": false }]),
            &[],
        ),
        (
            json!([{ "kind": "measure_display", "slot": "s", "objectType": "shop.Route", "property": "start_at", "bindsUnitOrCurrency": false }]),
            &[],
        ),
        (
            json!([{ "kind": "measure_display", "slot": "s", "objectType": "shop.Route", "property": "nonexistent_prop", "bindsUnitOrCurrency": false }]),
            &[codes::UNANCHORED_MEASURE],
        ),
        (
            json!([trig("typo", "shop.setle_hold.action", None)]),
            &[codes::SUBSTRUCTURAL_DOUBLE_FIRE],
        ),
    ];
    for (anchors, want) in cases {
        let want_vec: Vec<String> = want.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(codes_of(&base, anchored(anchors)?), want_vec, "{anchors}");
    }
    Ok(())
}

#[test]
fn version_pinned_action_and_per_binding_linear_discharge() -> TestResult {
    let mut base = base_ontology()?;
    base.extend([
        fire_ver("shop.ver_act.action", "0.1.0", "shop.Shift", "noop")?,
        fire_ver("shop.ver_act.action", "0.2.0", "shop.Hold", "settle")?,
    ]);
    let deps_for = |aid: &str, ver: &str| {
        json!([
            { "artifactId": "shop.Hold.entity", "version": "0.1.0", "kind": "entity", "required": true },
            { "artifactId": aid, "version": ver, "kind": "action", "required": true }
        ])
    };
    let ab = |bid: &str, aid: &str, ver: &str, rec: Option<&str>| {
        let mut inputs = json!({});
        if let (Some(m), Some(r)) = (inputs.as_object_mut(), rec) {
            m.insert("recordBindingId".to_owned(), json!(r));
        }
        json!({ "bindingId": bid, "action": { "id": aid, "version": ver }, "inputMapping": {}, "inputs": inputs, "requiredCapability": "shop.write" })
    };
    let e = json!([]);
    let badge = json!({ "kind": "lifecycle_badge", "slot": "st", "objectType": "shop.Hold", "lifecycleProperty": "status", "coveredStates": ["open", "settled"] });
    let d1 = deps_for("shop.ver_act.action", "0.1.0");
    let ab1 = json!([ab("act_v1", "shop.ver_act.action", "0.1.0", None)]);
    let a1 = json!([badge, trig("t", "act_v1", Some("shop.Hold"))]);
    assert!(has(
        &codes_of(&base, w_ux(&d1, &e, &ab1, &a1)?),
        codes::LINEAR_ORPHAN
    ));

    let d2 = deps_for("shop.ver_act.action", "0.2.0");
    let ab2 = json!([ab("act_v2", "shop.ver_act.action", "0.2.0", None)]);
    let a2 = json!([badge, trig("t", "act_v2", Some("shop.Hold"))]);
    assert_eq!(codes_of(&base, w_ux(&d2, &e, &ab2, &a2)?), NONE);

    let db = |bid: &str| json!({ "bindingId": bid, "object": { "id": "shop.Hold.entity", "version": "0.1.0" }, "query": { "kind": "object_detail", "key": [{ "propertyId": "id", "value": { "kind": "literal", "value": bid } }] } });
    let sa = "shop.settle_hold.action";
    let h = Some("shop.Hold");
    let dh = deps_for(sa, "0.1.0");
    let two = json!([db("primary_hold"), db("secondary_hold")]);
    let ab_p = ab("settle_primary", sa, "0.1.0", Some("primary_hold"));
    let ab_s = ab("settle_secondary", sa, "0.1.0", Some("secondary_hold"));
    let (tp, ts) = (
        trig("p", "settle_primary", h),
        trig("s", "settle_secondary", h),
    );
    let w_part = w_ux(&dh, &two, &json!([ab_p]), &json!([tp]))?;
    assert_eq!(codes_of(&base, w_part), vec![codes::LINEAR_ORPHAN]);
    let w_full = w_ux(&dh, &two, &json!([ab_p, ab_s]), &json!([tp, ts]))?;
    assert_eq!(codes_of(&base, w_full), NONE);
    let single = w_ux(
        &dh,
        &json!([db("only_hold")]),
        &e,
        &json!([trig("p", sa, h)]),
    )?;
    assert_eq!(codes_of(&base, single), NONE);

    let det_a = json!([trig("s", sa, h)]);
    let det = widget_named(
        "shop.hold_detail.widget",
        &dh,
        (&json!([db("h")]), &e, &e, &det_a),
    )?;
    let nav = json!([{ "itemId": "open", "label": { "en": "Open" }, "destination": { "kind": "object", "object": { "id": "shop.Hold.entity", "version": "0.1.0" }, "dataBindingId": "primary_hold" }, "requiredCapability": "shop.read" }]);
    let p_db = json!([db("primary_hold")]);
    let sum = widget_named("shop.hold_workbench.widget", &dh, (&p_db, &e, &nav, &e))?;
    assert_eq!(codes_of(&base, sum.clone()), vec![codes::LINEAR_ORPHAN]);
    base.push(det);
    assert_eq!(codes_of(&base, sum), NONE);
    let half = widget_named("shop.hold_workbench.widget", &dh, (&two, &e, &nav, &e))?;
    assert_eq!(codes_of(&base, half), vec![codes::LINEAR_ORPHAN]);
    Ok(())
}
