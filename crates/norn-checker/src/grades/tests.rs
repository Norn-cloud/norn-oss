//! GRADE-1: the grade rules, the disagreement finding, the sidecar, and the registry.
use super::{
    Evidence, GRADES_FORMAT, Grade, Grading, MODEL_DISAGREEMENT, grade, grade_rules, graded,
    sidecar,
};
use crate::law_honesty::LawProofStatus;
use crate::obligations::agreement::{Field, Mismatch, Rule, RuleKind, Verdict};
use crate::obligations::agreement_tests::corpus;
use crate::obligations::evidence::EvidenceIdentity;
use crate::receipt::{ArtifactRef, RECEIPT_HASH_PROFILE};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

fn rule(enforced: bool, protected: bool) -> Rule {
    Rule {
        kind: RuleKind::Law,
        artifact_id: if protected {
            "core.Amount.positive.law".into()
        } else {
            "test.Amount.positive.law".into()
        },
        member: "test.amount_positive".into(),
        protected,
        enforced,
        expressions: vec!["self.amount > 0".into()],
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
        evaluator: "exact",
        model: "true".into(),
        answer: "false".into(),
    }
}

#[test]
fn proved_needs_universal_current_evidence_and_solver_agreement() {
    let enforced = rule(true, false);
    let solver = Verdict::Passed { solver: true };
    let enumeration = Verdict::Passed { solver: false };
    let current = evidence(LawProofStatus::FrameProved, EvidenceIdentity::Current);
    let stale = evidence(LawProofStatus::FrameProved, EvidenceIdentity::Unknown);
    let bounded = evidence(LawProofStatus::BoundedChecked, EvidenceIdentity::Current);
    let cases = [
        (&enforced, &solver, Some(&current), Grade::Proved),
        (&enforced, &enumeration, Some(&current), Grade::Checked),
        (&enforced, &solver, Some(&stale), Grade::Unknown),
        (&enforced, &solver, Some(&bounded), Grade::Checked),
        (&enforced, &solver, None, Grade::Checked),
        (&enforced, &enumeration, None, Grade::Checked),
        (
            &enforced,
            &Verdict::NotModelled("no model".into()),
            Some(&current),
            Grade::Unknown,
        ),
        (
            &enforced,
            &Verdict::NotModelled("no model".into()),
            Some(&bounded),
            Grade::Checked,
        ),
        (
            &enforced,
            &Verdict::Disagreed(vec![mismatch()]),
            Some(&current),
            Grade::Unknown,
        ),
        // A universal proof does not need commit enforcement; a Checked grade does.
        (&rule(false, false), &solver, Some(&current), Grade::Proved),
        (&rule(false, false), &solver, None, Grade::Unknown),
        (&rule(false, false), &enumeration, None, Grade::Unknown),
    ];
    for (index, (subject, verdict, attached, expected)) in cases.into_iter().enumerate() {
        let (found, reason) = grade(subject, verdict, attached);
        assert_eq!(found, expected, "case {index}: {reason}");
    }
    let (_, reason) = grade(&enforced, &solver, Some(&stale));
    assert!(reason.contains("stale"), "{reason}");
}

#[test]
fn a_disagreement_grades_unknown_and_refuses_only_protected_rules() {
    let disagreed = Verdict::Disagreed(vec![mismatch()]);
    for protected in [false, true] {
        let (entry, finding) = graded(rule(true, protected), &disagreed, &[]);
        assert_eq!(entry.grade, Grade::Unknown);
        assert_eq!(entry.agreement, "disagreed");
        let finding = finding.expect("a disagreement is a finding");
        assert_eq!(finding.code, MODEL_DISAGREEMENT);
        assert_eq!(
            finding.severity,
            if protected { "error" } else { "warning" }
        );
        assert_eq!(finding.witness[0]["answer"], "false");
        let grading = Grading {
            grades: vec![entry],
            findings: vec![finding],
            checks: Vec::new(),
        };
        assert_eq!(grading.refused(), protected);
    }
    let (entry, finding) = graded(rule(true, true), &Verdict::Passed { solver: false }, &[]);
    assert_eq!(entry.grade, Grade::Checked);
    assert!(finding.is_none());
}

