use super::*;
use crate::lifecycle_soundness::codes::{FACT_REFUSED, TRAP};
use crate::obligations::lifecycle_tests::{jewelry, units};

fn measured(bounded: bool) -> Value {
    let mut declarations = jewelry(true);
    let properties = &mut declarations[0]["payload"]["objectType"]["properties"];
    for field in properties.as_array_mut().expect("properties") {
        if field["id"]
            .as_str()
            .is_some_and(|id| id.ends_with("_fine_g"))
        {
            field["immutableAfterCreate"] = json!(true);
            if bounded {
                field["constraints"] = json!({"min": "0", "max": "0.005"});
            }
        }
    }
    declarations
}

const GUARDS: &str = include_str!("../../../tests/fixtures/lifecycle-typed-guards.json");
fn guard_program(name: &str) -> Value {
    serde_json::from_str::<Value>(GUARDS).expect("guards")["guards"][name].clone()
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

fn finding<'a>(check: &'a LifecycleCheck, code: &str) -> &'a DerivedFinding {
    check
        .findings
        .iter()
        .find(|f| f.code == code)
        .expect("finding")
}

fn codes(check: &LifecycleCheck) -> Vec<&'static str> {
    check.findings.iter().map(|finding| finding.code).collect()
}

#[test]
fn a_sampled_domain_publishes_only_replayed_existential_findings() {
    let found = checks(&measured(false));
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
    assert_eq!(
        refused.witness["trace"],
        "demo.Melt.status — measure → approve → post"
    );
    let inventory = &melt.to_json()["inventory"];
    assert_eq!(inventory["method"], "sampled");
    assert_eq!(inventory["laws"][0]["refused"], 20);
    assert_eq!(inventory["transitions"][2]["accepted"], 7);
    assert_eq!(found, checks(&measured(false)), "deterministic");
}
#[test]
fn malformed_law_keeps_valid_identities_without_exploring() {
    let mut source = measured(false);
    let original = checks(&source)[0].inventory_json();
    source[1]["payload"]["id"] = json!("demo.renamed");
    let renamed = checks(&source)[0].inventory_json();
    assert_ne!(original["laws"][0]["id"], renamed["laws"][0]["id"]);
    assert_eq!(original["transitions"], renamed["transitions"]);
    let mut second = source[1].clone();
    second["artifactId"] = json!("second.law");
    second["payload"]["id"] = json!("demo.second");
    let mut malformed = source[1].clone();
    malformed["artifactId"] = json!("broken.law");
    malformed["payload"]["response"] = json!({"kind":"predicate"});
    source.as_array_mut().expect("artifacts").push(second);
    for position in [1, 2, 3] {
        let mut cases = source.clone();
        let artifacts = cases.as_array_mut().expect("artifacts");
        artifacts.insert(position, malformed.clone());
        let check = &checks(&cases)[0];
        assert_eq!(check.grade, Grade::Unknown);
        assert_eq!(check.reason, "a law payload does not decode");
        assert_eq!(check.findings, Vec::<DerivedFinding>::new());
        let inventory = check.inventory_json();
        assert_eq!(inventory["laws"][0]["id"], renamed["laws"][0]["id"]);
        assert_eq!(inventory["laws"][1]["member"], "demo.second");
        let laws = inventory["laws"].as_array().expect("laws");
        assert_eq!(laws.len(), 2);
        assert!(laws.iter().all(|law| law["refused"].is_null()));
        assert_eq!(inventory["transitions"][2]["result"], "unknown");
        assert!(inventory["limits"]["exploration"].is_null());
    }
}

#[test]
fn a_bounded_finite_domain_is_proved_and_a_seeded_dead_guard_is_found() {
    let clean = &checks(&measured(true))[0];
    assert_eq!(clean.grade, Grade::Proved, "{}", clean.reason);
    assert_eq!(clean.fragment, Some(FINITE_EXHAUSTIVE));
    assert_eq!(
        clean.domains["loss_fine_g"],
        ["0", "0.001", "0.002", "0.003", "0.004", "0.005"]
    );
    let mut declarations = measured(true);
    let transitions = &mut declarations[0]["payload"]["objectType"]["lifecycles"][0]["transitions"];
    transitions[1]["guards"] = json!([guard_program("loss-positive-and-less-zero")]);
    let melt = &checks(&declarations)[0];
    assert_eq!(melt.grade, Grade::Proved, "{}", melt.reason);
    let dead: Vec<&str> = melt
        .findings
        .iter()
        .filter(|finding| finding.code == DEAD_STATE)
        .map(|finding| finding.witness["state"].as_str().expect("state"))
        .collect();
    assert_eq!(dead, ["approved", "posted"]);
    let transition = finding(melt, DEAD_TRANSITION);
    assert!(transition.message.contains("`approve`"));
    assert_eq!(transition.witness["run"], json!(["measure"]));
    assert_eq!(transition.witness["row"]["loss_fine_g"], json!("0"));
}

