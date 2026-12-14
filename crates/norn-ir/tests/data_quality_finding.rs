#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use hegel::generators as gs;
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
    rule: DataQualityRuleRef,
    observation_id: &str,
    last_seen: &str,
    recorded_at: &str,
    status: DataQualityFindingStatus,
    severity: DataQualitySeverity,
) -> DataQualityFinding {
    DataQualityFinding::v2(
        rule,
        vec![DataQualitySubject::new(
            ObjectTypeName("crm.Customer".to_owned()),
            "C-100",
        )],
        severity,
        "email must be valid",
        DataQualityOutcome::NotSatisfied,
        vec![lineage(recorded_at, &[observation_id])],
        timestamp("2026-10-01T09:30:00Z"),
        timestamp(last_seen),
        status,
    )
    .expect("finding identity should canonicalize")
}

#[test]
fn finding_identity_survives_redelivery_and_tracks_rule_and_evidence() {
    use DataQualityFindingStatus::{Acknowledged, Open};
    use DataQualitySeverity::{Error, Warning};
    crate::assert_hegel(256, |tc| {
        let observation = tc.draw(gs::text().min_size(1).max_size(20));
        let delivery = tc.draw(gs::from_regex("[a-z0-9]{1,40}"));
        let law_id = tc.draw(gs::from_regex("[a-z][a-z0-9_]{0,30}"));
        let version = tc.draw(gs::from_regex("[a-f0-9]{64}"));
        let law = |version: String| DataQualityRuleRef::Law {
            artifact_id: "demo.purity.law".into(),
            law_id: law_id.clone(),
            version,
        };
        let rules = [
            (invariant_rule("0.5.0"), invariant_rule("0.6.0")),
            (law(version.clone()), law(format!("changed:{version}"))),
        ];
        for (rule, changed_rule) in rules {
            let first_at = |rule| {
                finding(
                    rule,
                    &observation,
                    "2026-10-01T09:30:00Z",
                    "2026-10-01T09:30:01Z",
                    Open,
                    Warning,
                )
            };
            let first = first_at(rule.clone());
            let replay = finding(
                rule,
                &delivery,
                "2026-10-02T12:00:00Z",
                "2026-10-02T12:00:01Z",
                Acknowledged,
                Error,
            );
            assert_eq!(
                (&first.id, &first.dedupe_key),
                (&replay.id, &replay.dedupe_key)
            );
            assert_eq!(first.first_seen, replay.first_seen);
            assert_ne!(first.provenance, replay.provenance);
            assert_ne!(first.last_seen, replay.last_seen);
            let evidence = first.clone().with_evidence_digest("sha256:changed-value");
            let evidence = evidence.expect("evidence digest should canonicalize");
            assert_ne!(first.id, evidence.id);
            assert_ne!(first.dedupe_key, evidence.dedupe_key);
            assert_ne!(first.id, first_at(changed_rule).id);
            let encoded = serde_json::to_value(&replay).expect("finding serializes");
            let decoded: DataQualityFinding =
                serde_json::from_value(encoded).expect("finding decodes");
            assert_eq!(decoded, replay);
        }
    });
}
