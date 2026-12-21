use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use norn_ir::v2::ty::{CoreType, DecimalTy};
use norn_ir::{DecimalLiteral, ObjectTypeDef, PropertyTypeDef, Rounding};
use serde_json::{Value, json};

use super::{Columns, EffectiveObjectType as Eff, Shape, Subject, at};
use crate::entity_model::{EntityContext, EntityModel, effective_object_types};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const VAULT: &str = "demo.Vault";
const PII: &[&str] = &["demo.pii"];

fn text(max_bytes: u32) -> CoreType {
    CoreType::Text { max_bytes }
}

fn dec(scale: u8, lo: &str, hi: &str, rounding: Option<Rounding>) -> CoreType {
    CoreType::Decimal(Box::new(DecimalTy {
        scale,
        lo: DecimalLiteral(lo.into()),
        hi: DecimalLiteral(hi.into()),
        rounding,
    }))
}

fn doc(name: &str, extends: Option<&str>, stored: Value, typed: Value) -> Value {
    let mut ot = json!({ "name": name });
    let mut ob = json!({ "name": name });
    ot["properties"] = stored;
    ob["properties"] = typed;
    if let Some(p) = extends {
        (ot["extends"], ob["extends"]) = (json!(p), json!(p));
    }
    json!({
        "entityVersion": "2.0",
        "objectType": ot,
        "extensions": { "norn.v2/1.0.0": { "object": ob } },
    })
}

fn text_doc(sm: Option<&[&str]>, tm: Option<&[&str]>) -> Value {
    let mut s = json!({ "id": "secret", "type": { "kind": "text" } });
    let mut t = json!({ "type": text(16) });
    if let Some(m) = sm {
        s["markings"] = json!(m);
    }
    if let Some(m) = tm {
        t["markings"] = json!(m);
    }
    doc(VAULT, None, json!([s]), json!({ "secret": t }))
}

fn marked_doc(id: &str, kind: &Value, ty: &CoreType) -> Value {
    let s = json!([{ "id": id, "type": kind, "markings": PII }]);
    doc(
        VAULT,
        None,
        s,
        json!({ (id): { "type": ty, "markings": PII } }),
    )
}

fn resolve(objects: &[&Value], cat: &[Value]) -> TestResult<Eff> {
    let raw = objects
        .iter()
        .map(|o| at(o, "/objectType").clone())
        .collect();
    let defs: Vec<ObjectTypeDef> = serde_json::from_value(Value::Array(raw))?;
    let catalog: Vec<PropertyTypeDef> = serde_json::from_value(Value::Array(cat.to_vec()))?;
    let registry = BTreeSet::new();
    let model = EntityModel {
        interfaces: &[],
        object_types: &defs,
        extensions: &[],
    };
    let ctx = EntityContext {
        catalog: &catalog,
        registry: &registry,
        base: EntityModel::EMPTY,
        tenant: None,
    };
    effective_object_types(&model, &ctx)
        .map_err(|e| format!("effective view refused: {}", e.dimension))?
        .remove(&0)
        .map(|(ty, _)| ty)
        .ok_or_else(|| "missing effective object type".into())
}

fn load(body: &Value, anc: &[&Value], shape: &Shape, eff: Option<&Eff>) -> super::Result<Columns> {
    let subject = Subject {
        name: at(body, "/objectType/name").as_str().unwrap_or(VAULT),
        artifact: "demo.artifact",
        payload: body,
        ancestors: anc.to_vec(),
        candidate: true,
        laws: BTreeMap::new(),
        inherited: BTreeMap::new(),
        writers: BTreeMap::new(),
        reads: BTreeSet::new(),
        boundaries: BTreeSet::new(),
    };
    Columns::load(&subject, shape, eff)
}

fn reject_one(body: &Value, id: &str, ty: CoreType) -> TestResult {
    let eff = resolve(&[body], &[])?;
    assert!(load(body, &[], &Shape::from([(id.into(), ty)]), Some(&eff)).is_err());
    Ok(())
}

#[test]
fn loads_marked_text_and_decimal_with_optional_unmarked_neighbor() -> TestResult {
    let amount = dec(2, "0.00", "100.00", None);
    let note = CoreType::Option {
        inner: Box::new(text(16)),
    };
    let stored = json!([
        { "id": "secret", "type": { "kind": "text" }, "markings": PII },
        { "id": "amount", "type": { "kind": "decimal", "scale": 2 }, "markings": ["demo.fin", "demo.pii"] },
        { "id": "note", "type": { "kind": "text" }, "constraints": { "nullable": true } },
    ]);
    let typed = json!({
        "secret": { "type": text(32), "markings": PII },
        "amount": { "type": &amount, "markings": ["demo.pii", "demo.fin"] },
        "note": { "type": &note },
    });
    let body = doc(VAULT, None, stored, typed);
    let eff = resolve(&[&body], &[])?;
    let shape = Shape::from([
        ("secret".into(), text(32)),
        ("amount".into(), amount),
        ("note".into(), note),
    ]);
    let cols = load(&body, &[], &shape, Some(&eff))?;
    assert!(cols.active() && cols.field_count() == 2);
    assert!(cols.names.contains("secret") && cols.names.contains("amount"));
    Ok(())
}

