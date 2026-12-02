use super::*;

fn units() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../registry/core/artifacts/core.units.json"
    ))
    .expect("units")
}

fn mutable_jewelry() -> Value {
    let mut declarations: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/jewelry_demo.json"))
            .expect("authored source");
    declarations[1]["payload"]["scope"]["root"] = json!({"kind":"entity","id":"demo.Melt"});
    declarations
}

fn jewelry() -> Value {
    let mut declarations = mutable_jewelry();
    for property in declarations[0]["payload"]["objectType"]["properties"]
        .as_array_mut()
        .expect("properties")
    {
        if property["id"]
            .as_str()
            .is_some_and(|id| id.ends_with("_fine_g"))
        {
            property["immutableAfterCreate"] = json!(true);
        }
    }
    declarations
}

fn bounded_jewelry() -> Value {
    let mut declarations = jewelry();
    for property in declarations[0]["payload"]["objectType"]["properties"]
        .as_array_mut()
        .expect("properties")
    {
        if property["id"]
            .as_str()
            .is_some_and(|id| id.ends_with("_fine_g"))
        {
            property["constraints"] = json!({"min": "0", "max": "0.005"});
        }
    }
    declarations
}

fn pool(declarations: &Value) -> Vec<ArtifactEnvelope> {
    std::iter::once(units())
        .chain(declarations.as_array().expect("artifacts").iter().cloned())
        .map(|artifact| serde_json::from_value(artifact).expect("envelope"))
        .collect()
}

fn checks(declarations: &Value) -> Vec<LifecycleCheck> {
    check_lifecycles(&pool(declarations), &BTreeSet::new())
}

fn codes(check: &LifecycleCheck) -> Vec<&'static str> {
    check.findings.iter().map(|finding| finding.code).collect()
}

#[test]
fn a_sampled_domain_publishes_only_replayed_existential_findings() {
    let found = checks(&jewelry());
    assert_eq!(found.len(), 1);
    let melt = &found[0];
    assert_eq!(melt.object_type, "demo.Melt");
    assert_eq!(melt.grade, Grade::Unknown);
    assert_eq!(melt.fragment, None);
    assert_eq!(
        melt.reason,
        "numeric or text domains are sampled, not exhaustive"
    );
    assert_eq!(melt.domains["loss_fine_g"], ["-0.001", "0", "0.001"]);
    assert_eq!(melt.rows, 5 * 27);
    assert_eq!(codes(melt), [LAW_REFUSED_TRANSITION]);
    let refused = &melt.findings[0];
    assert_eq!(refused.witness["run"], json!(["measure", "approve"]));
    assert!(refused.witness["after"]["input_fine_g"].is_string());
    assert_eq!(found, checks(&jewelry()), "deterministic");
}

#[test]
fn a_bounded_finite_domain_is_proved_and_a_seeded_dead_guard_is_found() {
    let clean = &checks(&bounded_jewelry())[0];
    assert_eq!(clean.grade, Grade::Proved, "{}", clean.reason);
    assert_eq!(clean.fragment, Some(FINITE_EXHAUSTIVE));
    assert_eq!(
        clean.domains["loss_fine_g"],
        ["0", "0.001", "0.002", "0.003", "0.004", "0.005"]
    );
    let mut declarations = bounded_jewelry();
    let transitions = &mut declarations[0]["payload"]["objectType"]["lifecycles"][0]["transitions"];
    transitions[1]["guards"] = json!(["self.loss_fine_g > 0 and self.loss_fine_g < 0"]);
    let melt = &checks(&declarations)[0];
    assert_eq!(melt.grade, Grade::Proved, "{}", melt.reason);
    let dead: Vec<&str> = melt
        .findings
        .iter()
        .filter(|finding| finding.code == DEAD_STATE)
        .map(|finding| finding.witness["state"].as_str().expect("state"))
        .collect();
    assert_eq!(dead, ["approved", "posted"]);
    let transition = melt
        .findings
        .iter()
        .find(|finding| finding.code == DEAD_TRANSITION)
        .expect("approve never fires");
    assert!(transition.message.contains("`approve`"));
    assert_eq!(transition.witness["run"], json!(["measure"]));
    assert_eq!(transition.witness["row"]["loss_fine_g"], json!("0"));
}

