use norn_ir::v2::core::Literal;
use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::super::super::super::SECOND;
use super::super::super::{
    CHECKED, EXHAUSTIVE, check as check_pool, check_closed_unknown, check_untouched_root, run,
};
use super::super::{
    EXT_PROPS, FIRST, Fixture, LINK, PEER, PROJECT_FUEL, Result, UNK, add_peer_note, base, check,
    node, obj, put, rule,
};
use super::{OTHER, SIBLING, arr, edge, with_sibling};

const NEXT: &str = "next";
const NEXT_SIBLING: &str = "next_backup";

fn pin_binding(name: &str, object_type: &str) -> Value {
    json!({"name": name, "objectType": object_type, "mode": "pin"})
}

fn trigger_slice(name: &str, object_type: &str) -> Value {
    json!({"name": name, "objectType": object_type, "key": "triggerObject"})
}

fn link_slice(name: &str, object_type: &str, link: &str) -> Value {
    json!({
        "name": name,
        "objectType": object_type,
        "key": {"link": {"from": "rec", "link": link}}
    })
}

fn read_write(
    rule_id: &str,
    slice: &Value,
    property: &str,
    read_alias: &str,
    read_prop: &str,
) -> Value {
    let read = json!({
        "id": 0,
        "ty": CoreType::Bool,
        "op": {"kind": "read", "path": {"alias": read_alias, "property": read_prop}}
    });
    json!({
        "binding": "rec",
        "objectType": FIRST,
        "property": property,
        "rule": rule(rule_id, slice, &json!([read]), 0)
    })
}

fn const_write(rule_id: &str, slice: &Value, property: &str, value: bool) -> Value {
    let body = json!([{
        "id": 0,
        "ty": CoreType::Bool,
        "op": {"kind": "const", "value": Literal::Bool(value)}
    }]);
    json!({
        "binding": "rec",
        "objectType": FIRST,
        "property": property,
        "rule": rule(rule_id, slice, &body, 0)
    })
}

fn relink_shape(include_old: bool, next_first: bool) -> (Vec<Value>, Value) {
    let mut bindings = vec![pin_binding("rec", FIRST)];
    let mut slice = vec![trigger_slice("rec", FIRST)];
    if include_old {
        if next_first {
            bindings.push(pin_binding(NEXT, PEER));
            bindings.push(pin_binding("tax", PEER));
            slice.push(trigger_slice(NEXT, PEER));
            slice.push(link_slice("tax", PEER, LINK));
        } else {
            bindings.push(pin_binding("tax", PEER));
            bindings.push(pin_binding(NEXT, PEER));
            slice.push(link_slice("tax", PEER, LINK));
            slice.push(trigger_slice(NEXT, PEER));
        }
    } else {
        bindings.push(pin_binding(NEXT, PEER));
        slice.push(trigger_slice(NEXT, PEER));
    }
    (bindings, Value::Array(slice))
}

fn relink_writer(include_old: bool, next_first: bool, read_alias: &str, read_prop: &str) -> Value {
    let (bindings, slice) = relink_shape(include_old, next_first);
    let write = read_write("demo.relink_order_ok", &slice, "ok", read_alias, read_prop);
    json!({"action": {
        "contract": {"bindings": bindings},
        "slice": slice,
        "writes": [write],
        "linkWrites": [edge(LINK, PEER, NEXT)]
    }})
}

fn add_order_note(fx: &mut Fixture) -> Result<()> {
    let first = node(fx, FIRST)?;
    arr(&mut first.payload, "/objectType/properties")?
        .push(json!({"id": "note", "type": {"kind": "boolean"}}));
    obj(&mut first.payload, EXT_PROPS)?.insert("note".into(), json!({"type": CoreType::Bool}));
    let slice = first
        .extension
        .pointer("/action/slice")
        .cloned()
        .ok_or("missing slice")?;
    let write = const_write("demo.write_order_note", &slice, "note", false);
    arr(&mut first.extension, "/action/writes")?.push(write);
    Ok(())
}

