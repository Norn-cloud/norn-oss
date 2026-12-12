//! Core-link completeness and core-law preservation over published packs.

use crate::core_preservation_fixtures::{
    check_over_core, find_mut, load_pack_values, read_json, repo_root,
};
use norn_checker::core_preservation::codes as core_codes;
use norn_checker::object_types::codes as object_codes;
use norn_checker::{CounterexampleWitness, Diagnostic, WitnessSide};
use serde_json::json;

#[allow(
    clippy::panic,
    reason = "test assertion helper fails with full diagnostic context"
)]
fn assert_core_link_witness(
    findings: &[Diagnostic],
    code: &str,
    expected_child: &str,
    expected_parent: &str,
    expected_link: &str,
) -> (String, String) {
    let diag = findings
        .iter()
        .find(|d| d.code == code)
        .unwrap_or_else(|| panic!("expected {code}, got {findings:#?}"));
    let cx = diag
        .witness
        .as_ref()
        .and_then(|w| w.counterexample.as_deref());
    let Some(CounterexampleWitness::CoreLink {
        child_concept,
        parent_interface,
        link_id,
        expected_contract,
        actual_contract,
    }) = cx
    else {
        panic!("expected CoreLink witness for {code}, got {cx:#?}");
    };
    assert_eq!(child_concept, expected_child);
    assert_eq!(parent_interface, expected_parent);
    assert_eq!(link_id, expected_link);
    (expected_contract.clone(), actual_contract.clone())
}

#[test]
#[allow(clippy::expect_used, reason = "test fixture links field is an array")]
fn missing_widened_incompatible_and_dangling_core_links_emit_core_link_witness() {
    for (field, replacement, code, parent, link_id, contracts) in [
        (
            "remove",
            json!(null),
            object_codes::MISSING_INTERFACE_LINK,
            "core.Hold",
            "resource",
            Some(("required=true", "missing")),
        ),
        (
            "cardinality",
            json!({"to": "many", "from": "many", "required": false}),
            object_codes::INTERFACE_LINK_WIDENS_CARDINALITY,
            "core.Hold",
            "resource",
            Some(("to=one", "to=many")),
        ),
        (
            "target",
            json!("compute.Agent"),
            object_codes::INTERFACE_LINK_TARGET_MISMATCH,
            "core.Hold",
            "resource",
            None,
        ),
        (
            "insert",
            json!({"id": "phantom_core_ref", "target": "core.NonExistentConcept",
            "cardinality": {"to": "one", "from": "many", "required": false}}),
            object_codes::UNKNOWN_LINK_TARGET,
            "core.NonExistentConcept",
            "phantom_core_ref",
            None,
        ),
    ] {
        let mut pack = load_pack_values("compute-units");
        let hold = find_mut(&mut pack, "compute.QuotaHold.entity");
        let links = hold["payload"]["objectType"]["links"]
            .as_array_mut()
            .expect("links");
        match field {
            "remove" => links.retain(|link| link["id"] != "resource"),
            "insert" => links.push(replacement),
            _ => {
                let resource = links
                    .iter_mut()
                    .find(|link| link["id"] == "resource")
                    .expect("resource link");
                resource[field] = replacement;
            }
        }
        let (expected, actual) = assert_core_link_witness(
            &check_over_core(pack),
            code,
            "compute.QuotaHold",
            parent,
            link_id,
        );
        if let Some((expected_fragment, actual_fragment)) = contracts {
            assert!(expected.contains(expected_fragment), "{expected}");
            assert!(actual.contains(actual_fragment), "{actual}");
        }
    }
}