#[test]
fn no_lawful_initial_is_published_only_after_an_exhaustive_initial_domain() {
    let unsatisfiable = |declarations: &mut Value| {
        let law = &mut declarations[1]["payload"];
        law.as_object_mut().expect("law").remove("condition");
        law["response"] = json!({"kind": "predicate",
            "expression": "self.loss_fine_g > 0.001 and self.loss_fine_g < 0.002"});
    };
    let mut sampled = jewelry();
    unsatisfiable(&mut sampled);
    let sampled = &checks(&sampled)[0];
    assert_eq!(sampled.grade, Grade::Unknown);
    assert!(!codes(sampled).contains(&NO_LAWFUL_INITIAL));
    let mut finite = bounded_jewelry();
    unsatisfiable(&mut finite);
    let finite = &checks(&finite)[0];
    assert_eq!(finite.grade, Grade::Proved, "{}", finite.reason);
    assert_eq!(codes(finite), [NO_LAWFUL_INITIAL]);
}

fn ticket(guard: &str) -> Value {
    let entity = json!({"irVersion":"0.1","artifactId":"test.Ticket.entity","kind":"entity",
        "namespace":"test","name":"entity","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],
        "provenance":{"source":"authoring_sdk"},
        "payload":{"entityVersion":"2.0","objectType":{"name":"test.Ticket",
            "identity":[{"name":"primary","properties":["id"]}],
            "properties":[{"id":"id","type":{"kind":"text"}},
                {"id":"urgent","immutableAfterCreate":true,"type":{"kind":"boolean"}},
                {"id":"status","default":"open","type":{"kind":"enum","values":[
                    {"value":"open"},{"value":"closed"},{"value":"archived"}]}}],
            "lifecycles":[{"property":"status","initial":["open"],"terminal":["archived"],
                "transitions":[
                    {"id":"close","from":["open"],"to":"closed","guards":[guard]},
                    {"id":"archive","from":["closed"],"to":"archived"}]}]}}});
    json!([entity])
}

#[test]
fn an_enum_and_boolean_space_is_proved_and_a_seeded_deadlock_is_found() {
    let clean = &checks(&ticket("self.urgent == false or self.urgent == true"))[0];
    assert_eq!(clean.grade, Grade::Proved, "{}", clean.reason);
    assert_eq!(clean.fragment, Some(FINITE_EXHAUSTIVE));
    assert_eq!(clean.rows, 6);
    assert_eq!(clean.reachable, 6);
    assert_eq!(codes(clean), Vec::<&str>::new());

    let stuck = &checks(&ticket("self.urgent == false"))[0];
    assert_eq!(stuck.grade, Grade::Proved, "{}", stuck.reason);
    assert_eq!(stuck.reachable, 4);
    let trap = stuck
        .findings
        .iter()
        .find(|finding| finding.code == crate::lifecycle_soundness::codes::TRAP)
        .expect("the urgent row cannot complete");
    assert_eq!(trap.witness["row"]["urgent"], json!(true));
    assert_eq!(trap.witness["run"], json!([]));

    let dead = &checks(&ticket("self.urgent == true and self.urgent == false"))[0];
    assert!(codes(dead).contains(&DEAD_TRANSITION));
    assert_eq!(
        dead.findings
            .iter()
            .filter(|finding| finding.code == DEAD_STATE)
            .count(),
        2
    );
}