#[test]
fn relink_edit_copies_new_target_and_stays_conditional() -> Result<()> {
    let mut fx = Fixture::new(true);
    let relink = relink_writer(false, false, NEXT, "active");
    let mut g = base(&mut fx)?;
    let (before, _) = run(&g, &[PEER, FIRST], PROJECT_FUEL)?;
    check_pool(&before, &[(PEER, EXHAUSTIVE), (FIRST, CHECKED)]);

    put(&mut g, FIRST, "demo.relink_order", &relink, false)?;
    check(&g, None, true)?;
    let (after, _) = run(&g, &[PEER, FIRST], PROJECT_FUEL)?;
    check_pool(&after, &[(PEER, EXHAUSTIVE), (FIRST, UNK)]);
    check_untouched_root(&after)?;
    check_closed_unknown(&after, FIRST)?;

    for next_first in [false, true] {
        let mut fx = Fixture::new(true);
        let relink = relink_writer(true, next_first, NEXT, "active");
        let mut g = base(&mut fx)?;
        put(&mut g, FIRST, "demo.relink_order", &relink, false)?;
        check(&g, None, true)?;
        let (report, _) = run(&g, &[PEER, FIRST], PROJECT_FUEL)?;
        check_pool(&report, &[(PEER, EXHAUSTIVE), (FIRST, UNK)]);
        check_untouched_root(&report)?;
        check_closed_unknown(&report, FIRST)?;
    }
    Ok(())
}

#[test]
fn relink_edit_rejects_stale_old_value_and_old_hypothesis() -> Result<()> {
    for next_first in [false, true] {
        let mut fx = Fixture::new(true);
        let stale_peer = relink_writer(true, next_first, "tax", "active");
        let mut g = base(&mut fx)?;
        put(&mut g, FIRST, "demo.relink_order", &stale_peer, false)?;
        check(&g, None, false)?;

        let mut fx = Fixture::new(true);
        let stale_field = relink_writer(true, next_first, "rec", "ok");
        let mut g = base(&mut fx)?;
        put(&mut g, FIRST, "demo.relink_order", &stale_field, false)?;
        check(&g, None, false)?;
    }

    let mut fx = Fixture::new(true);
    let keep_old = relink_writer(false, false, "rec", "ok");
    let mut g = base(&mut fx)?;
    put(&mut g, FIRST, "demo.relink_order", &keep_old, false)?;
    check(&g, None, false)?;

    let mut fx = Fixture::new(true);
    let (bindings, slice) = relink_shape(false, false);
    let link_only = json!({"action": {
        "contract": {"bindings": bindings},
        "slice": slice,
        "writes": [],
        "linkWrites": [edge(LINK, PEER, NEXT)]
    }});
    let mut g = base(&mut fx)?;
    put(&mut g, FIRST, "demo.relink_order", &link_only, false)?;
    check(&g, None, false)
}

#[test]
fn relink_edit_rejects_unrelated_field_only_change() -> Result<()> {
    let mut fx = Fixture::new(true);
    add_order_note(&mut fx)?;
    check(&base(&mut fx)?, None, true)?;

    let mut fx = Fixture::new(true);
    add_order_note(&mut fx)?;
    let plain_slice = json!([trigger_slice("rec", FIRST)]);
    let plain_note = json!({"action": {
        "contract": {"bindings": [pin_binding("rec", FIRST)]},
        "slice": plain_slice,
        "writes": [const_write("demo.edit_order_note", &plain_slice, "note", true)]
    }});
    let mut g = base(&mut fx)?;
    put(&mut g, FIRST, "demo.edit_order_note", &plain_note, false)?;
    check(&g, None, true)?;

    let mut fx = Fixture::new(true);
    add_order_note(&mut fx)?;
    let (bindings, slice) = relink_shape(false, false);
    let note_and_ok = json!({"action": {
        "contract": {"bindings": bindings},
        "slice": slice,
        "writes": [
            const_write("demo.relink_order_note", &slice, "note", true),
            read_write("demo.relink_order_ok", &slice, "ok", NEXT, "active")
        ],
        "linkWrites": [edge(LINK, PEER, NEXT)]
    }});
    let mut g = base(&mut fx)?;
    put(&mut g, FIRST, "demo.relink_order", &note_and_ok, false)?;
    check(&g, None, true)?;

    for (include_old, next_first) in [(false, false), (true, false), (true, true)] {
        let mut fx = Fixture::new(true);
        add_order_note(&mut fx)?;
        let (bindings, slice) = relink_shape(include_old, next_first);
        let note_only = json!({"action": {
            "contract": {"bindings": bindings},
            "slice": slice,
            "writes": [const_write("demo.relink_order_note", &slice, "note", true)],
            "linkWrites": [edge(LINK, PEER, NEXT)]
        }});
        let mut g = base(&mut fx)?;
        put(&mut g, FIRST, "demo.relink_order", &note_only, false)?;
        check(&g, None, false)?;
    }
    Ok(())
}

