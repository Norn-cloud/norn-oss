mod inherited;
mod multiple;

use norn_core::TurnFuel;
use norn_ir::ObjectTypeDef;
use norn_ir::v2::core::Literal;
use norn_ir::v2::ty::CoreType;
use serde_json::{Map, Value, json};

use super::super::super::super::preservation;
use super::super::{ResolvedTypes, Subject};
use super::{
    FIRST, FUEL_ERROR, Fixture, Graph, LAW_ID, LINK, NodeSpec, PEER, PROJECT_FUEL, Result, UNK,
    Writer, graph_with_law, linked_eq_law, root_update_writer, rule,
};
use crate::entity_instance::EffectiveObjectType;
use crate::receipt::ArtifactSetRef;

const EXT_OBJ: &str = "/extensions/norn.v2~11.0.0/object";
const EXT_PROPS: &str = "/extensions/norn.v2~11.0.0/object/properties";

fn base(fx: &mut Fixture) -> Result<Graph<'_>> {
    let law = linked_eq_law(LAW_ID, FIRST, &[LINK], "active");
    graph_with_law(fx, FIRST, LAW_ID, law)
}

fn check(g: &Graph<'_>, eff: Option<&EffectiveObjectType>, linked: bool) -> Result<()> {
    check_fields(g, eff, linked, &["active"])
}

fn check_fields(
    g: &Graph<'_>,
    eff: Option<&EffectiveObjectType>,
    linked: bool,
    fields: &[&str],
) -> Result<()> {
    let e = entry(g, eff)?;
    check_entry(&e, linked, fields)
}

fn entry(g: &Graph<'_>, eff: Option<&EffectiveObjectType>) -> Result<Value> {
    let subject = g.subjects.get(FIRST).ok_or("missing first")?;
    let named = eff.map_or_else(ResolvedTypes::new, |e| ResolvedTypes::from([(PEER, e)]));
    let shapes = preservation::shapes(g.subjects.values(), &named);
    let pins = ArtifactSetRef {
        artifacts: vec![],
        base: vec![],
        sha256: "0".repeat(64),
    };
    let mut fuel = TurnFuel::new(PROJECT_FUEL);
    let mut map = preservation::assess(subject, &pins, &shapes, &mut fuel);
    let e = map.remove(LAW_ID).ok_or("missing preservation entry")?;
    assert_eq!(e.get("reachability"), Some(&json!(UNK)));
    Ok(e)
}

fn check_entry(e: &Value, linked: bool, fields: &[&str]) -> Result<()> {
    let status = if linked { "checked-implication" } else { UNK };
    assert_eq!(e.get("status"), Some(&json!(status)), "{e}");
    if linked {
        assert_eq!(e.get("linkedFields"), Some(&json!(fields)));
        let pin = e.get("pinnedRecord").ok_or("missing pinnedRecord")?;
        assert_eq!(pin.get("objectType"), Some(&json!(PEER)));
        assert_eq!(pin.get("link"), Some(&json!(LINK)));
        let digest = pin
            .get("bindingDigest")
            .and_then(Value::as_str)
            .and_then(|s| s.strip_prefix("sha256:"))
            .ok_or("missing or untagged binding digest")?;
        assert_eq!(digest.len(), 64);
        assert!(
            digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        let certs = e.get("writerCertificates").and_then(Value::as_object);
        assert!(certs.is_some_and(|m| m.contains_key("demo.create_order")));
    } else {
        assert!(e.get("linkedFields").is_none() && e.get("pinnedRecord").is_none());
        assert!(e.get("writerCertificates").is_none());
        let why = e.get("reason").and_then(Value::as_str);
        assert!(why.is_some_and(|s| !s.trim().is_empty() && !s.contains(FUEL_ERROR)));
    }
    Ok(())
}

fn eff(p: &Value) -> Result<EffectiveObjectType> {
    let raw = p.get("objectType").cloned().ok_or("missing objectType")?;
    let def: ObjectTypeDef = serde_json::from_value(raw).map_err(|e| e.to_string())?;
    EffectiveObjectType::standalone(&def).map_err(|e| e.feature)
}

fn node<'a>(fx: &'a mut Fixture, name: &str) -> Result<&'a mut NodeSpec> {
    fx.nodes
        .iter_mut()
        .find(|n| n.name == name)
        .ok_or_else(|| format!("missing {name}"))
}

fn sub<'g, 'a>(g: &'g mut Graph<'a>, name: &str) -> Result<&'g mut Subject<'a>> {
    g.subjects
        .get_mut(name)
        .ok_or_else(|| format!("missing {name}"))
}

