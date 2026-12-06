//! Ring-1 capability-gated UI-to-backend ontology anchoring tests (`#142`, `#194`).

use std::collections::BTreeSet;

use norn_checker::EntityArtifactSetContext;
use norn_ir::ArtifactEnvelope;
use norn_ui_checker::ui_ontology::codes;
use norn_ui_checker::{UI_COMPOSITION_FORMAT, check_artifact_set, check_artifact_set_report};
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

fn dep(kind: &str, id: &str, ver: &str) -> Value {
    json!({ "artifactId": id, "version": ver, "kind": kind, "required": true })
}

fn iface(name: &str) -> EnvResult {
    env(
        "entity",
        &format!("{name}.interface"),
        &json!([]),
        &json!({ "entityVersion": "2.0", "interface": { "name": name } }),
    )
}

fn simple_obj(name: &str, implements: &str) -> EnvResult {
    let d = json!([dep("entity", &format!("{implements}.interface"), "0.1.0")]);
    let p = json!({ "entityVersion": "2.0", "objectType": { "name": name, "implements": [implements], "properties": [{ "id": "id", "type": { "kind": "text" } }], "identity": [{ "name": "primary", "properties": ["id"] }] } });
    env("entity", &format!("{name}.entity"), &d, &p)
}

fn fire_ver(id: &str, ver: &str, kind: &str, tr: &str) -> EnvResult {
    let eid = format!("{kind}.entity");
    let p = json!({
        "actionId": id, "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true, "ledgerCategory": "shop",
        "inputSchema": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"], "additionalProperties": false },
        "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "writes": [{ "entityKind": kind, "change": "modified" }],
        "effectProgram": { "kind": "fire_transition", "objectIdField": "id", "objectKind": kind, "entityArtifactId": eid, "entityArtifactVersion": "0.1.0", "lifecycle": "status", "transition": tr }
    });
    env_ver(
        "action",
        id,
        ver,
        &json!([dep("entity", &eid, "0.1.0")]),
        &p,
    )
}

fn fire(id: &str, kind: &str, tr: &str) -> EnvResult {
    fire_ver(id, "0.1.0", kind, tr)
}

