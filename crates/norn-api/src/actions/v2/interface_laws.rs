use std::collections::{BTreeMap, BTreeSet};

use norn_cell_wasm::{
    ActionMsg, Authorize, Ctx, Definitions, Preflight, Principal, Row, Snapshot, call_input, decide,
};
use norn_ir::ObjectTypeName;
use norn_kernel::ActionCallRecord;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};

use super::{SharedV2Pack, resubmits};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Allow;

impl Authorize for Allow {
    fn authorize(
        &self,
        _: &Definitions,
        _: &str,
        _: &Principal,
        _: &ActionCallRecord,
    ) -> Result<(), String> {
        Ok(())
    }
}

fn floor(owner: &str) -> Value {
    json!([{"id": "keeps_a_reserve", "classification": "integrity",
        "message": "a place keeps five units", "rule": {
        "ruleId": "keeps_a_reserve", "ruleVersion": "3", "params": {},
        "output": {"kind": "bool"},
        "slice": [{"name": "self", "objectType": owner, "key": "triggerObject"}],
        "program": {"params": [], "body": {"result": 2, "lets": [
            {"id": 0, "ty": {"kind": "int", "lo": 0, "hi": 1_000_000},
             "op": {"kind": "read", "path": {"alias": "self", "property": "on_hand"}}},
            {"id": 1, "ty": {"kind": "int", "lo": 5, "hi": 5},
             "op": {"kind": "const", "value": {"kind": "int", "value": 5}}},
            {"id": 2, "ty": {"kind": "bool"},
             "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}
        ]}}
    }}])
}

fn documents(governed: bool) -> TestResult<Vec<Value>> {
    let mut documents: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../norn-checker/tests/fixtures/v2/stock.json"
    ))?;
    let location = documents
        .iter_mut()
        .find(|doc| doc.pointer("/payload/interface").is_some())
        .ok_or("location")?;
    let mut place = location.clone();
    let fields = json!([{"id": "on_hand", "type": {"kind": "integer"}}]);
    let laws = if governed {
        floor("inventory.Place")
    } else {
        json!([])
    };
    *location
        .pointer_mut("/payload/interface")
        .ok_or("interface")? = json!({
        "name": "inventory.Location", "extends": ["inventory.Place"], "properties": fields
    });
    *place.pointer_mut("/payload/interface").ok_or("interface")? = json!({
        "name": "inventory.Place", "properties": fields, "invariants": laws
    });
    *place.pointer_mut("/artifactId").ok_or("id")? = json!("inventory.Place.entity");
    *place.pointer_mut("/name").ok_or("name")? = json!("Place");
    documents.push(place);
    Ok(documents)
}

fn pack(documents: &[Value]) -> Result<SharedV2Pack, String> {
    let artifacts = || {
        crate::kernel_set::retained_artifacts(&json!(documents).to_string())
            .map(std::borrow::Cow::Owned)
    };
    SharedV2Pack::from_canonical_set(documents, "receipt", None, artifacts)?
        .ok_or_else(|| "pack".to_owned())
}

fn implementing(implements: Value) -> TestResult<Vec<Value>> {
    let mut documents = documents(true)?;
    let bin = documents
        .iter_mut()
        .find_map(|doc| doc.pointer_mut("/payload"))
        .ok_or("bin")?;
    bin.pointer_mut("/objectType")
        .and_then(Value::as_object_mut)
        .and_then(|object| object.remove("implements"))
        .ok_or("no interfaces")?;
    *bin.pointer_mut("/extensions/norn.v2~11.0.0/object/implements")
        .ok_or("no form")? = implements;
    Ok(documents)
}

