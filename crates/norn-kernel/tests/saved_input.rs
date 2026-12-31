use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ObjectTypeName};
use norn_kernel::action_commit::v2_exec::{
    SavedInputPolicy, SavedProtection, SavedRecord, saved_call_protections,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{ActionCallRecord, FactKey, KernelRecordKind};
use serde_json::{Value, json};

type Res = Result<(), Box<dyn std::error::Error>>;

const ITEM: &str = "shop.Item";

fn artifact(kind: &str, id: &str, payload: &Value) -> Value {
    json!({
        "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": "shop", "name": id,
        "version": "1.0.0", "lifecycle": "active", "scope": {}, "dependencies": [],
        "provenance": {"source": "system"}, "payload": payload
    })
}

fn policy(
    op: &Value,
    clause: Option<&str>,
) -> Result<SavedInputPolicy, Box<dyn std::error::Error>> {
    let clause = clause.map(|clause| (clause, json!([])));
    policy_with(op, &["value"], clause)
}

fn policy_with(
    op: &Value,
    inputs: &[&str],
    clause: Option<(&str, Value)>,
) -> Result<SavedInputPolicy, Box<dyn std::error::Error>> {
    policy_reading(op, inputs, clause, &json!("triggerObject"))
}

fn policy_reading(
    op: &Value,
    inputs: &[&str],
    clause: Option<(&str, Value)>,
    key: &Value,
) -> Result<SavedInputPolicy, Box<dyn std::error::Error>> {
    let ty = json!({"kind": "text", "maxBytes": 40});
    let mut extension = json!({"refusals": [], "action": {
        "contract": {"actionId": "shop.add", "actionVersion": "2", "bindings": [
            {"mode": "produce", "name": "item", "objectType": ITEM}
        ]},
        "inputSchema": inputs.iter().map(|name| (*name, &ty)).collect::<BTreeMap<_, _>>(),
        "scope": ["org", "environment"],
        "writes": [{"binding": "item", "objectType": ITEM, "property": "price", "rule": {
            "ruleId": "shop.add.write.item.price", "ruleVersion": "3",
            "params": {"value": ty}, "output": ty,
            "slice": [{"name": "item", "objectType": ITEM, "key": key}],
            "program": {
                "params": [{"name": "value", "ty": ty}],
                "body": {"result": 1, "lets": [
                    {"id": 0, "ty": ty, "op": {"kind": "param", "param": 0}},
                    {"id": 1, "ty": ty, "op": op}
                ]}
            }
        }}]
    }});
    if let Some((clause, content)) = clause {
        extension
            .as_object_mut()
            .ok_or("extension")?
            .insert(clause.to_owned(), content);
    }
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!([
        artifact(
            "entity",
            "shop.Item.entity",
            &json!({"entityVersion": "2.0", "objectType": {
                "name": ITEM, "properties": [
                    {"id": "price", "type": {"kind": "text"}, "markings": ["shop.secret"]}
                ]
            }})
        ),
        artifact(
            "action",
            "shop.add.action",
            &json!({
                "actionId": "shop.add", "idempotent": false, "ledgered": true,
                "inputSchema": {"type": "object"}, "outputSchema": {"type": "object"},
                "scopeRequired": ["orgId"],
                "writes": [{"change": "created", "entityKind": ITEM}],
                "extensions": {"norn.v2/1.0.0": extension}
            })
        ),
    ]))?;
    Ok(SavedInputPolicy::from_artifacts(&artifacts)?)
}

fn record(input: &Value) -> Result<ActionCallRecord, serde_json::Error> {
    serde_json::from_value(json!({
        "actionId": "shop.add", "object": {"objectType": ITEM, "key": "i1"}, "input": input,
        "actor": "clerk", "turn": "t1", "transition": "shop.add", "from": "", "to": ""
    }))
}

