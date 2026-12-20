use std::collections::BTreeMap;

use norn_ir::{Invariant, ObjectTypeName, RuntimeValue};
use serde_json::{Value, json};

use crate::model::Model;
#[cfg(feature = "native")]
use crate::{error::CellError, store::HostStore};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const BASE: &str = "demo.BaseContract";
const CHILD: &str = "demo.ChildContract";
const ACCT: &str = "demo.Account";
const SUB: &str = "demo.SubAccount";
const OTHER: &str = "demo.Unrelated";
const BASE_LAW: &str = "demo.base_contract.non_negative";
const CHILD_LAW: &str = "demo.child_contract.within_limit";

fn doc_sets() -> [Vec<Value>; 3] {
    let (int, v2) = (json!({"kind": "integer"}), json!({"norn.v2/1.0.0": {}}));
    let props = json!([{"id": "amount", "type": int}, {"id": "limit", "type": int}]);
    let inv = |owner: &str, id: &str, class: &str, fun: &str, rhs: Value| {
        let i = json!({"kind": "int", "lo": -1000, "hi": 1000});
        json!({"id": id, "classification": class, "message": format!("{id} failed"), "rule": {"ruleId": id, "ruleVersion": "3", "params": {}, "output": {"kind": "bool"}, "slice": [{"key": "triggerObject", "name": "self", "objectType": owner}], "program": {"params": [], "body": {"lets": [{"id": 0, "op": {"kind": "read", "path": {"alias": "self", "property": "amount"}}, "ty": i}, rhs, {"id": 2, "op": {"kind": "bin", "fun": fun, "lhs": 0, "rhs": 1}, "ty": {"kind": "bool"}}], "result": 2}}}})
    };
    let mk = |base_inv: Value, child_inv: Value| -> Vec<Value> {
        [
            ("BaseContract", json!({"entityVersion": "2.0", "interface": {"name": BASE, "properties": [{"id": "amount", "type": int}], "invariants": base_inv}})),
            ("ChildContract", json!({"entityVersion": "2.0", "interface": {"name": CHILD, "extends": [BASE], "properties": [{"id": "limit", "type": int}], "invariants": child_inv}})),
            ("Account", json!({"entityVersion": "2.0", "extensions": v2, "objectType": {"name": ACCT, "implements": [CHILD], "properties": props}})),
            ("SubAccount", json!({"entityVersion": "2.0", "extensions": v2, "objectType": {"name": SUB, "extends": ACCT, "properties": []}})),
            ("Unrelated", json!({"entityVersion": "2.0", "extensions": v2, "objectType": {"name": OTHER, "properties": props}})),
        ]
        .into_iter()
        .map(|(s, payload)| json!({"artifactId": format!("demo.{s}.entity"), "dependencies": [], "irVersion": "0.1", "kind": "entity", "lifecycle": "draft", "name": s, "namespace": "demo", "payload": payload, "provenance": {"source": "authoring_sdk"}, "scope": {}, "version": "1.0.0"}))
        .collect()
    };
    let k = |n: i64| json!({"id": 1, "op": {"kind": "const", "value": {"kind": "int", "value": n}}, "ty": {"kind": "int", "lo": n, "hi": n}});
    let lim = json!({"id": 1, "op": {"kind": "read", "path": {"alias": "self", "property": "limit"}}, "ty": {"kind": "int", "lo": -1000, "hi": 1000}});
    let q = inv(BASE, "prefer_high", "quality", "ge", k(10));
    let nn = inv(BASE, "non_negative", "integrity", "ge", k(0));
    let wl = inv(CHILD, "within_limit", "integrity", "le", lim);
    let e = json!([]);
    [
        mk(e.clone(), e.clone()),
        mk(json!([q.clone()]), e),
        mk(json!([nn, q]), json!([wl])),
    ]
}

