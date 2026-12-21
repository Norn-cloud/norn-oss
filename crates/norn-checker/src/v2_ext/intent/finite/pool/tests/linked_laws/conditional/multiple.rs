mod replacement;

use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::{
    FIRST, Fixture, LAW_ID, LINK, PEER, Result, base, check, graph_with_law, linked_eq_law, node,
    obj, put, rule,
};

const EXT_LINKS: &str = "/extensions/norn.v2~11.0.0/object/links";
const SIBLING: &str = "backup";
const OTHER: &str = "other";

fn card() -> Value {
    json!({"from": "many", "to": "one", "required": true})
}

fn stored_link(id: &str, target: &str) -> Value {
    json!({"id": id, "target": target, "cardinality": card()})
}

fn typed_link(target: &str) -> Value {
    json!({"target": target, "cardinality": card()})
}

fn edge(link: &str, target: &str, binding: &str) -> Value {
    json!({
        "alias": "rec",
        "objectType": FIRST,
        "link": link,
        "targetType": target,
        "targetBinding": binding
    })
}

fn arr<'a>(val: &'a mut Value, ptr: &str) -> Result<&'a mut Vec<Value>> {
    val.pointer_mut(ptr)
        .and_then(Value::as_array_mut)
        .ok_or_else(|| format!("missing {ptr}"))
}

fn sync_rule_slices(ext: &mut Value) -> Result<()> {
    let slice = ext
        .pointer("/action/slice")
        .cloned()
        .ok_or("missing action slice")?;
    obj(ext, "/action/preconditions/0/rule")?.insert("slice".into(), slice.clone());
    obj(ext, "/action/writes/0/rule")?.insert("slice".into(), slice);
    Ok(())
}

fn add_declared_link(fx: &mut Fixture, link: &str, target: &str, first: bool) -> Result<()> {
    let payload = &mut node(fx, FIRST)?.payload;
    let stored = stored_link(link, target);
    let links = arr(payload, "/objectType/links")?;
    if first {
        links.insert(0, stored);
    } else {
        links.push(stored);
    }
    obj(payload, EXT_LINKS)?.insert(link.into(), typed_link(target));
    Ok(())
}

fn add_pin_edge(
    fx: &mut Fixture,
    link: &str,
    target: &str,
    alias: &str,
    first: bool,
) -> Result<()> {
    let ext = &mut node(fx, FIRST)?.extension;
    let binding = json!({"name": alias, "objectType": target, "mode": "pin"});
    let bindings = arr(ext, "/action/contract/bindings")?;
    if first {
        bindings.insert(1, binding);
    } else {
        bindings.push(binding);
    }
    let item = json!({"name": alias, "objectType": target, "key": "triggerObject"});
    let slice = arr(ext, "/action/slice")?;
    if first {
        slice.insert(0, item);
    } else {
        slice.push(item);
    }
    sync_rule_slices(ext)?;
    let write = edge(link, target, alias);
    let writes = arr(ext, "/action/linkWrites")?;
    if first {
        writes.insert(0, write);
    } else {
        writes.push(write);
    }
    Ok(())
}

fn with_sibling(sibling_first: bool) -> Result<Fixture> {
    let mut fx = Fixture::new(true);
    add_declared_link(&mut fx, SIBLING, PEER, sibling_first)?;
    add_pin_edge(&mut fx, SIBLING, PEER, OTHER, sibling_first)?;
    Ok(fx)
}

fn edit_writer(read_alias: &str, sibling_link: &str, sibling_first: bool) -> Value {
    let tax = json!({
        "name": "tax",
        "objectType": PEER,
        "key": {"link": {"from": "rec", "link": LINK}}
    });
    let other = json!({
        "name": OTHER,
        "objectType": PEER,
        "key": {"link": {"from": "rec", "link": sibling_link}}
    });
    let mut slice = vec![json!({"name": "rec", "objectType": FIRST, "key": "triggerObject"})];
    let mut bindings = vec![json!({"name": "rec", "objectType": FIRST, "mode": "pin"})];
    if sibling_first {
        slice.push(other);
        slice.push(tax);
        bindings.push(json!({"name": OTHER, "objectType": PEER, "mode": "pin"}));
        bindings.push(json!({"name": "tax", "objectType": PEER, "mode": "pin"}));
    } else {
        slice.push(tax);
        slice.push(other);
        bindings.push(json!({"name": "tax", "objectType": PEER, "mode": "pin"}));
        bindings.push(json!({"name": OTHER, "objectType": PEER, "mode": "pin"}));
    }
    let slice = Value::Array(slice);
    let read = json!({
        "id": 0,
        "ty": CoreType::Bool,
        "op": {"kind": "read", "path": {"alias": read_alias, "property": "active"}}
    });
    let write = rule("demo.edit_order_ok", &slice, &json!([read]), 0);
    json!({"action": {
        "contract": {"bindings": bindings},
        "slice": slice,
        "writes": [{"binding": "rec", "objectType": FIRST, "property": "ok", "rule": write}]
    }})
}