#[test]
fn no_lawful_initial_is_published_only_after_an_exhaustive_initial_domain() {
    for (bounded, grade) in [(false, Grade::Unknown), (true, Grade::Proved)] {
        let mut declarations = measured(bounded);
        let law = &mut declarations[1]["payload"];
        law.as_object_mut().expect("law").remove("condition");
        let q3 = json!({"kind":"quantity","amount":{"scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"unit":{"code":"g","system":"ucum"}});
        law["response"] = json!({"kind":"predicate","expression":{"params":[],"body":{"lets":[{"id":0,"ty":q3,"op":{"kind":"read","path":{"alias":"self","property":"loss_fine_g"}}},{"id":1,"ty":q3,"op":{"kind":"const","value":{"kind":"decimal","value":"0.001"}}},{"id":2,"ty":q3,"op":{"kind":"const","value":{"kind":"decimal","value":"0.002"}}},{"id":3,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"lt","lhs":0,"rhs":2}},{"id":5,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":3,"rhs":4}}],"result":5}}});
        let check = &checks(&declarations)[0];
        assert_eq!(check.grade, grade, "{}", check.reason);
        if bounded {
            assert_eq!(codes(check), [NO_LAWFUL_INITIAL]);
        } else {
            assert!(!codes(check).contains(&NO_LAWFUL_INITIAL));
        }
    }
}
fn ticket(guard: &Value) -> Value {
    let mut entity: Value = serde_json::from_str(
        r#"{"irVersion":"0.1","artifactId":"test.Ticket.entity","kind":"entity","namespace":"test","name":"entity","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"test.Ticket","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"urgent","immutableAfterCreate":true,"type":{"kind":"boolean"}},{"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"},{"value":"archived"}]}}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["archived"],"transitions":[{"id":"close","from":["open"],"to":"closed","guards":[]},{"id":"archive","from":["closed"],"to":"archived"}]}]}}}"#,
    )
    .expect("ticket");
    entity["payload"]["objectType"]["lifecycles"][0]["transitions"][0]["guards"] = json!([guard]);
    json!([entity])
}

#[test]
fn transition_inventory_tracks_all_boolean_guards_independently_of_order_and_revision() {
    let mut ids = BTreeSet::new();
    for (guard, count, trapped) in [
        ("urgent-true-and-false", 0, None),
        ("urgent-true", 1, Some(false)),
        ("urgent-false", 1, Some(true)),
        ("urgent-false-or-true", 2, None),
    ] {
        let mut declarations = ticket(&guard_program(guard));
        let check = &checks(&declarations)[0];
        assert_eq!(check.grade, Grade::Proved, "{}", check.reason);
        assert_eq!(check.fragment, Some(FINITE_EXHAUSTIVE));
        assert_eq!((check.rows, check.reachable), (6, 2 + 2 * count));
        let findings = codes(check);
        if let Some(urgent) = trapped {
            let trap = finding(check, TRAP);
            assert_eq!(trap.witness["row"]["urgent"], urgent);
            assert_eq!(trap.witness["run"], json!([]));
        } else if count == 0 {
            assert!(findings.contains(&DEAD_TRANSITION));
            assert_eq!(findings.iter().filter(|&&c| c == DEAD_STATE).count(), 2);
        } else {
            assert_eq!(findings, Vec::<&str>::new());
        }
        let inventory = check.inventory_json();
        declarations[0]["version"] = json!("0.2.0");
        declarations[0]["payload"]["objectType"]["lifecycles"][0]["transitions"]
            .as_array_mut()
            .expect("steps")
            .reverse();
        let other = checks(&declarations)[0].inventory_json();
        assert_eq!(other["revision"], "0.2.0");
        assert_eq!(inventory["transitions"], other["transitions"]);
        let result = if count == 0 {
            "unreachable"
        } else {
            "witnessed"
        };
        for entry in inventory["transitions"].as_array().expect("inventory") {
            ids.insert(entry["id"].to_string());
            assert_eq!(entry["accepted"], count);
            assert_eq!(entry["result"], result);
        }
    }
    assert_eq!(ids.len(), 2);
}

#[test]
fn terminal_identity_survives_unknown_and_only_exhaustive_misses_are_unreachable() {
    let mut declarations = ticket(&guard_program("urgent-true"));
    let id = json!([
        "lifecycle_terminal_reachability",
        ["test.Ticket", "status"],
        "archived"
    ]);
    let inventory = checks(&declarations)[0].inventory_json();
    assert_eq!(
        inventory["terminals"],
        json!([{"id":id,"terminal":"archived","result":"witnessed"}])
    );
    declarations[0]["version"] = json!("0.2.0");
    let object = &mut declarations[0]["payload"]["objectType"];
    object["lifecycles"][0]["transitions"][0]["guards"] =
        json!([guard_program("urgent-true-and-false")]);
    for (immutable, units, expected) in [
        (true, WORK, "unreachable"),
        (false, WORK, "unknown"),
        (true, 0, "unknown"),
    ] {
        declarations[0]["payload"]["objectType"]["properties"][1]["immutableAfterCreate"] =
            json!(immutable);
        let found = check_lifecycles_within(
            &pool(&declarations),
            &BTreeSet::new(),
            &mut Work::new(units),
        );
        let terminal = &found[0].inventory_json()["terminals"][0];
        assert_eq!(terminal["id"], id);
        assert_eq!(terminal["result"], expected);
    }
}

#[test]
fn shortest_refusal_ignores_row_order() {
    let mut declarations = measured(false);
    let object = &mut declarations[0]["payload"]["objectType"];
    object["properties"][4]["type"]["values"]
        .as_array_mut()
        .expect("states")
        .reverse();
    for (state, trace) in [
        ("draft", "demo.Melt.status — post"),
        ("measured", "demo.Melt.status — measure → post"),
    ] {
        declarations[0]["payload"]["objectType"]["lifecycles"][0]["transitions"][3]["from"] =
            json!(["approved", state]);
        let check = &checks(&declarations)[0];
        let post = finding(check, LAW_REFUSED_TRANSITION);
        assert_eq!(post.witness["trace"], trace);
        assert_eq!(post.witness["row"]["status"], state);
    }
}

#[test]
fn derived_literals_and_decimals_are_exact() {
    let prog: norn_ir::v2::core::CoreProgram = serde_json::from_value(json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"10.50","hi":"10.50"},"op":{"kind":"const","value":{"kind":"decimal","value":"10.50"}}},{"id":1,"ty":{"kind":"text","maxBytes":8},"op":{"kind":"const","value":{"kind":"text","value":"x'y"}}},{"id":2,"ty":{"kind":"int","lo":2,"hi":2},"op":{"kind":"const","value":{"kind":"int","value":2}}}],"result":2}})).expect("prog");
    let (numbers, strings) = crate::law_core::extract_literals(&prog);
    assert_eq!(numbers, ["10.50", "2"]);
    assert_eq!(strings, ["x'y"]);
    assert_eq!(coefficient("10.50", 2), Some(1050));
    assert_eq!(coefficient("10.501", 2), None);
    assert_eq!(decimal(-1, 3), "-0.001");
    assert_eq!(decimal(1050, 2), "10.5");
    assert_eq!(decimal(0, 2), "0");
}

#[test]
fn a_deciding_field_that_ordinary_writes_change_is_never_proved_dead() {
    let mut declarations = jewelry(true);
    declarations[0]["payload"]["objectType"]["lifecycles"][0]["transitions"][1]["guards"] =
        json!([guard_program("loss-positive-and-less-zero")]);
    let melt = &checks(&declarations)[0];
    assert_eq!(melt.grade, Grade::Unknown);
    assert_eq!(melt.fragment, None);
    assert_eq!(
        melt.reason,
        "field mutable outside transitions: input_fine_g, loss_fine_g, output_fine_g"
    );
    let allowed = [LAW_REFUSED_TRANSITION, FACT_REFUSED];
    for code in codes(melt) {
        assert!(allowed.contains(&code), "{code}");
    }
}

#[test]
fn one_meter_bounds_every_phase_and_exhaustion_is_unknown() {
    let pool = pool(&measured(true));
    let registry = BTreeSet::new();
    let mut phases = BTreeSet::new();
    for units in [0, 1_000, 2_000, 4_000, 8_000, 16_000, 32_000, 64_000] {
        let found = check_lifecycles_within(&pool, &registry, &mut Work::new(units));
        let limits = &found[0].inventory_json()["limits"];
        assert_eq!(limits["defaultSharedWork"], WORK);
        assert_eq!(limits["sharedWork"], units);
        assert_eq!(limits["availableWork"], units);
        if found[0].grade == Grade::Unknown {
            let reason = &found[0].reason;
            let prefix = "derived-check work budget exhausted during ";
            let phase = if reason.starts_with("graph construction: ") {
                "graph compilation"
            } else {
                reason.strip_prefix(prefix).expect("a budget refusal")
            };
            assert_eq!(codes(&found[0]), Vec::<&str>::new());
            let inventory = &found[0].to_json()["inventory"];
            assert_eq!(inventory["transitions"][2]["result"], "unknown");
            assert!(inventory["laws"][0]["refused"].is_null());
            phases.insert(phase.to_owned());
        }
    }
    let small = self::pool(&ticket(&guard_program("urgent-true")));
    let custom = check_lifecycles_within(&small, &registry, &mut Work::new(10_000));
    let limits = &custom[0].inventory_json()["limits"];
    assert_eq!(limits["defaultExploration"]["maxSteps"], BUDGET.max_steps);
    let cap = limits["exploration"]["maxSteps"]
        .as_u64()
        .expect("actual cap");
    assert!(cap < 10_000);
    assert!(phases.contains("domain expansion"), "{phases:?}");
    assert!(phases.len() >= 2, "{phases:?}");
    let found = check_lifecycles_within(&pool, &registry, &mut Work::new(WORK));
    assert_eq!(found[0].grade, Grade::Proved, "{}", found[0].reason);
}

#[test]
fn every_chart_draws_on_the_one_allowance() {
    let one = pool(&measured(true));
    let mut work = Work::new(WORK);
    let alone = check_lifecycles_within(&one, &BTreeSet::new(), &mut work);
    assert_eq!(alone[0].grade, Grade::Proved, "{}", alone[0].reason);
    let spent = WORK.saturating_sub(work.left);
    let mut declarations = measured(true);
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
    let second = &cut[1].inventory_json()["limits"];
    assert_eq!(second["sharedWork"], tight.limit);
    assert_eq!(second["availableWork"], tight.limit.saturating_sub(spent));
    assert_eq!(cut[0].grade, Grade::Proved, "{}", cut[0].reason);
    assert_eq!(cut[1].grade, Grade::Unknown);
    let mut ample = Work::new(WORK);
    let full = check_lifecycles_within(&both, &BTreeSet::new(), &mut ample);
    assert_eq!(full[1].grade, Grade::Proved, "{}", full[1].reason);
}

fn approval(set_fields: &Value) -> Value {
    let mut bundle: Value = serde_json::from_str(
        r#"[{"irVersion":"0.1","artifactId":"test.Order.entity","kind":"entity","namespace":"test","name":"entity","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"test.Order","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"ready","type":{"kind":"boolean"}},{"id":"status","default":"draft","type":{"kind":"enum","values":[{"value":"draft"},{"value":"approved"}]}}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["approved"],"transitions":[{"id":"approve","from":["draft"],"to":"approved"}]}]}}},{"irVersion":"0.1","artifactId":"test.Order.ready.law","kind":"law","namespace":"test","name":"law","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"test.Order.entity","kind":"entity","required":true,"version":"0.1.0"}],"provenance":{"source":"authoring_sdk"},"payload":{"lawVersion":"0.1","id":"test.approved_is_ready","owner":"test.controls","severity":"error","rationale":"Approved orders are ready.","provenance":{"source":"authoring_sdk"},"scope":{"root":{"kind":"entity","id":"test.Order"},"objectTypes":["test.Order"]},"subject":"test.Order","modality":{"kind":"always"},"condition":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"enum","values":["draft","approved"]},"op":{"kind":"read","path":{"alias":"self","property":"status"}}},{"id":1,"ty":{"kind":"enum","values":["approved"]},"op":{"kind":"const","value":{"kind":"enum","value":"approved"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}},"response":{"kind":"predicate","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"self","property":"ready"}}}],"result":0}}}}},{"irVersion":"0.1","artifactId":"test.Order.approve.action","kind":"action","namespace":"test","name":"action","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"test.Order.entity","kind":"entity","required":true,"version":"0.1.0"}],"provenance":{"source":"authoring_sdk"},"payload":{"actionId":"test.approve","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"},"ready":{"type":"boolean"}},"required":["id"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"}},"required":["id"]},"derive":[],"preconditions":[],"writes":[{"entityKind":"test.Order","change":"modified"}],"effectProgram":{"kind":"fire_transition","objectIdField":"id","objectKind":"test.Order","entityArtifactId":"test.Order.entity","entityArtifactVersion":"0.1.0","lifecycle":"status","transition":"approve"}}}]"#,
    )
    .expect("approval bundle");
    if let Some(fields) = set_fields.as_object().filter(|fields| !fields.is_empty()) {
        bundle[2]["payload"]["effectProgram"]["setFields"] = json!(fields);
    }
    bundle
}

#[test]
fn a_refusal_is_published_only_when_the_replay_is_the_whole_post_state() {
    for (patch, expected) in [(json!({}), true), (json!({"ready":"ready"}), false)] {
        let findings = codes(&checks(&approval(&patch))[0]);
        let refused = findings.contains(&LAW_REFUSED_TRANSITION);
        assert_eq!(refused, expected, "{findings:?}");
    }
}
