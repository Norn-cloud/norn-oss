use std::collections::{BTreeMap, BTreeSet};

use norn_core::Value as Cell;
use norn_ir::ObjectTypeName;
use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::super::linked::Link;
use super::dependency::Scope;
use super::{Action, Columns, Program, Result, Row, SYSTEM_PREFIX, Shape, direct_input};

const OBJECT: &str = "demo.Vault";
const ALIAS: &str = "row";
const ONE: &[&str] = &["secret"];

fn t(max_bytes: u32) -> CoreType {
    CoreType::Text { max_bytes }
}

fn cols(names: &[&str]) -> Columns {
    Columns {
        names: names.iter().copied().map(str::to_owned).collect(),
        ..Columns::default()
    }
}

fn shape() -> Shape {
    Shape::from(["note", "secret", "other"].map(|k| (k.into(), t(16))))
}

fn rule(id: &str, param: Option<(&str, u32)>, out: &CoreType, body: &Value) -> Result<Program> {
    let (mut inputs, mut params, mut slots) = (Shape::new(), BTreeMap::new(), Vec::new());
    let slice = if let Some((name, max)) = param {
        let ty = t(max);
        params.insert(name, ty.clone());
        slots.push(json!({"name": name, "ty": ty}));
        inputs.insert(name.to_owned(), ty);
        json!([])
    } else {
        json!([{"key": "triggerObject", "name": ALIAS, "objectType": OBJECT}])
    };
    let raw = json!({"ruleId": id, "ruleVersion": "3", "params": params, "output": out, "slice": slice, "program": {"params": slots, "body": body}});
    Program::for_row(&raw, ALIAS, OBJECT, &inputs, &shape(), out)
}

fn param_ty(id: &str, name: &str, pmax: u32, lmax: u32, omax: u32) -> Result<Program> {
    let body = json!({"lets": [{"id": 0, "ty": t(lmax), "op": {"kind": "param", "param": 0}}], "result": 0});
    rule(id, Some((name, pmax)), &t(omax), &body)
}

fn param(name: &str) -> Result<Program> {
    param_ty("r.p", name, 16, 16, 16)
}

fn eq(src: &str, is_param: bool) -> Result<Program> {
    let op = if is_param {
        json!({"kind": "param", "param": 0})
    } else {
        json!({"kind": "read", "path": {"alias": ALIAS, "property": src}})
    };
    let body = json!({"lets": [{"id": 0, "ty": t(16), "op": op}, {"id": 1, "ty": CoreType::Bool, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 0}}], "result": 1});
    let inp = is_param.then_some((src, 16));
    rule("r.eq", inp, &CoreType::Bool, &body)
}

fn run(m: &[&str], l: Option<Program>, g: Option<Program>, w: Vec<(&str, Program)>) -> Result<()> {
    let laws = l.into_iter().map(|p| ("l".to_owned(), p)).collect();
    let binding = ResourceBinding {
        name: ALIAS.to_owned(),
        object_type: ObjectTypeName(OBJECT.to_owned()),
        mode: BindingMode::Pin,
        object_id_field: None,
    };
    let writes = w.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    let act = Action {
        binding,
        needs_peer: false,
        lifecycle: None,
        sampled_day: None,
        inputs: Shape::new(),
        refusals: g.into_iter().collect(),
        writes,
    };
    cols(m).check(Scope::Direct, &laws, &BTreeMap::from([("w".into(), act)]))
}

fn err<T>(res: Result<T>, expected: &str) {
    assert_eq!(res.err().as_deref(), Some(expected));
}