fn fixture() -> Vec<norn_ir::ArtifactEnvelope> {
    let entity = json!({"irVersion":"0.1","artifactId":"test.Amount.entity","kind":"entity",
        "namespace":"test","name":"entity","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],
        "provenance":{"source":"authoring_sdk"},
        "payload":{"entityVersion":"2.0","objectType":{"name":"test.Amount",
            "properties":[{"id":"id","type":{"kind":"text"}},
                {"id":"amount","type":{"kind":"decimal","scale":2}}]}}});
    let law = json!({"irVersion":"0.1","artifactId":"test.Amount.positive.law","kind":"law",
        "namespace":"test","name":"law","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},
        "dependencies":[{"artifactId":"test.Amount.entity","kind":"entity","required":true,"version":"0.1.0"}],
        "provenance":{"source":"authoring_sdk"},
        "payload":{"lawVersion":"0.1","id":"test.amount_positive","owner":"test.controls",
            "severity":"error","rationale":"Amounts are positive.",
            "provenance":{"source":"authoring_sdk"},
            "scope":{"root":{"kind":"entity","id":"test.Amount"},"objectTypes":["test.Amount"]},
            "subject":"test.Amount","modality":{"kind":"always"},
            "response":{"kind":"predicate","expression":"self.amount > 0"}}});
    [entity, law]
        .into_iter()
        .map(|artifact| serde_json::from_value(artifact).expect("typed artifact"))
        .collect()
}

#[test]
fn an_enforced_modelled_law_grades_checked_and_the_sidecar_pins_its_receipt() {
    let artifacts = fixture();
    let grading = grade_rules(&artifacts, &BTreeSet::new(), &[]);
    assert_eq!(grading.grades.len(), 1, "{grading:?}");
    let entry = &grading.grades[0];
    assert_eq!(entry.grade, Grade::Checked, "{entry:?}");
    assert_eq!(entry.agreement, "passed-enumeration");
    assert!(grading.findings.is_empty(), "{grading:?}");
    let pins = [ArtifactRef {
        artifact_id: "test.Amount.positive.law".into(),
        version: "0.1.0".into(),
        sha256: "cd".repeat(32),
    }];
    let receipt = "ef".repeat(32);
    let document = sidecar(&grading, &receipt, &pins).expect("sidecar");
    assert_eq!(document["format"], GRADES_FORMAT);
    assert_eq!(document["receiptSha256"], receipt.as_str());
    assert_eq!(document["artifacts"][0]["sha256"], "cd".repeat(32).as_str());
    assert_eq!(document["grades"][0]["grade"], "checked");
    assert_eq!(document["refused"], false);
    let mut body = document.clone();
    let digest = body
        .as_object_mut()
        .and_then(|object| object.remove("sha256"))
        .expect("content address");
    let bytes = norn_canonical::canonical_json_of(&body).expect("canonical");
    assert_eq!(
        digest,
        RECEIPT_HASH_PROFILE.hash_canonical_bytes(&bytes).as_str()
    );
    let other = sidecar(&grading, &"01".repeat(32), &pins).expect("sidecar");
    assert_ne!(
        other["sha256"], document["sha256"],
        "the receipt pin is hashed"
    );
    let stale = grade_rules(
        &artifacts,
        &BTreeSet::new(),
        &[evidence(
            LawProofStatus::FrameProved,
            EvidenceIdentity::Unknown,
        )],
    );
    assert_eq!(stale.grades[0].grade, Grade::Unknown);
    let moved = sidecar(&stale, &receipt, &pins).expect("sidecar");
    assert_ne!(moved["sha256"], document["sha256"], "grades are hashed");
}

#[test]
fn grading_never_touches_the_check_receipt() {
    let artifacts = fixture();
    let receipt = || {
        let encoded = norn_ir::runtime::encode(&artifacts).expect("encode");
        let sources =
            crate::ReceiptSources::new(encoded.as_array().expect("array"), &[]).expect("sources");
        let registry = BTreeSet::new();
        let context = crate::EntityArtifactSetContext {
            registry: &registry,
            base: &[],
            tenant: None,
        };
        crate::check_artifact_set_with_receipt(
            &sources,
            &context,
            &norn_ir::ResourceLimitProfile::norn_limits_v1(),
        )
        .expect("receipt")
        .receipt
    };
    let before = receipt();
    let grading = grade_rules(&artifacts, &BTreeSet::new(), &[]);
    let after = receipt();
    assert_eq!(before, after);
    let text = String::from_utf8(before.canonical_json().expect("canonical")).expect("utf8");
    assert!(!text.contains("grade"), "{text}");
    assert!(!grading.grades.is_empty(), "{grading:?}");
}