#[test]
fn sibling_link_preserves_alias_identity_and_order() -> Result<()> {
    for sibling_first in [false, true] {
        let mut fx = with_sibling(sibling_first)?;
        check(&base(&mut fx)?, None, true)?;

        let mut fx = with_sibling(sibling_first)?;
        let edit = edit_writer("tax", SIBLING, sibling_first);
        let mut g = base(&mut fx)?;
        put(&mut g, FIRST, "demo.edit_order", &edit, false)?;
        check(&g, None, true)?;
    }
    Ok(())
}

#[test]
fn mandatory_direct_one_links_and_cap_16() -> Result<()> {
    let mut fx = Fixture::new(true);
    for idx in 1..=15 {
        let link = format!("extra_{idx:02}");
        let alias = format!("peer_{idx:02}");
        add_declared_link(&mut fx, &link, PEER, false)?;
        add_pin_edge(&mut fx, &link, PEER, &alias, false)?;
    }
    check(&base(&mut fx)?, None, true)?;

    add_declared_link(&mut fx, "extra_16", PEER, false)?;
    add_pin_edge(&mut fx, "extra_16", PEER, "peer_16", false)?;
    check(&base(&mut fx)?, None, false)?;

    for bad_card in [
        json!({"from": "many", "to": "one", "required": false}),
        json!({"from": "many", "to": "many", "required": true}),
        json!({"from": "one", "to": "one", "required": true}),
    ] {
        let mut fx = with_sibling(false)?;
        let payload = &mut node(&mut fx, FIRST)?.payload;
        obj(payload, "/objectType/links/1")?.insert("cardinality".into(), bad_card.clone());
        obj(payload, &format!("{EXT_LINKS}/{SIBLING}"))?.insert("cardinality".into(), bad_card);
        check(&base(&mut fx)?, None, false)?;
    }

    for (key, value) in [("acyclic", json!(true)), ("inverse", json!("orders"))] {
        let mut fx = with_sibling(false)?;
        obj(&mut node(&mut fx, FIRST)?.payload, "/objectType/links/1")?.insert(key.into(), value);
        check(&base(&mut fx)?, None, false)?;
    }

    let mut fx = Fixture::new(true);
    add_declared_link(&mut fx, SIBLING, FIRST, false)?;
    arr(&mut node(&mut fx, FIRST)?.extension, "/action/linkWrites")?
        .push(edge(SIBLING, FIRST, "rec"));
    check(&base(&mut fx)?, None, false)?;

    let mut fx = Fixture::new(true);
    add_declared_link(&mut fx, "ok", PEER, false)?;
    add_pin_edge(&mut fx, "ok", PEER, OTHER, false)?;
    check(&base(&mut fx)?, None, false)
}

#[test]
fn typed_and_stored_sibling_mismatch_lose_claim() -> Result<()> {
    let mut fx = with_sibling(false)?;
    obj(&mut node(&mut fx, FIRST)?.payload, EXT_LINKS)?.remove(SIBLING);
    check(&base(&mut fx)?, None, false)?;

    let mut fx = Fixture::new(true);
    obj(&mut node(&mut fx, FIRST)?.payload, EXT_LINKS)?.insert(SIBLING.into(), typed_link(PEER));
    check(&base(&mut fx)?, None, false)?;

    let mut fx = with_sibling(false)?;
    let links = obj(&mut node(&mut fx, FIRST)?.payload, EXT_LINKS)?;
    links.remove(SIBLING);
    links.insert("renamed".into(), typed_link(PEER));
    check(&base(&mut fx)?, None, false)?;

    let mut fx = with_sibling(false)?;
    obj(
        &mut node(&mut fx, FIRST)?.payload,
        &format!("{EXT_LINKS}/{SIBLING}"),
    )?
    .insert("target".into(), json!("demo.Invoice"));
    check(&base(&mut fx)?, None, false)?;

    let mut fx = with_sibling(false)?;
    obj(
        &mut node(&mut fx, FIRST)?.payload,
        &format!("{EXT_LINKS}/{SIBLING}/cardinality"),
    )?
    .insert("required".into(), json!(false));
    check(&base(&mut fx)?, None, false)?;

    let mut fx = with_sibling(false)?;
    obj(
        &mut node(&mut fx, FIRST)?.payload,
        &format!("{EXT_LINKS}/{SIBLING}"),
    )?
    .insert("extra".into(), json!(true));
    check(&base(&mut fx)?, None, false)
}