fn obj<'a>(val: &'a mut Value, ptr: &str) -> Result<&'a mut Map<String, Value>> {
    val.pointer_mut(ptr)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("missing {ptr}"))
}

fn put<'a>(g: &mut Graph<'a>, t: &str, id: &'a str, ext: &'a Value, creates: bool) -> Result<()> {
    let w = Writer {
        artifact: id,
        extension: ext,
        creates,
        updates: !creates,
    };
    sub(g, t)?.writers.insert(id, w);
    Ok(())
}

fn add_peer_note(fx: &mut Fixture) -> Result<Value> {
    let peer = node(fx, PEER)?;
    let props = peer.payload.pointer_mut("/objectType/properties");
    let props = props.and_then(Value::as_array_mut).ok_or("missing props")?;
    props.push(json!({"id": "note", "type": {"kind": "boolean"}}));
    obj(&mut peer.payload, EXT_PROPS)?.insert("note".into(), json!({"type": CoreType::Bool}));
    let body = json!([{"id": 0, "ty": CoreType::Bool, "op": {"kind": "const", "value": Literal::Bool(false)}}]);
    let ctor = rule("demo.write_note", &json!([]), &body, 0);
    let writes = peer.extension.pointer_mut("/action/writes");
    let writes = writes
        .and_then(Value::as_array_mut)
        .ok_or("missing writes")?;
    writes.push(json!({"binding": "tax", "objectType": PEER, "property": "note", "rule": ctor}));
    let mut edit = root_update_writer(PEER, false, "demo.edit_note");
    obj(&mut edit, "/action/writes/0")?.insert("property".into(), json!("note"));
    Ok(edit)
}

#[test]
fn baseline_controls_unmarked_vs_marked_and_boundaries() -> Result<()> {
    let mut fx = Fixture::new(true);
    let unmarked = eff(&node(&mut fx, PEER)?.payload)?;
    let mut g = base(&mut fx)?;
    check(&g, None, true)?;
    check(&g, Some(&unmarked), true)?;
    sub(&mut g, PEER)?.laws.clear();
    check(&g, None, true)?;
    let peer = sub(&mut g, PEER)?;
    peer.boundaries.insert("connector demo.sync".into());
    check(&g, None, false)?;

    let mut fx = Fixture::new(true);
    let note_edit = add_peer_note(&mut fx)?;
    let mut g = base(&mut fx)?;
    put(&mut g, PEER, "demo.edit_note", &note_edit, false)?;
    check(&g, None, true)?;
    sub(&mut g, PEER)?.writers.remove("demo.create_taxonomy");
    check(&g, None, false)?;
    sub(&mut g, PEER)?.writers.clear();
    check(&g, None, false)?;

    let mut fx = Fixture::new(true);
    let peer = node(&mut fx, PEER)?;
    obj(&mut peer.payload, "/objectType")?.insert("markings".into(), json!(["demo.pii"]));
    obj(&mut peer.payload, EXT_OBJ)?.insert("markings".into(), json!(["demo.pii"]));
    let marked = eff(&peer.payload)?;
    check(&base(&mut fx)?, Some(&marked), false)
}

