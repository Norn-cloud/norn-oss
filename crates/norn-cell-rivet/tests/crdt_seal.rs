//! Integration tests for deterministic Ring-1 CRDT frontier sealing into
//! immutable `core.Evidence` attestation payloads in `norn-cell-rivet`.

use std::collections::BTreeMap;

use anyhow::Result;
use serde_json::{Map, Value, json};

use norn_cell_rivet::crdt_seal::{
    CRDT_SEAL_SCHEMA, CrdtFrontierInput, CrdtSealError, CrdtSealMetadata, LORO_WIRE_DRIVER,
    MAX_CRDT_SNAPSHOT_BYTES, build_frontier_seal, build_loro_frontier_seal,
    decode_loro_state_vector, encode_loro_state_vector,
};

fn sample_metadata(resource_key: &str, session_seq: u64, revision: u64) -> CrdtSealMetadata {
    CrdtSealMetadata {
        actor_key: format!("session/crdt/org_acme/prod/{resource_key}"),
        org_id: "org_acme".to_owned(),
        environment_id: "prod".to_owned(),
        resource_key: resource_key.to_owned(),
        session_seq,
        revision,
        sealed_at_ms: 1_735_000_000_000,
        principal: Some("user:alice".to_owned()),
    }
}

fn sample_version_vector() -> BTreeMap<u64, u64> {
    BTreeMap::from([(10_u64, 2_u64), (20_u64, 2_u64)])
}

#[test]
fn crdt_frontier_seal_is_deterministic_across_key_orders() -> Result<()> {
    let mut map_a = Map::new();
    map_a.insert("body".to_owned(), json!("Draft budget approval summary."));
    map_a.insert(
        "meta".to_owned(),
        json!({ "title": "Q4 Operating Brief", "priority": 1 }),
    );
    map_a.insert("reviewers".to_owned(), json!(["finance.lead"]));

    let mut map_b = Map::new();
    map_b.insert("reviewers".to_owned(), json!(["finance.lead"]));
    map_b.insert(
        "meta".to_owned(),
        json!({ "priority": 1, "title": "Q4 Operating Brief" }),
    );
    map_b.insert("body".to_owned(), json!("Draft budget approval summary."));

    let vv = sample_version_vector();
    let snapshot_bytes = b"NLR1{\"version\":1,\"ops\":4}";

    let seal_a = build_loro_frontier_seal(
        &Value::Object(map_a),
        snapshot_bytes,
        &vv,
        sample_metadata("doc:brief_42", 4, 1),
    )?;
    let seal_b = build_loro_frontier_seal(
        &Value::Object(map_b),
        snapshot_bytes,
        &vv,
        sample_metadata("doc:brief_42", 4, 1),
    )?;

    assert_eq!(seal_a, seal_b);
    assert_eq!(seal_a.schema, CRDT_SEAL_SCHEMA);
    assert_eq!(seal_a.driver, LORO_WIRE_DRIVER);
    assert!(seal_a.verify_integrity());

    assert_eq!(
        seal_a.evidence.issuer,
        "session/crdt/org_acme/prod/doc:brief_42"
    );
    assert_eq!(seal_a.evidence.accepted_at, 1_735_000_000_000);
    assert_eq!(seal_a.evidence.digest, seal_a.seal_digest);
    let hex_part = seal_a
        .evidence
        .digest
        .strip_prefix("sha256:")
        .ok_or_else(|| anyhow::anyhow!("evidence digest must start with sha256:"))?;
    assert_eq!(hex_part.len(), 64);
    assert!(
        hex_part
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    );
    assert_eq!(seal_a.version_vector.get(&10), Some(&2));
    assert_eq!(seal_a.version_vector.get(&20), Some(&2));

    let action_input = seal_a.to_action_input();
    assert_eq!(
        action_input
            .pointer("/evidence/issuer")
            .and_then(Value::as_str),
        Some("session/crdt/org_acme/prod/doc:brief_42")
    );
    assert_eq!(
        action_input
            .pointer("/evidence/digest")
            .and_then(Value::as_str),
        Some(seal_a.seal_digest.as_str())
    );
    assert_eq!(
        action_input
            .pointer("/evidenceRef/sourceVersion")
            .and_then(Value::as_str),
        Some(seal_a.evidence.source_version.as_str())
    );
    Ok(())
}

