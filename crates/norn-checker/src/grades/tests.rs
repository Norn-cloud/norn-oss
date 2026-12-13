//! GRADE-1: the grade rules, the disagreement finding, the sidecar, and the registry.
use super::{
    Evidence, GRADES_FORMAT, Grade, Grading, MODEL_DISAGREEMENT, grade, grade_rules, graded,
    sidecar,
};
use crate::law_honesty::LawProofStatus;
use crate::obligations::agreement::{
    Field, Mismatch, Rule, RuleEnforcement, RuleExpression, RuleKind, RuleProtection, Verdict,
};
use crate::obligations::evidence::EvidenceIdentity;
use crate::receipt::{ArtifactRef, RECEIPT_HASH_PROFILE};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

fn amount_positive_program() -> norn_ir::v2::core::CoreProgram {
    serde_json::from_str(
        r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":2,"lo":"-792281625142643375935439503.35","hi":"792281625142643375935439503.35"},"op":{"kind":"read","path":{"alias":"self","property":"amount"}}},{"id":1,"ty":{"kind":"decimal","scale":2,"lo":"0.00","hi":"0.00"},"op":{"kind":"const","value":{"kind":"decimal","value":"0.00"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}"#,
    )
    .expect("amount_positive CoreProgram")
}

fn rule(enforced: bool, protected: bool) -> Rule {
    let prefix = if protected { "core" } else { "test" };
    Rule {
        kind: RuleKind::Law,
        artifact_id: format!("{prefix}.Amount.positive.law"),
        member: "test.amount_positive".into(),
        protection: RuleProtection::from_protected(protected),
        enforcement: RuleEnforcement::from_enforced(enforced),
        expressions: vec![RuleExpression::program(amount_positive_program())],
        fields: Ok(BTreeMap::from([("amount".to_owned(), Field::decimal(2))])),
    }
}

fn evidence(proof: LawProofStatus, identity: EvidenceIdentity) -> Evidence {
    Evidence {
        artifact_id: "test.Amount.positive.law".into(),
        member: "test.amount_positive".into(),
        proof,
        identity,
        digest: "ab".repeat(32),
    }
}

fn mismatch() -> Mismatch {
    Mismatch {
        input: BTreeMap::from([("amount".to_owned(), "0.00".to_owned())]),
        evaluator: "core",
        model: "true".into(),
        answer: "false".into(),
    }
}

#[rustfmt::skip]
#[test]
fn proved_needs_universal_current_evidence_and_solver_agreement() {
    let enforced = rule(true, false);
    let (solver, enumeration) = (Verdict::Passed { solver: true }, Verdict::Passed { solver: false });
    let current = evidence(LawProofStatus::CheckedProof, EvidenceIdentity::Current);
    let finite = evidence(LawProofStatus::ExhaustiveFinite, EvidenceIdentity::Current);
    let frame = evidence(LawProofStatus::FrameProved, EvidenceIdentity::Current);
    let stale = evidence(LawProofStatus::CheckedProof, EvidenceIdentity::Unknown);
    let bounded = evidence(LawProofStatus::BoundedChecked, EvidenceIdentity::Current);
    let not_modelled = Verdict::NotModelled("no model".into());
    let disagreed = Verdict::Disagreed(vec![mismatch()]);
    let cases = [
        (&enforced, &solver, Some(&current), Grade::Proved),
        (&enforced, &solver, Some(&finite), Grade::Proved),
        (&enforced, &solver, Some(&frame), Grade::Checked),
        (&enforced, &enumeration, Some(&current), Grade::Checked),
        (&enforced, &solver, Some(&stale), Grade::Unknown),
        (&enforced, &solver, Some(&bounded), Grade::Checked),
        (&enforced, &solver, None, Grade::Checked),
        (&enforced, &enumeration, None, Grade::Checked),
        (&enforced, &not_modelled, Some(&current), Grade::Unknown),
        (&enforced, &not_modelled, Some(&bounded), Grade::Checked),
        (&enforced, &disagreed, Some(&current), Grade::Unknown),
        (&rule(false, false), &solver, Some(&current), Grade::Proved),
        (&rule(false, false), &solver, Some(&frame), Grade::Unknown),
        (&rule(false, false), &solver, None, Grade::Unknown),
        (&rule(false, false), &enumeration, None, Grade::Unknown),
    ];
    for (index, (subject, verdict, attached, expected)) in cases.into_iter().enumerate() {
        let (found, reason) = grade(subject, verdict, attached);
        assert_eq!(found, expected, "case {index}: {reason}");
    }
    assert!(grade(&enforced, &solver, Some(&stale)).1.contains("stale"));
    assert!(grade(&enforced, &solver, Some(&frame)).1.contains("initialization"));
}