fn base_ontology() -> Result<Vec<ArtifactEnvelope>, Box<dyn std::error::Error>> {
    let d = json!([dep("entity", "core.Measure.interface", "0.1.0")]);
    let p = json!({
        "entityVersion": "2.0", "objectType": {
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

fn widget_ux_patch(id: &str, deps: &Value, patch: &Value) -> EnvResult {
    let mut ux = json!({ "uxVersion": "0.1", "pages": [], "dataBindings": [], "actionBindings": [], "fields": [], "forms": [], "actionPlacements": [], "navigationItems": [], "overrides": [], "semanticAnchors": [] });
    if let (Some(dst), Some(src)) = (ux.as_object_mut(), patch.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let p = json!({ "widgetVersion": "0.1", "widgetId": id, "dataDependencies": [], "viewStates": [{ "stateId": "ready", "kind": "ready" }], "actionBindings": [], "permissions": [], "ux": ux });
    env("widget", id, deps, &p)
}

fn widget_named(id: &str, deps: &Value, parts: (&Value, &Value, &Value, &Value)) -> EnvResult {
    widget_ux_patch(
        id,
        deps,
        &json!({ "dataBindings": parts.0, "actionBindings": parts.1, "navigationItems": parts.2, "semanticAnchors": parts.3 }),
    )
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
        dep("entity", "shop.Hold.entity", "0.1.0"),
        dep("entity", "shop.Shift.entity", "0.1.0"),
        dep("entity", "shop.SignOff.entity", "0.1.0"),
        dep("entity", "shop.Reading.entity", "0.1.0"),
        dep("action", "shop.settle_hold.action", "0.1.0")
    ]);
    w_ux(&deps, &json!([]), &json!([]), anchors)
}

fn trig(slot: &str, action_id: &str, object_type: Option<&str>) -> Value {
    let mut obj = json!({ "kind": "action_trigger", "slot": slot, "actionId": action_id, "bindsIdempotencyKey": true, "locksOnPending": true, "locksOnTerminal": true, "resetsToIdleAfterSuccess": false });
    if let (Some(map), Some(ot)) = (obj.as_object_mut(), object_type) {
        map.insert("objectType".to_owned(), json!(ot));
    }
    obj
}

fn db(bid: &str, ent: &str) -> Value {
    json!({ "bindingId": bid, "object": { "id": ent, "version": "0.1.0" }, "query": { "kind": "object_detail", "key": [{ "propertyId": "id", "value": { "kind": "literal", "value": bid } }] } })
}

fn hold_measure() -> Value {
    json!({ "kind": "measure_display", "slot": "amt", "objectType": "shop.Hold", "property": "amount", "bindsUnitOrCurrency": true })
}

fn hold_badge() -> Value {
    json!({ "kind": "lifecycle_badge", "slot": "st", "objectType": "shop.Hold", "lifecycleProperty": "status", "coveredStates": ["open", "settled"] })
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
        .filter(|c| c.starts_with("widget.ontology.") || c.starts_with("widget.tier2."))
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
    for code in [
        codes::UNANCHORED_MEASURE,
        codes::UNANCHORED_INTERVAL,
        codes::APPROVAL_SOD_BYPASS,
        codes::SUBSTRUCTURAL_DOUBLE_FIRE,
        codes::LIFECYCLE_INCOMPLETE,
        codes::PROVENANCE_MISSING,
    ] {
        assert!(has(&bad_codes, code), "missing {code}");
    }
    let badge = hold_badge();
    let orphan_codes = codes_of(&base, anchored(&json!([hold_measure(), badge]))?);
    assert!(has(&orphan_codes, codes::LINEAR_ORPHAN) && has(&orphan_codes, codes::UNBOUND_TRAIT));
    let good = anchored(&json!([
        hold_measure(),
        { "kind": "interval_view", "slot": "win", "objectType": "shop.Shift", "bindsStart": true, "bindsEnd": true, "bindsTimezone": true, "validatesOrder": true },
        { "kind": "approval_gate", "slot": "apr", "objectType": "shop.SignOff", "enforcesSodInEnabledWhen": true, "exposesApprove": true, "exposesRefuseOrReturn": true },
        trig("act", "shop.settle_hold.action", Some("shop.Hold")),
        badge,
        { "kind": "provenance_trigger", "slot": "obs", "objectType": "shop.Reading", "exposesLineageAffordance": true }
    ]))?;
    assert_eq!(codes_of(&base, good), NONE);
    Ok(())
}

fn hold_ab(bid: &str, aid: &str, ver: &str, rec: Option<&str>) -> Value {
    let inputs = rec.map_or_else(|| json!({}), |r| json!({ "recordBindingId": r }));
    json!({ "bindingId": bid, "action": { "id": aid, "version": ver }, "inputMapping": {}, "inputs": inputs, "requiredCapability": "shop.write" })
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
            dep("entity", "shop.Hold.entity", "0.1.0"),
            dep("action", aid, ver)
        ])
    };
    let (e, badge, meas) = (json!([]), hold_badge(), hold_measure());
    let (va, h) = ("shop.ver_act.action", Some("shop.Hold"));
    let w1 = w_ux(
        &deps_for(va, "0.1.0"),
        &e,
        &json!([hold_ab("v1", va, "0.1.0", None)]),
        &json!([meas, badge, trig("t", "v1", h)]),
    )?;
    assert!(has(&codes_of(&base, w1), codes::LINEAR_ORPHAN));
    let w2 = w_ux(
        &deps_for(va, "0.2.0"),
        &e,
        &json!([hold_ab("v2", va, "0.2.0", None)]),
        &json!([meas, badge, trig("t", "v2", h)]),
    )?;
    assert_eq!(codes_of(&base, w2), NONE);

    let sa = "shop.settle_hold.action";
    let dh = deps_for(sa, "0.1.0");
    let two = json!([
        db("primary_hold", "shop.Hold.entity"),
        db("secondary_hold", "shop.Hold.entity")
    ]);
    let (ab_p, ab_s) = (
        hold_ab("sp", sa, "0.1.0", Some("primary_hold")),
        hold_ab("ss", sa, "0.1.0", Some("secondary_hold")),
    );
    let (tp, ts) = (trig("p", "sp", h), trig("s", "ss", h));
    assert_eq!(
        codes_of(
            &base,
            w_ux(&dh, &two, &json!([ab_p]), &json!([meas, badge, tp]))?
        ),
        vec![codes::LINEAR_ORPHAN]
    );
    assert_eq!(
        codes_of(
            &base,
            w_ux(
                &dh,
                &two,
                &json!([ab_p, ab_s]),
                &json!([meas, badge, tp, ts])
            )?
        ),
        NONE
    );
    assert_eq!(
        codes_of(
            &base,
            w_ux(
                &dh,
                &json!([db("only", "shop.Hold.entity")]),
                &e,
                &json!([meas, badge, trig("p", sa, h)])
            )?
        ),
        NONE
    );

    let det = widget_named(
        "shop.hold_detail.widget",
        &dh,
        (
            &json!([db("h", "shop.Hold.entity")]),
            &e,
            &e,
            &json!([meas, badge, trig("s", sa, h)]),
        ),
    )?;
    let nav = json!([{ "itemId": "open", "label": { "en": "Open" }, "destination": { "kind": "object", "object": { "id": "shop.Hold.entity", "version": "0.1.0" }, "dataBindingId": "primary_hold" }, "requiredCapability": "shop.read" }]);
    let sum_a = json!([meas, badge]);
    let sum = widget_named(
        "shop.hold_workbench.widget",
        &dh,
        (
            &json!([db("primary_hold", "shop.Hold.entity")]),
            &e,
            &nav,
            &sum_a,
        ),
    )?;
    assert!(has(&codes_of(&base, sum.clone()), codes::LINEAR_ORPHAN));
    base.push(det);
    assert_eq!(codes_of(&base, sum), NONE);
    let half = widget_named("shop.hold_workbench.widget", &dh, (&two, &e, &nav, &sum_a))?;
    assert_eq!(codes_of(&base, half), vec![codes::LINEAR_ORPHAN]);
    Ok(())
}

