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

fn stock() -> Vec<ArtifactEnvelope> {
    serde_json::from_str(include_str!("fixtures/v2/stock.json")).unwrap()
}

fn threshold(min: i64, square: bool) -> Vec<ArtifactEnvelope> {
    let mut artifacts: Value =
        serde_json::from_str(include_str!("fixtures/v2/stock.json")).unwrap();
    let body =
        &mut artifacts[0]["payload"]["objectType"]["invariants"][0]["rule"]["program"]["body"];
    body["lets"][1] = json!({
        "id": 1, "ty": {"kind":"int","lo":min,"hi":min},
        "op":{"kind":"const","value":{"kind":"int","value":min}}
    });
    body["lets"][2]["op"]["fun"] = json!("ge");
    if square {
        body["lets"][2] = json!({
            "id":2, "ty":{"kind":"int","lo":0,"hi":1000000000000_i64},
            "op":{"kind":"bin","fun":"mul","lhs":0,"rhs":0}
        });
        body["lets"].as_array_mut().unwrap().push(json!({
            "id":3,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":2,"rhs":1}
        }));
        body["result"] = json!(3);
    }
    serde_json::from_value(artifacts).unwrap()
}

fn prove(artifacts: &[ArtifactEnvelope], solver: Option<&mut dyn Solver>) -> ProofReport {
    prove_admitted_artifact_set(artifacts, &[], &BTreeSet::new(), solver)
}

#[test]
fn certificates_bind_exact_laws_and_survive_reordering() {
    let mut artifacts = stock();
    let report = prove(&artifacts, Some(&mut LinearSolver));
    let bundle = report.certificate(BIN, LEDGER).unwrap();
    assert!(bundle.site().covers(bundle.certificates()));
    assert!(bundle.certificates().len() >= 4);
    assert!(bundle.site().expected_goals.len() >= 3);
    for entry in report.law_receipts(&artifacts) {
        let reason = entry.reason.unwrap();
        assert!(reason.contains("runtime-enforced") || reason.contains("no v2 commit"));
        if entry.proof == LawProofStatus::CheckedProof {
            assert!(!reason.contains("not proved"));
        }
    }
    assert!(!bundle.site().covers(&bundle.certificates()[..1]));
    assert_eq!(
        report.laws[&(BIN.into(), LEDGER.into())].0,
        LawProofStatus::CheckedProof
    );
    assert_eq!(
        report.laws[&(BIN.into(), LAW.into())],
        (LawProofStatus::Unknown, None)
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
    let grade = grades.grades.iter().find(|g| g.member == LEDGER).unwrap();
    assert_eq!(grade.grade, Grade::Local);
    assert_eq!(grade.evidence_kind, LawProofStatus::CheckedProof);
    assert!(!grade.to_json()["meetsProofPolicy"].as_bool().unwrap());
    assert!(
        report
            .law_receipts(&artifacts)
            .iter()
            .any(|entry| entry.law_id == LEDGER && entry.proof == LawProofStatus::CheckedProof)
    );
    assert!(
        report
            .law_receipts(&threshold(0, false))
            .iter()
            .all(|entry| entry.proof == LawProofStatus::Unknown)
    );
    artifacts.extend(stock());
    assert!(prove(&artifacts, None).evidence.is_empty());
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
fn solver_can_veto_but_cannot_mint_evidence() {
    let mut veto = Oracle("sat", 0);
    assert!(prove(&stock(), Some(&mut veto)).evidence.is_empty());
    assert!(veto.1 > 0);
    for artifacts in [stock(), threshold(1, false), threshold(0, true)] {
        let report = prove(&artifacts, Some(&mut Oracle("unsat", 0)));
        assert!(report.certificate(BIN, LAW).is_none());
    }
    assert!(
        prove(&threshold(0, false), None)
            .certificate(BIN, LAW)
            .is_some()
    );
}

#[test]
fn upgrades_check_direction_replay_and_named_approval() {
    let before = threshold(5, false);
    let weaker = threshold(4, false);
    let no = BTreeSet::new();
    assert!(check_upgrade(&before, &before, &no).is_empty());
    assert!(check_upgrade(&weaker, &before, &no).is_empty());
    assert!(check_upgrade(&[], &before, &no).is_empty());
    let findings = check_upgrade(&before, &weaker, &no);
    assert_eq!(findings.len(), 1);
    let finding = &findings[0];
    assert!(finding.is_error());
    assert_eq!(finding.code, "verification.upgrade.law_lock");
    let witness = &finding.to_json()["witness"]["counterexample"];
    assert_eq!(witness["verdict"], "Weaker");
    assert_eq!(witness["assignment"]["self.reserved"], "4");
    let approval = BTreeSet::from([LAW.to_owned()]);
    assert!(check_upgrade(&before, &weaker, &approval).is_empty());
    let removed = check_upgrade(&before, &[], &approval);
    assert_eq!(removed.len(), 1);
    assert!(removed[0].message.contains(LEDGER) && removed[0].message.contains("Removed"));
    let unknown = check_upgrade(&before, &threshold(5, true), &no);
    assert_eq!(unknown.len(), 1);
    assert!(unknown[0].is_error() && unknown[0].message.contains("Unknown"));
}

#[test]
fn child_override_must_preserve_the_nearest_inherited_law() {
    let hierarchy = |minimum: Option<i64>| {
        let entity = |name: &str, parent: Option<&str>, bound: Option<i64>| {
            let mut item =
                serde_json::to_value(threshold(bound.unwrap_or(0), false)).unwrap()[0].clone();
            let ty = format!("stock.{name}");
            let mut rule = item["payload"]["objectType"]["invariants"][0]["rule"].take();
            rule["slice"][0]["objectType"] = json!(ty);
            rule["ruleId"] = json!(LAW);
            item["artifactId"] = json!(format!("{ty}.entity"));
            item["name"] = json!(name);
            let mut object = json!({"name":ty,"properties":[]});
            if let Some(parent) = parent {
                object["extends"] = json!(parent);
            }
            item["payload"] = json!({"entityVersion":"2.0","objectType":object});
            if bound.is_some() {
                item["payload"]["extensions"] = json!({"norn.v2/1.0.0":{"laws":[rule]}});
            }
            serde_json::from_value::<ArtifactEnvelope>(item).unwrap()
        };
        vec![
            entity("Bin", None, Some(2)),
            entity("Shelf", Some("stock.Bin"), Some(5)),
            entity("Rack", Some("stock.Shelf"), minimum),
        ]
    };
    let before = hierarchy(None);
    let no = BTreeSet::new();
    let findings = check_upgrade(&before, &hierarchy(Some(4)), &no);
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].artifact_id.as_deref(),
        Some("stock.Rack.entity")
    );
    assert!(findings[0].message.contains("Weaker"));
    assert!(check_upgrade(&before, &hierarchy(Some(6)), &no).is_empty());
    assert!(
        check_upgrade(&hierarchy(Some(6)), &before, &no)[0]
            .message
            .contains("Weaker")
    );
}

