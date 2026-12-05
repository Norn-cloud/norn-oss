//! Ring-0 substructural `affine` and `linear` consumption tests (`#141`).

use std::collections::BTreeSet;

use norn_checker::consumption::codes;
use norn_checker::{EntityArtifactSetContext, check_artifact_set};
use norn_ir::{
    ArtifactEnvelope, ConsumptionMode, DiagnosticSeverity, InterfaceDef, ObjectTypeDef,
    UiSemanticAnchor, WidgetUx,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type EnvResult = Result<ArtifactEnvelope, Box<dyn std::error::Error>>;

fn scoped_env(kind: &str, id: &str, tenant: Option<&str>, deps: &Value, p: &Value) -> EnvResult {
    let scope = tenant.map_or_else(
        || json!({ "orgId": "org_demo", "environmentId": "dev" }),
        |t| json!({ "orgId": "org_demo", "environmentId": "dev", "tenantId": t }),
    );
    Ok(serde_json::from_value(json!({
        "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": "shop", "name": id,
        "version": "0.1.0", "lifecycle": "draft", "scope": scope, "dependencies": deps,
        "provenance": { "source": "authoring_sdk" }, "payload": p
    }))?)
}

fn env(kind: &str, id: &str, deps: &Value, p: &Value) -> EnvResult {
    scoped_env(kind, id, None, deps, p)
}

fn dep(id: &str) -> Value {
    json!([{ "artifactId": id, "version": "0.1.0", "kind": "entity", "required": true }])
}

fn iface(name: &str, mode: Option<&str>, ext: &[&str], deps: &Value) -> EnvResult {
    let mut b = json!({ "name": name, "properties": [{ "id": "id", "type": { "kind": "text" } }] });
    if let Some(m) = b.as_object_mut() {
        if let Some(c) = mode {
            m.insert("consumption".to_owned(), json!(c));
        }
        if !ext.is_empty() {
            m.insert("extends".to_owned(), json!(ext));
        }
    }
    env(
        "entity",
        &format!("{name}.interface"),
        deps,
        &json!({ "entityVersion": "2.0", "interface": b }),
    )
}

fn obj_ext(
    name: &str,
    mode: Option<&str>,
    par: Option<&str>,
    ifaces: &[&str],
    vals: &[&str],
    lcs: &Value,
    deps: &Value,
) -> EnvResult {
    let mut props = vec![json!({ "id": "id", "type": { "kind": "text" } })];
    if let Some(first) = vals.first() {
        let evs: Vec<Value> = vals.iter().map(|v| json!({ "value": v })).collect();
        props.push(
            json!({ "id": "status", "type": { "kind": "enum", "values": evs }, "default": first }),
        );
    }
    let mut b = json!({ "name": name, "properties": props, "identity": [{ "name": "primary", "properties": ["id"] }] });
    if let Some(m) = b.as_object_mut() {
        if let Some(c) = mode {
            m.insert("consumption".to_owned(), json!(c));
        }
        if let Some(p) = par {
            m.insert("extends".to_owned(), json!(p));
        }
        if !ifaces.is_empty() {
            m.insert("implements".to_owned(), json!(ifaces));
        }
        if !lcs.as_array().is_none_or(Vec::is_empty) {
            m.insert("lifecycles".to_owned(), lcs.clone());
        }
    }
    env(
        "entity",
        &format!("{name}.entity"),
        deps,
        &json!({ "entityVersion": "2.0", "objectType": b }),
    )
}

fn obj(name: &str, mode: &str, vals: &[&str], lcs: &Value) -> EnvResult {
    obj_ext(name, Some(mode), None, &[], vals, lcs, &json!([]))
}

fn action(id: &str, kind: &str, change: &str, tr: Option<&str>, ef: Option<Value>) -> EnvResult {
    let eid = format!("{kind}.entity");
    let mut p = json!({
        "actionId": id, "scopeRequired": ["orgId", "environmentId"], "idempotent": true,
        "ledgered": true, "ledgerCategory": "shop",
        "inputSchema": { "type": "object", "properties": { "targetId": { "type": "string" } }, "required": ["targetId"], "additionalProperties": false },
        "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "writes": [{ "entityKind": kind, "change": change }]
    });
    if let Some(m) = p.as_object_mut() {
        if let Some(t) = tr {
            m.insert("effectProgram".to_owned(), json!({ "kind": "fire_transition", "objectIdField": "targetId", "objectKind": kind, "entityArtifactId": eid, "entityArtifactVersion": "0.1.0", "lifecycle": "status", "transition": t }));
        }
        if let Some(e) = ef {
            m.insert("uiEffects".to_owned(), e);
        }
    }
    env("action", id, &dep(&eid), &p)
}

fn run_base(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<String> {
    let registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        base,
        registry: &registry,
        tenant: None,
    };
    check_artifact_set(artifacts, &ctx)
        .into_iter()
        .map(|d| d.code.as_str().to_owned())
        .collect()
}

fn run(artifacts: &[ArtifactEnvelope]) -> Vec<String> {
    run_base(artifacts, &[])
}

fn has(found: &[String], code: &str) -> bool {
    found.iter().any(|c| c == code)
}

#[test]
fn valid_affine_and_linear_objects_admit_cleanly() -> TestResult {
    let lc = json!([{
        "property": "status", "initial": ["open"], "terminal": ["redeemed", "expired"],
        "transitions": [
            { "id": "redeem", "from": ["open"], "to": "redeemed" },
            { "id": "expire", "from": ["open"], "to": "expired", "trigger": { "kind": "timer", "millis": "60000" } }
        ]
    }]);
    let s = &["open", "redeemed", "expired"];
    let voucher = obj("shop.Voucher", "affine", s, &lc)?;
    let hold = obj("shop.Hold", "linear", s, &lc)?;
    let act = action(
        "shop.redeem_hold.action",
        "shop.Hold",
        "modified",
        Some("redeem"),
        None,
    )?;
    let registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        base: &[],
        registry: &registry,
        tenant: None,
    };
    let errs: Vec<String> = check_artifact_set(&[voucher, hold, act], &ctx)
        .into_iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
        .map(|d| format!("{}: {}", d.code.as_str(), d.message))
        .collect();
    assert!(errs.is_empty(), "unexpected error diagnostics: {errs:?}");
    Ok(())
}

