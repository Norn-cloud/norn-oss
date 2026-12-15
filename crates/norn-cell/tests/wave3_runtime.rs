use crate::hegel_support::{TestCase, cases, draw};
use std::collections::BTreeMap;

use crate::common::action_call_type as action_call_object_type;
use norn_cell::{HostStore, Model, SqliteCell};
use norn_ir::{ActionInputDerivation, ActionRoot, ArtifactEnvelope, ObjectTypeDef, RuntimeObject};
use norn_kernel::{
    ActionOutcome, CellCommit, CellHost, CommitError, FactEvent, FactKey, FactMutation,
    FactVersion, FactWrite, LogicalTime, TypeCatalog, commit_action,
};
use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};

use super::common::AllowAll;
use super::governed_create::action_request;
use super::quantity_support;

type Cell = SqliteCell<FactEvent, RuntimeObject, RuntimeObject>;
type Commit = CellCommit<FactEvent, RuntimeObject, RuntimeObject>;
type TestResult = Result<(), Box<dyn std::error::Error>>;
const FIXTURE: &str = include_str!("fixtures/wave3-runtime.json");

fn dec<T: DeserializeOwned>(v: &Json) -> Result<T, serde_json::Error> {
    serde_json::from_value(v.clone())
}

fn put(ty: &str, id: &str, v: &Json) -> Result<Commit, serde_json::Error> {
    let mut c = CellCommit::empty();
    let mutation = FactMutation::Put { values: dec(v)? };
    c.writes.push(FactWrite {
        key: FactKey::new(ty, id),
        expected: FactVersion(0),
        mutation,
    });
    Ok(c)
}

fn open(m: Model) -> Result<Cell, Box<dyn std::error::Error>> {
    let store = HostStore::open_in_memory(m)?;
    Ok(Cell::new(store, "org_demo/dev", |_| BTreeMap::new())?)
}

#[allow(clippy::indexing_slicing, clippy::expect_used, reason = "test helper")]
fn law_and_lint_cases(root: &Json, defs: &[ObjectTypeDef], tc: &TestCase) -> TestResult {
    let sets: Vec<ArtifactEnvelope> = dec(&root["settings"])?;
    let [s25, s26, sdup] = sets.as_slice() else {
        return Err("3 settings".into());
    };
    let law_raw = &root["lawBase"];
    let law: ArtifactEnvelope = dec(law_raw)?;
    let ents: Vec<ArtifactEnvelope> = defs
        .iter()
        .map(|d| {
            let mut e = law_raw.clone();
            e["artifactId"] = json!(format!("{}.entity", d.name.as_str()));
            (e["kind"], e["name"]) = (json!("entity"), json!(d.name.as_str()));
            e["payload"] = json!({"entityVersion": "2.0", "objectType": d});
            dec(&e)
        })
        .collect::<Result<_, _>>()?;
    let all = [ents.clone(), vec![s25.clone(), s26.clone(), law.clone()]].concat();
    let model = Model::from_definitions(defs, &[])?.with_governing_laws(&all)?;
    assert_eq!(model.setting_artifacts().len(), 2);
    let mut cell = open(model)?;
    let (low, mid, high) = (draw(tc, 0u8..=20), draw(tc, 21u8..=30), draw(tc, 31u8..=45));
    let rate = |c: u8| serde_json::from_str::<Json>(&format!("0.{c:02}"));
    for (id, d, c, ok) in [
        ("low_2025", "2025-06-15", low, true),
        ("mid_2025", "2025-06-15", mid, false),
        ("mid_2026", "2026-06-15", mid, true),
        ("high_2026", "2026-06-15", high, false),
        ("missing_2024", "2024-06-15", low, false),
    ] {
        let row = json!({"id": id, "status": "draft", "effective_date": d, "rate": rate(c)?});
        assert_eq!(cell.commit(put("w3.Order", id, &row)?).is_ok(), ok, "{id}");
    }
    let amb = draw(tc, "ambig-[a-z]{1,16}");
    let ambig = [ents.clone(), vec![s26.clone(), sdup.clone(), law]].concat();
    let mut c2 = open(Model::from_definitions(defs, &[])?.with_governing_laws(&ambig)?)?;
    let r = json!({"id": &amb, "status": "draft", "effective_date": "2026-06-15", "rate": 0.10});
    assert!(matches!(
        c2.commit(put("w3.Order", &amb, &r)?),
        Err(CommitError::Law { .. })
    ));
    let base = &law_raw["payload"]["response"]["expression"];
    let mk = |v: &str, op: &str| {
        let mut e = base.clone();
        e["body"]["lets"][1] = json!({"id":1,"ty":{"kind":"decimal","scale":2,"lo":v,"hi":v},"op":{"kind":"const","value":{"kind":"decimal","value":v}}});
        e["body"]["lets"][2]["op"]["fun"] = json!(op);
        e
    };
    let interior = format!("0.{:02}", draw(tc, 1u8..=99));
    for (with_s, expr, warn) in [
        (false, mk(&interior, "le"), true),
        (false, mk("0.00", "ge"), false),
        (false, mk("100.00", "le"), false),
        (true, base.clone(), false),
    ] {
        let mut raw = law_raw.clone();
        raw["payload"]["response"]["expression"] = expr.clone();
        if !with_s {
            raw["payload"]
                .as_object_mut()
                .ok_or("obj")?
                .remove("settings");
        }
        let mut arts = ents.clone();
        arts.push(dec(&raw)?);
        let inp = norn_checker::lint::LintInput {
            artifacts: &arts,
            base: &[],
            coverage: &[],
        };
        let hit = norn_checker::lint::lint_artifact_set(&inp)
            .iter()
            .any(|f| f.code.as_str() == "ontology.lint.law_magic_constant");
        assert_eq!(hit, warn, "{expr}");
    }
    Ok(())
}

