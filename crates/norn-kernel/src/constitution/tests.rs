//! C2/C3/C4 constitution contracts: constructor and decode
//! refusals, serde round trips, and byte identity of receipts and observation
//! events that carry none of the new members.

use std::collections::BTreeMap;

use norn_authz::{ActorKind, Delegation, VerifiedPrincipal};
use norn_ir::function::Digest;

use super::{
    CommitAttribution, ConstitutionError, EvidenceRef, ObservationTimeRoles, PhenomenonInterval,
    PhenomenonTime, VerifiedDelegation,
};
use crate::cell_host::{CommitReceipt, FactKey, FactVersion, LedgerSeq, WrittenVersion};
use crate::observations::LogicalTime;
use crate::snapshot_observe::ObservationEvent;

const fn at(millis: u64) -> LogicalTime {
    LogicalTime::from_millis(millis)
}

fn digest() -> Digest {
    Digest::from_hex(&"ab".repeat(32))
}

fn agent() -> VerifiedPrincipal {
    VerifiedPrincipal::new(
        "agent:planner",
        ActorKind::Agent,
        Some("session-7".to_owned()),
        Vec::new(),
        BTreeMap::new(),
    )
}

fn direct() -> VerifiedDelegation {
    VerifiedDelegation::try_from(&Delegation::Direct).unwrap()
}

fn attribution() -> CommitAttribution {
    CommitAttribution::verified(&agent(), direct(), Some("alice")).unwrap()
}

const ATTRIBUTION_JSON: &str = r#"{"principal":"agent:planner","actorKind":"agent","actingSession":"session-7","accountableDelegator":"alice","delegation":{"kind":"direct"}}"#;

// ---------------------------------------------------------------------------
// C2
// ---------------------------------------------------------------------------

