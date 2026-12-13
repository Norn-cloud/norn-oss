#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use norn_ir::{
    DataQualityFinding, DataQualityFindingStatus, DataQualityLineage, DataQualityOutcome,
    DataQualityRuleRef, DataQualitySeverity, DataQualitySubject, InstanceProvenance, InvariantId,
    InvariantOwner, MappingVersion, ObjectTypeName, SourceRecordRef, UtcTimestamp,
};

fn timestamp(value: &str) -> UtcTimestamp {
    UtcTimestamp(value.to_owned())
}

fn invariant_rule(version: &str) -> DataQualityRuleRef {
    DataQualityRuleRef::Invariant {
        owner: InvariantOwner::Object(ObjectTypeName("crm.Customer".to_owned())),
        invariant_id: InvariantId("valid_email".to_owned()),
        version: version.to_owned(),
    }
}

proptest::proptest! {
    #[test]
    fn obs_evidence_law_identity_survives_redelivery(
        law_id in "[a-z][a-z0-9_]{0,30}", version in "[a-f0-9]{64}",
        delivery in "[a-z0-9]{1,40}",
    ) {
        let original = finding("initial", "2026-10-01T09:30:00Z", "2026-10-01T09:30:00Z",
            "2026-10-01T09:30:01Z", DataQualityFindingStatus::Open, DataQualitySeverity::Error);
        let make = |pin: DataQualityRuleRef, observation: &str| DataQualityFinding::v2(
            pin, original.subjects.clone(), original.severity, original.message.clone(),
            original.outcome.clone(), vec![lineage("2026-10-01T09:30:01Z", &[observation])],
            original.first_seen.clone(), original.last_seen.clone(), original.status,
        ).expect("finding encodes");
        let pin = DataQualityRuleRef::Law {
            artifact_id: "demo.purity.law".into(), law_id: law_id.clone(), version: version.clone(),
        };
        let first = make(pin.clone(), "initial");
        let replay = make(pin, &delivery);
        proptest::prop_assert_eq!(&first.id, &replay.id);
        proptest::prop_assert_eq!(&first.dedupe_key, &replay.dedupe_key);
        let changed = make(DataQualityRuleRef::Law {
            artifact_id: "demo.purity.law".into(), law_id, version: format!("changed:{version}"),
        }, &delivery);
        proptest::prop_assert_ne!(first.id, changed.id);
        let encoded = serde_json::to_value(&replay).expect("finding serializes");
        let decoded: DataQualityFinding = serde_json::from_value(encoded).expect("finding decodes");
        proptest::prop_assert_eq!(decoded, replay);
    }
}

fn lineage(recorded_at: &str, observation_ids: &[&str]) -> DataQualityLineage {
    DataQualityLineage::new(
        InstanceProvenance {
            source: SourceRecordRef::new("CRM", "Customer/C-100"),
            mapping_version: MappingVersion("crm.customer@3".to_owned()),
            transform: Some("customer.email".to_owned()),
            observed_at: Some(timestamp("2026-10-01T09:30:00Z")),
            recorded_at: timestamp(recorded_at),
            source_fields: Vec::new(),
            markings: Vec::new(),
            upstream: Vec::new(),
        },
        observation_ids.iter().map(|id| (*id).to_owned()).collect(),
    )
}

fn finding(
    observation_id: &str,
    first_seen: &str,
    last_seen: &str,
    recorded_at: &str,
    status: DataQualityFindingStatus,
    severity: DataQualitySeverity,
) -> DataQualityFinding {
    DataQualityFinding::v2(
        invariant_rule("0.5.0"),
        vec![DataQualitySubject::new(
            ObjectTypeName("crm.Customer".to_owned()),
            "C-100",
        )],
        severity,
        "email must be valid",
        DataQualityOutcome::NotSatisfied,
        vec![lineage(recorded_at, &[observation_id])],
        timestamp(first_seen),
        timestamp(last_seen),
        status,
    )
    .expect("finding identity should canonicalize")
}

#[test]
fn finding_identity_is_stable_across_replays_and_tracks_changed_evidence() {
    crate::check_property(["a", "actor-42", "tenant:other", "é"], |observation| {
        let first = finding(
            observation,
            "2026-10-01T09:30:00Z",
            "2026-10-01T09:30:00Z",
            "2026-10-01T09:30:01Z",
            DataQualityFindingStatus::Open,
            DataQualitySeverity::Warning,
        );
        let replay = finding(
            "observation-2",
            "2026-10-01T09:30:00Z",
            "2026-10-02T12:00:00Z",
            "2026-10-02T12:00:01Z",
            DataQualityFindingStatus::Acknowledged,
            DataQualitySeverity::Error,
        );

        assert_eq!(first.id, replay.id);
        assert_eq!(first.dedupe_key, replay.dedupe_key);
        assert_ne!(first.provenance, replay.provenance);
        assert_eq!(first.first_seen, replay.first_seen);
        assert_ne!(first.last_seen, replay.last_seen);

        let changed_evidence = first
            .clone()
            .with_evidence_digest("sha256:changed-value")
            .expect("evidence digest should canonicalize");
        assert_ne!(first.id, changed_evidence.id);
        assert_ne!(first.dedupe_key, changed_evidence.dedupe_key);

        let changed_rule_version = DataQualityFinding::v2(
            invariant_rule("0.6.0"),
            first.subjects.clone(),
            first.severity,
            first.message.clone(),
            first.outcome.clone(),
            first.provenance.clone(),
            first.first_seen.clone(),
            first.last_seen.clone(),
            first.status,
        )
        .expect("finding identity should canonicalize");
        assert_ne!(first.id, changed_rule_version.id);
    });
}