#[test]
fn inheritance_weakening_and_implicit_inheritance_enforced() -> TestResult {
    let empty = json!([]);
    let d = dep("shop.LinearContract.interface");
    let lin = iface("shop.LinearContract", Some("linear"), &[], &empty)?;
    let weak_i = iface(
        "shop.WeakChild",
        Some("affine"),
        &["shop.LinearContract"],
        &d,
    )?;
    let lc = json!([{ "property": "status", "initial": ["open"], "terminal": ["done"], "transitions": [{ "id": "finish", "from": ["open"], "to": "done" }] }]);
    let weak_o = obj_ext(
        "shop.WeakHold",
        Some("affine"),
        None,
        &["shop.LinearContract"],
        &["open", "done"],
        &lc,
        &d,
    )?;
    let no_term = obj_ext(
        "shop.InheritedNoTerminal",
        None,
        None,
        &["shop.LinearContract"],
        &[],
        &empty,
        &d,
    )?;
    let found = run(&[lin, weak_i, weak_o, no_term]);
    assert!(
        found
            .iter()
            .filter(|c| c.as_str() == codes::INHERITANCE_WEAKENED)
            .count()
            >= 2
    );
    assert!(has(&found, codes::MISSING_TERMINAL));
    Ok(())
}

#[test]
fn missing_terminal_resurrection_and_linear_stranding_refused() -> TestResult {
    let empty = json!([]);
    let no_term = obj("shop.NoTerm", "affine", &[], &empty)?;
    let res_lc = json!([{
        "property": "status", "initial": ["open"], "terminal": ["done"],
        "transitions": [{ "id": "close", "from": ["open"], "to": "done" }, { "id": "reopen", "from": ["done"], "to": "open" }]
    }]);
    let resurrect = obj("shop.Resurrect", "affine", &["open", "done"], &res_lc)?;
    let cyc_lc = json!([{
        "property": "status", "initial": ["open"], "terminal": ["done"],
        "transitions": [
            { "id": "finish", "from": ["open"], "to": "done" },
            { "id": "enter_loop", "from": ["open"], "to": "loop_a" },
            { "id": "ping", "from": ["loop_a"], "to": "loop_b" },
            { "id": "pong", "from": ["loop_b"], "to": "loop_a" }
        ]
    }]);
    let cyc_s = &["open", "loop_a", "loop_b", "done"];
    let stranded = obj("shop.StrandedCycle", "linear", cyc_s, &cyc_lc)?;
    let found = run(&[no_term, resurrect, stranded]);
    assert!(has(&found, codes::MISSING_TERMINAL));
    assert!(has(&found, codes::TERMINAL_RESURRECTION));
    assert!(has(&found, codes::STRANDED_STATE));

    let uw_lc = json!([{
        "property": "status", "initial": ["open"], "terminal": ["settled"],
        "transitions": [{ "id": "to_review", "from": ["open"], "to": "review" }, { "id": "settle", "from": ["review"], "to": "settled" }]
    }]);
    let uw = obj(
        "shop.UnwiredHold",
        "linear",
        &["open", "review", "settled"],
        &uw_lc,
    )?;
    let part = action(
        "shop.to_review.action",
        "shop.UnwiredHold",
        "modified",
        Some("to_review"),
        None,
    )?;
    assert!(has(&run(&[uw, part]), codes::STRANDED_STATE));
    Ok(())
}

