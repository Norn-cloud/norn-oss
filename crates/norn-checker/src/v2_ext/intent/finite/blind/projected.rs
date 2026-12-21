use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::v2::core::{BinOp, CoreProgram, Literal};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    DecimalLiteral, DefaultValue, JsonValue, MarkingId, ObjectTypeName, PropertyTypeName, Rounding,
};
use serde_json::{Value, json};

use super::super::super::{Graph, PROJECT_FUEL, ResolvedTypes, Writer};
use super::super::preservation::{assess as assess_preservation, shapes as preservation_shapes};
use super::super::{assess as assess_finite, declared_fields};
use super::metadata::{PII, TestResult, VAULT, dec, doc, plain_doc, resolve, subject, text};
use super::{EXT, EffectiveObjectType as Eff, Shape, Subject, at};
use crate::entity_instance::{ComputedInputs, PropertyKind};
use crate::receipt::ArtifactSetRef;

const ALIAS: &str = "row";
const LAW: &str = "demo.non_negative";
const WRITER: &str = "demo.create_vault";
fn amount_ty() -> CoreType {
    dec(2, "0.00", "100.00", None)
}

fn stored_dec(id: &str, scale: u8, lo: &str, hi: &str, markings: Option<Value>) -> Value {
    let mut field = json!({
        "id": id,
        "type": { "kind": "decimal", "scale": scale },
        "constraints": { "min": lo, "max": hi },
    });
    if let Some(labels) = markings {
        field["markings"] = labels;
    }
    field
}

fn vault_doc(stored_amount: Value, typed_amount: Value) -> Value {
    let mut typed = json!({ "note": { "type": text(16) } });
    typed["amount"] = typed_amount;
    let note = json!({ "id": "note", "type": { "kind": "text" } });
    doc(VAULT, None, Value::Array(vec![note, stored_amount]), typed)
}

fn public_only() -> Shape {
    Shape::from([("note".into(), text(16))])
}

fn project(body: &Value, anc: &[&Value], eff: Option<&Eff>) -> super::Result<Shape> {
    declared_fields(
        &subject(body, anc),
        at(at(body, EXT), "/object"),
        at(body, "/objectType"),
        true,
        eff,
    )
}

fn assert_drops_amount(body: &Value, eff: Option<&Eff>) -> TestResult {
    assert_eq!(project(body, &[], eff)?, public_only());
    Ok(())
}

fn param_write(id: &str, name: &str, ty: &CoreType) -> Value {
    json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": { (name): ty },
        "output": ty,
        "slice": [],
        "program": {
            "params": [{ "name": name, "ty": ty }],
            "body": {
                "lets": [{ "id": 0, "ty": ty, "op": { "kind": "param", "param": 0 } }],
                "result": 0
            }
        }
    })
}