#[test]
fn an_improper_phenomenon_interval_is_refused() {
    // Seeded mutant: deleting the `start > end` check constructs this value.
    assert_eq!(
        PhenomenonInterval::new(at(5), at(4)),
        Err(ConstitutionError::ImproperInterval {
            start: at(5),
            end: at(4)
        })
    );
    // Seeded mutant: deriving `Deserialize` instead of `try_from` decodes it.
    assert!(serde_json::from_str::<PhenomenonInterval>(r#"{"start":5,"end":4}"#).is_err());
    assert!(serde_json::from_str::<PhenomenonTime>(r#"{"interval":{"start":5,"end":4}}"#).is_err());
}

#[test]
fn a_zero_length_or_proper_phenomenon_interval_is_admitted() {
    // Seeded mutant: `start >= end` refuses the zero-length interval.
    let point = PhenomenonInterval::new(at(7), at(7)).unwrap();
    assert_eq!((point.start(), point.end()), (at(7), at(7)));
    let span = PhenomenonInterval::new(at(1), at(9)).unwrap();
    assert_eq!(
        serde_json::from_str::<PhenomenonInterval>(r#"{"start":1,"end":9}"#).unwrap(),
        span
    );
    assert!(serde_json::from_str::<PhenomenonInterval>(r#"{"start":1,"end":9,"x":0}"#).is_err());
}

#[test]
fn time_roles_round_trip_and_a_forecast_may_lie_after_the_frontier() {
    let roles = ObservationTimeRoles::new(
        PhenomenonTime::Interval(PhenomenonInterval::new(at(10), at(20)).unwrap()),
        at(30),
        at(40),
    );
    let text = serde_json::to_string(&roles).unwrap();
    assert_eq!(
        text,
        r#"{"phenomenon":{"interval":{"start":10,"end":20}},"result":30,"knowledgeFrontier":40}"#
    );
    assert_eq!(
        serde_json::from_str::<ObservationTimeRoles>(&text).unwrap(),
        roles
    );
    // C2: no order between the roles; a forecast target is in the future.
    let forecast = ObservationTimeRoles::new(PhenomenonTime::Instant(at(900)), at(100), at(200));
    let text = serde_json::to_string(&forecast).unwrap();
    assert_eq!(
        text,
        r#"{"phenomenon":{"instant":900},"result":100,"knowledgeFrontier":200}"#
    );
    assert_eq!(
        serde_json::from_str::<ObservationTimeRoles>(&text).unwrap(),
        forecast
    );
}

fn provenance() -> norn_ir::provenance::InstanceProvenance {
    serde_json::from_str(PROVENANCE_JSON).unwrap()
}

const PROVENANCE_JSON: &str = r#"{"source":{"system":"ERPNext","record":"Sales Order/SO-1"},"mappingVersion":"erpnext.sales_order@3","recordedAt":"2026-10-01T09:30:00Z"}"#;

#[test]
fn observation_events_without_time_roles_keep_their_bytes() {
    // Golden: today's encodings. Seeded mutant: dropping
    // `skip_serializing_if` on `time_roles` appends `"timeRoles":null`.
    let recreated = format!(
        r#"{{"op":"observed_recreated","key":{{"objectType":"t.Order","key":"o-1"}},"provenance":{PROVENANCE_JSON}}}"#
    );
    let deleted = format!(
        r#"{{"op":"observed_deleted","key":{{"objectType":"t.Order","key":"o-1"}},"tombstoned":true,"provenance":{PROVENANCE_JSON}}}"#
    );
    for golden in [&recreated, &deleted] {
        let event: ObservationEvent = serde_json::from_str(golden).unwrap();
        assert_eq!(&serde_json::to_string(&event).unwrap(), golden);
    }
    let built = ObservationEvent::ObservedRecreated {
        key: FactKey::new("t.Order", "o-1"),
        provenance: provenance(),
        time_roles: None,
    };
    assert_eq!(serde_json::to_string(&built).unwrap(), recreated);
}

#[test]
fn observation_time_roles_round_trip_and_null_is_refused() {
    let roles = ObservationTimeRoles::new(PhenomenonTime::Instant(at(5)), at(6), at(7));
    let event = ObservationEvent::ObservedDeleted {
        key: FactKey::new("t.Order", "o-1"),
        tombstoned: false,
        provenance: provenance(),
        time_roles: Some(roles),
    };
    let text = serde_json::to_string(&event).unwrap();
    assert_eq!(
        text,
        format!(
            r#"{{"op":"observed_deleted","key":{{"objectType":"t.Order","key":"o-1"}},"tombstoned":false,"provenance":{PROVENANCE_JSON},"timeRoles":{{"phenomenon":{{"instant":5}},"result":6,"knowledgeFrontier":7}}}}"#
        )
    );
    assert_eq!(
        serde_json::from_str::<ObservationEvent>(&text).unwrap(),
        event
    );
    // Seeded mutant: decoding `timeRoles` without `present_field` reads
    // `null` as absent.
    let null = format!(
        r#"{{"op":"observed_recreated","key":{{"objectType":"t.Order","key":"o-1"}},"provenance":{PROVENANCE_JSON},"timeRoles":null}}"#
    );
    assert!(serde_json::from_str::<ObservationEvent>(&null).is_err());
    // An improper interval inside the event is refused on decode too.
    let improper = format!(
        r#"{{"op":"observed_recreated","key":{{"objectType":"t.Order","key":"o-1"}},"provenance":{PROVENANCE_JSON},"timeRoles":{{"phenomenon":{{"interval":{{"start":9,"end":8}}}},"result":1,"knowledgeFrontier":2}}}}"#
    );
    assert!(serde_json::from_str::<ObservationEvent>(&improper).is_err());
}

// ---------------------------------------------------------------------------
// C3
// ---------------------------------------------------------------------------

#[test]
fn attribution_keeps_principal_session_and_accountable_delegator_distinct() {
    let attribution = attribution();
    assert_eq!(attribution.principal(), "agent:planner");
    assert_eq!(attribution.actor_kind(), ActorKind::Agent);
    assert_eq!(attribution.acting_session(), Some("session-7"));
    assert_eq!(attribution.accountable_delegator(), Some("alice"));
    assert_eq!(attribution.delegation(), VerifiedDelegation::Direct);
    let text = serde_json::to_string(&attribution).unwrap();
    assert_eq!(text, ATTRIBUTION_JSON);
    assert_eq!(
        serde_json::from_str::<CommitAttribution>(&text).unwrap(),
        attribution
    );
}

#[test]
fn only_a_verified_delegation_chain_is_recordable() {
    // Seeded mutant: mapping `Delegation::Biscuit` to `Direct` records an
    // unverified chain.
    assert_eq!(
        VerifiedDelegation::try_from(&Delegation::Biscuit("token".into())),
        Err(ConstitutionError::UnverifiedDelegation)
    );
    assert_eq!(direct(), VerifiedDelegation::Direct);
    let unverified = ATTRIBUTION_JSON.replace(r#""kind":"direct""#, r#""kind":"biscuit""#);
    assert!(serde_json::from_str::<CommitAttribution>(&unverified).is_err());
}

#[test]
fn attribution_refuses_a_malformed_accountable_delegator_or_actor_kind() {
    assert_eq!(
        CommitAttribution::verified(&agent(), direct(), Some(" alice")),
        Err(ConstitutionError::InvalidAccountableDelegator)
    );
    let padded = ATTRIBUTION_JSON.replace(r#""alice""#, r#"" alice""#);
    assert!(serde_json::from_str::<CommitAttribution>(&padded).is_err());
    let kind = ATTRIBUTION_JSON.replace(r#""agent","#, r#""robot","#);
    assert!(serde_json::from_str::<CommitAttribution>(&kind).is_err());
    let null = ATTRIBUTION_JSON.replace(r#""session-7""#, "null");
    assert!(serde_json::from_str::<CommitAttribution>(&null).is_err());
}

#[test]
fn a_direct_principal_without_session_or_delegator_omits_both() {
    let user = VerifiedPrincipal::new(
        "user:bob",
        ActorKind::User,
        None,
        Vec::new(),
        BTreeMap::new(),
    );
    let attribution = CommitAttribution::verified(&user, direct(), None).unwrap();
    let text = serde_json::to_string(&attribution).unwrap();
    assert_eq!(
        text,
        r#"{"principal":"user:bob","actorKind":"user","delegation":{"kind":"direct"}}"#
    );
    assert_eq!(
        serde_json::from_str::<CommitAttribution>(&text).unwrap(),
        attribution
    );
}

const RECEIPT_JSON: &str =
    r#"{"seq":3,"written":[{"key":{"objectType":"t.Order","key":"o-1"},"version":2}]}"#;

fn receipt(attribution: Option<CommitAttribution>) -> CommitReceipt {
    CommitReceipt {
        seq: LedgerSeq(3),
        written: vec![WrittenVersion {
            key: FactKey::new("t.Order", "o-1"),
            version: FactVersion(2),
        }],
        linked: Vec::new(),
        attribution,
    }
}

#[test]
fn a_receipt_without_attribution_keeps_its_bytes() {
    // Golden: today's encoding. Seeded mutant: dropping
    // `skip_serializing_if` on `attribution` appends `"attribution":null`.
    assert_eq!(serde_json::to_string(&receipt(None)).unwrap(), RECEIPT_JSON);
    let decoded: CommitReceipt = serde_json::from_str(RECEIPT_JSON).unwrap();
    assert_eq!(decoded, receipt(None));
    assert_eq!(serde_json::to_string(&decoded).unwrap(), RECEIPT_JSON);
}

#[test]
fn a_receipt_with_attribution_round_trips_and_null_is_refused() {
    let attributed = receipt(Some(attribution()));
    let text = serde_json::to_string(&attributed).unwrap();
    assert_eq!(
        text,
        format!(
            r#"{{"seq":3,"written":[{{"key":{{"objectType":"t.Order","key":"o-1"}},"version":2}}],"attribution":{ATTRIBUTION_JSON}}}"#
        )
    );
    assert_eq!(
        serde_json::from_str::<CommitReceipt>(&text).unwrap(),
        attributed
    );
    // Seeded mutant: a plain `default` decode reads `null` as absent.
    let null = r#"{"seq":3,"written":[{"key":{"objectType":"t.Order","key":"o-1"},"version":2}],"attribution":null}"#;
    assert!(serde_json::from_str::<CommitReceipt>(null).is_err());
}

// ---------------------------------------------------------------------------
// C4
// ---------------------------------------------------------------------------

#[test]
fn evidence_is_bound_to_issuer_version_digest_and_acceptance() {
    let evidence =
        EvidenceRef::new("bank.example", "statement@2026-11", digest(), at(1700)).unwrap();
    assert_eq!(evidence.issuer(), "bank.example");
    assert_eq!(evidence.source_version(), "statement@2026-11");
    assert_eq!(evidence.digest(), &digest());
    assert_eq!(evidence.accepted_at(), at(1700));
    let text = serde_json::to_string(&evidence).unwrap();
    assert_eq!(
        text,
        format!(
            r#"{{"issuer":"bank.example","sourceVersion":"statement@2026-11","digest":"sha256:{}","acceptedAt":1700}}"#,
            "ab".repeat(32)
        )
    );
    assert_eq!(
        serde_json::from_str::<EvidenceRef>(&text).unwrap(),
        evidence
    );
}

#[test]
fn evidence_refuses_an_unbound_issuer_version_or_digest() {
    // Seeded mutant: deleting any one check constructs the refused value.
    assert_eq!(
        EvidenceRef::new("", "v1", digest(), at(1)),
        Err(ConstitutionError::EmptyIssuer)
    );
    assert_eq!(
        EvidenceRef::new("bank", "", digest(), at(1)),
        Err(ConstitutionError::EmptySourceVersion)
    );
    assert_eq!(
        EvidenceRef::new("bank", "v1", Digest("sha256:AB".into()), at(1)),
        Err(ConstitutionError::MalformedDigest("sha256:AB".into()))
    );
    // Seeded mutant: deriving `Deserialize` instead of `try_from` decodes it.
    let malformed = r#"{"issuer":"bank","sourceVersion":"v1","digest":"latest","acceptedAt":1}"#;
    assert!(serde_json::from_str::<EvidenceRef>(malformed).is_err());
    let unknown = format!(
        r#"{{"issuer":"bank","sourceVersion":"v1","digest":"sha256:{}","acceptedAt":1,"x":0}}"#,
        "ab".repeat(32)
    );
    assert!(serde_json::from_str::<EvidenceRef>(&unknown).is_err());
}