#[test]
fn registry_rules_grade_from_real_evidence_only() {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut checked = BTreeSet::new();
    let mut listing = Vec::new();
    for (dir, pool, ids) in corpus() {
        if !dir.starts_with("registry") {
            continue;
        }
        let grading = grade_rules(&pool, &BTreeSet::new(), &[]);
        assert!(!grading.refused(), "{dir}: {:?}", grading.findings);
        for entry in grading
            .grades
            .iter()
            .filter(|entry| ids.contains(&entry.artifact_id))
        {
            let slot = counts.entry(entry.grade.as_str()).or_default();
            *slot = slot.saturating_add(1);
            if entry.grade == Grade::Checked {
                checked.insert(entry.artifact_id.clone());
            }
            if entry.grade != Grade::Unknown {
                listing.push(format!(
                    "{} {} {}",
                    entry.grade.as_str(),
                    entry.artifact_id,
                    entry.reason
                ));
            }
        }
    }
    let found = [
        counts.get("proved").copied().unwrap_or_default(),
        counts.get("checked").copied().unwrap_or_default(),
        counts.get("unknown").copied().unwrap_or_default(),
    ];
    // The public registry supplies checked evidence for these rules. Without
    // attached proof evidence none of its rules are Proved.
    assert_eq!(
        found[0], 0,
        "proved, checked, unknown {found:?}: {listing:#?}"
    );
    for expected in [
        "bi.CertifiedMetric.freshness_sla_positive.law",
        "bi.MetricSlice.denominator_non_zero.law",
        "cloud.Organization.entity",
    ] {
        assert!(
            checked.contains(expected),
            "{expected} must be checked; proved, checked, unknown {found:?}: {listing:#?}"
        );
    }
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

fn protected_and_findings(artifacts: &[norn_ir::ArtifactEnvelope]) -> (bool, Vec<&'static str>) {
    let grading = grade_rules(artifacts, &BTreeSet::new(), &[]);
    let protected = grading
        .grades
        .iter()
        .find(|entry| entry.artifact_id == "test.Amount.positive.law")
        .expect("the law is graded")
        .protected;
    (protected, grading.findings.iter().map(|f| f.code).collect())
}

/// GRADE-1 trusts only verified pins: a verified pin protects its law, a pin
/// whose digest does not recompute or whose member was substituted protects
/// nothing, and each failed verification reaches the caller as a finding.
#[test]
fn grading_protects_only_through_verified_pins_and_reports_failed_ones() {
    let defeat = crate::core_preservation::codes::CONSTITUTIONAL_DEFEAT;
    let members = fixture();
    let pin = pinned(&members);
    let with_pin = |pin: serde_json::Value, members: Vec<norn_ir::ArtifactEnvelope>| {
        let mut set = members;
        set.push(serde_json::from_value(pin).expect("pin envelope"));
        set
    };

    let (protected, findings) = protected_and_findings(&with_pin(pin.clone(), members.clone()));
    assert!(protected, "a verified pin protects its member law");
    assert!(findings.is_empty(), "{findings:?}");

    let mut forged = pin.clone();
    forged["payload"]["extensions"]["norn.profile/1.0.0"]["digest"] = json!("00".repeat(32));
    let (protected, findings) = protected_and_findings(&with_pin(forged, members.clone()));
    assert!(!protected, "a pin that does not verify protects nothing");
    assert!(findings.contains(&defeat), "{findings:?}");

    let mut substituted = members;
    let mut law = serde_json::to_value(&substituted[1]).expect("law json");
    law["payload"]["rationale"] = json!("Amounts are positive, reworded.");
    substituted[1] = serde_json::from_value(law).expect("law");
    let (protected, findings) = protected_and_findings(&with_pin(pin, substituted));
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
    let with_pin = |pin: serde_json::Value| {
        let mut set = members.clone();
        set.push(serde_json::from_value(pin).expect("pin envelope"));
        set
    };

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
    let laws = vec![
        "test.amount_positive".to_owned(),
        "test.undeclared".to_owned(),
    ];
    slot["laws"] = json!(laws);
    slot["digest"] =
        json!(profile_digest("test.grading", "0.1.0", &pinned_members, &laws).expect("digest"));
    let grading = grade_rules(&with_pin(overreaching), &BTreeSet::new(), &[]);
    let defeats: Vec<&str> = grading
        .findings
        .iter()
        .filter(|finding| finding.code == defeat)
        .map(|finding| finding.message.as_str())
        .collect();
    assert!(
        defeats
            .iter()
            .any(|message| message.contains("test.undeclared")),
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
    let (protected, findings) = protected_and_findings(&with_pin(malformed));
    assert!(!protected, "a malformed slot protects nothing");
    assert!(findings.contains(&defeat), "{findings:?}");
}