fn check_preservation(min: &str, proved: bool) -> TestResult {
    let note = text(16);
    let amount = amount_ty();
    let payload = vault_doc(
        stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII))),
        json!({ "type": &amount, "markings": PII }),
    );
    let eff = resolve(&[&payload], &[])?;
    let law = json!({
        "ruleId": LAW,
        "ruleVersion": "3",
        "params": {},
        "output": CoreType::Bool,
        "slice": [{ "key": "triggerObject", "name": ALIAS, "objectType": VAULT }],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    { "id": 0, "ty": &amount, "op": { "kind": "read", "path": { "alias": ALIAS, "property": "amount" } } },
                    { "id": 1, "ty": &amount, "op": { "kind": "const", "value": Literal::Decimal(DecimalLiteral(min.to_owned())) } },
                    { "id": 2, "ty": CoreType::Bool, "op": { "kind": "bin", "fun": BinOp::Ge, "lhs": 0, "rhs": 1 } }
                ],
                "result": 2
            }
        }
    });
    let extension = json!({
        "action": {
            "contract": {
                "bindings": [{ "name": ALIAS, "objectType": VAULT, "mode": "produce" }]
            },
            "inputSchema": {
                "note": &note,
                "amount": &amount,
            },
            "slice": [],
            "preconditions": [],
            "writes": [
                { "binding": ALIAS, "objectType": VAULT, "property": "note", "rule": param_write("demo.w_note", "note", &note) },
                { "binding": ALIAS, "objectType": VAULT, "property": "amount", "rule": param_write("demo.w_amount", "amount", &amount) }
            ]
        }
    });
    let mut graph = Graph::default();
    let writer = Writer {
        artifact: WRITER,
        extension: &extension,
        creates: true,
        updates: false,
    };
    graph.subjects.insert(
        VAULT,
        Subject {
            name: VAULT,
            artifact: "demo.Vault.entity",
            payload: &payload,
            ancestors: Vec::new(),
            candidate: true,
            laws: BTreeMap::from([(LAW.to_owned(), law)]),
            inherited: BTreeMap::new(),
            writers: BTreeMap::from([(WRITER, writer)]),
            reads: BTreeSet::new(),
            boundaries: BTreeSet::new(),
        },
    );
    let subject = graph.subjects.get(VAULT).ok_or("missing subject")?;
    let named = ResolvedTypes::from([(VAULT, &eff)]);
    let mut finite_fuel = TurnFuel::new(PROJECT_FUEL);
    let grades = assess_finite(vec![subject], &graph, &named, &mut finite_fuel);
    let grade = grades.get(VAULT).ok_or("missing finite assessment")?;
    assert_eq!(grade.status, "unknown");
    assert!(grade.local_proof().is_none());

    let row_shapes = preservation_shapes(graph.subjects.values(), &named);
    assert!(row_shapes.contains_key(VAULT));
    let pins = ArtifactSetRef {
        artifacts: Vec::new(),
        base: Vec::new(),
        sha256: "0".repeat(64),
    };
    let mut pres_fuel = TurnFuel::new(PROJECT_FUEL);
    let entry = assess_preservation(subject, &pins, &row_shapes, &mut pres_fuel)
        .remove(LAW)
        .ok_or("missing preservation entry")?;
    if proved {
        assert_eq!(entry.get("status"), Some(&json!("checked-implication")));
        let digest = entry.get("digest").and_then(Value::as_str);
        assert!(
            digest
                .and_then(|d| d.strip_prefix("sha256:"))
                .is_some_and(|hex| hex.len() == 64
                    && hex
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
        );
    } else {
        assert_eq!(entry.get("status"), Some(&json!("unknown")));
        assert!(entry.get("writerCertificates").is_none() && entry.get("digest").is_none());
    }
    Ok(())
}

#[test]
fn projects_local_marked_exact_decimal_and_preserves_declared_bounds() -> TestResult {
    let amount = amount_ty();
    let body = vault_doc(
        stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII))),
        json!({ "type": &amount, "markings": PII }),
    );
    let eff = resolve(&[&body], &[])?;
    assert_eq!(
        project(&body, &[], Some(&eff))?,
        Shape::from([("note".into(), text(16)), ("amount".into(), amount.clone())])
    );

    let ordered = vault_doc(
        stored_dec(
            "amount",
            2,
            "0.00",
            "100.00",
            Some(json!(["demo.fin", "demo.pii"])),
        ),
        json!({ "type": &amount, "markings": ["demo.pii", "demo.fin"] }),
    );
    let ordered_eff = resolve(&[&ordered], &[])?;
    assert_eq!(
        project(&ordered, &[], Some(&ordered_eff))?,
        Shape::from([("note".into(), text(16)), ("amount".into(), amount)])
    );

    let max_scale = dec(18, "0.000000000000000000", "1.000000000000000000", None);
    let max_body = vault_doc(
        stored_dec(
            "amount",
            18,
            "0.000000000000000000",
            "1.000000000000000000",
            Some(json!(PII)),
        ),
        json!({ "type": &max_scale, "markings": PII }),
    );
    let max_eff = resolve(&[&max_body], &[])?;
    assert_eq!(
        project(&max_body, &[], Some(&max_eff))?,
        Shape::from([("note".into(), text(16)), ("amount".into(), max_scale)])
    );

    check_preservation("0.00", true)?;
    check_preservation("1.00", false)
}

