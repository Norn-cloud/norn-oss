use std::collections::BTreeMap;

use hegel::generators as gs;
use norn_canonical::{HashProfile, canonical_json_of, digest_of, hex};
use norn_ir::{
    ArtifactDependency, ArtifactEnvelope, ArtifactKind, ArtifactLifecycle, ArtifactPayload,
    ArtifactProvenance, DEFINITION_DELTA_FORMAT, DEFINITION_MANIFEST_FORMAT, DefinitionDelta,
    DefinitionManifest, DeltaEntry, DeltaError, DeltaStats, JsonValue, MAX_DELTA_ENTRIES,
    MAX_DELTA_JSON_DEPTH, MAX_DELTA_PUT_BYTES, MAX_DELTA_TOTAL_PUT_BYTES, ManifestEntry,
    ProvenanceSource, ScopeRef, apply_delta, build_manifest, compute_delta,
    envelope_canonical_json_and_sha256, verify_manifest,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type TamperCase = (
    Vec<ArtifactEnvelope>,
    DefinitionDelta,
    fn(&DeltaError) -> bool,
);
type WireRejectCase = (&'static str, fn(&str) -> bool);

const SAMPLE_KINDS: [ArtifactKind; 8] = [
    ArtifactKind::Entity,
    ArtifactKind::Action,
    ArtifactKind::Rule,
    ArtifactKind::Policy,
    ArtifactKind::Relation,
    ArtifactKind::Setting,
    ArtifactKind::Law,
    ArtifactKind::Labels,
];

const SAMPLE_LIFECYCLES: [ArtifactLifecycle; 4] = [
    ArtifactLifecycle::Draft,
    ArtifactLifecycle::Proposed,
    ArtifactLifecycle::Approved,
    ArtifactLifecycle::Active,
];

fn make_envelope(
    id: &str,
    kind: &ArtifactKind,
    version: &str,
    lifecycle: ArtifactLifecycle,
    payload: BTreeMap<String, JsonValue>,
) -> ArtifactEnvelope {
    ArtifactEnvelope {
        ir_version: "0.1".to_owned(),
        artifact_id: id.to_owned(),
        namespace: "alpha".to_owned(),
        name: id.to_owned(),
        version: version.to_owned(),
        lifecycle,
        scope: ScopeRef {
            org_id: Some("org-alpha".to_owned()),
            environment_id: Some("prod".to_owned()),
            ..ScopeRef::default()
        },
        dependencies: vec![ArtifactDependency {
            artifact_id: "alpha.base.root".to_owned(),
            kind: ArtifactKind::Entity,
            version: Some("1.0.0".to_owned()),
            required: true,
        }],
        provenance: ArtifactProvenance {
            source: ProvenanceSource::AuthoringSdk,
            source_path: Some(format!("src/{id}.ts")),
            actor_id: None,
            created_at: None,
        },
        payload: ArtifactPayload::from_kind_object(kind, payload),
    }
}

fn simple_payload(label: &str, revision: u32, active: bool) -> BTreeMap<String, JsonValue> {
    let mut nested = BTreeMap::new();
    nested.insert("code".to_owned(), JsonValue::String(label.to_owned()));
    nested.insert("rev".to_owned(), JsonValue::Number(f64::from(revision)));
    BTreeMap::from([
        ("active".to_owned(), JsonValue::Bool(active)),
        ("detail".to_owned(), JsonValue::Object(nested)),
        (
            "tags".to_owned(),
            JsonValue::Array(vec![
                JsonValue::String("core".to_owned()),
                JsonValue::String(label.to_owned()),
            ]),
        ),
    ])
}

fn shuffle_by_seed(items: &mut [ArtifactEnvelope], seed: u64) {
    items.sort_by_key(|env| {
        env.artifact_id
            .bytes()
            .fold(seed, |acc, byte| acc.rotate_left(7) ^ u64::from(byte))
    });
}

fn flip_first_hex_char(hash: &str) -> String {
    let mut chars = hash.chars();
    let replacement = match chars.next() {
        Some('0') => '1',
        _ => '0',
    };
    let mut out = String::with_capacity(hash.len());
    out.push(replacement);
    out.push_str(chars.as_str());
    out
}

fn manifest_digest(entries: &[ManifestEntry]) -> TestResult<String> {
    let digest = digest_of(HashProfile::Norn1, &(DEFINITION_MANIFEST_FORMAT, entries))?;
    Ok(hex::encode(&digest))
}

fn check_roundtrip_parity(base: &[ArtifactEnvelope], target: &[ArtifactEnvelope]) -> TestResult {
    let base_manifest = build_manifest(base)?;
    let target_manifest = build_manifest(target)?;
    assert_eq!(verify_manifest(&base_manifest), Ok(()));
    assert_eq!(verify_manifest(&target_manifest), Ok(()));

    let (delta, stats) = compute_delta(base, target)?;
    assert_eq!(delta.format, DEFINITION_DELTA_FORMAT);
    assert_eq!(delta.base_manifest_sha256, base_manifest.manifest_sha256);
    assert_eq!(
        delta.target_manifest_sha256,
        target_manifest.manifest_sha256
    );
    assert_eq!(stats.total_entries, u64::try_from(target.len())?);
    assert_eq!(
        stats.kept_entries.saturating_add(stats.put_entries),
        stats.total_entries
    );

    let wire_json = serde_json::to_string(&delta)?;
    assert!(wire_json.contains("\"baseManifestSha256\""));
    assert!(wire_json.contains("\"targetManifestSha256\""));
    let decoded_delta: DefinitionDelta = serde_json::from_str(&wire_json)?;
    assert_eq!(decoded_delta, delta);

    let stats_json = serde_json::to_string(&stats)?;
    let decoded_stats: DeltaStats = serde_json::from_str(&stats_json)?;
    assert_eq!(decoded_stats, stats);

    let reconstructed = apply_delta(base, &decoded_delta)?;
    let reconstructed_manifest = build_manifest(&reconstructed)?;
    assert_eq!(reconstructed_manifest, target_manifest);

    let mut expected_sorted = target.to_vec();
    expected_sorted.sort_by(|left, right| left.artifact_id.cmp(&right.artifact_id));
    assert_eq!(reconstructed.len(), expected_sorted.len());
    for (actual, expected) in reconstructed.iter().zip(&expected_sorted) {
        let actual_pair = envelope_canonical_json_and_sha256(actual)?;
        let expected_pair = envelope_canonical_json_and_sha256(expected)?;
        assert_eq!(actual_pair, expected_pair);
        let direct_hash = HashProfile::Norn1.hash_json(actual_pair.0.as_bytes())?;
        assert_eq!(actual_pair.1, direct_hash);
    }
    Ok(())
}

fn build_synthetic_pack(count: usize, edited_index: Option<usize>) -> Vec<ArtifactEnvelope> {
    let domains = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta"];
    let padding = "segment_value_payload_".repeat(440);
    let mut envelopes = Vec::with_capacity(count);
    for idx in 0..count {
        let domain_idx = idx.checked_rem(domains.len()).unwrap_or(0);
        let kind_idx = idx.checked_rem(SAMPLE_KINDS.len()).unwrap_or(0);
        let domain = domains.get(domain_idx).copied().unwrap_or("alpha");
        let kind = SAMPLE_KINDS.get(kind_idx).unwrap_or(&ArtifactKind::Entity);
        let id = format!("{domain}.item_{idx:04}");
        let is_edited = edited_index == Some(idx);
        let version = if is_edited { "2.0.0" } else { "1.0.0" };
        let revision = if is_edited { 2_u32 } else { 1_u32 };
        let mut payload = simple_payload(&id, revision, !is_edited);
        payload.insert("spec".to_owned(), JsonValue::String(padding.clone()));
        let mut envelope = make_envelope(&id, kind, version, ArtifactLifecycle::Active, payload);
        domain.clone_into(&mut envelope.namespace);
        envelopes.push(envelope);
    }
    envelopes
}

fn draw_pair(tc: &hegel::TestCase) -> (Vec<ArtifactEnvelope>, Vec<ArtifactEnvelope>, u64, u64) {
    let slot_count = usize::from(tc.draw(gs::integers::<u8>().max_value(10)));
    let mut base = Vec::new();
    let mut target = Vec::new();
    let mut expected_kept: u64 = 0;
    let mut expected_removed: u64 = 0;

    for slot in 0..slot_count {
        let mode = tc.draw(gs::integers::<u8>().max_value(4));
        let kind_idx = usize::from(tc.draw(gs::integers::<u8>().max_value(7)));
        let kind = SAMPLE_KINDS.get(kind_idx).unwrap_or(&ArtifactKind::Entity);
        let lc_idx = usize::from(tc.draw(gs::integers::<u8>().max_value(3)));
        let lifecycle = SAMPLE_LIFECYCLES
            .get(lc_idx)
            .cloned()
            .unwrap_or(ArtifactLifecycle::Draft);
        let rev = tc.draw(gs::integers::<u32>().max_value(50));
        let flag = tc.draw(gs::booleans());
        let id = format!("alpha.slot_{slot:02}");
        let env_base = make_envelope(
            &id,
            kind,
            "1.0.0",
            lifecycle.clone(),
            simple_payload(&id, rev, flag),
        );
        match mode {
            0 => {
                base.push(env_base.clone());
                target.push(env_base);
                expected_kept = expected_kept.saturating_add(1);
            }
            1 => {
                base.push(env_base);
                let edited = make_envelope(
                    &id,
                    kind,
                    "1.1.0",
                    lifecycle,
                    simple_payload(&id, rev.saturating_add(1), !flag),
                );
                target.push(edited);
            }
            2 => target.push(env_base),
            3 => {
                base.push(env_base);
                expected_removed = expected_removed.saturating_add(1);
            }
            _ => {}
        }
    }
    (base, target, expected_kept, expected_removed)
}

#[test]
fn delta_roundtrip_and_manifest_invariants() {
    let empty: [ArtifactEnvelope; 0] = [];
    let sample_a = [
        make_envelope(
            "alpha.a",
            &ArtifactKind::Entity,
            "1.0.0",
            ArtifactLifecycle::Active,
            simple_payload("a", 1, true),
        ),
        make_envelope(
            "alpha.b",
            &ArtifactKind::Policy,
            "1.0.0",
            ArtifactLifecycle::Active,
            BTreeMap::from([(
                "accessVersion".to_owned(),
                JsonValue::String("2".to_owned()),
            )]),
        ),
    ];
    let sample_b = [make_envelope(
        "alpha.c",
        &ArtifactKind::Rule,
        "2.0.0",
        ArtifactLifecycle::Proposed,
        simple_payload("c", 2, false),
    )];
    crate::check_property(
        [
            (&empty[..], &empty[..]),
            (&empty[..], &sample_a[..]),
            (&sample_a[..], &empty[..]),
            (&sample_a[..], &sample_a[..]),
            (&sample_a[..], &sample_b[..]),
        ],
        |(base, target)| check_roundtrip_parity(base, target).expect("roundtrip"),
    );

    crate::assert_hegel(128, |tc| {
        let (base, target, expected_kept, expected_removed) = draw_pair(&tc);
        let seed_base = tc.draw(gs::integers::<u64>());
        let seed_target = tc.draw(gs::integers::<u64>());
        let mut base_shuffled = base.clone();
        let mut target_shuffled = target.clone();
        shuffle_by_seed(&mut base_shuffled, seed_base);
        shuffle_by_seed(&mut target_shuffled, seed_target);

        assert_eq!(
            build_manifest(&base).expect("m1"),
            build_manifest(&base_shuffled).expect("m2")
        );
        assert_eq!(
            build_manifest(&target).expect("m3"),
            build_manifest(&target_shuffled).expect("m4")
        );

        let (delta, stats) = compute_delta(&base_shuffled, &target_shuffled).expect("delta");
        assert_eq!(stats.kept_entries, expected_kept);
        assert_eq!(stats.removed_entries, expected_removed);
        let summed_put_bytes: usize = delta
            .entries
            .iter()
            .map(|entry| match entry {
                DeltaEntry::Keep { .. } => 0,
                DeltaEntry::Put { canonical_json, .. } => canonical_json.len(),
            })
            .sum();
        assert_eq!(
            stats.put_bytes,
            u64::try_from(summed_put_bytes).expect("put bytes fits u64")
        );
        check_roundtrip_parity(&base_shuffled, &target_shuffled).expect("roundtrip");
    });
}

fn check_manifest_refusals(base_manifest: &DefinitionManifest) {
    let mut bad_format = base_manifest.clone();
    "norn.defs.manifest/99".clone_into(&mut bad_format.format);
    assert!(matches!(
        verify_manifest(&bad_format),
        Err(DeltaError::InvalidFormat { .. })
    ));

    let mut bad_hash = base_manifest.clone();
    bad_hash.manifest_sha256 = flip_first_hex_char(&bad_hash.manifest_sha256);
    assert!(matches!(
        verify_manifest(&bad_hash),
        Err(DeltaError::TargetManifestMismatch { .. })
    ));

    let mut dup_manifest = base_manifest.clone();
    if let Some(first) = dup_manifest.entries.first().cloned() {
        dup_manifest.entries.insert(1, first);
    }
    assert!(matches!(
        verify_manifest(&dup_manifest),
        Err(DeltaError::DuplicateArtifactId { .. })
    ));

    let mut unsorted_manifest = base_manifest.clone();
    unsorted_manifest.entries.reverse();
    assert!(matches!(
        verify_manifest(&unsorted_manifest),
        Err(DeltaError::UnsortedEntries { .. })
    ));

    let bad_hex_values = [
        "0".repeat(63),
        "0".repeat(65),
        "A".repeat(64),
        format!("{}g", "0".repeat(63)),
        String::new(),
    ];
    for bad_hex in &bad_hex_values {
        let mut bad_root = base_manifest.clone();
        bad_root.manifest_sha256.clone_from(bad_hex);
        assert!(matches!(
            verify_manifest(&bad_root),
            Err(DeltaError::InvalidSha256 {
                field: "manifestSha256"
            })
        ));
        let mut bad_entry = base_manifest.clone();
        if let Some(first) = bad_entry.entries.first_mut() {
            first.sha256.clone_from(bad_hex);
        }
        assert!(matches!(
            verify_manifest(&bad_entry),
            Err(DeltaError::InvalidSha256 {
                field: "entries[].sha256"
            })
        ));
    }
}

fn check_put_tamper_refusals(
    base: &[ArtifactEnvelope],
    delta: &DefinitionDelta,
    put_index: usize,
) -> TestResult {
    let mut bad_put_hash = delta.clone();
    if let Some(DeltaEntry::Put { sha256, .. }) = bad_put_hash.entries.get_mut(put_index) {
        *sha256 = flip_first_hex_char(sha256);
    }
    assert!(matches!(
        apply_delta(base, &bad_put_hash),
        Err(DeltaError::PutHashMismatch { .. })
    ));

    for bad_json in [r#"{"a":1,"a":2}"#, "{not-json"] {
        let mut tampered = delta.clone();
        if let Some(DeltaEntry::Put { canonical_json, .. }) = tampered.entries.get_mut(put_index) {
            bad_json.clone_into(canonical_json);
        }
        assert!(matches!(
            apply_delta(base, &tampered),
            Err(DeltaError::NonCanonicalPut { .. })
        ));
    }

    let mut wrong_decode = delta.clone();
    let bad_obj = r#"{"artifactId":"alpha.b"}"#;
    let bad_obj_sha = HashProfile::Norn1.hash_json(bad_obj.as_bytes())?;
    if let Some(DeltaEntry::Put {
        sha256,
        canonical_json,
        ..
    }) = wrong_decode.entries.get_mut(put_index)
    {
        *sha256 = bad_obj_sha;
        bad_obj.clone_into(canonical_json);
    }
    assert!(matches!(
        apply_delta(base, &wrong_decode),
        Err(DeltaError::PutEnvelopeDecode { .. })
    ));

    let wrong_id_env = make_envelope(
        "alpha.impostor",
        &ArtifactKind::Entity,
        "2.0.0",
        ArtifactLifecycle::Active,
        simple_payload("impostor", 2, true),
    );
    let (wrong_id_json, wrong_id_sha) = envelope_canonical_json_and_sha256(&wrong_id_env)?;
    let mut mismatch_id = delta.clone();
    if let Some(DeltaEntry::Put {
        sha256,
        canonical_json,
        ..
    }) = mismatch_id.entries.get_mut(put_index)
    {
        *sha256 = wrong_id_sha;
        *canonical_json = wrong_id_json;
    }
    assert!(matches!(
        apply_delta(base, &mismatch_id),
        Err(DeltaError::PutArtifactIdMismatch { .. })
    ));

    let Some(DeltaEntry::Put { canonical_json, .. }) = delta.entries.get(put_index) else {
        return Err("expected put entry".into());
    };
    let mut smuggled_value: serde_json::Value = serde_json::from_str(canonical_json)?;
    smuggled_value
        .as_object_mut()
        .ok_or("expected JSON object")?
        .insert("smuggledExtra".to_owned(), serde_json::Value::Bool(true));
    let smuggled_bytes = canonical_json_of(&smuggled_value)?;
    let smuggled_json = String::from_utf8(smuggled_bytes)?;
    let smuggled_sha = HashProfile::Norn1.hash_canonical_bytes(smuggled_json.as_bytes());
    let mut smuggled_delta = delta.clone();
    if let Some(DeltaEntry::Put {
        sha256,
        canonical_json,
        ..
    }) = smuggled_delta.entries.get_mut(put_index)
    {
        *sha256 = smuggled_sha;
        *canonical_json = smuggled_json;
    }
    assert!(matches!(
        apply_delta(base, &smuggled_delta),
        Err(DeltaError::PutHashMismatch { .. })
    ));
    Ok(())
}

fn build_tamper_cases(
    base: &[ArtifactEnvelope],
    base_manifest: &DefinitionManifest,
    delta: &DefinitionDelta,
) -> TestResult<Vec<TamperCase>> {
    let mut stale_base = base.to_vec();
    if let Some(first) = stale_base.first_mut() {
        "9.9.9".clone_into(&mut first.version);
    }

    let mut bad_format = delta.clone();
    "norn.defs.delta/99".clone_into(&mut bad_format.format);

    let mut bad_target_hash = delta.clone();
    bad_target_hash.target_manifest_sha256 =
        flip_first_hex_char(&bad_target_hash.target_manifest_sha256);

    let mut missing_keep = delta.clone();
    let keep_sha = base_manifest
        .entries
        .first()
        .map(|entry| entry.sha256.clone())
        .ok_or("missing keep sha")?;
    missing_keep.entries.push(DeltaEntry::Keep {
        artifact_id: "alpha.z".to_owned(),
        sha256: keep_sha,
    });

    let mut bad_keep_hash = delta.clone();
    if let Some(DeltaEntry::Keep { sha256, .. }) = bad_keep_hash.entries.first_mut() {
        *sha256 = flip_first_hex_char(sha256);
    }

    let mut dup_delta = delta.clone();
    if let Some(first) = dup_delta.entries.first().cloned() {
        dup_delta.entries.insert(1, first);
    }

    let mut unsorted_delta = delta.clone();
    unsorted_delta.entries.reverse();

    let mut bad_base_hex = delta.clone();
    bad_base_hex.base_manifest_sha256 = "A".repeat(64);

    let mut bad_target_hex = delta.clone();
    bad_target_hex.target_manifest_sha256 = "0".repeat(63);

    let mut bad_entry_hex = delta.clone();
    if let Some(DeltaEntry::Keep { sha256, .. }) = bad_entry_hex.entries.first_mut() {
        *sha256 = "F".repeat(64);
    }

    let mut bad_put_hex = delta.clone();
    if let Some(DeltaEntry::Put { sha256, .. }) = bad_put_hex.entries.get_mut(1) {
        *sha256 = "0".repeat(65);
    }

    Ok(vec![
        (base.to_vec(), bad_format, |err| {
            matches!(err, DeltaError::InvalidFormat { .. })
        }),
        (stale_base, delta.clone(), |err| {
            matches!(err, DeltaError::BaseManifestMismatch { .. })
        }),
        (base.to_vec(), bad_target_hash, |err| {
            matches!(err, DeltaError::TargetManifestMismatch { .. })
        }),
        (base.to_vec(), missing_keep, |err| {
            matches!(err, DeltaError::MissingBaseArtifact { .. })
        }),
        (base.to_vec(), bad_keep_hash, |err| {
            matches!(err, DeltaError::BaseHashMismatch { .. })
        }),
        (base.to_vec(), dup_delta, |err| {
            matches!(err, DeltaError::DuplicateArtifactId { .. })
        }),
        (base.to_vec(), unsorted_delta, |err| {
            matches!(err, DeltaError::UnsortedEntries { .. })
        }),
        (base.to_vec(), bad_base_hex, |err| {
            matches!(
                err,
                DeltaError::InvalidSha256 {
                    field: "baseManifestSha256"
                }
            )
        }),
        (base.to_vec(), bad_target_hex, |err| {
            matches!(
                err,
                DeltaError::InvalidSha256 {
                    field: "targetManifestSha256"
                }
            )
        }),
        (base.to_vec(), bad_entry_hex, |err| {
            matches!(
                err,
                DeltaError::InvalidSha256 {
                    field: "entries[].sha256"
                }
            )
        }),
        (base.to_vec(), bad_put_hex, |err| {
            matches!(
                err,
                DeltaError::InvalidSha256 {
                    field: "entries[].sha256"
                }
            )
        }),
    ])
}

#[test]
fn delta_and_manifest_refuse_tampered_inputs() {
    let base = vec![
        make_envelope(
            "alpha.a",
            &ArtifactKind::Entity,
            "1.0.0",
            ArtifactLifecycle::Active,
            simple_payload("a", 1, true),
        ),
        make_envelope(
            "alpha.b",
            &ArtifactKind::Action,
            "1.0.0",
            ArtifactLifecycle::Active,
            simple_payload("b", 1, true),
        ),
    ];
    let target = vec![
        base.first().cloned().expect("base a"),
        make_envelope(
            "alpha.b",
            &ArtifactKind::Action,
            "2.0.0",
            ArtifactLifecycle::Active,
            simple_payload("b", 2, false),
        ),
    ];
    let base_manifest = build_manifest(&base).expect("base manifest");
    let (delta, _) = compute_delta(&base, &target).expect("delta");

    check_manifest_refusals(&base_manifest);
    check_put_tamper_refusals(&base, &delta, 1).expect("put tamper checks");

    let mut dup_base = base.clone();
    dup_base.push(base.first().cloned().expect("first"));
    assert!(matches!(
        build_manifest(&dup_base),
        Err(DeltaError::DuplicateArtifactId { .. })
    ));
    assert!(matches!(
        compute_delta(&dup_base, &target),
        Err(DeltaError::DuplicateArtifactId { .. })
    ));
    assert!(matches!(
        compute_delta(&base, &dup_base),
        Err(DeltaError::DuplicateArtifactId { .. })
    ));

    let cases = build_tamper_cases(&base, &base_manifest, &delta).expect("tamper cases");
    crate::check_property(cases, |(env_base, tampered, expected)| {
        let error = apply_delta(&env_base, &tampered).expect_err("must refuse tampered delta");
        assert!(expected(&error), "unexpected error: {error}");
        assert_ne!(error.to_string(), "");
    });

    let put_canonical = match delta.entries.get(1) {
        Some(DeltaEntry::Put { canonical_json, .. }) => canonical_json.clone(),
        _ => panic!("expected put entry"),
    };
    let parsed_put: serde_json::Value = serde_json::from_str(&put_canonical).expect("parse");

    crate::assert_hegel(64, |tc| {
        let seed = tc.draw(gs::integers::<u64>());
        let reordered = super::support::reordered_json(&parsed_put, seed);
        if reordered != put_canonical {
            let mut tampered = delta.clone();
            if let Some(DeltaEntry::Put { canonical_json, .. }) = tampered.entries.get_mut(1) {
                *canonical_json = reordered;
            }
            assert!(matches!(
                apply_delta(&base, &tampered),
                Err(DeltaError::NonCanonicalPut { .. })
            ));
        }

        let spaces = " ".repeat(usize::from(
            tc.draw(gs::integers::<u8>().min_value(1).max_value(4)),
        ));
        let respaced = super::support::respaced_json(&put_canonical, &[spaces]);
        let mut tampered_ws = delta.clone();
        if let Some(DeltaEntry::Put { canonical_json, .. }) = tampered_ws.entries.get_mut(1) {
            *canonical_json = respaced;
        }
        assert!(matches!(
            apply_delta(&base, &tampered_ws),
            Err(DeltaError::NonCanonicalPut { .. })
        ));
    });
}

fn check_entry_limit_refusals(zero_sha: &str) -> TestResult {
    let over_limit = MAX_DELTA_ENTRIES.saturating_add(1);
    let template = make_envelope(
        "alpha.x",
        &ArtifactKind::Entity,
        "1.0.0",
        ArtifactLifecycle::Draft,
        BTreeMap::new(),
    );
    let too_many_envelopes = vec![template; over_limit];
    let too_many_manifest = DefinitionManifest {
        format: DEFINITION_MANIFEST_FORMAT.to_owned(),
        entries: vec![
            ManifestEntry {
                artifact_id: "alpha.x".to_owned(),
                sha256: zero_sha.to_owned(),
            };
            over_limit
        ],
        manifest_sha256: zero_sha.to_owned(),
    };
    let too_many_delta = DefinitionDelta {
        format: DEFINITION_DELTA_FORMAT.to_owned(),
        base_manifest_sha256: manifest_digest(&[])?,
        target_manifest_sha256: zero_sha.to_owned(),
        entries: vec![
            DeltaEntry::Keep {
                artifact_id: "alpha.x".to_owned(),
                sha256: zero_sha.to_owned(),
            };
            over_limit
        ],
    };

    assert!(matches!(
        build_manifest(&too_many_envelopes),
        Err(DeltaError::EntryLimitExceeded { count, max })
            if count == over_limit && max == MAX_DELTA_ENTRIES
    ));
    assert!(matches!(
        verify_manifest(&too_many_manifest),
        Err(DeltaError::EntryLimitExceeded { count, max })
            if count == over_limit && max == MAX_DELTA_ENTRIES
    ));
    assert!(matches!(
        compute_delta(&too_many_envelopes, &[]),
        Err(DeltaError::EntryLimitExceeded { .. })
    ));
    assert!(matches!(
        compute_delta(&[], &too_many_envelopes),
        Err(DeltaError::EntryLimitExceeded { .. })
    ));
    assert!(matches!(
        apply_delta(&[], &too_many_delta),
        Err(DeltaError::EntryLimitExceeded { .. })
    ));
    Ok(())
}

fn check_put_size_refusals(zero_sha: &str) -> TestResult {
    let oversized_env = make_envelope(
        "alpha.huge",
        &ArtifactKind::Entity,
        "1.0.0",
        ArtifactLifecycle::Active,
        BTreeMap::from([(
            "blob".to_owned(),
            JsonValue::String("x".repeat(MAX_DELTA_PUT_BYTES.saturating_add(16))),
        )]),
    );
    assert!(matches!(
        compute_delta(&[], &[oversized_env]),
        Err(DeltaError::PutBytesExceeded { max, .. }) if max == MAX_DELTA_PUT_BYTES
    ));

    let empty_manifest_sha = manifest_digest(&[])?;
    let oversized_put_delta = DefinitionDelta {
        format: DEFINITION_DELTA_FORMAT.to_owned(),
        base_manifest_sha256: empty_manifest_sha.clone(),
        target_manifest_sha256: zero_sha.to_owned(),
        entries: vec![DeltaEntry::Put {
            artifact_id: "alpha.huge".to_owned(),
            sha256: zero_sha.to_owned(),
            canonical_json: "x".repeat(MAX_DELTA_PUT_BYTES.saturating_add(1)),
        }],
    };
    assert!(matches!(
        apply_delta(&[], &oversized_put_delta),
        Err(DeltaError::PutBytesExceeded { max, .. }) if max == MAX_DELTA_PUT_BYTES
    ));

    let chunk_size = 3_600_000_usize;
    let total_chunks: Vec<ArtifactEnvelope> = (0_usize..5)
        .map(|idx| {
            make_envelope(
                &format!("alpha.chunk_{idx}"),
                &ArtifactKind::Entity,
                "1.0.0",
                ArtifactLifecycle::Active,
                BTreeMap::from([("blob".to_owned(), JsonValue::String("y".repeat(chunk_size)))]),
            )
        })
        .collect();
    assert!(matches!(
        compute_delta(&[], &total_chunks),
        Err(DeltaError::TotalPutBytesExceeded { max, .. }) if max == MAX_DELTA_TOTAL_PUT_BYTES
    ));

    let mut chunk_entries = Vec::with_capacity(total_chunks.len());
    for env in &total_chunks {
        let (canonical_json, sha256) = envelope_canonical_json_and_sha256(env)?;
        chunk_entries.push(DeltaEntry::Put {
            artifact_id: env.artifact_id.clone(),
            sha256,
            canonical_json,
        });
    }
    let total_put_delta = DefinitionDelta {
        format: DEFINITION_DELTA_FORMAT.to_owned(),
        base_manifest_sha256: empty_manifest_sha,
        target_manifest_sha256: zero_sha.to_owned(),
        entries: chunk_entries,
    };
    assert!(matches!(
        apply_delta(&[], &total_put_delta),
        Err(DeltaError::TotalPutBytesExceeded { max, .. }) if max == MAX_DELTA_TOTAL_PUT_BYTES
    ));

    let mut deep = JsonValue::Null;
    for _ in 0..300 {
        deep = JsonValue::Array(vec![deep]);
    }
    let deep_env = make_envelope(
        "alpha.deep",
        &ArtifactKind::Entity,
        "1.0.0",
        ArtifactLifecycle::Draft,
        BTreeMap::from([("nested".to_owned(), deep)]),
    );
    assert!(matches!(
        envelope_canonical_json_and_sha256(&deep_env),
        Err(DeltaError::NestingDepthExceeded { depth, max, .. })
            if depth == MAX_DELTA_JSON_DEPTH.saturating_add(1) && max == MAX_DELTA_JSON_DEPTH
    ));
    Ok(())
}

#[test]
fn delta_enforces_dos_bounds_and_strict_wire_schema() {
    let zero_sha = "0".repeat(64);
    check_entry_limit_refusals(&zero_sha).expect("entry limit checks");
    check_put_size_refusals(&zero_sha).expect("put size checks");

    let bad_wire_cases: [WireRejectCase; 7] = [
        (r#"{"artifactId":"a","sha256":"0","extra":1}"#, |raw| {
            serde_json::from_str::<ManifestEntry>(raw).is_err()
        }),
        (
            r#"{"format":"norn.defs.manifest/1","entries":[],"manifestSha256":"0","extra":1}"#,
            |raw| serde_json::from_str::<DefinitionManifest>(raw).is_err(),
        ),
        (
            r#"{"op":"keep","artifactId":"a","sha256":"0","extra":1}"#,
            |raw| serde_json::from_str::<DeltaEntry>(raw).is_err(),
        ),
        (
            r#"{"op":"put","artifactId":"a","sha256":"0","canonicalJson":"{}","extra":1}"#,
            |raw| serde_json::from_str::<DeltaEntry>(raw).is_err(),
        ),
        (r#"{"op":"delete","artifactId":"a","sha256":"0"}"#, |raw| {
            serde_json::from_str::<DeltaEntry>(raw).is_err()
        }),
        (
            r#"{"format":"norn.defs.delta/1","baseManifestSha256":"0","targetManifestSha256":"0","entries":[],"extra":1}"#,
            |raw| serde_json::from_str::<DefinitionDelta>(raw).is_err(),
        ),
        (
            r#"{"totalEntries":1,"keptEntries":1,"putEntries":0,"removedEntries":0,"putBytes":0,"extra":1}"#,
            |raw| serde_json::from_str::<DeltaStats>(raw).is_err(),
        ),
    ];
    crate::check_property(bad_wire_cases, |(raw, check)| {
        assert!(check(raw), "expected strict wire rejection for {raw}");
    });
}