#[allow(clippy::indexing_slicing, clippy::expect_used, reason = "test helper")]
fn action_cases(root: &Json, mut defs: Vec<ObjectTypeDef>, tc: &TestCase) -> TestResult {
    defs.push(action_call_object_type());
    let mut cell = open(Model::from_definitions(&defs, &[])?)?;
    let catalog = TypeCatalog::new(&defs);
    for (ty, id, v) in dec::<Vec<(String, String, Json)>>(&root["seeds"])? {
        cell.commit(put(&ty, &id, &v)?)?;
    }
    let run = |c: &mut Cell, a: &ActionRoot, aid: &str, k: &str, ms: u64, v: &Json| {
        let t = LogicalTime::from_millis(ms);
        let req = action_request(
            a,
            (aid, "1.0.0"),
            ("u1", "org_demo/dev"),
            k,
            t,
            dec(v).expect("i"),
        );
        commit_action(c, &catalog, &req, &AllowAll).map_err(|err| format!("{err:?}"))
    };
    let tag_act: ActionRoot = dec(&root["tagAction"])?;
    let over: Vec<String> = (0..16).map(|i| format!("x{i}")).collect();
    let t_ok = vec!["t2".into(), "t2".into(), "t3".into()];
    for (oid, k, ex, ok, n) in [
        ("o1", "tag-ok", t_ok, true, 3),
        ("o2", "tag-over", over, false, 0),
    ] {
        let inp = json!({"order_id": oid, "primary_tag": "t1", "extra_tags": ex});
        let res = run(&mut cell, &tag_act, "w3.order.tag.action", k, 1_000, &inp);
        assert_eq!(res.is_ok(), ok, "{k}");
        if ok {
            let ls = cell.owner().read().links("main", "w3.Order", "tags", oid)?;
            assert_eq!(ls.len(), n);
        }
    }
    for (k, mut req) in [
        ("define", quantity_support::define()),
        ("fund", quantity_support::post(0, "fund", "fund", 100)),
    ] {
        req.balance_versions = cell
            .owner()
            .read()
            .quantity_balance_versions("main", &req)?;
        cell.commit_with_partition_postings(CellCommit::empty(), &[req], k)?;
    }
    let occ: ActionRoot = dec(&root["autoOccAction"])?;
    let pid_act = "w3.order.create_and_post.action";
    let (qa, qb) = (
        draw(tc, 1u8..=20).to_string(),
        draw(tc, 1u8..=20).to_string(),
    );
    for (id, k, q, rep) in [
        ("ord-1", "k-1", qa.as_str(), false),
        ("ord-1", "k-1", qa.as_str(), true),
        ("ord-2", "k-2", qb.as_str(), false),
    ] {
        let inp = json!({"id": id, "status": "draft", "effective_date": "2026-06-01", "rate": "0.10", "qty": q});
        let out = run(&mut cell, &occ, pid_act, k, 2_000, &inp)?;
        assert_eq!(matches!(out, ActionOutcome::Replayed { .. }), rep, "{k}");
    }
    for (id, k, r, exp_bv) in [
        ("ord-auto-1", "post-auto-1", "10.00", false),
        ("ord-expl-1", "post-expl-1", "15.00", true),
    ] {
        let mut raw = root["derivedPostAction"].clone();
        raw["inputSchema"]["properties"]["rate"]["nornType"]["scale"] = json!(0);
        let pid = format!("post-{id}");
        let mut inp = json!({"id": id, "status": "draft", "effective_date": "2026-06-01", "rate": r, "posting_id": pid});
        if exp_bv {
            raw["inputSchema"]["properties"]["balanceVersions"] = root["bvSchema"].clone();
            raw["inputSchema"]["required"]
                .as_array_mut()
                .ok_or("req")?
                .push(json!("balanceVersions"));
            raw["quantityEffect"]["balanceVersionsField"] = json!("balanceVersions");
            let qreq = quantity_support::post(0, &pid, "ship", 15);
            let bv = cell
                .owner()
                .read()
                .quantity_balance_versions("main", &qreq)?;
            inp["balanceVersions"] = serde_json::to_value(bv)?;
        }
        let mut act: ActionRoot = dec(&raw)?;
        act.derive = vec![ActionInputDerivation {
            field: "$nornLedgerAmount0".to_owned(),
            expression: norn_ir::action::decimal_to_unscaled_core("rate", 0),
            input_required: false,
        }];
        let out = run(&mut cell, &act, pid_act, k, 3_000, &inp)?;
        assert!(matches!(out, ActionOutcome::Committed { .. }), "{k}");
        let stored = cell.load(&FactKey::new("w3.Order", id))?;
        let vals = stored.values.as_ref().ok_or("vals")?;
        for s in ["$nornLedgerAmount0", "posting_id", "balanceVersions"] {
            assert!(!vals.contains_key(s), "{k} leaked {s}");
        }
    }
    Ok(())
}

#[hegel::test(cases(6))]
fn wave3_spec_eq_app_runtime_end_to_end(tc: TestCase) {
    let run = || -> TestResult {
        let root: Json = serde_json::from_str(FIXTURE)?;
        let defs: Vec<ObjectTypeDef> = dec(&root["objectTypes"])?;
        law_and_lint_cases(&root, &defs, &tc)?;
        action_cases(&root, defs, &tc)
    };
    run().unwrap_or_else(|error| panic!("{error}"));
}