#[test]
fn drops_decimal_with_wrong_empty_duplicate_or_mismatched_markings() -> TestResult {
    const DUP: &[&str] = &["demo.pii", "demo.pii"];
    type Labels<'a> = Option<&'a [&'a str]>;
    let amount = amount_ty();
    let valid = vault_doc(
        stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII))),
        json!({ "type": &amount, "markings": PII }),
    );
    let eff_ok = resolve(&[&valid], &[])?;

    let cases: [(Labels<'_>, Labels<'_>); 13] = [
        (Some(&[]), Some(&[])),
        (Some(&[]), Some(PII)),
        (Some(PII), Some(&[])),
        (Some(&[""]), Some(&[""])),
        (Some(&["  "]), Some(&["  "])),
        (Some(&[" demo.pii"]), Some(&[" demo.pii"])),
        (Some(&["demo.pii "]), Some(&["demo.pii "])),
        (Some(DUP), Some(DUP)),
        (Some(PII), Some(DUP)),
        (Some(DUP), Some(PII)),
        (Some(PII), None),
        (None, Some(PII)),
        (Some(PII), Some(&["demo.other"])),
    ];
    for (sm, tm) in cases {
        let mut typed = json!({ "type": &amount });
        if let Some(labels) = tm {
            typed["markings"] = json!(labels);
        }
        let body = vault_doc(
            stored_dec("amount", 2, "0.00", "100.00", sm.map(|m| json!(m))),
            typed,
        );
        let eff = resolve(&[&body], &[])?;
        assert_drops_amount(&body, Some(&eff))?;
    }

    for bad in [json!("demo.pii"), json!([1]), Value::Null] {
        let bad_typed = vault_doc(
            stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII))),
            json!({ "type": &amount, "markings": &bad }),
        );
        assert_drops_amount(&bad_typed, Some(&eff_ok))?;

        let bad_stored = vault_doc(
            stored_dec("amount", 2, "0.00", "100.00", Some(bad)),
            json!({ "type": &amount, "markings": PII }),
        );
        assert_drops_amount(&bad_stored, Some(&eff_ok))?;
    }

    let missing_stored = vault_doc(
        stored_dec("amount", 2, "0.00", "100.00", None),
        json!({ "type": &amount, "markings": PII }),
    );
    assert_drops_amount(&missing_stored, Some(&eff_ok))?;

    let extra_typed = vault_doc(
        stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII))),
        json!({ "type": &amount, "markings": PII, "extra": true }),
    );
    assert_drops_amount(&extra_typed, Some(&eff_ok))?;

    let mut stored_extra = stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII)));
    stored_extra["protected"] = json!(true);
    let extra_stored = vault_doc(stored_extra, json!({ "type": &amount, "markings": PII }));
    assert_drops_amount(&extra_stored, Some(&eff_ok))
}

#[test]
fn drops_decimal_with_missing_or_mismatched_effective_view() -> TestResult {
    let amount = amount_ty();
    let marked = vault_doc(
        stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII))),
        json!({ "type": &amount, "markings": PII }),
    );
    let plain = vault_doc(
        stored_dec("amount", 2, "0.00", "100.00", None),
        json!({ "type": &amount }),
    );
    let other = vault_doc(
        stored_dec("amount", 2, "0.00", "100.00", Some(json!(["demo.other"]))),
        json!({ "type": &amount, "markings": ["demo.other"] }),
    );
    let extra = vault_doc(
        stored_dec(
            "amount",
            2,
            "0.00",
            "100.00",
            Some(json!(["demo.pii", "demo.extra"])),
        ),
        json!({ "type": &amount, "markings": ["demo.pii", "demo.extra"] }),
    );

    let eff_ok = resolve(&[&marked], &[])?;
    let eff_plain = resolve(&[&plain], &[])?;
    let eff_other = resolve(&[&other], &[])?;
    let eff_extra = resolve(&[&extra], &[])?;

    assert_drops_amount(&marked, None)?;
    assert_drops_amount(&marked, Some(&eff_plain))?;
    assert_drops_amount(&marked, Some(&eff_other))?;
    assert_drops_amount(&marked, Some(&eff_extra))?;

    let mut wrong_name = eff_ok.clone();
    wrong_name.name = ObjectTypeName("demo.Other".to_owned());
    assert_drops_amount(&marked, Some(&wrong_name))?;

    let mut row_marked = eff_ok.clone();
    row_marked.markings.push(MarkingId("demo.row".to_owned()));
    assert_drops_amount(&marked, Some(&row_marked))?;

    let mut missing_prop = eff_ok.clone();
    missing_prop
        .properties
        .retain(|p| p.id.as_str() != "amount");
    assert_drops_amount(&marked, Some(&missing_prop))?;

    let mut dup_prop = eff_ok;
    let extra_entry = dup_prop
        .properties
        .iter()
        .find(|p| p.id.as_str() == "amount")
        .cloned()
        .ok_or("missing amount in effective view")?;
    dup_prop.properties.push(extra_entry);
    assert_drops_amount(&marked, Some(&dup_prop))
}