#[test]
fn consumption_and_semantic_anchors_wire_contract() -> TestResult {
    assert!(ConsumptionMode::Unrestricted < ConsumptionMode::Affine);
    assert!(ConsumptionMode::Affine < ConsumptionMode::Linear);
    let obj_def: ObjectTypeDef = serde_json::from_value(json!({
        "name": "shop.DefaultItem", "properties": [{ "id": "id", "type": { "kind": "text" } }]
    }))?;
    assert!(obj_def.consumption.is_unrestricted());
    assert!(serde_json::to_value(&obj_def)?.get("consumption").is_none());
    let lin: InterfaceDef = serde_json::from_value(json!({
        "name": "shop.LinearIface", "consumption": "linear"
    }))?;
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

#[test]
fn named_enum_inheritance_consuming_destination_multi_lc_and_fact_mode() -> TestResult {
    let empty = json!([]);
    let pt_payload = json!({
        "entityVersion": "2.0",
        "propertyTypes": [{ "name": "shop.status_enum", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "done" }] } }]
    });
    let pt = env("entity", "shop.types.entity", &empty, &pt_payload)?;
    let par_payload = json!({
        "entityVersion": "2.0",
        "objectType": {
            "name": "shop.RefParent", "consumption": "affine",
            "properties": [
                { "id": "id", "type": { "kind": "text" } },
                { "id": "status", "type": { "kind": "ref", "name": "shop.status_enum" }, "default": "open" }
            ],
            "identity": [{ "name": "primary", "properties": ["id"] }],
            "lifecycles": [{ "property": "status", "initial": ["open"], "terminal": ["done"], "transitions": [{ "id": "close", "from": ["open"], "to": "done" }] }]
        }
    });
    let par = env(
        "entity",
        "shop.RefParent.entity",
        &dep("shop.types.entity"),
        &par_payload,
    )?;
    let child = obj_ext(
        "shop.RefChild",
        None,
        Some("shop.RefParent"),
        &[],
        &[],
        &empty,
        &dep("shop.RefParent.entity"),
    )?;
    let inh = run(&[pt, par, child]);
    assert!(
        !inh.iter().any(|c| c.starts_with("consumption.")),
        "failed: {inh:?}"
    );

    let st_lc = json!([{
        "property": "status", "initial": ["open"], "terminal": ["redeemed"],
        "transitions": [{ "id": "stage", "from": ["open"], "to": "pending" }, { "id": "redeem", "from": ["open", "pending"], "to": "redeemed" }]
    }]);
    let staged = obj(
        "shop.StagedVoucher",
        "affine",
        &["open", "pending", "redeemed"],
        &st_lc,
    )?;
    let irrev = Some(json!({ "effectsVersion": "0.1", "irreversible": true }));
    let bad = action(
        "shop.bad_consume.action",
        "shop.StagedVoucher",
        "modified",
        Some("stage"),
        irrev.clone(),
    )?;
    let good = action(
        "shop.good_consume.action",
        "shop.StagedVoucher",
        "modified",
        Some("redeem"),
        irrev,
    )?;
    assert!(has(
        &run(&[staged.clone(), bad]),
        codes::NON_TERMINAL_CONSUMPTION
    ));
    assert!(!has(&run(&[staged, good]), codes::NON_TERMINAL_CONSUMPTION));

    let two_payload = json!({
        "entityVersion": "2.0", "objectType": {
            "name": "shop.TwoLc", "consumption": "linear",
            "properties": [
                { "id": "id", "type": { "kind": "text" } },
                { "id": "status", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "done" }] }, "default": "open" },
                { "id": "review", "type": { "kind": "enum", "values": [{ "value": "pending" }, { "value": "approved" }] }, "default": "pending" }
            ],
            "identity": [{ "name": "primary", "properties": ["id"] }],
            "lifecycles": [
                { "property": "status", "initial": ["open"], "terminal": ["done"], "transitions": [{ "id": "close", "from": ["open"], "to": "done" }] },
                { "property": "review", "initial": ["pending"], "terminal": [], "transitions": [{ "id": "approve", "from": ["pending"], "to": "approved" }] }
            ]
        }
    });
    assert!(has(
        &run(&[env("entity", "shop.TwoLc.entity", &empty, &two_payload)?]),
        codes::STRANDED_STATE
    ));
    Ok(())
}