#[rustfmt::skip]
#[test]
fn a_disagreement_grades_unknown_and_refuses_only_protected_rules() {
    let disagreed = Verdict::Disagreed(vec![mismatch()]);
    for protected in [false, true] {
        let (entry, finding) = graded(rule(true, protected), &disagreed, &[]);
        assert_eq!((entry.grade, entry.agreement), (Grade::Unknown, "disagreed"));
        let finding = finding.expect("a disagreement is a finding");
        assert_eq!((finding.code, finding.severity), (MODEL_DISAGREEMENT, if protected { "error" } else { "warning" }));
        assert_eq!(finding.witness[0]["answer"], "false");
        assert_eq!(Grading { grades: vec![entry], findings: vec![finding], checks: Vec::new() }.refused(), protected);
    }
    let (entry, finding) = graded(rule(true, true), &Verdict::Passed { solver: false }, &[]);
    assert_eq!(entry.grade, Grade::Checked);
    assert!(finding.is_none());
}

#[rustfmt::skip]
fn fixture() -> Vec<norn_ir::ArtifactEnvelope> {
    [
        json!({"irVersion":"0.1","artifactId":"test.Amount.entity","kind":"entity","namespace":"test","name":"entity","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"test.Amount","properties":[{"id":"id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"decimal","scale":2}}]}}}),
        json!({"irVersion":"0.1","artifactId":"test.Amount.positive.law","kind":"law","namespace":"test","name":"law","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"test.Amount.entity","kind":"entity","required":true,"version":"0.1.0"}],"provenance":{"source":"authoring_sdk"},"payload":{"lawVersion":"0.1","id":"test.amount_positive","owner":"test.controls","severity":"error","rationale":"Amounts are positive.","provenance":{"source":"authoring_sdk"},"scope":{"root":{"kind":"entity","id":"test.Amount"},"objectTypes":["test.Amount"]},"subject":"test.Amount","modality":{"kind":"always"},"response":{"kind":"predicate","expression":serde_json::to_value(amount_positive_program()).expect("core program")}}}),
    ]
    .into_iter()
    .map(|artifact| serde_json::from_value(artifact).expect("typed artifact"))
    .collect()
}

#[rustfmt::skip]
#[test]
fn an_enforced_modelled_law_grades_checked_and_the_sidecar_pins_its_receipt() {
    let artifacts = fixture();
    let grading = grade_rules(&artifacts, &BTreeSet::new(), &[]);
    assert_eq!(grading.grades.len(), 1, "{grading:?}");
    assert_eq!((grading.grades[0].grade, grading.grades[0].agreement), (Grade::Checked, "passed-enumeration"));
    assert!(grading.findings.is_empty(), "{grading:?}");
    let pins = [ArtifactRef { artifact_id: "test.Amount.positive.law".into(), version: "0.1.0".into(), sha256: "cd".repeat(32) }];
    let receipt = "ef".repeat(32);
    let document = sidecar(&grading, &receipt, &pins).expect("sidecar");
    assert_eq!((&document["format"], &document["receiptSha256"], &document["artifacts"][0]["sha256"], &document["grades"][0]["grade"], &document["refused"]), (&json!(GRADES_FORMAT), &json!(receipt), &json!("cd".repeat(32)), &json!("checked"), &json!(false)));
    let mut body = document.clone();
    let digest = body.as_object_mut().and_then(|object| object.remove("sha256")).expect("content address");
    let bytes = norn_canonical::canonical_json_of(&body).expect("canonical");
    assert_eq!(digest, RECEIPT_HASH_PROFILE.hash_canonical_bytes(&bytes).as_str());
    assert_ne!(sidecar(&grading, &"01".repeat(32), &pins).expect("sidecar")["sha256"], document["sha256"], "the receipt pin is hashed");
    let stale = grade_rules(&artifacts, &BTreeSet::new(), &[evidence(LawProofStatus::FrameProved, EvidenceIdentity::Unknown)]);
    assert_eq!(stale.grades[0].grade, Grade::Unknown);
    assert_ne!(sidecar(&stale, &receipt, &pins).expect("sidecar")["sha256"], document["sha256"], "grades are hashed");
}

