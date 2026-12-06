#![allow(
    clippy::expect_used,
    clippy::pedantic,
    clippy::unwrap_used,
    missing_docs,
    reason = "boundary contract tests intentionally fail hard on broken fixtures"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

use norn_checker::quantity_ledger::{
    classify_quantity_replay, diagnostic_codes, ledger_pack_sha256, prepare_quantity_posting,
    seal_ledger_pack, verify_conservation_certificate, verify_quantity_commit_observation,
};
use norn_ir::quantity_ledger::{
    LEDGER_PACK_CHECKER_VERSION, LedgerPackIr, LedgerParameterValue,
    QUANTITY_POSTING_CONTRACT_VERSION, QuantityAuthorityCommitObservation, QuantityCommitStatus,
    QuantityIdempotencyRecord, QuantityOutboxRecord, QuantityPostingCommitment,
    QuantityPostingIntent, QuantityReplayDecision,
};

use super::quantity_ledger::two_leg_pack;

const STABLE_RESULT_SHA256: &str =
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn pack() -> LedgerPackIr {
    two_leg_pack(
        "pack.boundary",
        "transfer",
        "norn.measure.unit.kilogram",
        "0",
        ("destination", "1"),
    )
}

fn intent(pack_sha256: &str) -> QuantityPostingIntent {
    QuantityPostingIntent {
        contract_version: QUANTITY_POSTING_CONTRACT_VERSION.to_string(),
        scope_key: "org:acme".to_string(),
        transition_id: "transition:42".to_string(),
        idempotency_key: "posting:42".to_string(),
        expected_owner_version: 8,
        pack_id: "pack.boundary".to_string(),
        pack_sha256: pack_sha256.to_string(),
        checker_version: LEDGER_PACK_CHECKER_VERSION.to_string(),
        template_id: "transfer".to_string(),
        parameters: vec![LedgerParameterValue {
            parameter_id: "quantity".to_string(),
            scale: 2,
            unscaled: "1250".to_string(),
        }],
    }
}

fn sealed() -> norn_checker::quantity_ledger::LedgerPackSeal {
    seal_ledger_pack(&pack()).expect("valid pack must seal")
}

fn commitment() -> QuantityPostingCommitment {
    let seal = sealed();
    prepare_quantity_posting(&seal, &intent(seal.pack_sha256())).expect("valid intent must prepare")
}

fn assert_code(errors: &[norn_ir::Diagnostic], expected: &str) {
    assert!(
        errors.iter().any(|error| error.code == expected),
        "{expected}: {errors:?}"
    );
}

fn complete_observation(
    commitment: &QuantityPostingCommitment,
) -> QuantityAuthorityCommitObservation {
    let input = Some(commitment.posting_input_sha256.clone());
    QuantityAuthorityCommitObservation {
        quantity_transaction_input_sha256: input.clone(),
        entries_input_sha256: input.clone(),
        balance_heads_input_sha256: input.clone(),
        balance_history_input_sha256: input.clone(),
        entity_events_input_sha256: input.clone(),
        owner_version: commitment.expected_owner_version.checked_add(1),
        business_effect_input_sha256: input.clone(),
        canonical_event_input_sha256: input.clone(),
        checkpoint_input_sha256: input,
        idempotency_result: Some(QuantityIdempotencyRecord {
            scope_key: commitment.scope_key.clone(),
            idempotency_key: commitment.idempotency_key.clone(),
            posting_input_sha256: commitment.posting_input_sha256.clone(),
            stable_result_sha256: STABLE_RESULT_SHA256.to_string(),
        }),
        outbox: Some(QuantityOutboxRecord {
            message_id: commitment.outbox_message_id.clone(),
            transition_id: commitment.transition_id.clone(),
            posting_input_sha256: commitment.posting_input_sha256.clone(),
        }),
    }
}

