//! Ring-1 capability-gated UI-to-backend ontology anchoring tests (`#142`, `#194`).

use std::collections::BTreeSet;

use crate::JsonAt;
use norn_ir::ArtifactEnvelope;
use norn_ui_checker::ui_ontology::codes;
use norn_ui_checker::{UI_COMPOSITION_FORMAT, check_artifact_set, check_artifact_set_report};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type EnvResult = Result<ArtifactEnvelope, Box<dyn std::error::Error>>;
const NONE: &[&str] = &[];

fn env_ver(kind: &str, id: &str, ver: &str, deps: &Value, payload: &Value) -> EnvResult {
    let mut wire = crate::artifact(kind, id, "shop", id, payload);
    wire.set("version", json!(ver));
    wire.set("dependencies", deps.clone());
    Ok(serde_json::from_value(wire)?)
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
    let ctx = crate::context(base, &registry);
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
    let deps_for = |a: &str, v: &str| {
        json!([
            dep("entity", "shop.Hold.entity", "0.1.0"),
            dep("action", a, v)
        ])
    };
    let (e, badge, meas) = (json!([]), hold_badge(), hold_measure());
    let (va, h, sa) = (
        "shop.ver_act.action",
        Some("shop.Hold"),
        "shop.settle_hold.action",
    );
    for (b, v, ok) in [("v1", "0.1.0", false), ("v2", "0.2.0", true)] {
        let ab = json!([hold_ab(b, va, v, None)]);
        let an = json!([meas, badge, trig("t", b, h)]);
        let f = codes_of(&base, w_ux(&deps_for(va, v), &e, &ab, &an)?);
        assert!(if ok {
            f == NONE
        } else {
            has(&f, codes::LINEAR_ORPHAN)
        });
    }
    let dh = deps_for(sa, "0.1.0");
    let p1 = json!([db("primary_hold", "shop.Hold.entity")]);
    let two = json!([
        db("primary_hold", "shop.Hold.entity"),
        db("secondary_hold", "shop.Hold.entity")
    ]);
    let ab_p = hold_ab("sp", sa, "0.1.0", Some("primary_hold"));
    let ab_s = hold_ab("ss", sa, "0.1.0", Some("secondary_hold"));
    let (tp, ts) = (trig("p", "sp", h), trig("s", "ss", h));
    let w1 = w_ux(&dh, &two, &json!([ab_p]), &json!([meas, badge, tp]))?;
    assert_eq!(codes_of(&base, w1), &[codes::LINEAR_ORPHAN][..]);
    let w2 = w_ux(
        &dh,
        &two,
        &json!([ab_p, ab_s]),
        &json!([meas, badge, tp, ts]),
    )?;
    assert_eq!(codes_of(&base, w2), NONE);
    let only_d = json!([db("only", "shop.Hold.entity")]);
    let only_a = json!([meas, badge, trig("p", sa, h)]);
    assert_eq!(codes_of(&base, w_ux(&dh, &only_d, &e, &only_a)?), NONE);
    let nav: Value = serde_json::from_str(
        r#"[{"itemId":"open","label":{"en":"Open"},"destination":{"kind":"object","object":{"id":"shop.Hold.entity","version":"0.1.0"},"dataBindingId":"primary_hold"},"requiredCapability":"shop.read"}]"#,
    )?;
    let sum_a = json!([meas, badge]);
    let sum = widget_named("shop.hold_workbench.widget", &dh, (&p1, &e, &nav, &sum_a))?;
    assert!(has(&codes_of(&base, sum.clone()), codes::LINEAR_ORPHAN));
    let det_d = json!([db("h", "shop.Hold.entity")]);
    let det_a = json!([meas, badge, trig("s", sa, h)]);
    base.push(widget_named(
        "shop.hold_detail.widget",
        &dh,
        (&det_d, &e, &e, &det_a),
    )?);
    assert_eq!(codes_of(&base, sum), NONE);
    let half = widget_named("shop.hold_workbench.widget", &dh, (&two, &e, &nav, &sum_a))?;
    assert_eq!(codes_of(&base, half), vec![codes::LINEAR_ORPHAN]);
    let mut b2 = base_ontology()?;
    let np_p: Value = serde_json::from_str(
        r#"{"actionId":"shop.noprog.action","scopeRequired":["orgId"],"idempotent":true,"ledgered":false,"inputSchema":{"type":"object","properties":{},"additionalProperties":false},"outputSchema":{"type":"object","properties":{},"additionalProperties":false}}"#,
    )?;
    b2.push(env("action", "shop.noprog.action", &e, &np_p)?);
    let np_dep = deps_for("shop.noprog.action", "0.1.0");
    let np_an = json!([meas, badge, trig("s", "shop.noprog.action", h)]);
    b2.push(widget_named(
        "shop.np_peer.widget",
        &np_dep,
        (&det_d, &e, &e, &np_an),
    )?);
    let h_dep = json!([dep("entity", "shop.Hold.entity", "0.1.0")]);
    let np = codes_of(
        &b2,
        widget_named("shop.wb_np.widget", &h_dep, (&p1, &e, &nav, &sum_a))?,
    );
    assert!(has(&np, codes::LINEAR_ORPHAN) && !has(&np, codes::UNBOUND_TRAIT));
    let mut b3 = base_ontology()?;
    let mp: Value = serde_json::from_str(
        r#"{"pages":[{"pageId":"summary","name":"S","contextParams":[],"root":{"nodeId":"sr","component":{"kind":"section","section":{"sectionId":"s","kind":"section","label":{"en":"S"},"fields":[],"order":1}},"children":[]}},{"pageId":"actions","name":"A","contextParams":[],"root":{"nodeId":"ar","component":{"kind":"action","placementId":"do-settle"},"children":[]}}],"actionBindings":[{"bindingId":"b-settle","action":{"id":"shop.settle_hold.action","version":"0.1.0"},"inputMapping":{},"inputs":{},"requiredCapability":"shop.write"}],"actionPlacements":[{"placementId":"do-settle","bindingId":"b-settle","label":{"en":"S"},"location":"toolbar","order":1,"selectionInputMapping":{},"confirmation":{"severity":"safe","strength":"none"}}],"semanticAnchors":[{"kind":"action_trigger","slot":"do-settle","actionId":"b-settle","objectType":"shop.Hold","bindsIdempotencyKey":true,"locksOnPending":true,"locksOnTerminal":true,"resetsToIdleAfterSuccess":false}]}"#,
    )?;
    b3.push(widget_ux_patch("shop.multi.widget", &dh, &mp)?);
    let cd = json!([
        dep("entity", "shop.Hold.entity", "0.1.0"),
        dep("widget", "shop.multi.widget", "0.1.0")
    ]);
    for (pid, exp) in [("summary", true), ("actions", false)] {
        let hp: Value = serde_json::from_str(&format!(
            r#"{{"pages":[{{"pageId":"host","name":"H","contextParams":[],"root":{{"nodeId":"h","component":{{"kind":"composition","widget":{{"id":"shop.multi.widget","version":"0.1.0"}},"pageId":"{pid}"}},"children":[]}}}}],"dataBindings":[{{"bindingId":"primary_hold","object":{{"id":"shop.Hold.entity","version":"0.1.0"}},"query":{{"kind":"object_detail","key":[{{"propertyId":"id","value":{{"kind":"literal","value":"primary_hold"}}}}]}}}}],"semanticAnchors":[{{"kind":"measure_display","slot":"amt","objectType":"shop.Hold","property":"amount","bindsUnitOrCurrency":true}},{{"kind":"lifecycle_badge","slot":"st","objectType":"shop.Hold","lifecycleProperty":"status","coveredStates":["open","settled"]}}]}}"#
        ))?;
        let hw = widget_ux_patch("shop.comp_host.widget", &cd, &hp)?;
        assert_eq!(has(&codes_of(&b3, hw), codes::UNBOUND_TRAIT), exp);
    }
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
    let count = |w, code| codes_of(&base, w).iter().filter(|c| *c == code).count();
    let unanchored = w_ux(&deps, &dbs, &json!([]), &json!([]))?;
    assert_eq!(count(unanchored.clone(), codes::UNBOUND_TRAIT), 2);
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
    assert_eq!(count(esc, codes::RAW_VALUE_ESCAPE), 2);
    let reg = BTreeSet::new();
    let ctx = crate::context(&base, &reg);
    for (w, want) in [(unanchored, 0.0), (anchored_ok, 1.0)] {
        let got = check_artifact_set_report(&[w], &ctx)
            .telemetry
            .bound_trait_coverage;
        assert!((got - want).abs() < 1e-9);
    }
    Ok(())
}