#[test]
fn delta_wire_size_meets_kpi_apply_wire_delta_roofline() {
    let base = build_synthetic_pack(150, None);
    let full_pack_bytes = canonical_json_of(&base).expect("full pack json").len();
    assert!(
        full_pack_bytes >= 1_000_000,
        "expected synthetic pack >= 1 MiB, got {full_pack_bytes} bytes"
    );

    crate::check_property([0_usize, 74, 149], |edited_idx| {
        let target = build_synthetic_pack(150, Some(edited_idx));
        let (delta, stats) = compute_delta(&base, &target).expect("compute delta");
        assert_eq!(stats.total_entries, 150);
        assert_eq!(stats.kept_entries, 149);
        assert_eq!(stats.put_entries, 1);
        assert_eq!(stats.removed_entries, 0);

        let delta_wire_bytes = canonical_json_of(&delta).expect("delta wire json").len();
        assert!(
            delta_wire_bytes < 32_768,
            "delta wire size {delta_wire_bytes} bytes exceeded 32 KiB target (full pack {full_pack_bytes} bytes)"
        );
        assert!(
            full_pack_bytes >= delta_wire_bytes.saturating_mul(50),
            "expected >= 50x wire reduction: full={full_pack_bytes}, delta={delta_wire_bytes}"
        );

        let reconstructed = apply_delta(&base, &delta).expect("apply delta");
        assert_eq!(reconstructed.len(), 150);
        let expected_manifest = build_manifest(&target).expect("target manifest");
        let actual_manifest = build_manifest(&reconstructed).expect("reconstructed manifest");
        assert_eq!(actual_manifest, expected_manifest);
    });
}