#[test]
fn relink_edit_rejects_invalid_target_binding_sources() -> Result<()> {
    let mut fx = Fixture::new(true);
    let prev_slice = json!([trigger_slice("rec", FIRST), link_slice("tax", PEER, LINK)]);
    let prev_target = json!({"action": {
        "contract": {"bindings": [pin_binding("rec", FIRST), pin_binding("tax", PEER)]},
        "slice": prev_slice,
        "writes": [read_write("demo.relink_prev_ok", &prev_slice, "ok", "tax", "active")],
        "linkWrites": [edge(LINK, PEER, "tax")]
    }});
    let mut g = base(&mut fx)?;
    put(&mut g, FIRST, "demo.relink_order", &prev_target, false)?;
    check(&g, None, false)?;

    for next_first in [false, true] {
        let mut fx = Fixture::new(true);
        let (bindings, slice) = relink_shape(true, next_first);
        let prev_in_dual = json!({"action": {
            "contract": {"bindings": bindings},
            "slice": slice,
            "writes": [read_write("demo.relink_prev_dual", &slice, "ok", "tax", "active")],
            "linkWrites": [edge(LINK, PEER, "tax")]
        }});
        let mut g = base(&mut fx)?;
        put(&mut g, FIRST, "demo.relink_order", &prev_in_dual, false)?;
        check(&g, None, false)?;
    }

    let mut fx = with_sibling(false)?;
    let sib_slice = json!([
        trigger_slice("rec", FIRST),
        link_slice(OTHER, PEER, SIBLING)
    ]);
    let sib_source = json!({"action": {
        "contract": {"bindings": [pin_binding("rec", FIRST), pin_binding(OTHER, PEER)]},
        "slice": sib_slice,
        "writes": [read_write("demo.relink_sibling_source", &sib_slice, "ok", OTHER, "active")],
        "linkWrites": [edge(LINK, PEER, OTHER)]
    }});
    let mut g = base(&mut fx)?;
    put(&mut g, FIRST, "demo.relink_order", &sib_source, false)?;
    check(&g, None, false)?;

    for (mode, loaded, optional) in [
        ("pin", true, true),
        ("pin", false, false),
        ("consume", true, false),
        ("produce", false, false),
    ] {
        let mut fx = Fixture::new(true);
        let mut entries = vec![trigger_slice("rec", FIRST)];
        if loaded {
            entries.push(
                json!({"name":NEXT,"objectType":PEER,"key":"triggerObject","optional":optional}),
            );
        }
        let slice = Value::Array(entries);
        let (source, field) = if loaded {
            (NEXT, "active")
        } else {
            ("rec", "ok")
        };
        let invalid = json!({"action": {
            "contract":{"bindings":[pin_binding("rec",FIRST),{"name":NEXT,"objectType":PEER,"mode":mode}]},
            "slice":slice,
            "writes":[read_write("demo.relink_target",&slice,"ok",source,field)],
            "linkWrites":[edge(LINK,PEER,NEXT)]
        }});
        let mut g = base(&mut fx)?;
        put(&mut g, FIRST, "demo.relink_order", &invalid, false)?;
        check(&g, None, false)?;
    }

    for target_type in [PEER, SECOND] {
        let mut fx = Fixture::new(true);
        let wrong_slice = json!([trigger_slice("rec", FIRST), trigger_slice(NEXT, SECOND)]);
        let wrong_type = json!({"action": {
            "contract": {"bindings": [pin_binding("rec", FIRST), pin_binding(NEXT, SECOND)]},
            "slice": wrong_slice,
            "writes": [read_write("demo.relink_wrong_type", &wrong_slice, "ok", NEXT, "ok")],
            "linkWrites": [edge(LINK, target_type, NEXT)]
        }});
        let mut g = base(&mut fx)?;
        put(&mut g, FIRST, "demo.relink_order", &wrong_type, false)?;
        check(&g, None, false)?;
    }

    let mut fx = Fixture::new(true);
    let mut rule_target = relink_writer(false, false, NEXT, "active");
    let text_ty = CoreType::Text { max_bytes: 32 };
    let link_rule = json!({
        "ruleId": "demo.relink_rule_target",
        "ruleVersion": "3",
        "params": {},
        "output": &text_ty,
        "slice": [],
        "program": {
            "params": [],
            "body": {
                "lets": [{"id": 0, "ty": &text_ty, "op": {"kind": "const", "value": Literal::Text("tax-1".into())}}],
                "result": 0
            }
        }
    });
    let lw = obj(&mut rule_target, "/action/linkWrites/0")?;
    lw.remove("targetBinding");
    lw.insert("rule".into(), link_rule);
    let mut g = base(&mut fx)?;
    put(&mut g, FIRST, "demo.relink_order", &rule_target, false)?;
    check(&g, None, false)?;

    let mut fx = Fixture::new(true);
    let self_slice = json!([trigger_slice("rec", FIRST)]);
    let self_target = json!({"action": {
        "contract": {"bindings": [pin_binding("rec", FIRST)]},
        "slice": self_slice,
        "writes": [read_write("demo.relink_self", &self_slice, "ok", "rec", "ok")],
        "linkWrites": [edge(LINK, PEER, "rec")]
    }});
    let mut g = base(&mut fx)?;
    put(&mut g, FIRST, "demo.relink_order", &self_target, false)?;
    check(&g, None, false)
}