#[test]
fn fact_mode_extension_scope_and_programless_consuming_writes() -> TestResult {
    let empty = json!([]);
    let f_lc = json!([{
        "property": "status", "initial": ["open"], "terminal": ["done"],
        "transitions": [{ "id": "start", "from": ["open"], "to": "review" }, { "id": "finish", "from": ["review"], "to": "done", "mode": "fact" }]
    }]);
    let fact = obj(
        "shop.FactUnwired",
        "linear",
        &["open", "review", "done"],
        &f_lc,
    )?;
    let start = action(
        "shop.start_fact.action",
        "shop.FactUnwired",
        "modified",
        Some("start"),
        None,
    )?;
    assert!(has(&run(&[fact, start]), codes::STRANDED_STATE));

    let obj_payload = json!({
        "entityVersion": "2.0",
        "objectType": {
            "name": "shop.ScopedHold", "consumption": "affine",
            "properties": [{ "id": "id", "type": { "kind": "text" } }],
            "identity": [{ "name": "primary", "properties": ["id"] }],
            "lifecycles": [{ "property": "ext__status", "initial": ["open"], "terminal": ["done"], "transitions": [{ "id": "close", "from": ["open"], "to": "done" }] }]
        }
    });
    let ext_payload = json!({
        "entityVersion": "2.0",
        "objectTypeExtension": {
            "namespace": "ext",
            "target": "shop.ScopedHold",
            "properties": [{ "id": "ext__status", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "done" }] }, "default": "open" }]
        }
    });
    let d = dep("shop.ScopedHold.entity");
    let hold = scoped_env(
        "entity",
        "shop.ScopedHold.entity",
        Some("tenant_a"),
        &empty,
        &obj_payload,
    )?;
    let sib = scoped_env(
        "entity",
        "shop.SiblingExt.entity",
        Some("tenant_b"),
        &d,
        &ext_payload,
    )?;
    let same = scoped_env(
        "entity",
        "shop.SameExt.entity",
        Some("tenant_a"),
        &d,
        &ext_payload,
    )?;
    assert!(has(
        &run(&[hold.clone(), sib.clone()]),
        codes::MISSING_TERMINAL
    ));
    assert!(has(
        &run_base(std::slice::from_ref(&hold), &[sib]),
        codes::MISSING_TERMINAL
    ));
    assert!(!has(&run(&[hold, same]), codes::MISSING_TERMINAL));

    let v_lc = json!([{ "property": "status", "initial": ["open"], "terminal": ["redeemed"], "transitions": [{ "id": "redeem", "from": ["open"], "to": "redeemed" }] }]);
    let v = obj("shop.ProgVoucher", "affine", &["open", "redeemed"], &v_lc)?;
    let irrev = Some(json!({ "effectsVersion": "0.1", "irreversible": true }));
    let destr = Some(json!({ "effectsVersion": "0.1", "destructive": true }));
    for (id, change, ef, expect_err) in [
        ("shop.irrev_mod.action", "modified", irrev.clone(), true),
        ("shop.destr_mod.action", "modified", destr, true),
        ("shop.plain_mod.action", "modified", None, false),
        ("shop.irrev_cre.action", "created", irrev, false),
        ("shop.plain_del.action", "deleted", None, true),
    ] {
        let act = action(id, "shop.ProgVoucher", change, None, ef)?;
        assert_eq!(
            has(&run(&[v.clone(), act]), codes::NON_TERMINAL_CONSUMPTION),
            expect_err,
            "{id}"
        );
    }
    Ok(())
}