fn check_bad_artifact_id_everywhere(bad_id: &str) -> TestResult {
    let valid_env = make_envelope(
        "alpha.\u{00e9}",
        &ArtifactKind::Entity,
        "1.0.0",
        ArtifactLifecycle::Active,
        simple_payload("nfc", 1, true),
    );
    let bad_env = make_envelope(
        bad_id,
        &ArtifactKind::Entity,
        "1.0.0",
        ArtifactLifecycle::Active,
        simple_payload("bad", 1, true),
    );
    let raw_bytes = canonical_json_of(&bad_env)?;
    let raw_json = String::from_utf8(raw_bytes)?;
    let raw_sha = HashProfile::Norn1.hash_canonical_bytes(raw_json.as_bytes());
    let empty_manifest_sha = manifest_digest(&[])?;
    let bad_entries = [ManifestEntry {
        artifact_id: bad_id.to_owned(),
        sha256: raw_sha.clone(),
    }];
    let bad_manifest_sha = manifest_digest(&bad_entries)?;
    let bad_manifest = DefinitionManifest {
        format: DEFINITION_MANIFEST_FORMAT.to_owned(),
        entries: bad_entries.to_vec(),
        manifest_sha256: bad_manifest_sha.clone(),
    };
    let bad_put_delta = DefinitionDelta {
        format: DEFINITION_DELTA_FORMAT.to_owned(),
        base_manifest_sha256: empty_manifest_sha.clone(),
        target_manifest_sha256: bad_manifest_sha.clone(),
        entries: vec![DeltaEntry::Put {
            artifact_id: bad_id.to_owned(),
            sha256: raw_sha.clone(),
            canonical_json: raw_json,
        }],
    };
    let bad_keep_delta = DefinitionDelta {
        format: DEFINITION_DELTA_FORMAT.to_owned(),
        base_manifest_sha256: empty_manifest_sha,
        target_manifest_sha256: bad_manifest_sha,
        entries: vec![DeltaEntry::Keep {
            artifact_id: bad_id.to_owned(),
            sha256: raw_sha,
        }],
    };

    assert!(matches!(
        envelope_canonical_json_and_sha256(&bad_env),
        Err(DeltaError::InvalidArtifactId { .. })
    ));
    assert!(matches!(
        build_manifest(std::slice::from_ref(&bad_env)),
        Err(DeltaError::InvalidArtifactId { .. })
    ));
    assert!(matches!(
        build_manifest(&[bad_env.clone(), valid_env]),
        Err(DeltaError::InvalidArtifactId { .. })
    ));
    assert!(matches!(
        verify_manifest(&bad_manifest),
        Err(DeltaError::InvalidArtifactId { .. })
    ));
    assert!(matches!(
        compute_delta(&[], std::slice::from_ref(&bad_env)),
        Err(DeltaError::InvalidArtifactId { .. })
    ));
    assert!(matches!(
        compute_delta(std::slice::from_ref(&bad_env), &[]),
        Err(DeltaError::InvalidArtifactId { .. })
    ));
    assert!(matches!(
        apply_delta(&[], &bad_put_delta),
        Err(DeltaError::InvalidArtifactId { .. })
    ));
    assert!(matches!(
        apply_delta(&[], &bad_keep_delta),
        Err(DeltaError::InvalidArtifactId { .. })
    ));
    assert!(matches!(
        apply_delta(std::slice::from_ref(&bad_env), &bad_keep_delta),
        Err(DeltaError::InvalidArtifactId { .. })
    ));
    Ok(())
}