#[test]
fn derived_literals_and_decimals_are_exact() {
    assert_eq!(
        literals("self.a > 10.50 and self.b == 'x\\'y' or self.c3 < 2"),
        (
            vec!["10.50".to_owned(), "2".to_owned()],
            vec!["x'y".to_owned()]
        )
    );
    assert_eq!(coefficient("10.50", 2), Some(1050));
    assert_eq!(coefficient("10.501", 2), None);
    assert_eq!(decimal(-1, 3), "-0.001");
    assert_eq!(decimal(1050, 2), "10.5");
    assert_eq!(decimal(0, 2), "0");
}

#[test]
fn a_deciding_field_that_ordinary_writes_change_is_never_proved_dead() {
    let mut declarations = mutable_jewelry();
    declarations[0]["payload"]["objectType"]["lifecycles"][0]["transitions"][1]["guards"] =
        json!(["self.loss_fine_g > 0 and self.loss_fine_g < 0"]);
    let melt = &checks(&declarations)[0];
    assert_eq!(melt.grade, Grade::Unknown);
    assert_eq!(melt.fragment, None);
    assert_eq!(
        melt.reason,
        "field mutable outside transitions: input_fine_g, loss_fine_g, output_fine_g"
    );
    for code in codes(melt) {
        assert!(
            [
                LAW_REFUSED_TRANSITION,
                crate::lifecycle_soundness::codes::FACT_REFUSED
            ]
            .contains(&code),
            "{code}"
        );
    }
}

#[test]
fn one_meter_bounds_every_phase_and_exhaustion_is_unknown() {
    let pool = pool(&bounded_jewelry());
    let registry = BTreeSet::new();
    let mut phases = BTreeSet::new();
    for units in [0, 1_000, 2_000, 4_000, 8_000, 16_000, 32_000, 64_000] {
        let found = check_lifecycles_within(&pool, &registry, &mut Work::new(units));
        if found[0].grade == Grade::Unknown {
            let reason = &found[0].reason;
            let phase = reason
                .strip_prefix("derived-check work budget exhausted during ")
                .or_else(|| {
                    reason
                        .starts_with("graph construction: ")
                        .then_some("graph compilation")
                })
                .expect("a budget refusal")
                .to_owned();
            assert_eq!(codes(&found[0]), Vec::<&str>::new());
            phases.insert(phase);
        }
    }
    assert!(phases.contains("domain expansion"), "{phases:?}");
    assert!(phases.len() >= 2, "{phases:?}");
    let found = check_lifecycles_within(&pool, &registry, &mut Work::new(WORK));
    assert_eq!(found[0].grade, Grade::Proved, "{}", found[0].reason);
}

#[test]
fn every_chart_draws_on_the_one_allowance() {
    let one = pool(&bounded_jewelry());
    let mut work = Work::new(WORK);
    let alone = check_lifecycles_within(&one, &BTreeSet::new(), &mut work);
    assert_eq!(alone[0].grade, Grade::Proved, "{}", alone[0].reason);
    let spent = WORK.saturating_sub(work.left);
    let mut declarations = bounded_jewelry();
    let mut entity = declarations[0].clone();
    entity["artifactId"] = json!("demo.Melt2.entity");
    entity["payload"]["objectType"]["name"] = json!("demo.Melt2");
    let mut law = declarations[1].clone();
    law["artifactId"] = json!(format!("{}2.law", "demo.fine_mass_conservation"));
    law["dependencies"][0]["artifactId"] = json!("demo.Melt2.entity");
    law["payload"]["id"] = json!("demo.fine_mass_conservation2");
    law["payload"]["subject"] = json!("demo.Melt2");
    law["payload"]["scope"] =
        json!({"objectTypes": ["demo.Melt2"], "root": {"kind": "entity", "id": "demo.Melt2"}});
    let artifacts = declarations.as_array_mut().expect("artifacts");
    artifacts.push(entity);
    artifacts.push(law);
    let both = pool(&declarations);
    let mut tight = Work::new(spent.saturating_add(spent.checked_div(2).unwrap_or(0)));
    let cut = check_lifecycles_within(&both, &BTreeSet::new(), &mut tight);
    assert_eq!(cut.len(), 2);
    assert_eq!(cut[0].grade, Grade::Proved, "{}", cut[0].reason);
    assert_eq!(cut[1].grade, Grade::Unknown);
    let mut ample = Work::new(WORK);
    let full = check_lifecycles_within(&both, &BTreeSet::new(), &mut ample);
    assert_eq!(full[1].grade, Grade::Proved, "{}", full[1].reason);
}