#[test]
fn certificate_identity_binds_exact_pack_checker_unit_and_layer() {
    let original = pack();
    let seal = seal_ledger_pack(&original).expect("valid pack must seal");
    for ((account, _, _), bounds) in seal.change_bounds() {
        assert_eq!(
            bounds.never_increases_above_opening(),
            account == "warehouse-a"
        );
        assert_eq!(
            bounds.never_decreases_below_opening(),
            account == "warehouse-b"
        );
    }
    let certificate = seal
        .certificates()
        .first()
        .expect("one partition must have one certificate");

    assert_eq!(certificate.pack_sha256, ledger_pack_sha256(&original));
    assert_eq!(certificate.pack_sha256.len(), 64);
    assert_eq!(certificate.certificate_sha256.len(), 64);
    verify_conservation_certificate(&original, certificate)
        .expect("checker-produced certificate must replay");

    let mut different_unit = original.clone();
    different_unit.units[0].unit_id = "lb".into();
    for leg in &mut different_unit.templates[0].legs {
        leg.unit_id = "lb".into();
    }
    let mut different_funding = original.clone();
    different_funding.accounts[0].funding = norn_ir::quantity_ledger::LedgerFundingPolicy::Net;
    for changed in [different_unit, different_funding] {
        assert_ne!(ledger_pack_sha256(&original), ledger_pack_sha256(&changed));
        assert_code(
            &verify_conservation_certificate(&changed, certificate).expect_err("pack differs"),
            diagnostic_codes::CERTIFICATE_PACK_MISMATCH,
        );
    }
    let mut reordered = original.clone();
    reordered.accounts.reverse();
    assert_ne!(
        ledger_pack_sha256(&original),
        ledger_pack_sha256(&reordered)
    );
}

#[test]
fn recomputing_a_tampered_certificate_hash_does_not_forge_checker_agreement() {
    let pack = pack();
    let seal = sealed();
    let original = seal.certificates()[0].clone();
    for attack in 0..2 {
        let mut forged = original.clone();
        if attack == 0 {
            forged.layer = "pending".to_string();
        } else {
            forged.quantity_kind_term_id = "norn.measure.quantity-kind.duration".to_string();
        }
        forged.certificate_sha256 =
            norn_checker::quantity_ledger::conservation_certificate_sha256(&forged);

        let errors = verify_conservation_certificate(&pack, &forged)
            .expect_err("self-consistent forged claims must not replace checker output");
        assert_code(&errors, diagnostic_codes::CERTIFICATE_CLAIM_MISMATCH);
    }
}

#[test]
fn posting_commitment_binds_runtime_evaluation_and_deterministic_outbox_identity() {
    let seal = sealed();
    let posting_intent = intent(seal.pack_sha256());
    let first = prepare_quantity_posting(&seal, &posting_intent).expect("intent must prepare");
    let second =
        prepare_quantity_posting(&seal, &posting_intent).expect("retry must prepare identically");

    assert_eq!(first, second);
    assert_eq!(first.certificate_sha256s.len(), 1);
    assert_eq!(first.legs.len(), 2);
    assert_eq!(first.legs[0].unit_id, "kg");
    assert_eq!(first.legs[0].layer, "posted");
    assert_eq!(first.legs[0].amount_unscaled, "-1250");
    assert_eq!(first.legs[1].amount_unscaled, "1250");
    assert_eq!(first.posting_input_sha256.len(), 64);
    assert_eq!(first.outbox_message_id.len(), 64);

    let mut changed = posting_intent;
    changed.parameters[0].unscaled = "1251".to_string();
    let changed = prepare_quantity_posting(&seal, &changed).expect("changed input remains legal");
    assert_ne!(first.parameter_sha256, changed.parameter_sha256);
    assert_ne!(first.evaluation_sha256, changed.evaluation_sha256);
    assert_ne!(first.posting_input_sha256, changed.posting_input_sha256);
    assert_ne!(first.outbox_message_id, changed.outbox_message_id);

    let mut changed_idempotency = intent(seal.pack_sha256());
    changed_idempotency.idempotency_key = "posting:43".to_string();
    let changed_idempotency = prepare_quantity_posting(&seal, &changed_idempotency)
        .expect("a distinct idempotency identity can prepare a distinct proposal");
    assert_ne!(
        first.posting_input_sha256,
        changed_idempotency.posting_input_sha256
    );
    assert_ne!(
        first.outbox_message_id,
        changed_idempotency.outbox_message_id
    );
}

#[test]
fn stale_pack_or_checker_reference_fails_before_runtime_posting() {
    let seal = sealed();
    for mut bad_intent in [intent("wrong-pack-hash"), intent(seal.pack_sha256())] {
        if bad_intent.pack_sha256 == seal.pack_sha256() {
            bad_intent.checker_version = "future-checker".to_string();
        }
        let errors = prepare_quantity_posting(&seal, &bad_intent)
            .expect_err("stale proof references must fail closed");
        assert_code(&errors, diagnostic_codes::POSTING_REFERENCE_MISMATCH);
    }
}

