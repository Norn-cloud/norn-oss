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

#[test]
fn raising_a_limit_keeps_unchanged_laws_and_refuses_weaker_ones() -> Test {
    let lower = |artifacts: &[ArtifactEnvelope]| -> Test<Vec<ArtifactEnvelope>> {
        let text = serde_json::to_string(artifacts)?;
        assert!(text.contains("1000000"));
        Ok(serde_json::from_str(&text.replace("1000000", "900000"))?)
    };
    let law = |lets: Value| -> Test<Vec<ArtifactEnvelope>> {
        let mut artifacts: Value = serde_json::from_str(STOCK)?;
        *artifacts
            .pointer_mut("/0/payload/objectType/invariants/0/rule/program/body")
            .ok_or("missing stock invariant body")? = json!({"lets":lets,"result":2});
        Ok(serde_json::from_value(artifacts)?)
    };
    let status = |values: &[&str]| {
        let ty = json!({"kind":"enum","values":values});
        law(json!([
            {"id":0,"ty":ty,"op":{"kind":"read","path":{"alias":"self","property":"status"}}},
            {"id":1,"ty":ty,"op":{"kind":"const","value":{"kind":"enum","value":"closed"}}},
            {"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}
        ]))
    };
    let capped = |hi: i64| {
        let read = json!({"kind":"read","path":{"alias":"self","property":"reserved"}});
        law(json!([
            {"id":0,"ty":{"kind":"int","lo":0,"hi":1_000_000},"op":read},
            {"id":1,"ty":{"kind":"int","lo":0,"hi":hi},
                "op":{"kind":"bin","fun":"add","lhs":0,"rhs":0}},
            {"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":1,"rhs":0}}
        ]))
    };
    let no = BTreeSet::new();
    for raised in [stock()?, threshold(5, false)?, threshold(5, true)?] {
        let before = lower(&raised)?;
        assert_ne!(before, raised);
        assert_eq!(check_upgrade(&before, &raised, &no), []);
        assert_eq!(check_upgrade(&raised, &before, &no), []);
    }
    assert_eq!(
        check_upgrade(
            &status(&["closed", "open"])?,
            &status(&["closed", "held", "open"])?,
            &no
        ),
        []
    );
    for (before, after) in [
        (lower(&threshold(5, false)?)?, threshold(4, false)?),
        (lower(&threshold(5, true)?)?, threshold(4, true)?),
        (capped(100)?, capped(200)?),
    ] {
        let findings = check_upgrade(&before, &after, &no);
        assert_eq!(findings.len(), 1);
        let finding = findings.first().ok_or("missing weakening")?;
        assert!(finding.is_error() && finding.message.contains(LAW));
        assert_eq!(finding.code, "verification.upgrade.law_lock");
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