fn to_set(docs: &[Value]) -> TestResult<String> {
    Ok(String::from_utf8(
        RuntimeValue::from_json(Value::Array(docs.to_vec()))?.canonical_json()?,
    )?)
}

#[test]
fn v2_write_laws_resolves_inherited_integrity_interface_invariants() -> TestResult {
    let [prior_docs, quality_docs, integrity_docs] = doc_sets();
    let prior = Model::v2_write_laws(&to_set(&prior_docs)?)?;
    let quality = Model::v2_write_laws(&to_set(&quality_docs)?)?;
    let cand = Model::v2_write_laws(&to_set(&integrity_docs)?)?;
    assert!(prior.laws.is_empty() && quality.laws.is_empty() && prior.laws != cand.laws);
    check_inherited(&cand)
}

fn check_inherited(cand: &norn_kernel::action_commit::v2_exec::V2Policy) -> TestResult {
    assert!(cand.laws.keys().map(ObjectTypeName::as_str).eq([ACCT, SUB]));
    assert_eq!(Invariant::law_id(BASE, "non_negative"), BASE_LAW);
    assert_eq!(Invariant::law_id(CHILD, "within_limit"), CHILD_LAW);
    for target in [ACCT, SUB] {
        let ty = ObjectTypeName(target.to_owned());
        let laws = cand.laws.get(&ty).ok_or("missing object laws")?;
        let by_id: BTreeMap<_, _> = laws
            .iter()
            .map(|l| (l.rule_id.as_str(), l.slice.as_slice()))
            .collect();
        let sl = [Invariant::snapshot(ty)];
        let want = BTreeMap::from([(BASE_LAW, sl.as_slice()), (CHILD_LAW, sl.as_slice())]);
        assert_eq!((laws.len(), by_id), (2, want));
    }
    Ok(())
}

fn obj_mut<'a>(
    docs: &'a mut [Value],
    name: &str,
    ptr: &str,
) -> TestResult<&'a mut serde_json::Map<String, Value>> {
    docs.iter_mut()
        .find(|d| d.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|d| d.pointer_mut(ptr))
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("missing object {name}{ptr}").into())
}

#[test]
fn v2_write_laws_deduplicates_redundant_parent_interface_reference() -> TestResult {
    let [_, _, mut docs] = doc_sets();
    obj_mut(&mut docs, "Account", "/payload/objectType")?
        .insert("implements".to_owned(), json!([BASE, CHILD]));
    check_inherited(&Model::v2_write_laws(&to_set(&docs)?)?)
}

#[test]
fn v2_write_laws_rejects_invalid_interface_and_object_inheritance() -> TestResult {
    let [_, _, mut base] = doc_sets();
    let mut local = obj_mut(
        &mut base,
        "BaseContract",
        "/payload/interface/invariants/0/rule",
    )?
    .clone();
    local.insert("ruleId".to_owned(), json!(BASE_LAW));
    local.insert(
        "slice".to_owned(),
        json!([Invariant::snapshot(ObjectTypeName(ACCT.to_owned()))]),
    );
    let rule = "/payload/interface/invariants/0/rule";
    let object = "/payload/objectType";
    for (name, path, key, value) in [
        (
            "Account",
            object,
            "implements",
            json!(["demo.MissingContract"]),
        ),
        (
            "ChildContract",
            "/payload/interface",
            "extends",
            json!(["demo.MissingParent"]),
        ),
        (
            "BaseContract",
            "/payload/interface",
            "extends",
            json!([CHILD]),
        ),
        (
            "BaseContract",
            "/payload/interface/invariants/0/rule/slice/0",
            "objectType",
            json!(ACCT),
        ),
        ("BaseContract", rule, "ruleId", json!("other_id")),
        (
            "Account",
            "/payload/extensions/norn.v2~11.0.0",
            "laws",
            json!([local]),
        ),
        (
            "SubAccount",
            object,
            "extends",
            json!("demo.MissingAccount"),
        ),
        ("Account", object, "extends", json!(SUB)),
    ] {
        let mut docs = base.clone();
        obj_mut(&mut docs, name, path)?.insert(key.to_owned(), value);
        assert!(
            Model::v2_write_laws(&to_set(&docs)?).is_err(),
            "{name}{path}/{key} should be rejected"
        );
    }
    Ok(())
}