fn pick(pack: &SharedV2Pack, qty: i64) -> Preflight {
    let principal = Principal {
        subject: "sam".to_owned(),
        kind: "user".to_owned(),
        roles: vec!["picker".to_owned()],
        clearance: Vec::new(),
    };
    let snapshot = Snapshot {
        principal: principal.clone(),
        rows: vec![Row {
            object_type: ObjectTypeName("stock.Bin".to_owned()),
            key: "b1".to_owned(),
            version: 1,
            values: Some(BTreeMap::from([
                ("on_hand".to_owned(), 10_i64.into()),
                ("reserved".to_owned(), 0_i64.into()),
                ("blocked".to_owned(), false.into()),
            ])),
            markings: ["", "on_hand", "reserved", "blocked"]
                .map(|property| (property.to_owned(), BTreeSet::new()))
                .into(),
        }],
        consumed: BTreeSet::new(),
        now_ms: 10,
        scope_key: String::new(),
        version: 0,
        unpredictable: false,
    };
    let ctx = Ctx {
        defs: &pack.defs,
        host: &snapshot.host(),
        principal: &principal,
        consumed: &snapshot.consumed,
        now_ms: 10,
        authz: &Allow,
        withheld: &|_| false,
    };
    decide(
        &ctx,
        &ActionMsg {
            action_id: "stock.pick".to_owned(),
            ids: BTreeMap::from([("bin".to_owned(), "b1".to_owned())]),
            input: BTreeMap::from([("qty".to_owned(), qty.into())]),
            idempotency_key: format!("pick-{qty}"),
        },
    )
    .preflight
}

#[test]
fn the_browser_pack_decides_with_inherited_interface_laws() -> TestResult {
    for (governed, qty, refusal) in [
        (true, 5, None),
        (true, 6, Some("law.violated")),
        (false, 6, None),
    ] {
        let preflight = pick(&pack(&documents(governed)?)?, qty);
        let code = preflight.refusal.map(|refusal| refusal.code);
        assert_eq!(code.as_deref(), refusal, "{governed} {qty}");
        assert_eq!(preflight.can_run, refusal.is_none(), "{governed} {qty}");
    }
    let known = "inventory.Location";
    let broken = Some("law.violated");
    for (implements, refusal) in [
        (json!([known]), broken),
        (json!(known), broken),
        (json!({"first": known}), broken),
        (json!({known: {}}), broken),
        (json!({known: true}), broken),
        (json!([[known], 1]), broken),
        (json!([known, null]), broken),
        (json!([known, "inventory.Nowhere"]), broken),
        (json!([known, "stock.Bin"]), broken),
        (json!("inventory.Nowhere"), None),
        (json!(null), None),
        (json!(7), None),
    ] {
        let served = pack(&implementing(implements.clone())?)?;
        for (qty, refusal) in [(5, None), (6, refusal)] {
            let code = pick(&served, qty).refusal.map(|refusal| refusal.code);
            assert_eq!(code.as_deref(), refusal, "{implements} {qty}");
        }
    }
    Ok(())
}

fn keeps_ledger(field: &str, generated: bool) -> TestResult<bool> {
    let mut documents = documents(false)?;
    let mut edit = documents
        .iter()
        .find(|doc| doc.pointer("/payload/actionId").is_some())
        .cloned()
        .ok_or("action")?;
    let id = format!("stock.bin.{field}.edit");
    *edit.pointer_mut("/artifactId").ok_or("artifact")? = json!(format!("{id}.action"));
    *edit.pointer_mut("/payload/actionId").ok_or("action id")? = json!(id);
    let extension = edit
        .pointer_mut("/payload/extensions/norn.v2~11.0.0")
        .ok_or("extension")?;
    *extension
        .pointer_mut("/action/contract/actionId")
        .ok_or("contract")? = json!(id);
    if generated {
        extension
            .as_object_mut()
            .ok_or("clauses")?
            .insert("proseEdit".to_owned(), json!(field));
    }
    documents.push(edit);
    let ledger = r#""declassify":{"ledgerCategory":"stock"}"#;
    Ok(pack(&documents)?
        .definitions_template
        .prefix
        .contains(ledger))
}