#[test]
fn tier2_gating_and_composition_telemetry() -> TestResult {
    let (base, empty) = (base_ontology()?, json!([]));
    for (id, patch) in [
        ("shop.t2_none.widget", json!({ "tier": "escape_hatch_t2" })),
        (
            "shop.t2_dup.widget",
            json!({
                "tier": "escape_hatch_t2", "tier2Waiver": { "reason": "custom", "justification": "Bespoke approval inbox override for reviewers." },
                "semanticAnchors": [{ "kind": "approval_gate", "slot": "a", "objectType": "shop.SignOff", "enforcesSodInEnabledWhen": true, "exposesApprove": true, "exposesRefuseOrReturn": true }]
            }),
        ),
    ] {
        let w = widget_ux_patch(id, &empty, &patch)?;
        assert!(has(&codes_of(&base, w), codes::TIER2_UNWAIVED));
    }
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
    let rep = check_artifact_set_report(&[t1, waived], &crate::context(&base, &reg));
    let t = &rep.telemetry;
    assert_eq!(t.waived_escape_hatches, 1);
    assert!((t.tier1_catalog_ratio - 0.5).abs() < 1e-9);
    assert!((t.trait_generic_screen_ratio - 0.5).abs() < 1e-9);
    let ui = &rep.to_json_value()["uiComposition"];
    assert_eq!(ui["format"], json!(UI_COMPOSITION_FORMAT));
    assert_eq!(ui["waivedEscapeHatches"], json!(1));
    Ok(())
}