#[cfg(feature = "native")]
fn model_of(docs: &[Value]) -> TestResult<Model> {
    let mut o = crate::kernel_record_types_recording_claim_deltas();
    let mut i = Vec::new();
    for entry in docs {
        let p = entry.get("payload").ok_or("missing payload")?;
        if let Some(v) = p.get("objectType") {
            o.push(serde_json::from_value(v.clone())?);
        } else if let Some(v) = p.get("interface") {
            i.push(serde_json::from_value(v.clone())?);
        }
    }
    Ok(Model::from_definitions_with_interfaces(&o, &[], &i)?)
}

#[cfg(feature = "native")]
fn install(s: &mut HostStore, d: &[Value], e: u64, at: u64) -> TestResult<Result<u64, CellError>> {
    let input = crate::store::InstalledDefinitionInput {
        canonical_set: to_set(d)?,
        registry: Vec::new(),
        receipt_sha256: format!("iface-laws-{at}"),
        admission_receipt: None,
        readmission: None,
        diff: json!({}),
        installed_at: at,
        layout: None,
    };
    let out = s.install_definitions(model_of(d)?, input, Some(e), "example/dev");
    Ok(out.map(|x| x.version))
}

#[cfg(feature = "native")]
fn put(s: &mut HostStore, at: u64, rows: &[(&str, &str, i64, i64)]) -> TestResult {
    use crate::store::{CommitBatch, FactWriteRow, MAIN_WORLD};
    use crate::test_door::TestCommit as _;
    let writes = rows
        .iter()
        .map(|&(ty, k, a, l)| FactWriteRow::Put {
            object_type: ty.to_owned(),
            key: k.to_owned(),
            values: [("amount".into(), a.into()), ("limit".into(), l.into())].into(),
        })
        .collect();
    let batch = CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: "example/dev".to_owned(),
        logical_time: at,
        writes,
        ..CommitBatch::default()
    };
    s.commit(&batch).map(|_| ()).map_err(Into::into)
}

#[cfg(feature = "native")]
#[test]
fn install_refuses_existing_rows_breaking_newly_inherited_interface_invariants() -> TestResult {
    let [prior, quality, integrity] = doc_sets();
    let mut store = HostStore::open_in_memory(model_of(&prior)?)?;
    assert_eq!(install(&mut store, &prior, 0, 1)??, 1);
    let bad = [
        (ACCT, "a", -1, 10),
        (SUB, "b", 15, 10),
        (SUB, "c", -2, 10),
        (OTHER, "o", -5, 10),
    ];
    put(&mut store, 2, &bad)?;
    assert_eq!(install(&mut store, &quality, 1, 3)??, 2);
    let Err(CellError::DefinitionLawRefused { findings, checked }) =
        install(&mut store, &integrity, 2, 4)?
    else {
        return Err("expected DefinitionLawRefused".into());
    };
    let want = [
        (ACCT, "a", BASE_LAW),
        (SUB, "b", CHILD_LAW),
        (SUB, "c", BASE_LAW),
    ];
    assert_eq!((checked, findings.len()), (3, want.len()));
    for (f, (ty, id, law)) in findings.iter().zip(want) {
        assert_eq!((f.object_type.as_str(), f.id.as_str()), (ty, id));
        assert_eq!((f.law.as_deref(), f.unchecked), (Some(law), false));
    }
    let ok = [(ACCT, "a", 5, 10), (SUB, "b", 5, 10), (SUB, "c", 5, 10)];
    put(&mut store, 5, &ok)?;
    assert_eq!(install(&mut store, &integrity, 2, 6)??, 3);
    Ok(())
}