fn pinned(artifacts: &[norn_ir::ArtifactEnvelope]) -> serde_json::Value {
    crate::core_preservation::profile::pin_envelope(
        &crate::core_preservation::profile::PinSpec {
            artifact_id: "test.profile",
            namespace: "test",
            name: "Test profile",
            profile_id: "test.grading",
            version: "0.1.0",
            anchor: "test.Amount.entity",
            source_path: "crates/norn-checker/src/grades/tests.rs",
        },
        artifacts,
    )
    .expect("pin")
}

fn with_pin(
    mut set: Vec<norn_ir::ArtifactEnvelope>,
    pin: serde_json::Value,
) -> Vec<norn_ir::ArtifactEnvelope> {
    set.push(serde_json::from_value(pin).expect("pin envelope"));
    set
}

fn protected_and_findings(artifacts: &[norn_ir::ArtifactEnvelope]) -> (bool, Vec<&'static str>) {
    let grading = grade_rules(artifacts, &BTreeSet::new(), &[]);
    let law = grading
        .grades
        .iter()
        .find(|entry| entry.artifact_id == "test.Amount.positive.law")
        .expect("the law is graded");
    let findings = grading.findings.iter().map(|f| f.code).collect();
    (law.protected, findings)
}

/// GRADE-1 trusts only verified pins: a verified pin protects its law, a pin
/// whose digest does not recompute or whose member was substituted protects
/// nothing, and each failed verification reaches the caller as a finding.
#[test]
fn grading_protects_only_through_verified_pins_and_reports_failed_ones() {
    let defeat = crate::core_preservation::codes::CONSTITUTIONAL_DEFEAT;
    let members = fixture();
    let pin = pinned(&members);

    let (protected, findings) = protected_and_findings(&with_pin(members.clone(), pin.clone()));
    assert!(protected, "a verified pin protects its member law");
    assert!(findings.is_empty(), "{findings:?}");

    let mut forged = pin.clone();
    forged["payload"]["extensions"]["norn.profile/1.0.0"]["digest"] = json!("00".repeat(32));
    let (protected, findings) = protected_and_findings(&with_pin(members.clone(), forged));
    assert!(!protected, "a pin that does not verify protects nothing");
    assert!(findings.contains(&defeat), "{findings:?}");

    let mut substituted = members;
    let mut law = serde_json::to_value(&substituted[1]).expect("law json");
    law["payload"]["rationale"] = json!("Amounts are positive, reworded.");
    substituted[1] = serde_json::from_value(law).expect("law");
    let (protected, findings) = protected_and_findings(&with_pin(substituted, pin));
    assert!(!protected, "a substituted member is not protected");
    assert!(findings.contains(&defeat), "{findings:?}");
}

/// GRADE-1 exports: a law the pin exports but no installed, verified member
/// declares is a constitutional defeat and protects nothing; so is a profile
/// slot that does not parse (`laws: null`).
#[test]
fn grading_refuses_undeclared_exports_and_malformed_profile_slots() {
    use crate::core_preservation::profile::{PinnedMember, profile_digest};
    let defeat = crate::core_preservation::codes::CONSTITUTIONAL_DEFEAT;
    let members = fixture();
    let pin = pinned(&members);
    let mut overreaching = pin.clone();
    let slot = &mut overreaching["payload"]["extensions"]["norn.profile/1.0.0"];
    let pinned_members: Vec<PinnedMember> = slot["members"]
        .as_array()
        .expect("members")
        .iter()
        .map(|member| PinnedMember {
            artifact_id: member["artifactId"].as_str().expect("id").to_owned(),
            version: member["version"].as_str().expect("version").to_owned(),
            digest: member["digest"].as_str().expect("digest").to_owned(),
        })
        .collect();
    let laws = vec!["test.amount_positive".into(), "test.undeclared".into()];
    let digest = profile_digest("test.grading", "0.1.0", &pinned_members, &laws).expect("digest");
    slot["laws"] = json!(laws);
    slot["digest"] = json!(digest);
    let grading = grade_rules(
        &with_pin(members.clone(), overreaching),
        &BTreeSet::new(),
        &[],
    );
    assert!(
        grading
            .findings
            .iter()
            .any(|f| f.code == defeat && f.message.contains("test.undeclared")),
        "{grading:?}"
    );
    assert!(
        grading
            .grades
            .iter()
            .all(|entry| entry.member != "test.undeclared"),
        "an undeclared export grades nothing: {grading:?}"
    );

    let mut malformed = pin;
    malformed["payload"]["extensions"]["norn.profile/1.0.0"]["laws"] = json!(null);
    let (protected, findings) = protected_and_findings(&with_pin(members, malformed));
    assert!(!protected, "a malformed slot protects nothing");
    assert!(findings.contains(&defeat), "{findings:?}");
}