#[test]
fn crdt_frontier_seal_detects_tampering_and_advances_on_new_ops() -> Result<()> {
    let vv_v1 = sample_version_vector();
    let state_v1 = json!({
        "body": "Draft budget approval summary.",
        "meta": { "title": "Q4 Operating Brief" },
    });
    let snap_v1 = b"NLR1-snapshot-v1";

    let seal_v1 = build_loro_frontier_seal(
        &state_v1,
        snap_v1,
        &vv_v1,
        sample_metadata("doc:sop_9", 4, 1),
    )?;
    assert!(seal_v1.verify_integrity());

    let mut tampered_state = seal_v1.clone();
    tampered_state.projected_state = json!({ "body": "tampered" });
    assert!(!tampered_state.verify_integrity());

    let mut tampered_evidence = seal_v1.clone();
    tampered_evidence.evidence.issuer = "session/crdt/org_evil/prod/doc:sop_9".to_owned();
    assert!(!tampered_evidence.verify_integrity());

    let mut tampered_revision = seal_v1.clone();
    tampered_revision.metadata.revision = 99;
    assert!(!tampered_revision.verify_integrity());

    let mut vv_v2 = vv_v1;
    vv_v2.insert(20, 3);
    let state_v2 = json!({
        "body": "Approved budget summary.",
        "meta": { "title": "Q4 Operating Brief" },
    });
    let snap_v2 = b"NLR1-snapshot-v2-longer";
    let mut meta_v2 = sample_metadata("doc:sop_9", 5, 2);
    meta_v2.sealed_at_ms = 1_735_000_060_000;
    meta_v2.principal = Some("user:bob".to_owned());

    let seal_v2 = build_loro_frontier_seal(&state_v2, snap_v2, &vv_v2, meta_v2)?;
    assert!(seal_v2.verify_integrity());
    assert_ne!(seal_v1.seal_digest, seal_v2.seal_digest);
    assert_ne!(seal_v1.frontier_digest, seal_v2.frontier_digest);
    assert_ne!(seal_v1.text_digest, seal_v2.text_digest);
    assert_ne!(seal_v1.content_digest, seal_v2.content_digest);
    assert_ne!(seal_v1.snapshot_bytes_digest, seal_v2.snapshot_bytes_digest);
    assert_eq!(seal_v2.version_vector.get(&20), Some(&3));

    let bad_meta = CrdtSealMetadata {
        actor_key: String::new(),
        org_id: "org_acme".to_owned(),
        environment_id: "prod".to_owned(),
        resource_key: "doc:sop_9".to_owned(),
        session_seq: 1,
        revision: 1,
        sealed_at_ms: 1,
        principal: None,
    };
    assert!(matches!(
        build_loro_frontier_seal(&state_v2, snap_v2, &vv_v2, bad_meta),
        Err(CrdtSealError::Malformed(_))
    ));
    Ok(())
}

#[test]
fn crdt_frontier_seal_rejects_version_vector_and_driver_tampering() -> Result<()> {
    let vv = sample_version_vector();
    let state = json!({ "body": "Verified state" });
    let seal = build_loro_frontier_seal(
        &state,
        b"snapshot-bytes",
        &vv,
        sample_metadata("doc:vv_check", 4, 1),
    )?;
    assert!(seal.verify_integrity());

    let mut extra_peer = seal.clone();
    extra_peer.version_vector.insert(999, 1);
    assert!(!extra_peer.verify_integrity());

    let mut altered_counter = seal.clone();
    altered_counter.version_vector.insert(10, 99);
    assert!(!altered_counter.verify_integrity());

    let mut empty_driver = seal.clone();
    empty_driver.driver = "   ".to_owned();
    assert!(!empty_driver.verify_integrity());

    let mut whitespace_org = seal.clone();
    whitespace_org.metadata.org_id = "   ".to_owned();
    assert!(!whitespace_org.verify_integrity());

    let mut padded_frontier = seal.clone();
    padded_frontier.frontier_b64.push('=');
    assert!(!padded_frontier.verify_integrity());

    let mut malformed_frontier = seal;
    malformed_frontier.frontier_b64 = "!!!invalid!!!".to_owned();
    assert!(!malformed_frontier.verify_integrity());

    // Mismatched version_vector vs encoded loro-wire state vector must fail at build time.
    let sv_bytes = encode_loro_state_vector(&vv);
    let mut mismatched_vv = vv;
    mismatched_vv.insert(99, 1);
    let bad_input = CrdtFrontierInput {
        driver: LORO_WIRE_DRIVER,
        projected_state: &state,
        snapshot_bytes: b"snapshot-bytes",
        state_vector_bytes: &sv_bytes,
        version_vector: Some(&mismatched_vv),
    };
    assert!(matches!(
        build_frontier_seal(&bad_input, sample_metadata("doc:vv_check", 4, 1)),
        Err(CrdtSealError::Malformed(_))
    ));

    // Non-loro driver still binds version_vector into seal_digest and rejects tampering.
    let custom_vv = BTreeMap::from([(7_u64, 42_u64)]);
    let custom_input = CrdtFrontierInput {
        driver: "custom-crdt",
        projected_state: &state,
        snapshot_bytes: b"custom-snap",
        state_vector_bytes: &[0xfb, 0xff, 0x01, 0x02],
        version_vector: Some(&custom_vv),
    };
    let mut custom_seal = build_frontier_seal(&custom_input, sample_metadata("doc:custom", 2, 1))?;
    assert!(custom_seal.verify_integrity());
    custom_seal.version_vector.insert(7, 43);
    assert!(!custom_seal.verify_integrity());
    Ok(())
}

#[test]
fn state_vector_wire_round_trip_and_payload_limits() -> Result<()> {
    let vv = BTreeMap::from([(1_u64, 5_u64), (42_u64, 99_u64)]);
    let encoded = encode_loro_state_vector(&vv);
    let decoded = decode_loro_state_vector(&encoded)?;
    assert_eq!(decoded, vv);
    assert_eq!(decode_loro_state_vector(&[])?, BTreeMap::new());

    assert!(matches!(
        decode_loro_state_vector(b"BAD!{}"),
        Err(CrdtSealError::Malformed(_))
    ));
    assert!(matches!(
        decode_loro_state_vector(b"NLR1{\"version\":2,\"frontier\":{}}"),
        Err(CrdtSealError::Malformed(_))
    ));

    let oversized = vec![0_u8; MAX_CRDT_SNAPSHOT_BYTES.saturating_add(1)];
    let state = json!({ "body": "oversized" });
    assert_eq!(
        build_loro_frontier_seal(
            &state,
            &oversized,
            &vv,
            sample_metadata("doc:too_big", 1, 1),
        ),
        Err(CrdtSealError::PayloadTooLarge)
    );
    Ok(())
}