#[test]
fn reverse_traits_and_raw_escapes() -> TestResult {
    let mut base = base_ontology()?;
    base.push(env("entity", "shop.Priced.entity", &json!([]), &json!({
        "entityVersion": "2.0", "objectType": {
            "name": "shop.Priced",
            "properties": [
                { "id": "id", "type": { "kind": "text" } }, { "id": "ccy", "type": { "kind": "text" } },
                { "id": "price", "type": { "kind": "decimal", "scale": 2 }, "currencyField": "ccy" },
                { "id": "weight", "type": { "kind": "decimal", "scale": 2 }, "semanticUnit": "kg" }
            ],
            "identity": [{ "name": "primary", "properties": ["id"] }]
        }
    }))?);
    let deps = json!([
        dep("entity", "shop.SignOff.entity", "0.1.0"),
        dep("entity", "shop.Priced.entity", "0.1.0")
    ]);
    let dbs = json!([
        db("s", "shop.SignOff.entity"),
        db("p", "shop.Priced.entity")
    ]);
    let unanchored = w_ux(&deps, &dbs, &json!([]), &json!([]))?;
    assert_eq!(
        codes_of(&base, unanchored.clone())
            .iter()
            .filter(|c| c.as_str() == codes::UNBOUND_TRAIT)
            .count(),
        2
    );
    let full = json!([
        { "kind": "approval_gate", "slot": "apr", "objectType": "shop.SignOff", "enforcesSodInEnabledWhen": true, "exposesApprove": true, "exposesRefuseOrReturn": true },
        { "kind": "measure_display", "slot": "p1", "objectType": "shop.Priced", "property": "price", "bindsUnitOrCurrency": true },
        { "kind": "measure_display", "slot": "p2", "objectType": "shop.Priced", "property": "weight", "bindsUnitOrCurrency": true }
    ]);
    let anchored_ok = w_ux(&deps, &dbs, &json!([]), &full)?;
    assert_eq!(codes_of(&base, anchored_ok.clone()), NONE);
    let esc = widget_ux_patch(
        "shop.escape.widget",
        &json!([]),
        &json!({
            "actionPlacements": [
                { "placementId": "p1", "bindingId": "b", "label": { "en": "Sum" }, "location": "toolbar", "order": 1, "selectionInputMapping": {}, "confirmation": { "severity": "safe", "strength": "none" }, "enabledWhen": { "expression": "sum(input.selection) > 0", "inputs": {} } },
                { "placementId": "p2", "bindingId": "b", "label": { "en": "Raw" }, "location": "toolbar", "order": 2, "selectionInputMapping": {}, "confirmation": { "severity": "safe", "strength": "none" }, "enabledWhen": { "expression": "input.payload != null", "inputs": {} } },
                { "placementId": "p3", "bindingId": "b", "label": { "en": "Typed" }, "location": "toolbar", "order": 3, "selectionInputMapping": {}, "confirmation": { "severity": "safe", "strength": "none" }, "enabledWhen": { "expression": "input.record.payload == \"ready\" and sum([1, 2]) > 0 and len(input.selection) > 0", "inputs": {} } }
            ]
        }),
    )?;
    assert_eq!(
        codes_of(&base, esc)
            .iter()
            .filter(|c| c.as_str() == codes::RAW_VALUE_ESCAPE)
            .count(),
        2
    );
    let reg = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        base: &base,
        registry: &reg,
        tenant: None,
    };
    assert!(
        (check_artifact_set_report(&[unanchored], &ctx)
            .telemetry
            .bound_trait_coverage
            - 0.0)
            .abs()
            < 1e-9
    );
    assert!(
        (check_artifact_set_report(&[anchored_ok], &ctx)
            .telemetry
            .bound_trait_coverage
            - 1.0)
            .abs()
            < 1e-9
    );
    Ok(())
}