#[test]
fn secondary_read_only_target_pin_preserves_only_immutable_fields() -> Result<()> {
    for (field, expected) in [("note", true), ("active", false)] {
        let mut fx = Fixture::new(true);
        let mut edit = add_peer_note(&mut fx)?;
        arr(&mut edit, "/action/contract/bindings")?.push(pin_binding("source", PEER));
        arr(&mut edit, "/action/slice")?.push(trigger_slice("source", PEER));
        let slice = edit.pointer("/action/slice").ok_or("missing slice")?;
        let read = json!({"id":0,"ty":CoreType::Bool,"op":{"kind":"read","path":{"alias":"source","property":"note"}}});
        let rhs = rule("demo.read_secondary", slice, &json!([read]), 0);
        let write = obj(&mut edit, "/action/writes/0")?;
        write.insert("property".into(), json!(field));
        write.insert("rule".into(), rhs);
        let mut g = base(&mut fx)?;
        put(&mut g, PEER, "demo.edit_note", &edit, false)?;
        check(&g, None, expected)?;
    }
    Ok(())
}

#[test]
fn sibling_link_replacement_preserves_selected_link_claim() -> Result<()> {
    for sibling_first in [false, true] {
        for (include_old, next_first, source, field, expected) in [
            (false, false, "rec", "ok", true),
            (false, false, "", "", true),
            (true, false, "tax", "active", true),
            (true, true, "tax", "active", true),
            (true, false, NEXT, "active", false),
            (true, true, NEXT, "active", false),
        ] {
            let mut fx = with_sibling(sibling_first)?;
            let (bindings, slice) = relink_shape(include_old, next_first);
            let writes = if source.is_empty() {
                Vec::new()
            } else {
                vec![read_write("demo.edit_sibling", &slice, "ok", source, field)]
            };
            let edit = json!({"action":{
                "contract":{"bindings":bindings}, "slice":slice,
                "writes":writes, "linkWrites":[edge(SIBLING,PEER,NEXT)]
            }});
            let mut g = base(&mut fx)?;
            put(&mut g, FIRST, "demo.relink_sibling", &edit, false)?;
            check(&g, None, expected)?;
        }
        let both_bindings = vec![
            pin_binding("rec", FIRST),
            pin_binding(NEXT, PEER),
            pin_binding(NEXT_SIBLING, PEER),
        ];
        let both_slice = json!([
            trigger_slice("rec", FIRST),
            trigger_slice(NEXT, PEER),
            trigger_slice(NEXT_SIBLING, PEER)
        ]);
        let both_links = vec![edge(LINK, PEER, NEXT), edge(SIBLING, PEER, NEXT_SIBLING)];
        for (read_alias, read_prop, expected) in [
            (NEXT, "active", true),
            (NEXT_SIBLING, "active", false),
            ("rec", "ok", false),
        ] {
            let mut fx = with_sibling(sibling_first)?;
            let edit = json!({"action": {
                "contract": {"bindings": &both_bindings},
                "slice": &both_slice,
                "writes": [read_write("demo.relink_both", &both_slice, "ok", read_alias, read_prop)],
                "linkWrites": &both_links
            }});
            let mut g = base(&mut fx)?;
            put(&mut g, FIRST, "demo.relink_both", &edit, false)?;
            check(&g, None, expected)?;
        }
    }
    Ok(())
}