#[test]
fn delta_refuses_non_nfc_and_blank_artifact_ids() {
    let fixed_bad_ids = [
        "alpha.e\u{0301}",
        "e\u{0301}",
        "",
        " ",
        " \t\r\n ",
        "\u{00a0}",
    ];
    crate::check_property(fixed_bad_ids, |bad_id| {
        check_bad_artifact_id_everywhere(bad_id).expect("bad artifact id rejected");
    });

    let valid_nfc = [
        make_envelope(
            "alpha.f",
            &ArtifactKind::Entity,
            "1.0.0",
            ArtifactLifecycle::Active,
            simple_payload("f", 1, true),
        ),
        make_envelope(
            "alpha.\u{00e9}",
            &ArtifactKind::Entity,
            "1.0.0",
            ArtifactLifecycle::Active,
            simple_payload("e-acute", 1, true),
        ),
    ];
    check_roundtrip_parity(&[], &valid_nfc).expect("nfc roundtrip");

    crate::assert_hegel(64, |tc| {
        let prefix = tc.draw(gs::from_regex("[a-z]{1,6}"));
        let nfd = format!("{prefix}.e\u{0301}");
        check_bad_artifact_id_everywhere(&nfd).expect("nfd rejected");
        let spaces = " ".repeat(usize::from(tc.draw(gs::integers::<u8>().max_value(6))));
        check_bad_artifact_id_everywhere(&spaces).expect("blank rejected");
    });
}