#[test]
fn drops_nonstored_default_and_named_marked_decimals() -> TestResult {
    let amount = amount_ty();
    let valid = vault_doc(
        stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII))),
        json!({ "type": &amount, "markings": PII }),
    );
    let eff_ok = resolve(&[&valid], &[])?;

    let computed_prog = CoreProgram::direct_read("self", "note", amount.clone());
    let mut stored_computed = stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII)));
    stored_computed["computed"] = json!(computed_prog);
    let computed_doc = vault_doc(stored_computed, json!({ "type": &amount, "markings": PII }));
    let eff_computed = resolve(&[&computed_doc], &[])?;
    assert_drops_amount(&computed_doc, Some(&eff_computed))?;

    let mut eff_nonstored = eff_ok.clone();
    for prop in &mut eff_nonstored.properties {
        if prop.id.as_str() == "amount" {
            prop.property_kind = PropertyKind::Computed {
                inputs: ComputedInputs::Named(Vec::new()),
            };
        }
    }
    assert_drops_amount(&valid, Some(&eff_nonstored))?;

    let mut stored_default = stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII)));
    stored_default["default"] = json!("1.00");
    let default_doc = vault_doc(stored_default, json!({ "type": &amount, "markings": PII }));
    let eff_default_doc = resolve(&[&default_doc], &[])?;
    assert_drops_amount(&default_doc, Some(&eff_default_doc))?;

    let mut eff_default = eff_ok.clone();
    for prop in &mut eff_default.properties {
        if prop.id.as_str() == "amount" {
            prop.property_kind = PropertyKind::Stored {
                default: Some(DefaultValue(JsonValue::String("1.00".to_owned()))),
            };
        }
    }
    assert_drops_amount(&valid, Some(&eff_default))?;

    let named_typed = vault_doc(
        stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII))),
        json!({ "type": &amount, "markings": PII, "named": "demo.money" }),
    );
    assert_drops_amount(&named_typed, Some(&eff_ok))?;

    let mut eff_named = eff_ok;
    for prop in &mut eff_named.properties {
        if prop.id.as_str() == "amount" {
            prop.named_type = Some(PropertyTypeName("demo.money".to_owned()));
        }
    }
    assert_drops_amount(&valid, Some(&eff_named))?;

    let cat = [json!({
        "name": "demo.secret_amount",
        "type": { "kind": "decimal", "scale": 2 },
        "constraints": { "min": "0.00", "max": "100.00" },
        "markings": PII,
    })];
    let ref_stored =
        json!({ "id": "amount", "type": { "kind": "ref", "name": "demo.secret_amount" } });
    for typed_amount in [
        json!({ "type": &amount, "named": "demo.secret_amount" }),
        json!({ "type": &amount, "markings": PII }),
    ] {
        let ref_doc = vault_doc(ref_stored.clone(), typed_amount);
        let eff_ref = resolve(&[&ref_doc], &cat)?;
        assert_drops_amount(&ref_doc, Some(&eff_ref))?;
    }
    Ok(())
}

#[test]
fn drops_optional_rounded_overscaled_decimals_and_protected_text() -> TestResult {
    let amount = amount_ty();
    let opt = CoreType::Option {
        inner: Box::new(amount),
    };
    let mut opt_stored = stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII)));
    opt_stored["constraints"]["nullable"] = json!(true);
    let opt_doc = vault_doc(opt_stored, json!({ "type": &opt, "markings": PII }));
    let opt_eff = resolve(&[&opt_doc], &[])?;
    assert_drops_amount(&opt_doc, Some(&opt_eff))?;

    let rounded = dec(2, "0.00", "100.00", Some(Rounding::HalfEven));
    let mut rounded_stored = stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII)));
    rounded_stored["type"]["rounding"] = json!("half_even");
    let rounded_doc = vault_doc(rounded_stored, json!({ "type": &rounded, "markings": PII }));
    let rounded_eff = resolve(&[&rounded_doc], &[])?;
    assert_drops_amount(&rounded_doc, Some(&rounded_eff))?;

    let wide = dec(19, "0.0000000000000000000", "1.0000000000000000000", None);
    let wide_doc = vault_doc(
        stored_dec(
            "amount",
            19,
            "0.0000000000000000000",
            "1.0000000000000000000",
            Some(json!(PII)),
        ),
        json!({ "type": &wide, "markings": PII }),
    );
    let wide_eff = resolve(&[&wide_doc], &[])?;
    assert_drops_amount(&wide_doc, Some(&wide_eff))?;

    let secret = text(16);
    let text_body = doc(
        VAULT,
        None,
        json!([
            { "id": "note", "type": { "kind": "text" } },
            { "id": "secret", "type": { "kind": "text" }, "markings": PII },
        ]),
        json!({
            "note": { "type": &secret },
            "secret": { "type": &secret, "markings": PII },
        }),
    );
    let text_eff = resolve(&[&text_body], &[])?;
    assert_eq!(project(&text_body, &[], Some(&text_eff))?, public_only());
    Ok(())
}