#[test]
fn rejects_empty_whitespace_mismatched_and_duplicate_labels() -> TestResult {
    const DUP: &[&str] = &["demo.pii", "demo.pii"];
    type Labels<'a> = Option<&'a [&'a str]>;
    let cases: [(Labels<'_>, Labels<'_>); 8] = [
        (Some(&[]), Some(&[])),
        (Some(&[""]), Some(&[""])),
        (Some(&["  "]), Some(&["  "])),
        (Some(&[" demo.pii"]), Some(&[" demo.pii"])),
        (Some(PII), None),
        (None, Some(PII)),
        (Some(DUP), Some(DUP)),
        (Some(PII), Some(DUP)),
    ];
    for (sm, tm) in cases {
        reject_one(&text_doc(sm, tm), "secret", text(16))?;
    }
    Ok(())
}

#[test]
fn rejects_missing_mismatched_hidden_and_row_effective_markings() -> TestResult {
    let shape = Shape::from([("secret".into(), text(16))]);
    let marked = text_doc(Some(PII), Some(PII));
    let plain = text_doc(None, None);
    let other = text_doc(Some(&["demo.other"]), Some(&["demo.other"]));
    let eff_m = resolve(&[&marked], &[])?;
    let eff_p = resolve(&[&plain], &[])?;
    let eff_o = resolve(&[&other], &[])?;
    assert!(!load(&plain, &[], &shape, Some(&eff_p))?.active());
    assert!(load(&marked, &[], &shape, None).is_err());
    assert!(load(&marked, &[], &shape, Some(&eff_p)).is_err());
    assert!(load(&marked, &[], &shape, Some(&eff_o)).is_err());
    assert!(load(&plain, &[], &shape, Some(&eff_m)).is_err());
    let cat = [json!({ "name": "demo.secret", "type": { "kind": "text" }, "markings": PII })];
    let rs = json!([{ "id": "secret", "type": { "kind": "ref", "name": "demo.secret" } }]);
    let via_ref = doc(VAULT, None, rs, json!({ "secret": { "type": text(16) } }));
    assert!(load(&via_ref, &[], &shape, Some(&resolve(&[&via_ref], &cat)?)).is_err());
    let mut row = plain;
    row["objectType"]["markings"] = json!(["demo.row"]);
    row["extensions"]["norn.v2/1.0.0"]["object"]["markings"] = json!(["demo.row"]);
    reject_one(&row, "secret", text(16))
}

#[test]
fn rejects_marked_key_boolean_and_unsupported_decimal() -> TestResult {
    let mut keyed = text_doc(Some(PII), Some(PII));
    keyed["objectType"]["identity"] = json!([{ "name": "unique_0", "properties": ["secret"] }]);
    keyed["extensions"]["norn.v2/1.0.0"]["object"]["unique"] = json!([["secret"]]);
    reject_one(&keyed, "secret", text(16))?;
    let flag = marked_doc("flag", &json!({ "kind": "boolean" }), &CoreType::Bool);
    reject_one(&flag, "flag", CoreType::Bool)?;
    let wide = dec(19, "0.0000000000000000000", "1.0000000000000000000", None);
    let wdoc = marked_doc("amount", &json!({ "kind": "decimal", "scale": 19 }), &wide);
    reject_one(&wdoc, "amount", wide)?;
    let round = dec(2, "0.00", "100.00", Some(Rounding::HalfEven));
    let rk = json!({ "kind": "decimal", "scale": 2, "rounding": "half_even" });
    reject_one(&marked_doc("amount", &rk, &round), "amount", round)
}

#[test]
fn rejects_inherited_record_with_marked_fields() -> TestResult {
    let t = text(16);
    let shape = Shape::from([("note".into(), t.clone()), ("secret".into(), t.clone())]);
    let sn = json!([{ "id": "note", "type": { "kind": "text" } }]);
    let ss = json!([{ "id": "secret", "type": { "kind": "text" }, "markings": PII }]);
    let tn = json!({ "note": { "type": &t } });
    let ts = json!({ "secret": { "type": &t, "markings": PII } });
    let ct = json!({ "note": { "type": &t }, "secret": { "type": &t, "markings": PII } });
    let bp = doc("demo.Base", None, sn.clone(), tn);
    let cl = doc("demo.Child", Some("demo.Base"), ss.clone(), ct);
    assert!(load(&cl, &[&bp], &shape, Some(&resolve(&[&cl, &bp], &[])?)).is_err());
    let bm = doc("demo.Base", None, ss, ts);
    let ci = doc(
        "demo.Child",
        Some("demo.Base"),
        sn,
        json!({ "note": { "type": t }, "secret": { "type": t } }),
    );
    assert!(load(&ci, &[&bm], &shape, Some(&resolve(&[&ci, &bm], &[])?)).is_err());
    Ok(())
}
