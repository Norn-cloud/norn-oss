use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use norn_ir::v2::ty::{CoreType, DecimalTy};
use norn_ir::{DecimalLiteral, ObjectTypeDef, PropertyTypeDef, Rounding};
use serde_json::{Value, json};

use super::{Columns, EffectiveObjectType as Eff, Shape, Subject, at};
use crate::entity_model::{EntityContext, EntityModel, effective_object_types};

pub(super) type TestResult<T = ()> = Result<T, Box<dyn Error>>;

pub(super) const VAULT: &str = "demo.Vault";
pub(super) const PII: &[&str] = &["demo.pii"];

pub(super) fn text(max_bytes: u32) -> CoreType {
    CoreType::Text { max_bytes }
}

pub(super) fn dec(scale: u8, lo: &str, hi: &str, rounding: Option<Rounding>) -> CoreType {
    CoreType::Decimal(Box::new(DecimalTy {
        scale,
        lo: DecimalLiteral(lo.into()),
        hi: DecimalLiteral(hi.into()),
        rounding,
    }))
}

pub(super) fn doc(name: &str, extends: Option<&str>, stored: Value, typed: Value) -> Value {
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

pub(super) fn plain_doc(name: &str, extends: Option<&str>, stored: Value) -> Value {
    let mut ot = json!({ "name": name });
    ot["properties"] = stored;
    if let Some(p) = extends {
        ot["extends"] = json!(p);
    }
    json!({
        "entityVersion": "2.0",
        "objectType": ot,
    })
}

fn reject_lineage(child: &Value, anc: &[&Value], shape: &Shape, cat: &[Value]) -> TestResult {
    let mut objects = Vec::with_capacity(anc.len().saturating_add(1));
    objects.push(child);
    objects.extend_from_slice(anc);
    let eff = resolve(&objects, cat)?;
    assert!(load(child, anc, shape, Some(&eff)).is_err());
    Ok(())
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

pub(super) fn resolve(objects: &[&Value], cat: &[Value]) -> TestResult<Eff> {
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

pub(super) fn subject<'a>(body: &'a Value, anc: &[&'a Value]) -> Subject<'a> {
    Subject {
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
    }
}

fn load(body: &Value, anc: &[&Value], shape: &Shape, eff: Option<&Eff>) -> super::Result<Columns> {
    Columns::load(&subject(body, anc), shape, eff)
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
fn loads_local_marked_text_on_child_of_unmarked_plain_ancestor() -> TestResult {
    let t = text(16);
    let shape = Shape::from([("note".into(), t.clone()), ("secret".into(), t.clone())]);
    let sn = json!([{ "id": "note", "type": { "kind": "text" } }]);
    let ss = json!([{ "id": "secret", "type": { "kind": "text" }, "markings": PII }]);
    let tn = json!({ "note": { "type": &t } });
    let ct = json!({ "note": { "type": &t }, "secret": { "type": &t, "markings": PII } });
    let bp = doc("demo.Base", None, sn.clone(), tn);
    let cl = doc("demo.Child", Some("demo.Base"), ss, ct);
    let eff = resolve(&[&cl, &bp], &[])?;
    let cols = load(&cl, &[&bp], &shape, Some(&eff))?;
    assert!(cols.active() && cols.field_count() == 1);
    assert!(cols.names.contains("secret") && !cols.names.contains("note"));

    let legacy_base = plain_doc("demo.Base", None, sn);
    let multi_child = doc(
        "demo.Child",
        Some("demo.Base"),
        json!([{ "id": "secret", "type": { "kind": "text" }, "markings": ["demo.fin", "demo.pii"] }]),
        json!({
            "note": { "type": &t },
            "secret": { "type": &t, "markings": ["demo.pii", "demo.fin"] },
        }),
    );
    let legacy_eff = resolve(&[&multi_child, &legacy_base], &[])?;
    let legacy_cols = load(&multi_child, &[&legacy_base], &shape, Some(&legacy_eff))?;
    assert!(legacy_cols.active() && legacy_cols.field_count() == 1);
    assert!(legacy_cols.names.contains("secret") && !legacy_cols.names.contains("note"));

    let plain_child = doc(
        "demo.Child",
        Some("demo.Base"),
        json!([{ "id": "secret", "type": { "kind": "text" } }]),
        json!({ "note": { "type": &t }, "secret": { "type": &t } }),
    );
    let plain_eff = resolve(&[&plain_child, &bp], &[])?;
    assert!(!load(&plain_child, &[&bp], &shape, Some(&plain_eff))?.active());
    Ok(())
}

#[test]
fn rejects_inherited_record_with_marked_fields() -> TestResult {
    let t = text(16);
    let shape = Shape::from([("note".into(), t.clone()), ("secret".into(), t.clone())]);
    let sn = json!([{ "id": "note", "type": { "kind": "text" } }]);
    let ss = json!([{ "id": "secret", "type": { "kind": "text" }, "markings": PII }]);
    let ts = json!({ "secret": { "type": &t, "markings": PII } });
    let bm = doc("demo.Base", None, ss, ts);
    let ci = doc(
        "demo.Child",
        Some("demo.Base"),
        sn.clone(),
        json!({ "note": { "type": &t }, "secret": { "type": &t } }),
    );
    reject_lineage(&ci, &[&bm], &shape, &[])?;

    let ci_marked = doc(
        "demo.Child",
        Some("demo.Base"),
        sn,
        json!({ "note": { "type": &t }, "secret": { "type": &t, "markings": PII } }),
    );
    reject_lineage(&ci_marked, &[&bm], &shape, &[])?;

    let cat = [json!({ "name": "demo.secret", "type": { "kind": "text" }, "markings": PII })];
    let base_ref = plain_doc(
        "demo.Base",
        None,
        json!([{ "id": "secret", "type": { "kind": "ref", "name": "demo.secret" } }]),
    );
    reject_lineage(&ci, &[&base_ref], &shape, &cat)
}

#[test]
fn rejects_descendant_with_marked_ancestor() -> TestResult {
    let t = text(16);
    let shape = Shape::from([("note".into(), t.clone()), ("secret".into(), t.clone())]);
    let sn = json!([{ "id": "note", "type": { "kind": "text" } }]);
    let ss = json!([{ "id": "secret", "type": { "kind": "text" }, "markings": PII }]);
    let tn = json!({ "note": { "type": &t } });
    let ct = json!({ "note": { "type": &t }, "secret": { "type": &t, "markings": PII } });
    let bp = doc("demo.Base", None, sn.clone(), tn.clone());
    let cl = doc("demo.Child", Some("demo.Base"), ss, ct);

    let mut row_base = bp.clone();
    row_base["objectType"]["markings"] = json!(["demo.row"]);
    row_base["extensions"]["norn.v2/1.0.0"]["object"]["markings"] = json!(["demo.row"]);
    reject_lineage(&cl, &[&row_base], &shape, &[])?;

    let mut legacy_row_base = plain_doc("demo.Base", None, sn.clone());
    legacy_row_base["objectType"]["markings"] = json!(["demo.row"]);
    reject_lineage(&cl, &[&legacy_row_base], &shape, &[])?;

    let mut ext_row_base = bp.clone();
    ext_row_base["extensions"]["norn.v2/1.0.0"]["object"]["markings"] = json!(["demo.row"]);
    reject_lineage(&cl, &[&ext_row_base], &shape, &[])?;

    let marked_note = json!([{ "id": "note", "type": { "kind": "text" }, "markings": PII }]);
    let field_base = doc(
        "demo.Base",
        None,
        marked_note.clone(),
        json!({ "note": { "type": &t, "markings": PII } }),
    );
    reject_lineage(&cl, &[&field_base], &shape, &[])?;

    let legacy_field_base = plain_doc("demo.Base", None, marked_note);
    reject_lineage(&cl, &[&legacy_field_base], &shape, &[])?;

    let mut ext_field_base = bp;
    ext_field_base["extensions"]["norn.v2/1.0.0"]["object"]["properties"]["note"]["markings"] =
        json!(PII);
    reject_lineage(&cl, &[&ext_field_base], &shape, &[])?;

    let cat = [json!({ "name": "demo.note", "type": { "kind": "text" }, "markings": PII })];
    let ref_field_base = plain_doc(
        "demo.Base",
        None,
        json!([{ "id": "note", "type": { "kind": "ref", "name": "demo.note" } }]),
    );
    reject_lineage(&cl, &[&ref_field_base], &shape, &cat)?;

    let mid = doc("demo.Base", Some("demo.Root"), sn, tn);
    let mut root_row = plain_doc(
        "demo.Root",
        None,
        json!([{ "id": "code", "type": { "kind": "text" } }]),
    );
    root_row["objectType"]["markings"] = json!(["demo.row"]);
    reject_lineage(&cl, &[&mid, &root_row], &shape, &[])?;

    let root_field = plain_doc(
        "demo.Root",
        None,
        json!([{ "id": "code", "type": { "kind": "text" }, "markings": PII }]),
    );
    reject_lineage(&cl, &[&mid, &root_field], &shape, &[])
}

#[test]
fn rejects_descendant_with_duplicate_parent_field_name() -> TestResult {
    let t = text(16);
    let shape = Shape::from([("note".into(), t.clone()), ("secret".into(), t.clone())]);
    let sn = json!([{ "id": "note", "type": { "kind": "text" } }]);
    let ss = json!([{ "id": "secret", "type": { "kind": "text" }, "markings": PII }]);
    let tn = json!({ "note": { "type": &t } });
    let cl = doc(
        "demo.Child",
        Some("demo.Base"),
        ss,
        json!({ "note": { "type": &t }, "secret": { "type": &t, "markings": PII } }),
    );
    let dup_stored = json!([
        { "id": "note", "type": { "kind": "text" } },
        { "id": "secret", "type": { "kind": "text" } },
    ]);
    let dup_typed = json!({ "note": { "type": &t }, "secret": { "type": &t } });

    let dup_base = doc("demo.Base", None, dup_stored.clone(), dup_typed.clone());
    reject_lineage(&cl, &[&dup_base], &shape, &[])?;

    let legacy_dup_base = plain_doc("demo.Base", None, dup_stored);
    reject_lineage(&cl, &[&legacy_dup_base], &shape, &[])?;

    let typed_dup_base = doc("demo.Base", None, sn.clone(), dup_typed);
    reject_lineage(&cl, &[&typed_dup_base], &shape, &[])?;

    let mid = doc("demo.Base", Some("demo.Root"), sn, tn);
    let root_dup = plain_doc(
        "demo.Root",
        None,
        json!([{ "id": "secret", "type": { "kind": "text" } }]),
    );
    reject_lineage(&cl, &[&mid, &root_dup], &shape, &[])
}

#[test]
fn rejects_descendant_with_mismatched_effective_labels() -> TestResult {
    let t = text(16);
    let shape = Shape::from([("note".into(), t.clone()), ("secret".into(), t.clone())]);
    let sn = json!([{ "id": "note", "type": { "kind": "text" } }]);
    let ss = json!([{ "id": "secret", "type": { "kind": "text" }, "markings": PII }]);
    let bp = doc("demo.Base", None, sn, json!({ "note": { "type": &t } }));
    let cl = doc(
        "demo.Child",
        Some("demo.Base"),
        ss.clone(),
        json!({ "note": { "type": &t }, "secret": { "type": &t, "markings": PII } }),
    );
    let eff_ok = resolve(&[&cl, &bp], &[])?;

    let cl_plain = doc(
        "demo.Child",
        Some("demo.Base"),
        json!([{ "id": "secret", "type": { "kind": "text" } }]),
        json!({ "note": { "type": &t }, "secret": { "type": &t } }),
    );
    let eff_plain = resolve(&[&cl_plain, &bp], &[])?;
    let cl_other = doc(
        "demo.Child",
        Some("demo.Base"),
        json!([{ "id": "secret", "type": { "kind": "text" }, "markings": ["demo.other"] }]),
        json!({ "note": { "type": &t }, "secret": { "type": &t, "markings": ["demo.other"] } }),
    );
    let eff_other = resolve(&[&cl_other, &bp], &[])?;
    let cl_extra = doc(
        "demo.Child",
        Some("demo.Base"),
        json!([{ "id": "secret", "type": { "kind": "text" }, "markings": ["demo.pii", "demo.extra"] }]),
        json!({ "note": { "type": &t }, "secret": { "type": &t, "markings": ["demo.pii", "demo.extra"] } }),
    );
    let eff_extra = resolve(&[&cl_extra, &bp], &[])?;
    let eff_base = resolve(&[&bp], &[])?;
    let marked_note_base = doc(
        "demo.Base",
        None,
        json!([{ "id": "note", "type": { "kind": "text" }, "markings": PII }]),
        json!({ "note": { "type": &t, "markings": PII } }),
    );
    let eff_marked_note = resolve(&[&cl, &marked_note_base], &[])?;

    assert!(load(&cl, &[&bp], &shape, None).is_err());
    assert!(load(&cl, &[&bp], &shape, Some(&eff_plain)).is_err());
    assert!(load(&cl_plain, &[&bp], &shape, Some(&eff_ok)).is_err());
    assert!(load(&cl, &[&bp], &shape, Some(&eff_other)).is_err());
    assert!(load(&cl, &[&bp], &shape, Some(&eff_extra)).is_err());
    assert!(load(&cl, &[&bp], &shape, Some(&eff_base)).is_err());
    assert!(load(&cl, &[&bp], &shape, Some(&eff_marked_note)).is_err());

    let cl_bad_typed = doc(
        "demo.Child",
        Some("demo.Base"),
        ss.clone(),
        json!({ "note": { "type": &t }, "secret": { "type": &t, "markings": ["demo.other"] } }),
    );
    assert!(load(&cl_bad_typed, &[&bp], &shape, Some(&eff_ok)).is_err());

    let cl_missing_typed = doc(
        "demo.Child",
        Some("demo.Base"),
        ss,
        json!({ "note": { "type": &t }, "secret": { "type": &t } }),
    );
    assert!(load(&cl_missing_typed, &[&bp], &shape, Some(&eff_ok)).is_err());
    Ok(())
}

#[test]
fn rejects_descendant_with_disallowed_local_marked_column() -> TestResult {
    let t = text(16);
    let shape = Shape::from([("note".into(), t.clone()), ("secret".into(), t.clone())]);
    let sn = json!([{ "id": "note", "type": { "kind": "text" } }]);
    let ss = json!([{ "id": "secret", "type": { "kind": "text" }, "markings": PII }]);
    let bp = doc("demo.Base", None, sn, json!({ "note": { "type": &t } }));
    let cl = doc(
        "demo.Child",
        Some("demo.Base"),
        ss,
        json!({ "note": { "type": &t }, "secret": { "type": &t, "markings": PII } }),
    );
    let eff_ok = resolve(&[&cl, &bp], &[])?;

    let mut keyed = cl.clone();
    keyed["objectType"]["identity"] = json!([{ "name": "unique_0", "properties": ["secret"] }]);
    keyed["extensions"]["norn.v2/1.0.0"]["object"]["unique"] = json!([["secret"]]);
    reject_lineage(&keyed, &[&bp], &shape, &[])?;

    let mut named = cl.clone();
    named["extensions"]["norn.v2/1.0.0"]["object"]["properties"]["secret"]["named"] =
        json!("demo.secret");
    assert!(load(&named, &[&bp], &shape, Some(&eff_ok)).is_err());

    let mut child_row = cl;
    child_row["objectType"]["markings"] = json!(["demo.row"]);
    child_row["extensions"]["norn.v2/1.0.0"]["object"]["markings"] = json!(["demo.row"]);
    reject_lineage(&child_row, &[&bp], &shape, &[])?;

    let bool_shape = Shape::from([("note".into(), t.clone()), ("flag".into(), CoreType::Bool)]);
    let cl_flag = doc(
        "demo.Child",
        Some("demo.Base"),
        json!([{ "id": "flag", "type": { "kind": "boolean" }, "markings": PII }]),
        json!({ "note": { "type": &t }, "flag": { "type": CoreType::Bool, "markings": PII } }),
    );
    reject_lineage(&cl_flag, &[&bp], &bool_shape, &[])?;

    let cat = [json!({ "name": "demo.secret", "type": { "kind": "text" }, "markings": PII })];
    let cl_ref = doc(
        "demo.Child",
        Some("demo.Base"),
        json!([{ "id": "secret", "type": { "kind": "ref", "name": "demo.secret" } }]),
        json!({ "note": { "type": &t }, "secret": { "type": &t } }),
    );
    reject_lineage(&cl_ref, &[&bp], &shape, &cat)
}