#[test]
fn an_input_is_traced_only_through_steps_the_engine_follows() -> Res {
    let enveloped = json!({"ids": {"item": "i1"}, "input": {"value": "a"}});
    let flat = json!({"value": "a"});
    let foreign = json!({"ids": {"item": "i1"}, "input": {"other": "a"}});
    let trim = json!({"kind": "un", "fun": "trim", "arg": 0});
    let join = json!({"kind": "bin", "fun": "add", "lhs": 0, "rhs": 0});
    let take = json!({"kind": "take", "text": 0, "count": 2});
    for (op, clause, input, traced) in [
        (&trim, None, &enveloped, true),
        (&trim, None, &flat, true),
        (&trim, None, &foreign, false),
        (&trim, Some("quantityEffects"), &enveloped, true),
        (&trim, Some("proseEdit"), &enveloped, true),
        (&trim, Some("commands"), &enveloped, false),
        (&trim, Some("unheardOf"), &enveloped, false),
        (&join, None, &enveloped, true),
        (&join, None, &foreign, false),
        (&take, None, &enveloped, false),
    ] {
        let policy = policy(op, clause)?;
        let found = saved_call_protections(&record(input)?, policy.flow("shop.add"));
        let Some(SavedProtection::Inherited(sources)) = found.get("input") else {
            return Err(format!("{op} {input}").into());
        };
        let item = ObjectTypeName(ITEM.to_owned());
        assert_eq!(sources.rows, BTreeSet::from([FactKey::new(ITEM, "i1")]));
        assert_eq!(sources.types.is_empty(), traced, "{op} {clause:?} {input}");
        assert_eq!(sources.types.contains(&item), !traced);
        if traced {
            assert_eq!(sources.fields, BTreeSet::from([(item, "price".to_owned())]));
        }
    }
    Ok(())
}

#[test]
fn a_read_is_followed_only_when_it_is_a_direct_read_of_the_bound_row() -> Res {
    let direct = json!({"kind": "read", "path": {"alias": "item", "property": "price"}});
    let linked = json!({"kind": "read", "path": {
        "alias": "item", "hops": ["supplier"], "property": "price"
    }});
    let bound = json!("triggerObject");
    let looked_up = json!({"property": {"from": "input", "property": "value"}});
    let call = record(&json!({"ids": {"item": "i1"}, "input": {"value": "a"}}))?;
    for (op, key, traced) in [
        (&direct, &bound, true),
        (&linked, &bound, false),
        (&direct, &looked_up, false),
    ] {
        let policy = policy_reading(op, &["value"], None, key)?;
        let found = saved_call_protections(&call, policy.flow("shop.add"));
        let Some(SavedProtection::Inherited(sources)) = found.get("input") else {
            return Err("input".into());
        };
        assert_eq!(sources.types.is_empty(), traced, "{op} {key}");
    }
    Ok(())
}

#[test]
fn a_quantity_effect_is_followed_only_when_the_action_writes_its_property() -> Res {
    let join = json!({"kind": "bin", "fun": "add", "lhs": 0, "rhs": 0});
    let call = record(&json!({"ids": {"item": "i1"}, "input": {"value": "a"}}))?;
    let price = json!({"ledger": "shop.price", "binding": "item", "property": "price"});
    let other = json!({"ledger": "shop.other", "binding": "item", "property": "other"});
    let template = json!({"ledger": "shop.price", "template": "move", "parameters": {}});
    for (effect, traced) in [(price, true), (other, false), (template, false)] {
        let clause = Some(("quantityEffects", json!([effect])));
        let policy = policy_with(&join, &["value"], clause)?;
        let found = saved_call_protections(&call, policy.flow("shop.add"));
        let Some(SavedProtection::Inherited(sources)) = found.get("input") else {
            return Err("input".into());
        };
        assert_eq!(sources.types.is_empty(), traced, "{effect}");
    }
    Ok(())
}