#[test]
fn tier2_gating_and_composition_telemetry() -> TestResult {
    let base = base_ontology()?;
    let empty = json!([]);
    let unwaived = widget_ux_patch(
        "shop.t2_none.widget",
        &empty,
        &json!({ "tier": "escape_hatch_t2" }),
    )?;
    assert!(has(&codes_of(&base, unwaived), codes::TIER2_UNWAIVED));
    let dup = widget_ux_patch(
        "shop.t2_dup.widget",
        &empty,
        &json!({
            "tier": "escape_hatch_t2", "tier2Waiver": { "reason": "custom", "justification": "Bespoke approval inbox override for reviewers." },
            "semanticAnchors": [{ "kind": "approval_gate", "slot": "a", "objectType": "shop.SignOff", "enforcesSodInEnabledWhen": true, "exposesApprove": true, "exposesRefuseOrReturn": true }]
        }),
    )?;
    assert!(has(&codes_of(&base, dup), codes::TIER2_UNWAIVED));
    let waived = widget_ux_patch(
        "shop.t2_ok.widget",
        &empty,
        &json!({
            "tier": "escape_hatch_t2", "tier2Waiver": { "reason": "spatial_canvas", "justification": "Interactive 3D warehouse floorplan requires WebGL island." }
        }),
    )?;
    assert_eq!(codes_of(&base, waived.clone()), NONE);
    let t1 = widget_ux_patch("shop.t1_ok.widget", &empty, &json!({}))?;
    let reg = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        base: &base,
        registry: &reg,
        tenant: None,
    };
    let rep = check_artifact_set_report(&[t1, waived], &ctx);
    assert_eq!(rep.telemetry.waived_escape_hatches, 1);
    assert!((rep.telemetry.tier1_catalog_ratio - 0.5).abs() < 1e-9);
    assert!((rep.telemetry.trait_generic_screen_ratio - 0.5).abs() < 1e-9);
    let rep_json = rep.to_json_value();
    assert_eq!(
        rep_json["uiComposition"]["format"],
        json!(UI_COMPOSITION_FORMAT)
    );
    assert_eq!(rep_json["uiComposition"]["waivedEscapeHatches"], json!(1));
    Ok(())
}