fn assert_child_drops(child: &Value, anc: &[&Value]) -> TestResult {
    let mut objects = Vec::with_capacity(anc.len().saturating_add(1));
    objects.push(child);
    objects.extend_from_slice(anc);
    let eff = resolve(&objects, &[])?;
    assert_eq!(
        project(child, anc, Some(&eff))?,
        Shape::from([("flag".into(), CoreType::Bool)])
    );
    Ok(())
}

#[test]
fn drops_marked_decimal_with_conflicting_parent_declarations() -> TestResult {
    let amount = amount_ty();
    let flag = json!({ "id": "flag", "type": { "kind": "boolean" } });
    let plain_amount = stored_dec("amount", 2, "0.00", "100.00", None);
    let marked_amount = stored_dec("amount", 2, "0.00", "100.00", Some(json!(PII)));
    let flag_typed = json!({ "flag": { "type": CoreType::Bool } });
    let both_plain = json!({ "flag": { "type": CoreType::Bool }, "amount": { "type": &amount } });

    let child = doc(
        "demo.Child",
        Some("demo.Base"),
        json!([marked_amount.clone()]),
        json!({
            "flag": { "type": CoreType::Bool },
            "amount": { "type": &amount, "markings": PII },
        }),
    );

    let typed_dup_base = doc(
        "demo.Base",
        None,
        json!([flag.clone(), plain_amount.clone()]),
        both_plain.clone(),
    );
    let legacy_dup_base = plain_doc(
        "demo.Base",
        None,
        json!([flag.clone(), plain_amount.clone()]),
    );
    let typed_only_dup_base = doc("demo.Base", None, json!([flag.clone()]), both_plain);
    let mut row_marked_base = doc("demo.Base", None, json!([flag.clone()]), flag_typed.clone());
    row_marked_base["objectType"]["markings"] = json!(["demo.row"]);
    row_marked_base["extensions"]["norn.v2/1.0.0"]["object"]["markings"] = json!(["demo.row"]);
    for base in [&typed_dup_base, &legacy_dup_base, &typed_only_dup_base] {
        assert_child_drops(&child, &[base])?;
    }
    let protected = resolve(&[&child, &row_marked_base], &[])?;
    assert_eq!(protected.properties.len(), 2);
    assert!(protected.properties.iter().all(|property| {
        property
            .markings
            .iter()
            .any(|label| label.as_str() == "demo.row")
    }));
    assert!(project(&child, &[&row_marked_base], Some(&protected))?.is_empty());

    let root = plain_doc("demo.Root", None, json!([plain_amount]));
    let mid = doc(
        "demo.Base",
        Some("demo.Root"),
        json!([flag.clone()]),
        flag_typed,
    );
    assert_child_drops(&child, &[&mid, &root])?;

    let marked_parent = doc(
        "demo.Base",
        None,
        json!([marked_amount]),
        json!({ "amount": { "type": &amount, "markings": PII } }),
    );
    for typed_amount in [
        json!({ "type": &amount, "markings": PII }),
        json!({ "type": &amount }),
    ] {
        let inheriting = doc(
            "demo.Child",
            Some("demo.Base"),
            json!([flag.clone()]),
            json!({ "flag": { "type": CoreType::Bool }, "amount": typed_amount }),
        );
        assert_child_drops(&inheriting, &[&marked_parent])?;
    }
    Ok(())
}