#[derive(Clone, Copy)]
enum NestShape {
    Arrays,
    Objects,
    Alternating,
}

fn nested_json_value(shape: NestShape, levels: usize) -> JsonValue {
    let mut current = JsonValue::Null;
    for step in 0..levels {
        current = match shape {
            NestShape::Arrays => JsonValue::Array(vec![current]),
            NestShape::Objects => JsonValue::Object(BTreeMap::from([("n".to_owned(), current)])),
            NestShape::Alternating => {
                if step.is_multiple_of(2) {
                    JsonValue::Array(vec![current])
                } else {
                    JsonValue::Object(BTreeMap::from([("n".to_owned(), current)]))
                }
            }
        };
    }
    current
}

fn check_depth_symmetry_for_shape(shape: NestShape) -> TestResult {
    let max_payload_levels = MAX_DELTA_JSON_DEPTH.saturating_sub(2);
    let at_limit = make_envelope(
        "alpha.depth_ok",
        &ArtifactKind::Entity,
        "1.0.0",
        ArtifactLifecycle::Active,
        BTreeMap::from([
            (
                "tree".to_owned(),
                nested_json_value(shape, max_payload_levels),
            ),
            (
                "escaped".to_owned(),
                JsonValue::String(format!(r#""\{}\"\"#, "[".repeat(200))),
            ),
        ]),
    );
    check_roundtrip_parity(&[], &[at_limit])?;

    let over_limit = make_envelope(
        "alpha.depth_over",
        &ArtifactKind::Entity,
        "1.0.0",
        ArtifactLifecycle::Active,
        BTreeMap::from([(
            "tree".to_owned(),
            nested_json_value(shape, max_payload_levels.saturating_add(1)),
        )]),
    );
    let expected_depth = MAX_DELTA_JSON_DEPTH.saturating_add(1);
    assert!(matches!(
        envelope_canonical_json_and_sha256(&over_limit),
        Err(DeltaError::NestingDepthExceeded { depth, max, .. })
            if depth == expected_depth && max == MAX_DELTA_JSON_DEPTH
    ));
    assert!(matches!(
        build_manifest(std::slice::from_ref(&over_limit)),
        Err(DeltaError::NestingDepthExceeded { depth, max, .. })
            if depth == expected_depth && max == MAX_DELTA_JSON_DEPTH
    ));
    assert!(matches!(
        compute_delta(&[], std::slice::from_ref(&over_limit)),
        Err(DeltaError::NestingDepthExceeded { depth, max, .. })
            if depth == expected_depth && max == MAX_DELTA_JSON_DEPTH
    ));
    assert!(matches!(
        compute_delta(std::slice::from_ref(&over_limit), &[]),
        Err(DeltaError::NestingDepthExceeded { depth, max, .. })
            if depth == expected_depth && max == MAX_DELTA_JSON_DEPTH
    ));

    let raw_bytes = canonical_json_of(&over_limit)?;
    let raw_json = String::from_utf8(raw_bytes)?;
    let raw_sha = HashProfile::Norn1.hash_canonical_bytes(raw_json.as_bytes());
    let target_entries = [ManifestEntry {
        artifact_id: over_limit.artifact_id.clone(),
        sha256: raw_sha.clone(),
    }];
    let smuggled_deep_delta = DefinitionDelta {
        format: DEFINITION_DELTA_FORMAT.to_owned(),
        base_manifest_sha256: manifest_digest(&[])?,
        target_manifest_sha256: manifest_digest(&target_entries)?,
        entries: vec![DeltaEntry::Put {
            artifact_id: over_limit.artifact_id,
            sha256: raw_sha,
            canonical_json: raw_json,
        }],
    };
    assert!(matches!(
        apply_delta(&[], &smuggled_deep_delta),
        Err(DeltaError::NestingDepthExceeded { depth, max, .. })
            if depth == expected_depth && max == MAX_DELTA_JSON_DEPTH
    ));
    Ok(())
}

#[test]
fn delta_enforces_symmetric_json_nesting_depth_boundary() {
    crate::check_property(
        [
            NestShape::Arrays,
            NestShape::Objects,
            NestShape::Alternating,
        ],
        |shape| check_depth_symmetry_for_shape(shape).expect("depth boundary symmetry"),
    );
}