#[test]
fn standalone_predicate_keeps_its_condition_and_modality() {
    let standalone = |modality: &str, minimum: i64, condition: i64| {
        let extract = |n| {
            serde_json::to_value(threshold(n, false)).unwrap()[0]["payload"]["objectType"]
                ["invariants"][0]["rule"]["program"].clone()
        };
        let mut envelope = serde_json::to_value(stock()).unwrap()[0].clone();
        envelope["kind"] = json!("law");
        envelope["artifactId"] = json!("stock.quantity.law");
        envelope["payload"] = json!({
            "lawVersion":"0.1", "subject":"stock.Bin", "id":"stock.quantity",
            "condition": extract(condition), "modality":{"kind":modality},
            "response":{"kind":"predicate","expression":extract(minimum)}
        });
        vec![serde_json::from_value::<ArtifactEnvelope>(envelope).unwrap()]
    };
    let tautology = standalone("always", 5, 6);
    let restriction = standalone("always", 5, 4);
    let reversed = standalone("never", 5, 4);
    assert_eq!(prove(&tautology, None).evidence.len(), 1);
    assert!(prove(&restriction, None).evidence.is_empty());
    assert!(prove(&reversed, None).evidence.is_empty());
    let findings = check_upgrade(&restriction, &tautology, &BTreeSet::new());
    assert_eq!(findings.len(), 1);
    assert!(findings[0].message.contains("Weaker"));
    assert!(check_upgrade(&tautology, &restriction, &BTreeSet::new()).is_empty());
    assert!(
        prove(&standalone("eventually", 0, 0), None)
            .evidence
            .is_empty()
    );
}
