#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test module helpers and assertions"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{
    BLOCK_SIDECAR_HEADER_BYTES, BlockDigestIndex, BlockDigestSidecar, BlockDigestSource,
    BoundScalar, ColumnBounds, ColumnRange, LAKE_MANIFEST_FORMAT, LAKE_MANIFEST_FORMAT_V1,
    LAKE_MANIFEST_FORMAT_V2, LakeStoreError, MANIFEST_FILENAME, MIN_BLOCK_SIZE, ReaderPinRegistry,
    SegmentDescriptor, SegmentKind, SegmentLayout, SegmentManifest, SegmentProvenance, SegmentTier,
    SnapshotPin, StreamingBlockHasher, VerifiedBlockSidecar, sha256_hex,
};
use crate::hegel_support::{assert_hegel, gs};

fn deterministic_bytes(len: usize, seed: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut state = seed;
    for idx in 0..len {
        let low = u8::try_from(idx.checked_rem(251).unwrap_or(0)).unwrap_or(0);
        state = state.wrapping_mul(31).wrapping_add(low).wrapping_add(7);
        out.push(state);
    }
    out
}

fn sample_snapshot(commit_seq: u64) -> SnapshotPin {
    SnapshotPin {
        org_id: "org_demo".to_owned(),
        environment_id: "dev".to_owned(),
        world: "main".to_owned(),
        frontier_commit_seq: commit_seq,
        definitions_version: 1,
        model_hash: sha256_hex(b"model-v1"),
        policy_hash: sha256_hex(b"policy-v1"),
    }
}

fn sample_layout() -> SegmentLayout {
    SegmentLayout {
        object_type: "ledger.Entry".to_owned(),
        compartment: "public".to_owned(),
        tier: SegmentTier::ColdFinalized,
        layout_version: 1,
        sort_keys: vec!["account_id".to_owned(), "posted_at".to_owned()],
        time_bucket: Some("2025-03".to_owned()),
        provenance: SegmentProvenance::CommandCertified {},
        bounds: BTreeMap::from([
            (
                "posted_at".to_owned(),
                ColumnBounds {
                    range: Some(ColumnRange {
                        min: BoundScalar::TimestampMs(1_740_787_200_000),
                        max: BoundScalar::TimestampMs(1_743_465_599_999),
                    }),
                    null_count: 0,
                },
            ),
            (
                "amount".to_owned(),
                ColumnBounds {
                    range: Some(ColumnRange {
                        min: BoundScalar::Decimal {
                            unscaled: "-50000".to_owned(),
                            scale: 2,
                        },
                        max: BoundScalar::Decimal {
                            unscaled: "999999999999999999999".to_owned(),
                            scale: 2,
                        },
                    }),
                    null_count: 3,
                },
            ),
        ]),
    }
}

fn make_descriptor(
    segment_id: &str,
    kind: SegmentKind,
    object_path: &str,
    index: BlockDigestIndex,
    commit_seq: u64,
    superseded_by: Option<u64>,
) -> SegmentDescriptor {
    SegmentDescriptor {
        segment_id: segment_id.to_owned(),
        kind,
        object_path: object_path.to_owned(),
        index: BlockDigestSource::Inline(index),
        row_count: 100,
        created_at_commit_seq: commit_seq,
        layout: None,
        superseded_by,
    }
}

fn make_manifest(
    generation: u64,
    parent_manifest_sha256: Option<String>,
    commit_seq: u64,
    segments: Vec<SegmentDescriptor>,
    tombstoned_segments: Vec<String>,
) -> SegmentManifest {
    SegmentManifest {
        format: LAKE_MANIFEST_FORMAT.to_owned(),
        generation,
        parent_manifest_sha256,
        snapshot: sample_snapshot(commit_seq),
        segments,
        tombstoned_segments,
    }
}

