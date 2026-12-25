use std::collections::BTreeSet;

use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

use norn_checker::formal::check_upgrade;
use norn_checker::grades::{Grade, grade_rules_with_solver};
use norn_checker::law_honesty::LawProofStatus;
use norn_checker::obligations::agreement::Solver;
use norn_checker::obligations::prove::{LinearSolver, ProofReport, prove_admitted_artifact_set};

const BIN: &str = "stock.Bin.entity";
const LEDGER: &str = "stock.on_hand.non_negative";
const LAW: &str = "stock.bin.reserved_within_on_hand";

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const STOCK: &str = include_str!("fixtures/v2/stock.json");

fn stock() -> serde_json::Result<Vec<ArtifactEnvelope>> {
    serde_json::from_str(STOCK)
}

fn threshold(min: i64, square: bool) -> Test<Vec<ArtifactEnvelope>> {
    let mut artifacts: Value = serde_json::from_str(STOCK)?;
    let body = artifacts
        .pointer_mut("/0/payload/objectType/invariants/0/rule/program/body")
        .ok_or("missing stock invariant body")?;
    let bindings = body
        .get_mut("lets")
        .and_then(Value::as_array_mut)
        .ok_or("missing bindings")?;
    *bindings.get_mut(1).ok_or("missing threshold operand")? = json!({
        "id": 1, "ty": {"kind":"int","lo":min,"hi":min},
        "op":{"kind":"const","value":{"kind":"int","value":min}}
    });
    let comparison = bindings.get_mut(2).ok_or("missing comparison")?;
    if square {
        *comparison = json!({
            "id":2, "ty":{"kind":"int","lo":0,"hi":1_000_000_000_000_i64},
            "op":{"kind":"bin","fun":"mul","lhs":0,"rhs":0}
        });
        bindings.push(json!({
            "id":3,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":2,"rhs":1}
        }));
        *body.get_mut("result").ok_or("missing result")? = json!(3);
    } else {
        *comparison
            .pointer_mut("/op/fun")
            .ok_or("missing comparison operator")? = json!("ge");
    }
    Ok(serde_json::from_value(artifacts)?)
}

fn bin(min: i64) -> Test<Value> {
    let artifacts = threshold(min, false)?;
    Ok(serde_json::to_value(
        artifacts.first().ok_or("missing bin")?,
    )?)
}

fn prove(artifacts: &[ArtifactEnvelope], solver: Option<&mut dyn Solver>) -> ProofReport {
    prove_admitted_artifact_set(artifacts, &[], &BTreeSet::new(), solver)
}

#[test]
fn certificates_bind_exact_laws_and_survive_reordering() -> Test {
    let mut artifacts = stock()?;
    let report = prove(&artifacts, Some(&mut LinearSolver));
    let bundle = report
        .certificate(BIN, LEDGER)
        .ok_or("missing ledger proof")?;
    assert!(bundle.site().covers(bundle.certificates()));
    assert!(bundle.certificates().len() >= 4);
    assert!(bundle.site().expected_goals.len() >= 3);
    for entry in report.law_receipts(&artifacts) {
        let reason = entry.reason.ok_or("missing receipt reason")?;
        assert!(reason.contains("runtime-enforced") || reason.contains("no v2 commit"));
        if entry.proof == LawProofStatus::CheckedProof {
            assert!(!reason.contains("not proved"));
        }
    }
    let incomplete = bundle
        .certificates()
        .get(..1)
        .ok_or("missing certificate")?;
    assert!(!bundle.site().covers(incomplete));
    assert_eq!(
        report
            .laws
            .get(&(BIN.into(), LEDGER.into()))
            .ok_or("missing ledger law")?
            .0,
        LawProofStatus::CheckedProof
    );
    assert_eq!(
        report.laws.get(&(BIN.into(), LAW.into())),
        Some(&(LawProofStatus::Unknown, None))
    );
    assert!(report.certificate(BIN, LAW).is_none());
    artifacts.reverse();
    assert_eq!(report, prove(&artifacts, None));
    let grades = grade_rules_with_solver(
        &artifacts,
        &[],
        &BTreeSet::new(),
        &[],
        true,
        Some(&mut LinearSolver),
    );
    let grade = grades
        .grades
        .iter()
        .find(|g| g.member == LEDGER)
        .ok_or("missing ledger grade")?;
    assert_eq!(grade.grade, Grade::Local);
    assert_eq!(grade.evidence_kind, LawProofStatus::CheckedProof);
    assert_eq!(
        grade.to_json().get("meetsProofPolicy"),
        Some(&Value::Bool(false))
    );
    assert!(
        report
            .law_receipts(&artifacts)
            .iter()
            .any(|entry| entry.law_id == LEDGER && entry.proof == LawProofStatus::CheckedProof)
    );
    assert!(
        report
            .law_receipts(&threshold(0, false)?)
            .iter()
            .all(|entry| entry.proof == LawProofStatus::Unknown)
    );
    artifacts.extend(stock()?);
    assert_eq!(prove(&artifacts, None).evidence, []);
    Ok(())
}

