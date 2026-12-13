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
    classify_quantity_replay, diagnostic_codes, prepare_quantity_posting, seal_ledger_pack,
    verify_conservation_certificate, verify_quantity_commit_observation,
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
    norn_testkit::finite::check_property(1..(1 << fields.len()) - 1, |presence| {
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
    });
}

#[test]
fn idempotency_replay_returns_stable_result_and_changed_input_conflicts() {
    use norn_testkit::hegel::{Hegel, generators};
    Hegel::new(|tc| {
        let amount = tc.draw(
            generators::integers::<u32>()
                .min_value(1)
                .max_value(999_999),
        );
        let suffix = format!("other{}", tc.draw(generators::integers::<u32>()));
        let stale = tc.draw(generators::booleans());
        let seal = sealed();
        let mut proposal = intent(seal.pack_sha256());
        proposal.parameters[0].unscaled = amount.to_string();
        let first = prepare_quantity_posting(&seal, &proposal).unwrap();
        assert_eq!(first, prepare_quantity_posting(&seal, &proposal).unwrap());
        assert_eq!(first.legs[0].amount_unscaled, format!("-{amount}"));
        assert_eq!(first.legs[1].amount_unscaled, amount.to_string());
        let record = complete_observation(&first).idempotency_result.unwrap();
        assert_eq!(
            classify_quantity_replay(&first, None).unwrap(),
            QuantityReplayDecision::New
        );
        assert!(matches!(
            classify_quantity_replay(&first, Some(&record)).unwrap(),
            QuantityReplayDecision::Replay { .. }
        ));
        proposal.parameters[0].unscaled = amount.saturating_add(1).to_string();
        let changed = prepare_quantity_posting(&seal, &proposal).unwrap();
        assert_ne!(first.outbox_message_id, changed.outbox_message_id);
        assert_eq!(
            classify_quantity_replay(&changed, Some(&record)).unwrap(),
            QuantityReplayDecision::Conflict
        );
        assert!(
            verify_quantity_commit_observation(&changed, &complete_observation(&first)).is_err()
        );
        if stale {
            proposal.pack_sha256 = suffix.clone();
        } else {
            proposal.checker_version = suffix.clone();
        }
        assert_code(
            &prepare_quantity_posting(&seal, &proposal).unwrap_err(),
            diagnostic_codes::POSTING_REFERENCE_MISMATCH,
        );
        let mut forged = seal.certificates()[0].clone();
        forged.layer = format!("other_{suffix}");
        forged.certificate_sha256 =
            norn_checker::quantity_ledger::conservation_certificate_sha256(&forged);
        assert_code(
            &verify_conservation_certificate(&pack(), &forged).unwrap_err(),
            diagnostic_codes::CERTIFICATE_CLAIM_MISMATCH,
        );
    })
    .run();
}