#[test]
fn a_generated_edit_stays_in_the_ledger_of_its_record_type() {
    norn_testkit::assert_hegel(24, |tc| {
        let field = tc.draw(gs::from_regex("[a-z]{1,12}").fullmatch(true));
        for generated in [true, false] {
            let kept = keeps_ledger(&field, generated).map_err(|error| error.to_string());
            assert_eq!(kept, Ok(generated), "{field}");
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Declared {
    Own,
    Supertype,
    Subtype,
    Interface,
    Extension,
}

fn set(held: &mut Value, name: &str, value: Value) {
    held[name] = value;
}

fn with_change_rule(member: &str, declared: Declared) -> TestResult<Vec<Value>> {
    let mut documents = documents(false)?;
    let mut field = json!({"id": "ruled__note", "type": {"kind": "text"},
        "constraints": {"nullable": true}});
    let mut rule = json!({});
    match member {
        "immutable" => set(&mut rule, "immutable", json!(true)),
        "immutableAfterCreate" => set(&mut field, "immutableAfterCreate", json!(true)),
        "lifecycle" => {
            field = json!({"id": "ruled__note", "type": {"kind": "enum",
                "values": [{"value": "open"}, {"value": "closed"}]}});
            set(
                &mut rule,
                "lifecycles",
                json!([{"property": "ruled__note", "initial": ["open"],
                "terminal": ["closed"], "immutable": ["closed"],
                "transitions": [{"id": "close", "from": ["open"], "to": "closed"}]}]),
            );
        }
        "open" => {}
        _ => return Err("no such rule".into()),
    }
    let bin = documents
        .iter_mut()
        .find(|doc| doc.pointer("/payload/objectType/name") == Some(&json!("stock.Bin")))
        .ok_or("bin")?;
    let mut other = bin.clone();
    set(&mut other, "artifactId", json!("stock.Ruled.entity"));
    set(&mut other, "name", json!("Ruled"));
    if declared == Declared::Extension {
        set(&mut rule, "namespace", json!("ruled"));
        set(&mut rule, "target", json!("stock.Bin"));
        set(&mut rule, "properties", json!([field]));
        set(
            &mut other,
            "payload",
            json!({"entityVersion": "2.0", "objectTypeExtension": rule}),
        );
        documents.push(other);
        return Ok(documents);
    }
    if declared == Declared::Subtype {
        set(&mut rule, "name", json!("stock.Ruled"));
        set(&mut rule, "extends", json!("stock.Bin"));
        set(&mut rule, "properties", json!([field]));
        set(
            &mut other,
            "payload",
            json!({"entityVersion": "2.0", "objectType": rule}),
        );
        documents.push(other);
        return Ok(documents);
    }
    let own = bin
        .pointer_mut("/payload/objectType")
        .ok_or("object type")?;
    if declared == Declared::Interface {
        let named = json!({"id": "ruled__note", "type": field.get("type")});
        let lifecycles = rule.get("lifecycles").cloned().unwrap_or_else(|| json!([]));
        own.get_mut("properties")
            .and_then(Value::as_array_mut)
            .ok_or("properties")?
            .push(field);
        own.get_mut("implements")
            .and_then(Value::as_array_mut)
            .ok_or("interfaces")?
            .push(json!("stock.Ruled"));
        set(
            &mut other,
            "payload",
            json!({"entityVersion": "2.0", "interface": {"name": "stock.Ruled",
                "properties": [named], "lifecycles": lifecycles}}),
        );
        documents.push(other);
        return Ok(documents);
    }
    if declared == Declared::Supertype {
        set(own, "extends", json!("stock.Ruled"));
        set(&mut rule, "name", json!("stock.Ruled"));
        set(&mut rule, "properties", json!([field]));
        set(
            &mut other,
            "payload",
            json!({"entityVersion": "2.0", "objectType": rule}),
        );
        documents.push(other);
        return Ok(documents);
    }
    own["properties"]
        .as_array_mut()
        .ok_or("properties")?
        .push(field);
    for (name, value) in rule.as_object().into_iter().flatten() {
        own[name] = value.clone();
    }
    Ok(documents)
}

#[test]
fn the_browser_leaves_records_with_change_rules_to_the_server() -> TestResult {
    let rules = ["open", "immutable", "immutableAfterCreate", "lifecycle"];
    let places = [
        Declared::Own,
        Declared::Supertype,
        Declared::Subtype,
        Declared::Interface,
        Declared::Extension,
    ];
    let domain = rules.into_iter().flat_map(|rule| {
        places
            .into_iter()
            .filter(move |place| match place {
                Declared::Own | Declared::Supertype | Declared::Subtype => true,
                Declared::Interface => ["open", "lifecycle"].contains(&rule),
                Declared::Extension => ["open", "immutableAfterCreate"].contains(&rule),
            })
            .map(move |place| (rule, place))
    });
    norn_testkit::finite::check_oracle(domain, |(rule, place)| {
        let preflight = pick(&pack(&with_change_rule(rule, place)?)?, 5);
        let code = preflight.refusal.map(|refusal| refusal.code);
        let expected = (rule != "open").then_some("v2.wasm.unsupported_clause");
        assert_eq!(code.as_deref(), expected, "{rule} {place:?}");
        assert_eq!(preflight.can_run, expected.is_none(), "{rule} {place:?}");
        Ok(())
    })
}

fn with_law_on_list(owner: &str) -> TestResult<Vec<Value>> {
    let mut documents = documents(false)?;
    let bin = documents
        .iter()
        .find(|doc| doc.pointer("/payload/objectType/name") == Some(&json!("stock.Bin")))
        .ok_or("bin")?
        .clone();
    let up = json!({"from": "many", "to": "one"});
    for (name, target, inverse) in [
        ("Crate", "stock.Bin", "crates"),
        ("Label", "stock.Crate", "labels"),
    ] {
        let mut member = bin.clone();
        set(
            &mut member,
            "artifactId",
            json!(format!("stock.{name}.entity")),
        );
        set(&mut member, "name", json!(name));
        set(
            &mut member,
            "payload",
            json!({"entityVersion": "2.0", "objectType": {"name": format!("stock.{name}"),
                "properties": [{"id": "note", "type": {"kind": "integer"}}],
                "links": [{"id": "on", "target": target, "inverse": inverse,
                    "cardinality": up}]}}),
        );
        documents.push(member);
    }
    let role = match owner {
        "stock.Bin" => "crates",
        "stock.Crate" => "labels",
        _ => return Ok(documents),
    };
    let digit = json!({"kind": "int", "lo": 0, "hi": 9});
    let list = json!({"kind": "list", "maxLen": 100,
        "elem": {"kind": "record", "members": {"note": digit}}});
    let expression = json!({"params": [], "body": {"result": 2, "lets": [
        {"id": 0, "ty": list, "op": {"kind": "read", "path": {"alias": "self", "property": role}}},
        {"id": 1, "ty": digit, "op": {"kind": "const", "value": {"kind": "int", "value": 9}}},
        {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "tally", "list": 0,
            "measure": {"kind": "sum-compare", "field": "note", "cmp": "less-or-equal", "rhs": 1}}}
    ]}});
    let mut law = bin;
    set(&mut law, "artifactId", json!("stock.adds_up.law"));
    set(&mut law, "name", json!("adds_up"));
    set(&mut law, "kind", json!("law"));
    set(
        &mut law,
        "payload",
        json!({"id": "stock.adds_up", "lawVersion": "0.1", "owner": "stock",
            "severity": "error", "subject": owner, "modality": {"kind": "always"},
            "response": {"kind": "predicate", "expression": expression}}),
    );
    documents.push(law);
    Ok(documents)
}

#[test]
fn the_browser_leaves_records_in_an_added_up_list_to_the_server() -> TestResult {
    let domain = ["", "stock.Bin", "stock.Crate"];
    norn_testkit::finite::check_oracle(domain, |owner| {
        let preflight = pick(&pack(&with_law_on_list(owner)?)?, 5);
        let code = preflight.refusal.map(|refusal| refusal.code);
        let expected = (owner == "stock.Bin").then_some("v2.wasm.unsupported_clause");
        assert_eq!(code.as_deref(), expected, "{owner}");
        assert_eq!(preflight.can_run, expected.is_none(), "{owner}");
        Ok(())
    })
}

#[test]
fn a_resubmitted_call_has_the_same_input_and_any_ids_it_recorded() -> TestResult {
    let ids = |bin: &str| BTreeMap::from([("bin".to_owned(), bin.to_owned())]);
    let input = |qty: i64| BTreeMap::from([("qty".to_owned(), qty.into())]);
    let asked = |bin: &str, qty: i64| ActionMsg {
        action_id: "stock.pick".to_owned(),
        ids: ids(bin),
        input: input(qty),
        idempotency_key: "once".to_owned(),
    };
    let mut call: ActionCallRecord = serde_json::from_value(json!({
        "actionId": "stock.pick", "object": {"objectType": "stock.Bin", "key": "b1"},
        "input": {}, "actor": "sam", "turn": "once", "transition": "pick", "from": "", "to": ""
    }))?;
    let repeats = [("b1", 5, true), ("b1", 6, false), ("b2", 5, false)];
    norn_testkit::finite::check_property(repeats, |(bin, qty, same)| {
        call.input = call_input(ids("b1"), input(5));
        assert_eq!(resubmits(&call, &asked(bin, qty)), same, "{bin} {qty}");
        call.input = input(5);
        assert_eq!(resubmits(&call, &asked(bin, qty)), qty == 5, "{bin} {qty}");
    });
    Ok(())
}