struct Oracle(&'static str, usize);

impl Solver for Oracle {
    fn run(&mut self, script: &str) -> Result<String, String> {
        assert!(script.contains("(assert (>= "));
        self.1 = self.1.saturating_add(1);
        Ok(self.0.into())
    }
}

#[test]
fn solver_can_veto_but_cannot_mint_evidence() -> Test {
    let mut veto = Oracle("sat", 0);
    assert_eq!(prove(&stock()?, Some(&mut veto)).evidence, []);
    assert!(veto.1 > 0);
    for artifacts in [stock()?, threshold(1, false)?, threshold(0, true)?] {
        let report = prove(&artifacts, Some(&mut Oracle("unsat", 0)));
        assert!(report.certificate(BIN, LAW).is_none());
    }
    assert!(
        prove(&threshold(0, false)?, None)
            .certificate(BIN, LAW)
            .is_some()
    );
    Ok(())
}

#[test]
fn upgrades_check_direction_replay_and_named_approval() -> Test {
    let before = threshold(5, false)?;
    let weaker = threshold(4, false)?;
    let no = BTreeSet::new();
    assert_eq!(check_upgrade(&before, &before, &no), []);
    assert_eq!(check_upgrade(&weaker, &before, &no), []);
    assert_eq!(check_upgrade(&[], &before, &no), []);
    let findings = check_upgrade(&before, &weaker, &no);
    assert_eq!(findings.len(), 1);
    let finding = findings.first().ok_or("missing weakening")?;
    assert!(finding.is_error());
    assert_eq!(finding.code, "verification.upgrade.law_lock");
    let diagnostic = finding.to_json();
    let witness = diagnostic
        .pointer("/witness/counterexample")
        .ok_or("missing counterexample")?;
    assert_eq!(witness.get("verdict"), Some(&json!("Weaker")));
    assert_eq!(
        witness.pointer("/assignment/self.reserved"),
        Some(&json!("4"))
    );
    let approval = BTreeSet::from([LAW.to_owned()]);
    assert_eq!(check_upgrade(&before, &weaker, &approval), []);
    let removed = check_upgrade(&before, &[], &approval);
    assert_eq!(removed.len(), 1);
    let removal = removed.first().ok_or("missing removal")?;
    assert!(removal.message.contains(LEDGER) && removal.message.contains("Removed"));
    let unknown = check_upgrade(&before, &threshold(5, true)?, &no);
    assert_eq!(unknown.len(), 1);
    let unresolved = unknown.first().ok_or("missing unknown")?;
    assert!(unresolved.is_error() && unresolved.message.contains("Unknown"));
    Ok(())
}

fn int(hi: i64) -> Value {
    json!({"kind":"int","lo":0,"hi":hi})
}

fn read(id: u32, property: &str, ty: &Value) -> Value {
    json!({"id":id,"ty":ty,"op":{"kind":"read","path":{"alias":"self","property":property}}})
}

fn compare(id: u32, fun: &str, lhs: u32, rhs: u32) -> Value {
    json!({"id":id,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":fun,"lhs":lhs,"rhs":rhs}})
}

fn governed(field: &str, ty: &Value, lets: &[Value]) -> Test<Vec<ArtifactEnvelope>> {
    let mut artifacts: Value = serde_json::from_str(STOCK)?;
    let result = lets.len().checked_sub(1).ok_or("missing law body")?;
    *artifacts
        .pointer_mut("/0/payload/objectType/invariants/0/rule/program/body")
        .ok_or("missing stock invariant body")? = json!({"lets":lets,"result":result});
    artifacts
        .pointer_mut("/0/payload/extensions/norn.v2~11.0.0/object/properties")
        .and_then(Value::as_object_mut)
        .ok_or("missing refined properties")?
        .insert(field.to_owned(), json!({"type":ty}));
    let property = if let Some(values) = ty.get("values").and_then(Value::as_array) {
        let values: Vec<_> = values.iter().map(|value| json!({"value":value})).collect();
        json!({"id":field,"type":{"kind":"enum","values":values}})
    } else {
        let bound = |key: &str| ty.get(key).map(ToString::to_string);
        json!({"id":field,"type":{"kind":"integer"},
            "constraints":{"min":bound("lo"),"max":bound("hi")}})
    };
    declared(artifacts, property)
}

fn declared(mut artifacts: Value, property: Value) -> Test<Vec<ArtifactEnvelope>> {
    let properties = artifacts
        .pointer_mut("/0/payload/objectType/properties")
        .and_then(Value::as_array_mut)
        .ok_or("missing properties")?;
    properties.retain(|declared| declared.get("id") != property.get("id"));
    properties.push(property);
    Ok(serde_json::from_value(artifacts)?)
}

fn capped_quantity(hi: i64, limited: bool) -> Vec<Value> {
    let stock = int(1_000_000);
    let mut lets = vec![
        read(0, "reserved", &stock),
        read(1, "on_hand", &stock),
        compare(2, "le", 0, 1),
    ];
    if limited {
        lets.extend([
            read(3, "qty", &int(hi)),
            json!({"id":4,"ty":{"kind":"int","lo":100,"hi":100},
                "op":{"kind":"const","value":{"kind":"int","value":100}}}),
            compare(5, "le", 3, 4),
            compare(6, "and", 2, 5),
        ]);
    }
    lets
}

fn joined(
    mut artifacts: Vec<ArtifactEnvelope>,
    name: &str,
    payload: Value,
) -> Test<Vec<ArtifactEnvelope>> {
    let mut item = serde_json::to_value(artifacts.first().ok_or("missing bin")?)?;
    *item.get_mut("artifactId").ok_or("missing artifact id")? =
        json!(format!("stock.{name}.entity"));
    *item.get_mut("name").ok_or("missing name")? = json!(name);
    *item.get_mut("payload").ok_or("missing payload")? = payload;
    artifacts.push(serde_json::from_value(item)?);
    Ok(artifacts)
}

fn quantity(hi: i64) -> Value {
    json!({"id":"qty","type":{"kind":"integer"},"constraints":{"min":"0","max":hi.to_string()}})
}

fn subtype(name: &str, parent: &str, hi: Option<i64>) -> Value {
    let name = format!("stock.{name}");
    let properties: Vec<_> = hi.into_iter().map(quantity).collect();
    let refined = hi.map_or_else(|| json!({}), |hi| json!({"qty":{"type":int(hi)}}));
    json!({
        "entityVersion":"2.0",
        "objectType":{"name":name,"extends":format!("stock.{parent}"),"properties":properties},
        "extensions":{"norn.v2/1.0.0":{"object":{"name":name,"properties":refined}}}
    })
}

fn bin_quantity(hi: i64, limited: bool) -> Test<Vec<ArtifactEnvelope>> {
    governed("qty", &int(hi), &capped_quantity(hi, limited))
}

fn assert_law_locked(before: &[ArtifactEnvelope], after: &[ArtifactEnvelope]) -> Test {
    let findings = check_upgrade(before, after, &BTreeSet::new());
    assert_eq!(findings.len(), 1);
    let finding = findings.first().ok_or("missing law lock")?;
    assert!(finding.is_error() && finding.message.contains(LAW));
    assert_eq!(finding.code, "verification.upgrade.law_lock");
    Ok(())
}

#[test]
fn raising_a_limit_keeps_unchanged_laws_and_refuses_weaker_ones() -> Test {
    let lower = |artifacts: &[ArtifactEnvelope]| -> Test<Vec<ArtifactEnvelope>> {
        let text = serde_json::to_string(artifacts)?;
        assert!(text.contains("1000000"));
        Ok(serde_json::from_str(&text.replace("1000000", "900000"))?)
    };
    let status = |values: &[&str]| {
        let ty = json!({"kind":"enum","values":values});
        let closed =
            json!({"id":1,"ty":ty,"op":{"kind":"const","value":{"kind":"enum","value":"closed"}}});
        let lets = [read(0, "status", &ty), closed, compare(2, "ne", 0, 1)];
        governed("status", &ty, &lets)
    };
    let capped = |hi: i64| {
        let ty = int(1_000_000);
        let sum = json!({"id":1,"ty":int(hi),"op":{"kind":"bin","fun":"add","lhs":0,"rhs":0}});
        let lets = [read(0, "reserved", &ty), sum, compare(2, "ge", 1, 0)];
        governed("reserved", &ty, &lets)
    };
    let no = BTreeSet::new();
    for raised in [stock()?, threshold(5, false)?, threshold(5, true)?] {
        let before = lower(&raised)?;
        assert_ne!(before, raised);
        assert_eq!(check_upgrade(&before, &raised, &no), []);
        assert_eq!(check_upgrade(&raised, &before, &no), []);
    }
    let (two, three) = (
        status(&["closed", "open"])?,
        status(&["closed", "held", "open"])?,
    );
    assert_eq!(check_upgrade(&two, &three, &no), []);
    assert_law_locked(&lower(&threshold(5, false)?)?, &threshold(4, false)?)?;
    assert_law_locked(&lower(&threshold(5, true)?)?, &threshold(4, true)?)?;
    assert_law_locked(&capped(100)?, &capped(200)?)
}

#[test]
fn a_law_read_limit_inside_the_field_limit_is_part_of_the_law() -> Test {
    let law = |field: i64, limit: i64| {
        let lets = [
            read(0, "reserved", &int(limit)),
            read(1, "on_hand", &int(1_000_000)),
            compare(2, "le", 0, 1),
        ];
        governed("reserved", &int(field), &lets)
    };
    assert_law_locked(&law(1000, 100)?, &law(1000, 1000)?)?;
    assert_law_locked(&law(1000, 100)?, &law(2000, 2000)?)?;
    let no = BTreeSet::new();
    assert_eq!(check_upgrade(&law(50, 100)?, &law(150, 150)?, &no), []);
    Ok(())
}

#[test]
fn a_dropped_condition_is_checked_over_the_candidate_field_limit() -> Test {
    let before = bin_quantity(100, true)?;
    assert_law_locked(&before, &bin_quantity(150, false)?)?;
    assert_eq!(
        check_upgrade(&before, &bin_quantity(100, false)?, &BTreeSet::new()),
        []
    );
    Ok(())
}

#[test]
fn a_dropped_condition_inside_a_branch_is_checked_over_the_candidate_field_limit() -> Test {
    let branched = |hi: i64| {
        let stock = int(1_000_000);
        let lets = [
            read(0, "reserved", &stock),
            read(1, "on_hand", &stock),
            compare(2, "le", 0, 1),
            json!({"id":3,"ty":{"kind":"bool"},"op":{"kind":"if","cond":2,
                "then":{"lets":[
                    read(4, "qty", &int(hi)),
                    {"id":5,"ty":{"kind":"int","lo":100,"hi":100},
                        "op":{"kind":"const","value":{"kind":"int","value":100}}},
                    compare(6, "le", 4, 5)
                ],"result":6},
                "otherwise":{"lets":[{"id":7,"ty":{"kind":"bool"},
                    "op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":7}}}),
        ];
        governed("qty", &int(hi), &lets)
    };
    let before = branched(100)?;
    assert_law_locked(&before, &bin_quantity(150, false)?)?;
    assert_eq!(
        check_upgrade(&before, &bin_quantity(100, false)?, &BTreeSet::new()),
        []
    );
    Ok(())
}

#[test]
fn a_number_limit_needs_both_declared_bounds_and_matching_nullability() -> Test {
    let law = |hi: i64, constraints: &Value| {
        let lets = [
            read(0, "reserved", &int(hi)),
            read(1, "on_hand", &int(1_000_000)),
            compare(2, "le", 0, 1),
        ];
        let artifacts = governed("reserved", &int(hi), &lets)?;
        declared(
            serde_json::to_value(artifacts)?,
            json!({"id":"reserved","type":{"kind":"integer"},"constraints":constraints}),
        )
    };
    let raised = law(200, &json!({"min":"0","max":"200"}))?;
    let before = law(100, &json!({"min":"0","max":"100"}))?;
    assert_eq!(check_upgrade(&before, &raised, &BTreeSet::new()), []);
    for constraints in [
        json!({"min":"0"}),
        json!({"max":"100"}),
        json!({"min":"0","max":"100","nullable":true}),
    ] {
        assert_law_locked(&law(100, &constraints)?, &raised)?;
    }
    Ok(())
}

#[test]
fn a_text_or_enum_limit_must_be_declared_by_the_field() -> Test {
    let law = |ty: &Value, property: Value| {
        let lets = [read(0, "label", ty), compare(1, "eq", 0, 0)];
        let artifacts = governed("label", ty, &lets)?;
        declared(serde_json::to_value(artifacts)?, property)
    };
    let text = |bytes: u32, constraints: Value| {
        law(
            &json!({"kind":"text","maxBytes":bytes}),
            json!({"id":"label","type":{"kind":"text"},"constraints":constraints}),
        )
    };
    let raised = text(80, json!({"maxLength":20}))?;
    let before = text(40, json!({"maxLength":10}))?;
    assert_eq!(check_upgrade(&before, &raised, &BTreeSet::new()), []);
    for constraints in [json!({}), json!({"maxLength":40})] {
        assert_law_locked(&text(40, constraints)?, &raised)?;
    }
    let choice = |values: &[&str]| {
        law(
            &json!({"kind":"enum","values":values}),
            json!({"id":"label","type":{"kind":"text"},"constraints":{"maxLength":10}}),
        )
    };
    assert_law_locked(&choice(&["a", "b"])?, &choice(&["a", "b", "c"])?)
}

#[test]
fn an_inherited_field_limit_comes_from_the_declaring_parent() -> Test {
    let family = |parent: i64, copy: i64, limited: bool| -> Test<Vec<ArtifactEnvelope>> {
        let source = bin_quantity(copy, limited)?;
        let mut child = serde_json::to_value(source.first().ok_or("missing child")?)?;
        let mut rule = child
            .pointer_mut("/payload/objectType/invariants/0/rule")
            .ok_or("missing rule")?
            .take();
        *rule
            .pointer_mut("/slice/0/objectType")
            .ok_or("missing slice")? = json!("stock.Shelf");
        *rule.get_mut("ruleId").ok_or("missing rule id")? = json!(LAW);
        let payload = json!({
            "entityVersion":"2.0",
            "objectType":{"name":"stock.Shelf","extends":"stock.Bin","properties":[]},
            "extensions":{"norn.v2/1.0.0":{"laws":[rule],
                "object":{"name":"stock.Shelf","properties":{"qty":{"type":int(copy)}}}}}
        });
        joined(bin_quantity(parent, false)?, "Shelf", payload)
    };
    let before = family(100, 100, true)?;
    assert_law_locked(&before, &family(150, 100, false)?)?;
    let findings = check_upgrade(&before, &family(100, 150, false)?, &BTreeSet::new());
    assert_eq!(findings, []);
    Ok(())
}

#[test]
fn a_subtype_field_limit_must_stay_inside_the_resolved_limit() -> Test {
    let shelf = |hi: i64, limited: bool, own: i64| {
        let payload = subtype("Shelf", "Bin", Some(own));
        joined(bin_quantity(hi, limited)?, "Shelf", payload)
    };
    let rack = |hi: i64, own: i64| {
        let shelves = joined(
            bin_quantity(hi, true)?,
            "Shelf",
            subtype("Shelf", "Bin", None),
        )?;
        joined(shelves, "Rack", subtype("Rack", "Shelf", Some(own)))
    };
    let no = BTreeSet::new();
    let before = shelf(100, true, 50)?;
    assert_eq!(check_upgrade(&before, &shelf(150, true, 50)?, &no), []);
    assert_eq!(check_upgrade(&before, &shelf(100, false, 50)?, &no), []);
    assert_eq!(check_upgrade(&rack(100, 50)?, &rack(150, 50)?, &no), []);
    assert_law_locked(&shelf(100, true, 1000)?, &shelf(150, true, 1000)?)?;
    assert_law_locked(&before, &shelf(100, false, 1000)?)?;
    assert_law_locked(&rack(100, 1000)?, &rack(150, 1000)?)
}

#[test]
fn an_extension_that_declares_the_field_leaves_its_limit_unresolved() -> Test {
    let extended = |hi: i64, limited: bool, extension: &Value| {
        let shelves = joined(
            bin_quantity(hi, limited)?,
            "Shelf",
            subtype("Shelf", "Bin", None),
        )?;
        let payload = json!({"entityVersion":"2.0","objectTypeExtension":extension});
        joined(shelves, "Extra", payload)
    };
    let extension = |target: &str, property: Value| json!({"namespace":"acme","target":target,"properties":[property]});
    let mut note = quantity(1000);
    *note.get_mut("id").ok_or("missing id")? = json!("acme__note");
    let other = extension("stock.Bin", note);
    let before = extended(100, true, &other)?;
    let no = BTreeSet::new();
    assert_eq!(
        check_upgrade(&before, &extended(150, true, &other)?, &no),
        []
    );
    for wider in [
        extension("stock.Bin", quantity(1000)),
        extension("stock.Shelf", quantity(1000)),
        json!({"namespace":"acme","properties":[quantity(1000)]}),
    ] {
        assert_law_locked(&extended(100, true, &wider)?, &extended(150, true, &wider)?)?;
        assert_law_locked(&before, &extended(100, false, &wider)?)?;
    }
    Ok(())
}

#[test]
fn child_override_must_preserve_the_nearest_inherited_law() -> Test {
    let hierarchy = |minimum: Option<i64>| -> Test<Vec<ArtifactEnvelope>> {
        let entity =
            |name: &str, parent: Option<&str>, bound: Option<i64>| -> Test<ArtifactEnvelope> {
                let mut item = bin(bound.unwrap_or_default())?;
                let ty = format!("stock.{name}");
                let mut rule = item
                    .pointer_mut("/payload/objectType/invariants/0/rule")
                    .ok_or("missing rule")?
                    .take();
                *rule
                    .pointer_mut("/slice/0/objectType")
                    .ok_or("missing slice")? = json!(ty);
                *rule.get_mut("ruleId").ok_or("missing rule id")? = json!(LAW);
                *item.get_mut("artifactId").ok_or("missing artifact id")? =
                    json!(format!("{ty}.entity"));
                *item.get_mut("name").ok_or("missing name")? = json!(name);
                let mut object = json!({"name":ty,"properties":[]});
                if let Some(parent) = parent {
                    object
                        .as_object_mut()
                        .ok_or("invalid object type")?
                        .insert("extends".into(), json!(parent));
                }
                let payload = item.get_mut("payload").ok_or("missing payload")?;
                *payload = json!({"entityVersion":"2.0","objectType":object});
                if bound.is_some() {
                    payload.as_object_mut().ok_or("invalid payload")?.insert(
                        "extensions".into(),
                        json!({"norn.v2/1.0.0":{"laws":[rule]}}),
                    );
                }
                Ok(serde_json::from_value(item)?)
            };
        Ok(vec![
            entity("Bin", None, Some(2))?,
            entity("Shelf", Some("stock.Bin"), Some(5))?,
            entity("Rack", Some("stock.Shelf"), minimum)?,
        ])
    };
    let before = hierarchy(None)?;
    let no = BTreeSet::new();
    let findings = check_upgrade(&before, &hierarchy(Some(4))?, &no);
    assert_eq!(findings.len(), 1);
    let finding = findings.first().ok_or("missing weakening")?;
    assert_eq!(finding.artifact_id.as_deref(), Some("stock.Rack.entity"));
    assert!(finding.message.contains("Weaker"));
    assert_eq!(check_upgrade(&before, &hierarchy(Some(6))?, &no), []);
    assert!(
        check_upgrade(&hierarchy(Some(6))?, &before, &no)
            .first()
            .ok_or("missing inherited weakening")?
            .message
            .contains("Weaker")
    );
    Ok(())
}

#[test]
fn standalone_predicate_keeps_its_condition_and_modality() -> Test {
    let standalone =
        |modality: &str, minimum: i64, condition: i64| -> Test<Vec<ArtifactEnvelope>> {
            let extract = |n| -> Test<Value> {
                Ok(bin(n)?
                    .pointer_mut("/payload/objectType/invariants/0/rule/program")
                    .ok_or("missing program")?
                    .take())
            };
            let mut envelope: Value = serde_json::from_str(STOCK)?;
            let item = envelope.get_mut(0).ok_or("missing bin")?;
            *item.get_mut("kind").ok_or("missing kind")? = json!("law");
            *item.get_mut("artifactId").ok_or("missing artifact id")? = json!("stock.quantity.law");
            *item.get_mut("payload").ok_or("missing payload")? = json!({
                "lawVersion":"0.1", "subject":"stock.Bin", "id":"stock.quantity",
                "condition": extract(condition)?, "modality":{"kind":modality},
                "response":{"kind":"predicate","expression":extract(minimum)?}
            });
            Ok(vec![serde_json::from_value(item.take())?])
        };
    let tautology = standalone("always", 5, 6)?;
    let restriction = standalone("always", 5, 4)?;
    let reversed = standalone("never", 5, 4)?;
    assert_eq!(prove(&tautology, None).evidence.len(), 1);
    assert_eq!(prove(&restriction, None).evidence, []);
    assert_eq!(prove(&reversed, None).evidence, []);
    let findings = check_upgrade(&restriction, &tautology, &BTreeSet::new());
    assert_eq!(findings.len(), 1);
    assert!(
        findings
            .first()
            .ok_or("missing weakening")?
            .message
            .contains("Weaker")
    );
    assert_eq!(
        check_upgrade(&tautology, &restriction, &BTreeSet::new()),
        []
    );
    assert_eq!(prove(&standalone("eventually", 0, 0)?, None).evidence, []);
    Ok(())
}