fn assert_layout_and_wire_refusals(v2: &SegmentManifest, sidecar: BlockDigestSidecar) {
    assert!(
        serde_json::from_str::<SegmentProvenance>(
            r#"{"kind":"command_certified","openFindings":9}"#,
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<BoundScalar>(r#"{"type":"int","value":1,"truncated":true}"#)
            .is_err()
    );

    let mut bad_layout = v2.clone();
    "   ".clone_into(
        &mut bad_layout.segments[0]
            .layout
            .as_mut()
            .expect("layout")
            .compartment,
    );
    assert!(matches!(
        bad_layout.validate(),
        Err(LakeStoreError::InvalidManifest(_))
    ));

    let bad_bounds = [
        ColumnBounds {
            range: Some(ColumnRange {
                min: BoundScalar::Decimal {
                    unscaled: "100".to_owned(),
                    scale: 2,
                },
                max: BoundScalar::Decimal {
                    unscaled: "50".to_owned(),
                    scale: 2,
                },
            }),
            null_count: 0,
        },
        ColumnBounds {
            range: Some(ColumnRange {
                min: BoundScalar::Int(1),
                max: BoundScalar::Uint(2),
            }),
            null_count: 0,
        },
        ColumnBounds {
            range: Some(ColumnRange {
                min: BoundScalar::Int(1),
                max: BoundScalar::Int(1),
            }),
            null_count: 100,
        },
        ColumnBounds {
            range: Some(ColumnRange {
                min: BoundScalar::Decimal {
                    unscaled: "+5".to_owned(),
                    scale: 2,
                },
                max: BoundScalar::Decimal {
                    unscaled: "10".to_owned(),
                    scale: 2,
                },
            }),
            null_count: 0,
        },
        ColumnBounds {
            range: Some(ColumnRange {
                min: BoundScalar::Decimal {
                    unscaled: "100000000000000000000000000000000000000".to_owned(),
                    scale: 2,
                },
                max: BoundScalar::Decimal {
                    unscaled: "100000000000000000000000000000000000000".to_owned(),
                    scale: 2,
                },
            }),
            null_count: 0,
        },
    ];
    for candidate in bad_bounds {
        let mut invalid = v2.clone();
        invalid.segments[0]
            .layout
            .as_mut()
            .expect("layout")
            .bounds
            .insert("test_col".to_owned(), candidate);
        assert!(matches!(
            invalid.validate(),
            Err(LakeStoreError::InvalidManifest(_))
        ));
    }

    let mut same_sidecar_path = v2.clone();
    same_sidecar_path.segments[0].index = BlockDigestSource::Sidecar(BlockDigestSidecar {
        sidecar_path: "SEGMENTS/V2.PARQUET".to_owned(),
        ..sidecar
    });
    assert!(matches!(
        same_sidecar_path.validate(),
        Err(LakeStoreError::InvalidManifest(_))
    ));
}

#[test]
fn reader_pin_registry_protects_gc_until_guard_drops() {
    const CURRENT: u64 = 4;
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for case in 0..CURRENT.pow(3) {
        let held = [case, case / CURRENT, case / CURRENT.pow(2)].map(|at| at % CURRENT + 1);
        for order in orders {
            let pins = ReaderPinRegistry::new();
            let mut readers =
                held.map(|generation| Some(pins.try_pin(generation).expect("nothing reclaimed")));
            for dropped in [None].into_iter().chain(order.map(Some)) {
                if let Some(reader) = dropped {
                    drop(readers[reader].take());
                }
                let oldest = held
                    .iter()
                    .zip(&readers)
                    .filter_map(|(generation, reader)| reader.as_ref().map(|_| *generation))
                    .min();
                let floor = oldest.unwrap_or(CURRENT);
                assert_eq!(pins.oldest_pinned_generation(), oldest);
                assert_eq!(pins.advance_gc_floor(CURRENT), floor, "{held:?} {order:?}");
                for generation in 1..=CURRENT {
                    let pinned = pins.try_pin(generation);
                    assert!(
                        if generation < floor {
                            matches!(pinned, Err(LakeStoreError::ManifestConflict(_)))
                        } else {
                            pinned.is_ok()
                        },
                        "{held:?} {order:?} generation {generation} floor {floor}"
                    );
                }
            }
        }
    }
}

#[test]
fn manifest_validation_rejects_traversal_and_filters_active_segments() {
    let raw = deterministic_bytes(5_000, 3);
    let idx = BlockDigestIndex::from_bytes(&raw, MIN_BLOCK_SIZE).expect("idx");

    let mut bad_path = make_manifest(
        1,
        None,
        1,
        vec![make_descriptor(
            "s1",
            SegmentKind::Parquet,
            "../escape.parquet",
            idx.clone(),
            1,
            None,
        )],
        Vec::new(),
    );
    assert!(matches!(
        bad_path.validate(),
        Err(LakeStoreError::InvalidPath { .. })
    ));

    bad_path.segments[0].object_path = "/leading.parquet".to_owned();
    assert!(matches!(
        bad_path.validate(),
        Err(LakeStoreError::InvalidPath { .. })
    ));

    let manifest = make_manifest(
        2,
        Some(sha256_hex(b"gen1")),
        2,
        vec![
            make_descriptor(
                "s-parquet",
                SegmentKind::Parquet,
                "segments/p.parquet",
                idx.clone(),
                1,
                None,
            ),
            make_descriptor(
                "s-search",
                SegmentKind::SearchSegment,
                "segments/s.search",
                idx.clone(),
                2,
                None,
            ),
            make_descriptor(
                "s-old",
                SegmentKind::Parquet,
                "segments/old.parquet",
                idx.clone(),
                1,
                Some(2),
            ),
        ],
        vec!["s-old".to_owned()],
    );
    manifest.validate().expect("valid manifest");
    assert_eq!(manifest.active_segments(None).len(), 2);
    assert_eq!(
        manifest.active_segments(Some(SegmentKind::Parquet)).len(),
        1
    );
    assert_eq!(
        manifest
            .active_segments(Some(SegmentKind::SearchSegment))
            .len(),
        1
    );
    assert_eq!(manifest.digest_hex().expect("digest").len(), 64);

    let mut v1 = make_manifest(
        1,
        None,
        1,
        vec![make_descriptor(
            "s-v1",
            SegmentKind::Parquet,
            "segments/v1.parquet",
            idx,
            1,
            None,
        )],
        Vec::new(),
    );
    LAKE_MANIFEST_FORMAT_V1.clone_into(&mut v1.format);
    v1.validate().expect("v1 inline manifest stays valid");
    let v1_json = v1.canonical_bytes().expect("v1 canonical");
    let parsed_v1: SegmentManifest = serde_json::from_slice(&v1_json).expect("v1 roundtrip");
    assert_eq!(parsed_v1, v1);

    let mut v1_with_layout = v1.clone();
    v1_with_layout.segments[0].layout = Some(sample_layout());
    assert!(matches!(
        v1_with_layout.validate(),
        Err(LakeStoreError::InvalidManifest(_))
    ));

    let mut hasher = StreamingBlockHasher::new(MIN_BLOCK_SIZE).expect("hasher");
    hasher.update(&raw).expect("update");
    let (sidecar, sidecar_bytes) = hasher
        .finish_sidecar("segments/v2.blocks".to_owned())
        .expect("sidecar");
    VerifiedBlockSidecar::verify(Arc::from(sidecar_bytes), &sidecar).expect("valid sidecar");

    let mut v1_with_sidecar = v1;
    v1_with_sidecar.segments[0].index = BlockDigestSource::Sidecar(sidecar.clone());
    assert!(matches!(
        v1_with_sidecar.validate(),
        Err(LakeStoreError::InvalidManifest(_))
    ));

    let v2 = SegmentManifest {
        format: LAKE_MANIFEST_FORMAT_V2.to_owned(),
        generation: 1,
        parent_manifest_sha256: None,
        snapshot: sample_snapshot(1),
        segments: vec![SegmentDescriptor {
            segment_id: "s-v2".to_owned(),
            kind: SegmentKind::Parquet,
            object_path: "segments/v2.parquet".to_owned(),
            index: BlockDigestSource::Sidecar(sidecar.clone()),
            row_count: 100,
            created_at_commit_seq: 1,
            layout: Some(sample_layout()),
            superseded_by: None,
        }],
        tombstoned_segments: Vec::new(),
    };
    v2.validate().expect("v2 sidecar + layout manifest valid");
    let v2_bytes = v2.canonical_bytes().expect("v2 canonical");
    let parsed_v2: SegmentManifest = serde_json::from_slice(&v2_bytes).expect("v2 roundtrip");
    assert_eq!(parsed_v2, v2);
    assert_layout_and_wire_refusals(&v2, sidecar);
}

#[test]
fn rejects_reserved_manifest_path_and_zero_superseded_gc_candidate() {
    let index =
        BlockDigestIndex::from_bytes(&deterministic_bytes(64, 9), MIN_BLOCK_SIZE).expect("index");
    let segment = |path: &str, superseded_by| {
        make_descriptor(
            "seg-1",
            SegmentKind::Parquet,
            path,
            index.clone(),
            1,
            superseded_by,
        )
    };
    let manifest = |generation: u64, segment| {
        let parent = (generation > 1).then(|| sha256_hex(b"parent"));
        make_manifest(generation, parent, 1, vec![segment], Vec::new())
    };
    for generation in 1..=3 {
        for superseded_by in [None, Some(0), Some(1), Some(2), Some(3), Some(4)] {
            let reserved = segment(MANIFEST_FILENAME, superseded_by);
            for refused in [
                reserved.validate(Some(generation)),
                manifest(generation, reserved).validate(),
            ] {
                assert!(matches!(refused, Err(LakeStoreError::InvalidPath { .. })));
            }
            let candidate = segment("segments/s1.parquet", superseded_by);
            let allowed = superseded_by.is_none_or(|at| (1..=generation).contains(&at));
            for checked in [
                candidate.validate(Some(generation)),
                manifest(generation, candidate).validate(),
            ] {
                assert!(
                    if allowed {
                        checked.is_ok()
                    } else {
                        matches!(checked, Err(LakeStoreError::InvalidManifest(_)))
                    },
                    "superseded_by {superseded_by:?} at generation {generation}"
                );
            }
        }
    }
}

#[test]
fn block_index_refuses_every_tampered_byte_and_covers_exactly_the_requested_range() {
    let block = usize::try_from(MIN_BLOCK_SIZE).expect("block size");
    let raw = deterministic_bytes(block * 2 + 3, 55);
    let index = BlockDigestIndex::from_bytes(&raw, MIN_BLOCK_SIZE).expect("index");
    assert_eq!(index.block_sha256s.len(), 3);
    for (id, bytes) in (0_u64..).zip(raw.chunks(block)) {
        let refused = |index: &BlockDigestIndex, id, bytes: &[u8]| {
            matches!(
                index.verify_block(id, bytes),
                Err(LakeStoreError::DigestMismatch { .. })
            )
        };
        index.verify_block(id, bytes).expect("intact block");
        let mut tampered = bytes.to_vec();
        for at in 0..bytes.len() {
            tampered[at] ^= 1 << (at % 8);
            assert!(refused(&index, id, &tampered), "block {id} byte {at}");
            tampered[at] = bytes[at];
        }
        tampered.push(0);
        assert!(refused(&index, id, &tampered), "block {id} extended");
        assert!(refused(&index, id, &bytes[1..]), "block {id} shortened");
        for other in (0..3).filter(|other| *other != id) {
            assert!(refused(&index, other, bytes), "block {id} as {other}");
        }
        let slot = usize::try_from(id).expect("slot");
        for at in 0..64 {
            let mut forged = index.clone();
            let digit = if forged.block_sha256s[slot].as_bytes()[at] == b'0' {
                "1"
            } else {
                "0"
            };
            forged.block_sha256s[slot].replace_range(at..=at, digit);
            assert!(refused(&forged, id, bytes), "block {id} digest digit {at}");
        }
    }
    for id in [3, u64::MAX] {
        assert!(matches!(
            index.verify_block(id, b""),
            Err(LakeStoreError::InvalidBlockIndex(_))
        ));
    }

    for block_size in [MIN_BLOCK_SIZE, MIN_BLOCK_SIZE * 2] {
        let block = usize::try_from(block_size).expect("block size");
        for len in [0, 1, block - 1, block, block + 1, block * 2 + 3] {
            let raw = vec![7; len];
            let index = BlockDigestIndex::from_bytes(&raw, block_size).expect("index");
            let owners: Vec<u64> = (0..)
                .zip(raw.chunks(block))
                .flat_map(|(id, bytes)| bytes.iter().map(move |_| id))
                .collect();
            let owner = |at: u64| owners.get(usize::try_from(at).ok()?).copied();
            let total = u64::try_from(len).expect("length");
            let step = u64::from(block_size);
            let edges = [0, step, step * 2, total]
                .into_iter()
                .flat_map(|edge| edge.saturating_sub(1)..=edge + 1)
                .chain([u64::MAX]);
            for edge in edges {
                for offset in 0..=total + 1 {
                    for (start, end) in [(offset, edge), (edge, offset)] {
                        let covered = (start < end)
                            .then(|| Some((owner(start)?, owner(end - 1)?)))
                            .flatten();
                        let found = index.covering_blocks(start, end);
                        assert!(
                            match covered {
                                Some(blocks) => found.is_ok_and(|found| found == blocks),
                                None => matches!(found, Err(LakeStoreError::InvalidRange { .. })),
                            },
                            "[{start}, {end}) of {len} bytes in blocks of {block_size}"
                        );
                    }
                }
            }
        }
    }
}

fn assert_recomputed_header_tamper_refused(valid_bytes: &[u8], sidecar: &BlockDigestSidecar) {
    let header_offsets = [0_usize, 4, 8, 12, 16];
    for offset in header_offsets {
        let mut mutated = valid_bytes.to_vec();
        mutated[offset] ^= 0x01;
        let recomputed = BlockDigestSidecar {
            index_sha256: sha256_hex(&mutated),
            ..sidecar.clone()
        };
        assert!(
            matches!(
                VerifiedBlockSidecar::verify(Arc::from(mutated), &recomputed),
                Err(LakeStoreError::InvalidBlockIndex(_))
            ),
            "expected header mutation at offset {offset} to fail structural validation"
        );
    }
    let mut extended = valid_bytes.to_vec();
    extended.push(0);
    let recomputed_ext = BlockDigestSidecar {
        index_sha256: sha256_hex(&extended),
        ..sidecar.clone()
    };
    assert!(matches!(
        VerifiedBlockSidecar::verify(Arc::from(extended), &recomputed_ext),
        Err(LakeStoreError::InvalidBlockIndex(_))
    ));
    let truncated = valid_bytes[..valid_bytes.len().saturating_sub(1)].to_vec();
    let recomputed_trunc = BlockDigestSidecar {
        index_sha256: sha256_hex(&truncated),
        ..sidecar.clone()
    };
    assert!(matches!(
        VerifiedBlockSidecar::verify(Arc::from(truncated), &recomputed_trunc),
        Err(LakeStoreError::InvalidBlockIndex(_))
    ));
}

#[test]
fn streaming_sidecar_hasher_matches_inline_oracle_and_refuses_tampering() {
    assert_hegel(128, |tc| {
        let block_shift = tc.draw(gs::integers::<u32>().min_value(0).max_value(2));
        let block_size = MIN_BLOCK_SIZE << block_shift;
        let payload_len = tc.draw(gs::integers::<usize>().min_value(0).max_value(20_000));
        let seed = tc.draw(gs::integers::<u8>());
        let raw = deterministic_bytes(payload_len, seed);
        let chunk_count = tc.draw(gs::integers::<usize>().min_value(1).max_value(12));

        let inline_oracle = BlockDigestIndex::from_bytes(&raw, block_size).expect("oracle");

        let mut streaming_inline = StreamingBlockHasher::new(block_size).expect("hasher");
        let mut streaming_sidecar = StreamingBlockHasher::new(block_size).expect("hasher");
        let mut offset = 0;
        for step in 0..chunk_count {
            let remaining = raw.len().saturating_sub(offset);
            let take = if step.saturating_add(1) == chunk_count {
                remaining
            } else {
                tc.draw(gs::integers::<usize>().min_value(0).max_value(remaining))
            };
            let slice = &raw[offset..offset.saturating_add(take)];
            streaming_inline.update(slice).expect("inline update");
            streaming_sidecar.update(slice).expect("sidecar update");
            offset = offset.saturating_add(take);
        }
        assert_eq!(offset, raw.len());
        assert_eq!(
            streaming_inline.finish_inline().expect("inline"),
            inline_oracle
        );

        let (sidecar, sidecar_bytes) = streaming_sidecar
            .finish_sidecar("segments/prop.blocks".to_owned())
            .expect("sidecar");
        assert_eq!(sidecar.block_size, inline_oracle.block_size);
        assert_eq!(sidecar.total_bytes, inline_oracle.total_bytes);
        assert_eq!(sidecar.whole_sha256, inline_oracle.whole_sha256);
        assert_eq!(
            sidecar.block_count,
            u64::try_from(inline_oracle.block_sha256s.len()).expect("count")
        );
        assert_eq!(
            sidecar_bytes.len(),
            BLOCK_SIDECAR_HEADER_BYTES
                .saturating_add(inline_oracle.block_sha256s.len().saturating_mul(32))
        );
        let verified = VerifiedBlockSidecar::verify(Arc::from(sidecar_bytes.as_slice()), &sidecar)
            .expect("valid sidecar");

        let block_usize = usize::try_from(block_size).expect("block usize");
        for (idx, chunk) in raw.chunks(block_usize).enumerate() {
            let block_idx = u64::try_from(idx).expect("block idx");
            assert_eq!(
                verified.block_digest_hex(block_idx).expect("hex"),
                inline_oracle.block_sha256s[idx]
            );
            verified
                .verify_block(block_idx, chunk)
                .expect("verify block");
        }

        assert_recomputed_header_tamper_refused(&sidecar_bytes, &sidecar);

        let flip_at = tc.draw(
            gs::integers::<usize>()
                .min_value(0)
                .max_value(sidecar_bytes.len().saturating_sub(1)),
        );
        let mut tampered_sidecar = sidecar_bytes;
        tampered_sidecar[flip_at] ^= 0x01;
        assert!(matches!(
            VerifiedBlockSidecar::verify(Arc::from(tampered_sidecar), &sidecar),
            Err(LakeStoreError::DigestMismatch { .. })
        ));
    });
}

#[test]
fn verified_bounds_reject_forged_bounds_and_prune_soundly() {
    use super::{BoundsPredicate, VerifiedBounds};

    let mut actual = BTreeMap::new();
    actual.insert(
        "amount".to_owned(),
        vec![
            Some(BoundScalar::Int(10)),
            None,
            Some(BoundScalar::Int(50)),
            Some(BoundScalar::Int(25)),
        ],
    );
    actual.insert("empty_col".to_owned(), vec![None, None, None, None]);

    let valid_declared = BTreeMap::from([(
        "amount".to_owned(),
        ColumnBounds {
            range: Some(ColumnRange {
                min: BoundScalar::Int(0),
                max: BoundScalar::Int(100),
            }),
            null_count: 1,
        },
    )]);
    let seg_sha = "a".repeat(64);
    let other_sha = "b".repeat(64);
    let schema_digest = [0x42_u8; 32];
    let other_schema = [0x99_u8; 32];
    let verified = VerifiedBounds::verify_against_columns(
        &seg_sha,
        schema_digest,
        &valid_declared,
        4,
        &actual,
    )
    .expect("valid bounds");
    assert_eq!(verified.segment_sha256(), seg_sha);
    assert_eq!(verified.schema_digest(), schema_digest);
    assert_eq!(verified.row_count(), 4);
    assert!(
        !verified
            .may_satisfy_for_segment(
                &seg_sha,
                schema_digest,
                "amount",
                &BoundsPredicate::Eq(BoundScalar::Int(5))
            )
            .expect("segment bound eq")
    );
    assert!(matches!(
        verified.may_satisfy_for_segment(
            &other_sha,
            schema_digest,
            "amount",
            &BoundsPredicate::Eq(BoundScalar::Int(25))
        ),
        Err(LakeStoreError::DigestMismatch { .. })
    ));
    assert!(matches!(
        verified.may_satisfy_for_segment(
            &seg_sha,
            other_schema,
            "amount",
            &BoundsPredicate::Eq(BoundScalar::Int(25))
        ),
        Err(LakeStoreError::DigestMismatch { .. })
    ));
    assert_eq!(
        verified.column("amount"),
        Some(&ColumnBounds {
            range: Some(ColumnRange {
                min: BoundScalar::Int(10),
                max: BoundScalar::Int(50),
            }),
            null_count: 1,
        })
    );

    assert!(
        !verified
            .may_satisfy("amount", &BoundsPredicate::Eq(BoundScalar::Int(5)))
            .expect("eq")
    );
    assert!(
        verified
            .may_satisfy("amount", &BoundsPredicate::Eq(BoundScalar::Int(25)))
            .expect("eq")
    );
    assert!(
        !verified
            .may_satisfy("amount", &BoundsPredicate::Lt(BoundScalar::Int(10)))
            .expect("lt")
    );
    assert!(
        verified
            .may_satisfy("amount", &BoundsPredicate::Le(BoundScalar::Int(10)))
            .expect("le")
    );
    assert!(
        !verified
            .may_satisfy("amount", &BoundsPredicate::Gt(BoundScalar::Int(50)))
            .expect("gt")
    );
    assert!(
        verified
            .may_satisfy("amount", &BoundsPredicate::Ge(BoundScalar::Int(50)))
            .expect("ge")
    );
    assert!(
        verified
            .may_satisfy("amount", &BoundsPredicate::IsNull)
            .expect("null")
    );
    assert!(
        verified
            .may_satisfy("amount", &BoundsPredicate::IsNotNull)
            .expect("not null")
    );
    assert!(
        verified
            .may_satisfy("empty_col", &BoundsPredicate::IsNull)
            .expect("null")
    );
    assert!(
        !verified
            .may_satisfy("empty_col", &BoundsPredicate::IsNotNull)
            .expect("not null")
    );
    assert!(
        !verified
            .may_satisfy("empty_col", &BoundsPredicate::Eq(BoundScalar::Int(0)))
            .expect("eq")
    );
    assert!(
        verified
            .may_satisfy("unknown_col", &BoundsPredicate::Eq(BoundScalar::Int(999)))
            .expect("fail-safe")
    );

    let forged_max = BTreeMap::from([(
        "amount".to_owned(),
        ColumnBounds {
            range: Some(ColumnRange {
                min: BoundScalar::Int(10),
                max: BoundScalar::Int(49),
            }),
            null_count: 1,
        },
    )]);
    assert!(matches!(
        VerifiedBounds::verify_against_columns(&seg_sha, schema_digest, &forged_max, 4, &actual),
        Err(LakeStoreError::InvalidManifest(_))
    ));

    let forged_nulls = BTreeMap::from([(
        "amount".to_owned(),
        ColumnBounds {
            range: Some(ColumnRange {
                min: BoundScalar::Int(10),
                max: BoundScalar::Int(50),
            }),
            null_count: 0,
        },
    )]);
    assert!(matches!(
        VerifiedBounds::verify_against_columns(
            &seg_sha,
            schema_digest,
            &forged_nulls,
            4,
            &actual
        ),
        Err(LakeStoreError::InvalidManifest(_))
    ));

    let missing_col = BTreeMap::from([(
        "ghost".to_owned(),
        ColumnBounds {
            range: None,
            null_count: 4,
        },
    )]);
    assert!(matches!(
        VerifiedBounds::verify_against_columns(&seg_sha, schema_digest, &missing_col, 4, &actual),
        Err(LakeStoreError::InvalidManifest(_))
    ));
}
