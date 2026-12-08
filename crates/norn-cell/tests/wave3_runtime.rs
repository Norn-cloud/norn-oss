//! Wave 3 end-to-end runtime tests: effective-dated law settings, `createLinks`
//! (`fire_transition` + `to: "many"` + `targetIdsField`), and Auto-OCC `balanceVersions`.

use std::collections::BTreeMap;

use norn_cell::{CellStore, Model, SqliteCell};
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeDef, RuntimeObject};
use norn_kernel::{
    ActionOutcome, CellCommit, CellHost, CommitError, FactEvent, FactKey, FactMutation,
    FactVersion, FactWrite, LogicalTime, TypeCatalog, commit_action,
};
use norn_testkit::pack_mbt::action_call_object_type;
use serde_json::{Value as Json, json};

use super::common::AllowAll;
use super::governed_create::action_request;
use super::quantity_support;

type Cell = SqliteCell<FactEvent, RuntimeObject, RuntimeObject>;
type TestResult = Result<(), Box<dyn std::error::Error>>;
const FIXTURE: &str = include_str!("fixtures/wave3-runtime.json");

fn put(
    ty: &str,
    id: &str,
    vals: Json,
) -> Result<CellCommit<FactEvent, RuntimeObject, RuntimeObject>, serde_json::Error> {
    let mut c = CellCommit::empty();
    c.writes.push(FactWrite {
        key: FactKey::new(ty, id),
        expected: FactVersion(0),
        mutation: FactMutation::Put {
            values: serde_json::from_value(vals)?,
        },
    });
    Ok(c)
}

fn open_mem(model: Model) -> Result<Cell, Box<dyn std::error::Error>> {
    let store = CellStore::open_in_memory(model)?;
    Ok(Cell::new(store, "org_demo/dev", |_| BTreeMap::new())?)
}

#[test]
fn wave3_spec_eq_app_runtime_end_to_end() -> TestResult {
    let root: Json = serde_json::from_str(FIXTURE)?;
    let mut defs: Vec<ObjectTypeDef> = serde_json::from_value(root["objectTypes"].clone())?;
    let sets: Vec<ArtifactEnvelope> = serde_json::from_value(root["settings"].clone())?;
    let [s2025, s2026, sdup] = sets.as_slice() else {
        return Err("expected 3 settings".into());
    };
    let law_raw = root["lawBase"].clone();
    let law: ArtifactEnvelope = serde_json::from_value(law_raw.clone())?;
    let entities: Vec<ArtifactEnvelope> = defs
        .iter()
        .map(|d| {
            let mut env = law_raw.clone();
            env["artifactId"] = json!(format!("{}.entity", d.name.as_str()));
            env["kind"] = json!("entity");
            env["name"] = json!(d.name.as_str());
            env["payload"] = json!({"entityVersion": "2.0", "objectType": d});
            serde_json::from_value(env)
        })
        .collect::<Result<_, _>>()?;

    let all = [
        entities.clone(),
        vec![s2025.clone(), s2026.clone(), law.clone()],
    ]
    .concat();
    let model = Model::from_definitions(&defs, &[])?.with_governing_laws(&all)?;
    assert_eq!(model.setting_artifacts().len(), 2);
    let mut cell = open_mem(model)?;
    let law_cases: Vec<(String, String, Json, bool)> =
        serde_json::from_value(root["lawCases"].clone())?;
    for (id, date, rate, ok) in law_cases {
        let row = json!({"id": id, "status": "draft", "effective_date": date, "rate": rate});
        assert_eq!(cell.commit(put("w3.Order", &id, row)?).is_ok(), ok, "{id}");
    }
    let ambig = [entities.clone(), vec![s2026.clone(), sdup.clone(), law]].concat();
    let mut c2 = open_mem(Model::from_definitions(&defs, &[])?.with_governing_laws(&ambig)?)?;
    let row =
        json!({"id": "ambig", "status": "draft", "effective_date": "2026-06-15", "rate": 0.10});
    assert!(matches!(
        c2.commit(put("w3.Order", "ambig", row)?),
        Err(CommitError::Law { .. })
    ));
    let lint_cases: Vec<(bool, String, bool)> = serde_json::from_value(root["lintCases"].clone())?;
    for (with_s, expr, warn) in lint_cases {
        let mut raw = law_raw.clone();
        raw["payload"]["response"]["expression"] = json!(expr);
        if !with_s {
            raw["payload"]
                .as_object_mut()
                .ok_or("obj")?
                .remove("settings");
        }
        let mut arts = entities.clone();
        arts.push(serde_json::from_value(raw)?);
        let findings = norn_checker::lint::lint_artifact_set(&norn_checker::lint::LintInput {
            artifacts: &arts,
            base: &[],
            coverage: &[],
        });
        let hit = findings
            .iter()
            .any(|f| f.code.as_str() == "ontology.lint.law_magic_constant");
        assert_eq!(hit, warn, "{expr}");
    }

    defs.push(action_call_object_type());
    let mut cell = open_mem(Model::from_definitions(&defs, &[])?)?;
    let catalog = TypeCatalog::new(&defs);
    let seeds: Vec<(String, String, Json)> = serde_json::from_value(root["seeds"].clone())?;
    for (ty, id, vals) in seeds {
        cell.commit(put(&ty, &id, vals)?)?;
    }
    let tag_act: ActionRoot = serde_json::from_value(root["tagAction"].clone())?;
    let over: Vec<String> = (0..16).map(|i| format!("x{i}")).collect();
    for (oid, idem, extras, ok, want) in [
        (
            "o1",
            "tag-ok",
            vec!["t2".into(), "t2".into(), "t3".into()],
            true,
            3,
        ),
        ("o2", "tag-over", over, false, 0),
    ] {
        let inp: RuntimeObject = serde_json::from_value(
            json!({"order_id": oid, "primary_tag": "t1", "extra_tags": extras}),
        )?;
        let req = action_request(
            &tag_act,
            ("w3.order.tag.action", "1.0.0"),
            ("u1", "org_demo/dev"),
            idem,
            LogicalTime::from_millis(1_000),
            inp,
        );
        assert_eq!(
            commit_action(&mut cell, &catalog, &req, &AllowAll).is_ok(),
            ok,
            "{idem}"
        );
        if ok {
            let links = cell.store().read().links("main", "w3.Order", "tags", oid)?;
            assert_eq!(links.len(), want);
        }
    }
    for (key, mut req) in [
        ("define", quantity_support::define()),
        ("fund", quantity_support::post(0, "fund", "fund", 100)),
    ] {
        req.balance_versions = cell
            .store()
            .read()
            .quantity_balance_versions("main", &req)?;
        cell.commit_with_partition_postings(CellCommit::empty(), &[req], key)?;
    }
    let occ: ActionRoot = serde_json::from_value(root["autoOccAction"].clone())?;
    let steps: Vec<(String, String, String, bool)> =
        serde_json::from_value(root["occSteps"].clone())?;
    for (id, idem, qty, replay) in steps {
        let inp: RuntimeObject = serde_json::from_value(
            json!({"id": id, "status": "draft", "effective_date": "2026-06-01", "rate": "0.10", "qty": qty}),
        )?;
        let req = action_request(
            &occ,
            ("w3.order.create_and_post.action", "1.0.0"),
            ("u1", "org_demo/dev"),
            &idem,
            LogicalTime::from_millis(2_000),
            inp,
        );
        let out = commit_action(&mut cell, &catalog, &req, &AllowAll)?;
        assert_eq!(
            matches!(out, ActionOutcome::Replayed { .. }),
            replay,
            "{idem}"
        );
    }
    Ok(())
}