#[test]
fn unsafe_peer_writers_relink_and_rule_creation_link_lose_claim() -> Result<()> {
    let active = root_update_writer(PEER, true, "demo.rewrite_active");
    let owned = json!({"action": {"contract": {"bindings": [{"name": "owner", "objectType": "demo.Owner", "mode": "pin"}]}, "slice": [{"name": "owner", "objectType": "demo.Owner", "key": "triggerObject"}], "ownedRows": [{"childType": PEER}], "writes": []}});
    let receipt = json!({"action": {"contract": {"bindings": [{"name": "tax", "objectType": PEER, "mode": "pin"}]}, "slice": [{"name": "tax", "objectType": PEER, "key": "triggerObject"}], "acceptReceipt": {"binding": "tax"}, "writes": []}});
    let consume = json!({"action": {"contract": {"bindings": [{"name": "tax", "objectType": PEER, "mode": "consume"}]}, "slice": [{"name": "tax", "objectType": PEER, "key": "triggerObject"}], "writes": []}});
    let slice = json!([{"name": "rec", "objectType": FIRST, "key": "triggerObject"}, {"name": "tax", "objectType": PEER, "key": {"link": {"from": "rec", "link": LINK}}}]);
    let lets = json!([{"id": 0, "ty": CoreType::Bool, "op": {"kind": "read", "path": {"alias": "rec", "property": "ok"}}}]);
    let keep = rule("demo.relink_order", &slice, &lets, 0);
    let relink = json!({"action": {"contract": {"bindings": [{"name": "rec", "objectType": FIRST, "mode": "pin"}, {"name": "tax", "objectType": PEER, "mode": "pin"}]}, "slice": slice, "writes": [{"binding": "rec", "objectType": FIRST, "property": "ok", "rule": keep}], "linkWrites": [{"alias": "rec", "objectType": FIRST, "link": LINK, "targetType": PEER, "targetBinding": "tax"}]}});
    for (target, id, ext, creates) in [
        (PEER, "demo.update_taxonomy", &active, false),
        (PEER, "demo.replace_taxonomy", &owned, true),
        (PEER, "demo.accept_taxonomy", &receipt, false),
        (PEER, "demo.consume_taxonomy", &consume, false),
        (FIRST, "demo.relink_order", &relink, false),
    ] {
        let mut fx = Fixture::new(true);
        let mut g = base(&mut fx)?;
        put(&mut g, target, id, ext, creates)?;
        check(&g, None, false)?;
    }

    let mut fx = Fixture::new(true);
    let text_ty = CoreType::Text { max_bytes: 32 };
    let link_rule = json!({"ruleId": "demo.link_taxonomy", "ruleVersion": "3", "params": {}, "output": &text_ty, "slice": [], "program": {"params": [], "body": {"lets": [{"id": 0, "ty": &text_ty, "op": {"kind": "const", "value": Literal::Text("tax-1".into())}}], "result": 0}}});
    let edge = obj(&mut node(&mut fx, FIRST)?.extension, "/action/linkWrites/0")?;
    edge.remove("targetBinding");
    edge.insert("rule".into(), link_rule);
    check(&base(&mut fx)?, None, false)
}

#[test]
fn malformed_parent_writes_and_unbound_alias_lose_claim() -> Result<()> {
    let mut fx = Fixture::new(true);
    obj(&mut node(&mut fx, PEER)?.extension, "/action/writes/0")?
        .insert("rule".into(), Value::Null);
    check(&base(&mut fx)?, None, false)?;

    let text_ty = CoreType::Text { max_bytes: 32 };
    let wrong_text = json!({
        "ruleId": "demo.bad_active",
        "ruleVersion": "3",
        "params": {},
        "output": &text_ty,
        "slice": [],
        "program": {
            "params": [],
            "body": {
                "lets": [{"id": 0, "ty": &text_ty, "op": {"kind": "const", "value": Literal::Text("yes".into())}}],
                "result": 0
            }
        }
    });
    let mut fx = Fixture::new(true);
    obj(&mut node(&mut fx, PEER)?.extension, "/action/writes/0")?.insert("rule".into(), wrong_text);
    check(&base(&mut fx)?, None, false)?;

    let mut fx = Fixture::new(true);
    let body = json!([{"id": 0, "ty": CoreType::Bool, "op": {"kind": "const", "value": Literal::Bool(false)}}]);
    let extra = rule("demo.extra_active", &json!([]), &body, 0);
    let writes = node(&mut fx, PEER)?
        .extension
        .pointer_mut("/action/writes")
        .and_then(Value::as_array_mut)
        .ok_or("missing writes")?;
    writes
        .push(json!({"binding": "ghost", "objectType": PEER, "property": "active", "rule": extra}));
    check(&base(&mut fx)?, None, false)
}

#[test]
fn empty_peer_alias_slice_and_malformed_owned_rows_lose_claim() -> Result<()> {
    let mut fx = Fixture::new(true);
    let ext = &mut node(&mut fx, FIRST)?.extension;
    for (ptr, key) in [
        ("/action/contract/bindings/1", "name"),
        ("/action/slice/0", "name"),
        ("/action/linkWrites/0", "targetBinding"),
        ("/action/preconditions/0/rule/slice/0", "name"),
        (
            "/action/preconditions/0/rule/program/body/lets/0/op/path",
            "alias",
        ),
        ("/action/writes/0/rule/slice/0", "name"),
        ("/action/writes/0/rule/program/body/lets/0/op/path", "alias"),
    ] {
        obj(ext, ptr)?.insert(key.into(), json!(""));
    }
    check(&base(&mut fx)?, None, false)?;

    for malformed in [json!({}), json!([{}])] {
        let mut fx = Fixture::new(true);
        obj(&mut node(&mut fx, PEER)?.extension, "/action")?.insert("ownedRows".into(), malformed);
        check(&base(&mut fx)?, None, false)?;
    }
    Ok(())
}