#[test]
fn duplicate_link_names_and_link_writes_lose_claim() -> Result<()> {
    let mut fx = Fixture::new(true);
    arr(&mut node(&mut fx, FIRST)?.payload, "/objectType/links")?.push(stored_link(LINK, PEER));
    check(&base(&mut fx)?, None, false)?;

    let mut fx = with_sibling(false)?;
    arr(&mut node(&mut fx, FIRST)?.payload, "/objectType/links")?.push(stored_link(SIBLING, PEER));
    check(&base(&mut fx)?, None, false)?;

    for binding in ["tax", OTHER] {
        let mut fx = with_sibling(false)?;
        arr(&mut node(&mut fx, FIRST)?.extension, "/action/linkWrites")?
            .push(edge(LINK, PEER, binding));
        check(&base(&mut fx)?, None, false)?;
    }

    let mut fx = with_sibling(false)?;
    let writes = arr(&mut node(&mut fx, FIRST)?.extension, "/action/linkWrites")?;
    *writes = vec![edge(SIBLING, PEER, "tax")];
    check(&base(&mut fx)?, None, false)?;

    let mut fx = with_sibling(false)?;
    let edit = edit_writer("tax", LINK, false);
    let mut g = base(&mut fx)?;
    put(&mut g, FIRST, "demo.edit_order", &edit, false)?;
    check(&g, None, false)
}

#[test]
fn wrong_selected_alias_loses_claim() -> Result<()> {
    let mut fx = with_sibling(false)?;
    let writes = arr(&mut node(&mut fx, FIRST)?.extension, "/action/linkWrites")?;
    *writes = vec![edge(LINK, PEER, OTHER), edge(SIBLING, PEER, "tax")];
    check(&base(&mut fx)?, None, false)?;

    let mut fx = with_sibling(false)?;
    let ext = &mut node(&mut fx, FIRST)?.extension;
    obj(
        ext,
        "/action/preconditions/0/rule/program/body/lets/0/op/path",
    )?
    .insert("alias".into(), json!(OTHER));
    obj(ext, "/action/writes/0/rule/program/body/lets/0/op/path")?
        .insert("alias".into(), json!(OTHER));
    check(&base(&mut fx)?, None, false)?;

    for sibling_first in [false, true] {
        let mut fx = with_sibling(sibling_first)?;
        let edit = edit_writer(OTHER, SIBLING, sibling_first);
        let mut g = base(&mut fx)?;
        put(&mut g, FIRST, "demo.edit_order", &edit, false)?;
        check(&g, None, false)?;
    }
    Ok(())
}

#[test]
fn law_mixing_declared_references_binds_both_and_rejects_unknown_role() -> Result<()> {
    let mut fx = with_sibling(false)?;
    let slice = node(&mut fx, FIRST)?
        .extension
        .pointer("/action/slice")
        .cloned()
        .ok_or("missing slice")?;
    let write_lets = json!([
        {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "tax", "property": "active"}}},
        {"id": 1, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": OTHER, "property": "active"}}},
        {"id": 2, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
    ]);
    let write = rule("demo.Order.mixed_ok", &slice, &write_lets, 2);
    obj(&mut node(&mut fx, FIRST)?.extension, "/action/writes/0")?.insert("rule".into(), write);
    let law_slice = json!([{"name": "rec", "objectType": FIRST, "key": "triggerObject"}]);
    let law_lets = json!([
        {"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "rec", "property": "ok"}}},
        {"id": 1, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "rec", "hops": [LINK], "property": "active"}}},
        {"id": 2, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "rec", "hops": [SIBLING], "property": "active"}}},
        {"id": 3, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 1, "rhs": 2}},
        {"id": 4, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 3}}
    ]);
    let mixed = rule(LAW_ID, &law_slice, &law_lets, 4);
    let result = super::entry(&graph_with_law(&mut fx, FIRST, LAW_ID, mixed)?, None)?;
    assert_eq!(
        result.get("status"),
        Some(&json!("checked-implication")),
        "{result}"
    );
    assert_eq!(
        result.get("linkedFields"),
        Some(&json!({(LINK):["active"], (SIBLING):["active"]}))
    );
    let pins = result
        .pointer("/pinnedRecord/targets")
        .and_then(Value::as_array)
        .ok_or("missing roles")?;
    let [first, second] = pins.as_slice() else {
        return Err("expected two references".into());
    };
    for (pin, name) in [(first, SIBLING), (second, LINK)] {
        assert_eq!(pin.get("link"), Some(&json!(name)));
        assert_eq!(pin.get("objectType"), Some(&json!(PEER)));
    }
    let digest = first
        .get("bindingDigest")
        .and_then(Value::as_str)
        .ok_or("missing binding")?;
    assert_eq!(
        second.get("bindingDigest").and_then(Value::as_str),
        Some(digest)
    );
    assert!(
        result
            .pointer("/writerCertificates/demo.create_order")
            .is_some()
    );

    let mut fx = with_sibling(false)?;
    let ghost = linked_eq_law(LAW_ID, FIRST, &["ghost"], "active");
    check(&graph_with_law(&mut fx, FIRST, LAW_ID, ghost)?, None, false)
}