#[test]
fn an_input_takes_the_marks_of_every_field_it_is_compared_or_combined_with() -> Res {
    let drive = include_str!("../../norn-api/tests/fixtures/drive.generated.json");
    let process = include_str!("../../../registry/packs/rea/artifacts/core.Process.interface.json");
    let treasury = include_str!("../../norn-api/tests/fixtures/v2_confidential_treasury.json");
    let vault = include_str!("../../norn-checker/tests/fixtures/v2/confidential_vault.json");
    let stock = include_str!("../../norn-checker/tests/fixtures/v2/stock.json");
    let request = json!({"approval": "a", "item": "i", "requested": "n", "revision": "r"});
    let reviewed: &[&str] = &["approval", "item", "requested", "revision"];
    let approved: &[&str] = &["approval", "item", "requested", "reviewer", "revision"];
    let balance: &[&str] = &["balance"];
    let counts: &[&str] = &["on_hand", "reserved"];
    let amount = json!({"amount": 1});
    let quantity = json!({"qty": 1});
    let on_ledger = json!({"ledger": "l1", "vault": "r1"});
    for (fixture, action, object_type, ids, input, fields) in [
        (
            drive,
            "drive.approve",
            "drive.Rename",
            json!({"change": "r1"}),
            &request,
            approved,
        ),
        (
            drive,
            "drive.release",
            "drive.Rename",
            json!({"change": "r1"}),
            &request,
            reviewed,
        ),
        (
            treasury,
            "treasury.disburse",
            "treasury.Vault",
            on_ledger,
            &amount,
            balance,
        ),
        (
            vault,
            "treasury.disburse",
            "treasury.Vault",
            json!({"vault": "r1"}),
            &amount,
            balance,
        ),
        (
            stock,
            "stock.pick",
            "stock.Bin",
            json!({"bin": "r1"}),
            &quantity,
            counts,
        ),
    ] {
        let document: Value = serde_json::from_str(fixture)?;
        let set = document.get("base").unwrap_or(&document).clone();
        let mut artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(set)?;
        if fixture == drive {
            artifacts.push(serde_json::from_str(process)?);
        }
        let policy = SavedInputPolicy::from_artifacts(&artifacts)?;
        let call: ActionCallRecord = serde_json::from_value(json!({
            "actionId": action, "object": {"objectType": object_type, "key": "r1"},
            "input": {"ids": ids, "input": input},
            "actor": "clerk", "turn": "t1", "transition": action, "from": "", "to": ""
        }))?;
        let found = saved_call_protections(&call, policy.flow(action));
        let Some(SavedProtection::Inherited(sources)) = found.get("input") else {
            return Err(action.into());
        };
        let expected: BTreeSet<_> = fields
            .iter()
            .map(|field| (ObjectTypeName(object_type.to_owned()), (*field).to_owned()))
            .collect();
        assert_eq!(sources.fields, expected, "{action}");
        assert!(sources.types.is_empty(), "{action}");
    }
    Ok(())
}

#[test]
fn a_compared_row_that_the_call_does_not_name_leaves_the_input_untraced() -> Res {
    let treasury = include_str!("../../norn-api/tests/fixtures/v2_confidential_treasury.json");
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(treasury)?;
    let policy = SavedInputPolicy::from_artifacts(&artifacts)?;
    let call: ActionCallRecord = serde_json::from_value(json!({
        "actionId": "treasury.disburse", "object": {"objectType": "treasury.Ledger", "key": "l1"},
        "input": {"ids": {"ledger": "l1"}, "input": {"amount": 1}},
        "actor": "clerk", "turn": "t1", "transition": "treasury.disburse", "from": "", "to": ""
    }))?;
    let found = saved_call_protections(&call, policy.flow("treasury.disburse"));
    let Some(SavedProtection::Inherited(sources)) = found.get("input") else {
        return Err("input".into());
    };
    assert!(
        sources
            .types
            .contains(&ObjectTypeName("treasury.Vault".to_owned()))
    );
    Ok(())
}

#[test]
fn a_source_mapping_that_fills_nothing_leaves_the_other_inputs_traced() -> Res {
    let trim = json!({"kind": "un", "fun": "trim", "arg": 0});
    let join = json!({"kind": "bin", "fun": "add", "lhs": 0, "rhs": 0});
    let call = record(&json!({
        "ids": {"item": "i1"}, "input": {"value": "a", "norn_source_mapping": "{}"}
    }))?;
    let stray = record(&json!({"ids": {"item": "i1"}, "input": {"value": "a", "other": "b"}}))?;
    for (op, clause, call, traced) in [
        (&trim, None, &call, true),
        (&trim, None, &stray, false),
        (
            &trim,
            Some(("unique", json!(["norn_source_mapping"]))),
            &call,
            false,
        ),
        (&join, None, &call, false),
    ] {
        let label = format!("{op} {clause:?}");
        let policy = policy_with(op, &["value", "norn_source_mapping"], clause)?;
        let flow = policy.flow("shop.add").ok_or("flow")?;
        let found = flow.filled_fields(call).ok_or("filled")?;
        assert!(found.confidential.is_empty());
        assert!(found.sources.rows.is_empty());
        assert_eq!(found.sources.types.is_empty(), traced, "{label}");
        let price = (ObjectTypeName(ITEM.to_owned()), "price".to_owned());
        assert_eq!(found.sources.fields.contains(&price), op == &trim);
        let saved = saved_call_protections(call, Some(flow));
        let Some(SavedProtection::Inherited(sources)) = saved.get("input") else {
            return Err("input".into());
        };
        assert!(!sources.types.is_empty());
    }
    Ok(())
}