#[test]
#[allow(
    clippy::panic,
    reason = "test fails with full findings when expected diagnostic is absent"
)]
fn constitutional_core_law_defeat_and_shadowing_are_refused_with_witness() {
    let hold = "core.Hold.measure_matches_resource";
    let reversal = "core.ReversibleEvent.reversal_flag_requires_link";
    for (id, law) in [
        ("acme.shadow_hold", hold),
        ("acme.relax_hold", hold),
        ("acme.contradict_reversal", reversal),
    ] {
        let path = format!("registry/packs/rea/artifacts/{law}.law.json");
        let mut candidate = read_json(&repo_root().join(path));
        let artifact = format!("{id}.law");
        candidate["artifactId"] = json!(artifact);
        candidate["namespace"] = json!("acme");
        let payload = &mut candidate["payload"];
        payload["owner"] = json!("acme");
        if id == "acme.shadow_hold" {
            payload["response"]["expression"] = json!("true");
        } else {
            payload["id"] = json!(id);
            if id == "acme.relax_hold" {
                payload["exceptions"] = json!([{
                    "id": "acme.allow_mismatch", "overrides": hold, "condition": "true",
                    "rationale": "attempt to bypass core measure law",
                    "source": {"artifactId": artifact, "pointer": "/payload/exceptions/0"}
                }]);
            } else {
                payload["modality"] = json!({"kind": "never"});
            }
        }
        let findings = check_over_core(vec![candidate]);
        let diag = findings
            .iter()
            .find(|d| d.code == core_codes::CONSTITUTIONAL_DEFEAT)
            .unwrap_or_else(|| {
                panic!("expected constitutional_defeat for {id}, got {findings:#?}")
            });
        if id == "acme.shadow_hold" {
            assert!(matches!(
                diag.witness.as_ref().and_then(|w| w.counterexample.as_deref()),
                Some(CounterexampleWitness::CoreLawWeakening { offending_artifact, core_law_id, .. })
                    if offending_artifact == "acme.shadow_hold.law" && core_law_id == hold
            ));
        }
    }
}

#[test]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "test asserts attached witness fields and fails with full diagnostics"
)]
fn action_derive_and_fire_transition_violations_emit_counterexample_witnesses() {
    for (action, field, subject, law) in [
        (
            "compute.capacity_commitment.create",
            "quantity",
            "compute.CapacityCommitment",
            "core.Commitment.positive_quantity",
        ),
        (
            "compute.quota_hold.release",
            "bad_quantity",
            "compute.QuotaHold",
            "core.Hold.positive_quantity",
        ),
    ] {
        let mut pack = load_pack_values("compute-units");
        let payload = &mut find_mut(&mut pack, &format!("{action}.action"))["payload"];
        payload["derive"] = json!([{"field": field, "expression": "0", "inputRequired": false}]);
        if field == "bad_quantity" {
            payload["inputSchema"]["properties"][field] = json!({"type": "number"});
            payload["effectProgram"]["setFields"] = json!({"quantity": field});
        }
        let findings = check_over_core(pack);
        let diag = findings
            .iter()
            .find(|d| d.code == core_codes::PRESERVATION_VIOLATED)
            .unwrap_or_else(|| panic!("expected preservation_violated, got {findings:#?}"));
        let witness = diag.witness.as_ref().expect("witness attached");
        let Some(CounterexampleWitness::CoreLawViolation {
            action_id,
            writer_id,
            subject_type,
            core_law_id,
            state_assignment,
            ..
        }) = witness.counterexample.as_deref()
        else {
            panic!("expected CoreLawViolation witness, got {witness:#?}");
        };
        assert_eq!(action_id, action);
        assert_eq!(subject_type, subject);
        assert_eq!(core_law_id, law);
        assert_eq!(
            state_assignment.get("quantity").map(String::as_str),
            Some("0")
        );
        if field == "quantity" {
            assert_eq!(writer_id, "derive:quantity");
            continue;
        }
        assert_eq!(witness.steps.len(), 1);
        let first_move = witness
            .steps
            .first()
            .and_then(|step| step.moves.first())
            .expect("backend witness move");
        assert_eq!(first_move.side, WitnessSide::Backend);
        assert_eq!(first_move.label, "release");
    }
}
