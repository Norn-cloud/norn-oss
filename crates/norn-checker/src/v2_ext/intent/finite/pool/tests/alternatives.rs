use std::collections::BTreeMap;

use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::{
    Assessment, CHECKED, EXHAUSTIVE, FIRST, FUEL_ERROR, Fixture, Graph, LINK, PEER, PROJECT_FUEL,
    Result, UNK, Writer, check, pinned_writer, root_writer, rule, run, unproved,
};

const CREATE_ACTIVE: &str = "demo.create_order";
const CREATE_INACTIVE: &str = "demo.create_inactive_order";
const UPDATE_ORDER: &str = "demo.update_order";

fn dual_fixture() -> Result<(Fixture, Value)> {
    let mut fx = Fixture::new(true);
    let node = fx
        .nodes
        .iter_mut()
        .find(|node| node.name == PEER)
        .ok_or("missing taxonomy")?;
    node.field = "issued";
    node.payload
        .pointer_mut("/objectType/properties")
        .and_then(Value::as_array_mut)
        .ok_or("missing stored properties")?
        .push(json!({"id":"issued","type":{"kind":"boolean"}}));
    node.payload
        .pointer_mut("/extensions/norn.v2~11.0.0/object/properties")
        .and_then(Value::as_object_mut)
        .ok_or("missing typed properties")?
        .insert("issued".into(), json!({"type":CoreType::Bool}));
    let mut inactive = root_writer(PEER, false, "demo.write_inactive");
    for (writer, id) in [
        (&mut node.extension, "demo.issue_active"),
        (&mut inactive, "demo.issue_inactive"),
    ] {
        let issued = rule(
            id,
            &json!([]),
            &json!([
                {"id":0,"ty":CoreType::Bool,"op":{"kind":"const","value":{"kind":"bool","value":true}}}
            ]),
            0,
        );
        writer
            .pointer_mut("/action/writes")
            .and_then(Value::as_array_mut)
            .ok_or("missing writes")?
            .push(json!({"binding":"tax","objectType":PEER,"property":"issued","rule":issued}));
    }
    Ok((fx, inactive))
}

fn order_constructor(active: bool) -> Result<Value> {
    let (id, refusal) = if active {
        (CREATE_ACTIVE, "inactive_taxonomy")
    } else {
        (CREATE_INACTIVE, "active_taxonomy")
    };
    let mut definition = pinned_writer(FIRST, PEER, "active", id, refusal);
    if !active {
        let guard_path = "/action/preconditions/0/rule";
        let write_path = "/action/writes/0/rule";
        let guard = definition.pointer_mut(guard_path).ok_or("no guard")?.take();
        let write = definition.pointer_mut(write_path).ok_or("no write")?;
        let read = std::mem::replace(write, guard);
        *definition.pointer_mut(guard_path).ok_or("missing guard")? = read;
    }
    Ok(definition)
}

fn order_update(active: bool) -> Result<Value> {
    let mut definition = order_constructor(active)?;
    let slice = json!([
        {"name":"rec","objectType":FIRST,"key":"triggerObject"},
        {"name":"tax","objectType":PEER,"key":{"link":{"from":"rec","link":LINK}}}
    ]);
    let action = definition.get_mut("action").ok_or("missing action")?;
    action.as_object_mut().ok_or("object")?.remove("linkWrites");
    *action
        .pointer_mut("/contract/bindings/0/mode")
        .ok_or("mode")? = json!("pin");
    for path in [
        "/slice",
        "/preconditions/0/rule/slice",
        "/writes/0/rule/slice",
    ] {
        *action.pointer_mut(path).ok_or("slice")? = slice.clone();
    }
    Ok(definition)
}

fn make_two_state_root<'a>(graph: &mut Graph<'a>, inactive_ext: &'a Value) -> Result<()> {
    let root = graph.subjects.get_mut(PEER).ok_or("missing root subject")?;
    root.writers.insert(
        "demo.create_inactive_taxonomy",
        Writer {
            artifact: "demo.create_inactive_taxonomy",
            extension: inactive_ext,
            creates: true,
            updates: false,
        },
    );
    Ok(())
}

fn check_root_reachable(report: &BTreeMap<&str, Assessment>, expected_rows: u64) -> Result<()> {
    let root = report.get(PEER).ok_or("missing root assessment")?;
    assert_eq!(root.status, EXHAUSTIVE);
    assert!(root.local_proof().is_some());
    assert_eq!(root.evidence.get("reachable"), Some(&json!(expected_rows)));
    assert!(root.evidence.get("pinnedRecord").is_none());
    Ok(())
}

fn check_pin<'a>(report: &'a BTreeMap<&str, Assessment>, name: &str) -> Result<&'a str> {
    let pin = report
        .get(name)
        .and_then(|assessment| assessment.evidence.get("pinnedRecord"))
        .ok_or_else(|| format!("missing pinnedRecord for {name}"))?;
    assert_eq!(pin.get("objectType"), Some(&json!(PEER)));
    assert_eq!(pin.get("link"), Some(&json!(LINK)));
    pin.get("bindingDigest")
        .and_then(Value::as_str)
        .filter(|digest| !digest.is_empty())
        .ok_or_else(|| format!("missing pinnedRecord.bindingDigest for {name}"))
}