#[test]
fn an_undeclared_action_or_binding_is_unknown() -> Res {
    let policy = policy(&json!({"kind": "un", "fun": "trim", "arg": 0}), None)?;
    let known = record(&json!({"ids": {"item": "i1"}, "input": {"value": "a"}}))?;
    let stray = record(&json!({"ids": {"elsewhere": "i1"}, "input": {"value": "a"}}))?;
    assert!(policy.flow("shop.remove").is_none());
    for found in [
        saved_call_protections(&known, None),
        saved_call_protections(&stray, policy.flow("shop.add")),
    ] {
        assert_eq!(found.get("input"), Some(&SavedProtection::Unknown));
        assert_eq!(found.get("actor"), Some(&SavedProtection::Public));
    }
    Ok(())
}

#[test]
fn every_stored_property_has_a_decision() -> Res {
    let found = saved_call_protections(&record(&json!({}))?, None);
    let stored = record(&json!({}))?.to_values();
    assert!(stored.keys().all(|name| found.contains_key(name.as_str())));
    Ok(())
}

#[test]
fn built_in_records_that_hold_saved_values_are_protected() -> Res {
    let policy = policy(&json!({"kind": "un", "fun": "trim", "arg": 0}), None)?;
    let protections =
        |kind: &str,
         values: &Value,
         proven: bool|
         -> Result<BTreeMap<&'static str, SavedProtection>, Box<dyn std::error::Error>> {
            let values: JsonObject = serde_json::from_value(values.clone())?;
            let kind = SavedRecord::from_name(kind).ok_or("not a saved record")?;
            Ok(kind.protections(&values, proven.then_some(&policy)))
        };
    let rows = json!({
        "parentType": ITEM, "parentKey": "i1", "collectionId": "lines", "rowIds": ["r1"]
    });
    for proven in [true, false] {
        let found = protections("norn.OwnedRows", &rows, proven)?;
        assert_eq!(found.get("rowIds"), Some(&SavedProtection::Unknown));
        match found.get("parentKey") {
            Some(SavedProtection::Inherited(sources)) => {
                assert!(proven);
                assert_eq!(sources.rows, BTreeSet::from([FactKey::new(ITEM, "i1")]));
            }
            Some(SavedProtection::Unknown) => assert!(!proven),
            Some(SavedProtection::Public) | None => return Err("open parent".into()),
        }
    }
    let state = json!({"generation": 1, "cancelled": false, "accepted": null, "reschedules": 0});
    let mut accepted = state.clone();
    *accepted.get_mut("accepted").ok_or("accepted")? = json!({
        "generation": 1, "resultIdentity": "a".repeat(64), "receipt": "b".repeat(64)
    });
    for (state, expected) in [
        (state, SavedProtection::Public),
        (accepted, SavedProtection::Unknown),
        (json!({"input": "a"}), SavedProtection::Unknown),
    ] {
        let found = protections("norn.FunctionCommand", &json!({"state": state}), true)?;
        assert_eq!(found.get("state"), Some(&expected));
    }
    let counter = json!({"objectType": ITEM, "scope": {"site": "a"}, "current": 7});
    let found = protections("norn.NamingSeriesCounter", &counter, true)?;
    assert_eq!(found.get("objectType"), Some(&SavedProtection::Public));
    for property in ["scope", "current"] {
        assert_eq!(found.get(property), Some(&SavedProtection::Unknown));
    }
    let tombstone = json!({
        "objectType": ITEM, "key": "i1", "source": "erp", "provenance": {"record": "i1"}
    });
    for proven in [true, false] {
        let found = protections("norn.ObservedTombstone", &tombstone, proven)?;
        for property in ["source", "mappingVersion", "provenance"] {
            assert_eq!(found.get(property), Some(&SavedProtection::Unknown));
        }
        assert_eq!(
            matches!(found.get("key"), Some(SavedProtection::Inherited(_))),
            proven
        );
        assert_ne!(found.get("key"), Some(&SavedProtection::Public));
    }
    let run = json!({"detail": {"inputs": {"event": "a"}}});
    assert!(protections("norn.RuleRun", &run, true)?.is_empty());
    let saved = KernelRecordKind::ALL
        .iter()
        .filter(|kind| SavedRecord::from_name(kind.as_str()).is_some());
    assert_eq!(saved.count(), 5);
    assert_eq!(SavedRecord::from_name(ITEM), None);
    Ok(())
}