#[test]
fn idempotency_replay_returns_stable_result_and_changed_input_conflicts() {
    let commitment = commitment();
    assert_eq!(
        classify_quantity_replay(&commitment, None).unwrap(),
        QuantityReplayDecision::New
    );

    let record = complete_observation(&commitment)
        .idempotency_result
        .unwrap();
    assert_eq!(
        classify_quantity_replay(&commitment, Some(&record)).unwrap(),
        QuantityReplayDecision::Replay {
            stable_result_sha256: STABLE_RESULT_SHA256.to_string()
        }
    );

    let mut conflicting = record;
    conflicting.posting_input_sha256 = "different-input".to_string();
    assert_eq!(
        classify_quantity_replay(&commitment, Some(&conflicting)).unwrap(),
        QuantityReplayDecision::Conflict
    );
}

#[test]
fn authority_observation_accepts_only_all_absent_or_complete_matching_state() {
    let commitment = commitment();
    assert_eq!(
        verify_quantity_commit_observation(
            &commitment,
            &QuantityAuthorityCommitObservation::default()
        )
        .unwrap(),
        QuantityCommitStatus::NotCommitted
    );

    let complete = complete_observation(&commitment);
    assert_eq!(
        verify_quantity_commit_observation(&commitment, &complete).unwrap(),
        QuantityCommitStatus::Committed {
            stable_result_sha256: STABLE_RESULT_SHA256.to_string()
        }
    );

    let wire = serde_json::to_value(&complete).unwrap();
    let fields = wire.as_object().unwrap();
    assert_eq!(fields.len(), 11);
    for presence in 1..(1 << fields.len()) - 1 {
        let partial = fields
            .iter()
            .enumerate()
            .filter(|(index, _)| presence & (1 << index) != 0)
            .map(|(_, (field, value))| (field.clone(), value.clone()))
            .collect();
        let partial = serde_json::from_value(serde_json::Value::Object(partial)).unwrap();
        assert_code(
            &verify_quantity_commit_observation(&commitment, &partial)
                .expect_err("nonempty partial durable state"),
            diagnostic_codes::PARTIAL_COMMIT_EVIDENCE,
        );
    }
}

#[test]
fn cross_wired_outbox_or_idempotency_evidence_is_rejected() {
    let commitment = commitment();
    type Case = (fn(&mut QuantityAuthorityCommitObservation), &'static str);
    let cases: [Case; 3] = [
        (
            |evidence| evidence.outbox.as_mut().unwrap().message_id = "another-message".to_string(),
            diagnostic_codes::COMMIT_EVIDENCE_MISMATCH,
        ),
        (
            |evidence| {
                evidence.idempotency_result.as_mut().unwrap().scope_key = "org:other".to_string()
            },
            diagnostic_codes::IDEMPOTENCY_RECORD_MISMATCH,
        ),
        (
            |evidence| {
                evidence
                    .idempotency_result
                    .as_mut()
                    .unwrap()
                    .stable_result_sha256 = "not-a-sha256".to_string();
            },
            diagnostic_codes::IDEMPOTENCY_RECORD_MISMATCH,
        ),
    ];
    for (mutate, code) in cases {
        let mut observation = complete_observation(&commitment);
        mutate(&mut observation);
        let errors = verify_quantity_commit_observation(&commitment, &observation)
            .expect_err("mismatched durable evidence must fail");
        assert_code(&errors, code);
    }
}

#[test]
fn boundary_hashes_are_versioned_golden_vectors() {
    let seal = sealed();
    let commitment = prepare_quantity_posting(&seal, &intent(seal.pack_sha256()))
        .expect("valid intent must prepare");
    assert_eq!(
        (
            seal.pack_sha256(),
            seal.unit_bindings_sha256(),
            seal.certificates()[0].certificate_sha256.as_str(),
            commitment.parameter_sha256.as_str(),
            commitment.evaluation_sha256.as_str(),
            commitment.posting_input_sha256.as_str(),
            commitment.outbox_message_id.as_str(),
        ),
        (
            "2eba1c761fe085340a78ba9ff3876d5a3c3848ad8d6138549a9beb43b6e99d26",
            "86f638d1d4378e8df2e7d45b8671a25dfa83302669f391f293523c0a92689c1e",
            "0f0adeef63c23c252a03076ef21012eece83bb452255f4f9e7079ca363711939",
            "61fae392a167a0d9e81fddab4e87ac576a43d91853c9114a39cc7589031478b2",
            "db1105f54612799979190bd12522dc62678aaaeb9eb41106752006541111f11f",
            "48bdd476a198c6b5f4fbc4c6e22129636fe164f8a7e666bc6b14fad9ece433b1",
            "9805e2a023da48317a590abd3c954a76e14c7a8989b7febb71d16a71172e439a",
        )
    );
}