fn check_witnessed_child(
    report: &BTreeMap<&str, Assessment>,
    expected_writers: &[&str],
) -> Result<()> {
    let child = report.get(FIRST).ok_or("missing child assessment")?;
    assert!(child.local_proof().is_some());
    assert_eq!(
        child.evidence.get("witnessedWriters"),
        Some(&json!(expected_writers.len()))
    );
    let certs = child
        .evidence
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("missing writerCertificates for child")?;
    assert_eq!(certs.len(), expected_writers.len());
    for writer in expected_writers {
        assert!(certs.contains_key(*writer));
    }
    Ok(())
}

fn check_unwitnessed(
    report: &BTreeMap<&str, Assessment>,
    name: &str,
    missing_writer: &str,
) -> Result<()> {
    let assessment = report
        .get(name)
        .ok_or_else(|| format!("missing assessment for {name}"))?;
    assert_eq!(assessment.status, UNK);
    assert!(unproved(report, name));
    assert!(assessment.evidence.get("witnessedWriters").is_none());
    assert!(assessment.evidence.get("pinnedRecord").is_none());
    let reason = assessment
        .evidence
        .get("reason")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| format!("missing reason for {name}"))?;
    assert!(!reason.contains(FUEL_ERROR));
    assert!(reason.contains("exhausted bounded samples"), "{reason}");
    assert!(reason.contains("could not witness reachable execution"));
    assert!(reason.contains(missing_writer));
    Ok(())
}

#[test]
fn distinct_reachable_peers_witness_mutually_exclusive_constructors() -> Result<()> {
    let (fx, inactive_root) = dual_fixture()?;
    let inactive_order = order_constructor(false)?;
    let mut g = fx.graph();
    make_two_state_root(&mut g, &inactive_root)?;
    g.subjects
        .get_mut(FIRST)
        .ok_or("missing first subject")?
        .writers
        .insert(
            CREATE_INACTIVE,
            Writer {
                artifact: CREATE_INACTIVE,
                extension: &inactive_order,
                creates: true,
                updates: false,
            },
        );

    let expected_writers = [CREATE_ACTIVE, CREATE_INACTIVE];
    let (hidden, _) = run(&g, &[FIRST], PROJECT_FUEL)?;
    check(&hidden, &[(FIRST, CHECKED)]);
    let digest = check_pin(&hidden, FIRST)?;
    check_witnessed_child(&hidden, &expected_writers)?;

    for order in [[PEER, FIRST], [FIRST, PEER]] {
        let (report, _) = run(&g, &order, PROJECT_FUEL)?;
        check(&report, &[(PEER, EXHAUSTIVE), (FIRST, CHECKED)]);
        check_root_reachable(&report, 2)?;
        assert_eq!(check_pin(&report, FIRST)?, digest);
        check_witnessed_child(&report, &expected_writers)?;
    }
    Ok(())
}

#[test]
fn mismatched_constructor_and_update_do_not_splice_across_peers() -> Result<()> {
    for (ctor_requires_active, update_requires_active) in [(true, false), (false, true)] {
        let (fx, inactive_root) = dual_fixture()?;
        let ctor_ext = order_constructor(ctor_requires_active)?;
        let update_ext = order_update(update_requires_active)?;
        let mut g = fx.graph();
        make_two_state_root(&mut g, &inactive_root)?;
        g.subjects
            .get_mut(FIRST)
            .ok_or("missing first subject")?
            .writers = BTreeMap::from([
            (
                CREATE_ACTIVE,
                Writer {
                    artifact: CREATE_ACTIVE,
                    extension: &ctor_ext,
                    creates: true,
                    updates: false,
                },
            ),
            (
                UPDATE_ORDER,
                Writer {
                    artifact: UPDATE_ORDER,
                    extension: &update_ext,
                    creates: false,
                    updates: true,
                },
            ),
        ]);

        for order in [[PEER, FIRST], [FIRST, PEER]] {
            let (report, _) = run(&g, &order, PROJECT_FUEL)?;
            check(&report, &[(PEER, EXHAUSTIVE), (FIRST, UNK)]);
            check_root_reachable(&report, 2)?;
            check_unwitnessed(&report, FIRST, UPDATE_ORDER)?;
        }
    }
    Ok(())
}

#[test]
fn unreachable_compatible_peer_leaves_dependent_unknown() -> Result<()> {
    let fx = Fixture::new(true);
    let inactive_order = order_constructor(false)?;
    let mut g = fx.graph();
    g.subjects
        .get_mut(FIRST)
        .ok_or("missing first subject")?
        .writers
        .insert(
            CREATE_INACTIVE,
            Writer {
                artifact: CREATE_INACTIVE,
                extension: &inactive_order,
                creates: true,
                updates: false,
            },
        );

    for order in [[PEER, FIRST], [FIRST, PEER]] {
        let (report, _) = run(&g, &order, PROJECT_FUEL)?;
        check(&report, &[(PEER, EXHAUSTIVE), (FIRST, UNK)]);
        check_root_reachable(&report, 1)?;
        check_unwitnessed(&report, FIRST, CREATE_INACTIVE)?;
    }
    Ok(())
}