fn approval(set_fields: &Value) -> Value {
    let entity = json!({"irVersion":"0.1","artifactId":"test.Order.entity","kind":"entity",
        "namespace":"test","name":"entity","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],
        "provenance":{"source":"authoring_sdk"},
        "payload":{"entityVersion":"2.0","objectType":{"name":"test.Order",
            "identity":[{"name":"primary","properties":["id"]}],
            "properties":[{"id":"id","type":{"kind":"text"}},
                {"id":"ready","type":{"kind":"boolean"}},
                {"id":"status","default":"draft","type":{"kind":"enum","values":[
                    {"value":"draft"},{"value":"approved"}]}}],
            "lifecycles":[{"property":"status","initial":["draft"],"terminal":["approved"],
                "transitions":[{"id":"approve","from":["draft"],"to":"approved"}]}]}}});
    let law = json!({"irVersion":"0.1","artifactId":"test.Order.ready.law","kind":"law",
        "namespace":"test","name":"law","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},
        "dependencies":[{"artifactId":"test.Order.entity","kind":"entity","required":true,"version":"0.1.0"}],
        "provenance":{"source":"authoring_sdk"},
        "payload":{"lawVersion":"0.1","id":"test.approved_is_ready","owner":"test.controls",
            "severity":"error","rationale":"Approved orders are ready.",
            "provenance":{"source":"authoring_sdk"},
            "scope":{"root":{"kind":"entity","id":"test.Order"},"objectTypes":["test.Order"]},
            "subject":"test.Order","modality":{"kind":"always"},
            "condition":"self.status == 'approved'",
            "response":{"kind":"predicate","expression":"self.ready == true"}}});
    let mut effect = json!({"kind":"fire_transition","objectIdField":"id","objectKind":"test.Order",
        "entityArtifactId":"test.Order.entity","entityArtifactVersion":"0.1.0",
        "lifecycle":"status","transition":"approve"});
    if let Some(fields) = set_fields.as_object().filter(|fields| !fields.is_empty()) {
        effect["setFields"] = json!(fields);
    }
    let action = json!({"irVersion":"0.1","artifactId":"test.Order.approve.action","kind":"action",
        "namespace":"test","name":"action","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},
        "dependencies":[{"artifactId":"test.Order.entity","kind":"entity","required":true,"version":"0.1.0"}],
        "provenance":{"source":"authoring_sdk"},
        "payload":{"actionId":"test.approve","scopeRequired":["orgId","environmentId"],
            "idempotent":true,"ledgered":true,
            "inputSchema":{"type":"object","additionalProperties":false,
                "properties":{"id":{"type":"string"},"ready":{"type":"boolean"}},"required":["id"]},
            "outputSchema":{"type":"object","additionalProperties":false,
                "properties":{"id":{"type":"string"}},"required":["id"]},
            "derive":[],"preconditions":[],
            "writes":[{"entityKind":"test.Order","change":"modified"}],
            "effectProgram":effect}});
    json!([entity, law, action])
}

#[test]
fn a_refusal_is_published_only_when_the_replay_is_the_whole_post_state() {
    let status_only = &checks(&approval(&json!({})))[0];
    assert!(
        codes(status_only).contains(&LAW_REFUSED_TRANSITION),
        "{:?}",
        codes(status_only)
    );
    let patched = &checks(&approval(&json!({"ready": "ready"})))[0];
    assert!(
        !codes(patched).contains(&LAW_REFUSED_TRANSITION),
        "{:?}",
        codes(patched)
    );
}