#[test]
fn accepts_dedicated_input_and_strips_public_target() -> Result<()> {
    let sw = param("secret_in")?;
    assert_eq!(direct_input(&sw)?, "secret_in");
    let (law, guard) = (Some(eq("note", false)?), Some(eq("note_in", true)?));
    let writes = vec![("secret", sw), ("note", param("note_in")?)];
    run(ONE, law, guard, writes)?;

    let marked = cols(ONE);
    assert!(marked.active() && marked.field_count() == 1);
    let ok = Cell::Text("ok".into());
    let row = Row::from([
        ("note".into(), ok.clone()),
        ("secret".into(), Cell::Text("x".into())),
    ]);
    let mut second = row.clone();
    second.insert("secret".to_owned(), Cell::Text("another".into()));
    let target = marked.public_target(
        shape(),
        vec![vec![row, second]],
        [7_u8; 32],
        &BTreeMap::new(),
    );
    assert_eq!(target.binding, [7_u8; 32]);
    assert!(!target.shape.contains_key("secret") && target.shape.get("note") == Some(&t(16)));
    assert_eq!(target.samples.len(), 1);
    assert_eq!(target.samples.iter().flatten().count(), 1);
    for sample in target.samples.iter().flatten() {
        assert!(!sample.contains_key("secret") && sample.get("note") == Some(&ok));
    }
    Ok(())
}

#[test]
fn forbids_marked_reads_and_coupled_scope() -> Result<()> {
    let msg = "the writer model cannot read a marked column";
    err(run(ONE, Some(eq("secret", false)?), None, vec![]), msg);
    err(run(ONE, None, Some(eq("secret", false)?), vec![]), msg);
    let read_body = json!({"lets": [{"id": 0, "ty": t(16), "op": {"kind": "read", "path": {"alias": ALIAS, "property": "secret"}}}], "result": 0});
    let leak = vec![("note", rule("r.f", None, &t(16), &read_body)?)];
    err(run(ONE, None, None, leak), msg);
    let (other, joint) = (Shape::new(), BTreeSet::new());
    let (empty, none) = (BTreeMap::new(), BTreeMap::new());
    let link = Link {
        name: "parent",
        target: "demo.Parent",
    };
    let scope = Scope::Coupled {
        source: OBJECT,
        link,
        other: &other,
        joint: &joint,
        immutable: None,
    };
    let cmsg = "coupled writers require unmarked columns";
    err(cols(ONE).check(scope, &empty, &none), cmsg);
    cols(&[]).check(scope, &empty, &none)
}

#[test]
fn forbids_reusing_marked_input_in_public_or_marked_sinks() -> Result<()> {
    let msg = "public operations cannot use a marked assignment input";
    let pub_w = vec![("secret", param("p")?), ("note", param("p")?)];
    err(run(ONE, None, None, pub_w), msg);
    let sec_w = vec![("secret", param("p")?)];
    err(run(ONE, None, Some(eq("p", true)?), sec_w), msg);
    let dup = vec![("secret", param("p")?), ("other", param("p")?)];
    let dup_msg = "each marked column needs a dedicated input";
    err(run(&["secret", "other"], None, None, dup), dup_msg);
    Ok(())
}

#[test]
fn forbids_nontrivial_system_and_out_of_range_direct_inputs() -> Result<()> {
    let msg = "marked assignments require a direct input within storage bounds";
    let trim_body = json!({"lets": [{"id": 0, "ty": t(16), "op": {"kind": "param", "param": 0}}, {"id": 1, "ty": t(16), "op": {"kind": "un", "fun": "trim", "arg": 0}}], "result": 1});
    let trimmed = rule("r.t", Some(("s_in", 16)), &t(16), &trim_body)?;
    err(direct_input(&trimmed), msg);
    err(run(ONE, None, None, vec![("secret", trimmed)]), msg);
    err(direct_input(&param(&format!("{SYSTEM_PREFIX}actor"))?), msg);
    let wide = param_ty("w.wide", "w_in", 32, 16, 16)?;
    let total_msg = "w.wide is not a total expression";
    err(direct_input(&wide), total_msg);
    err(run(ONE, None, None, vec![("secret", wide)]), total_msg);
    let esc_msg = "w.esc may exceed its output type";
    err(param_ty("w.esc", "w_in", 32, 32, 16), esc_msg);
    Ok(())
}
