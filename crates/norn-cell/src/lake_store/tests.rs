#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test module helpers and assertions"
)]

use super::{
    BlockDigestIndex, LAKE_MANIFEST_FORMAT, LakeStoreError, MANIFEST_FILENAME, MIN_BLOCK_SIZE,
    ReaderPinRegistry, SegmentDescriptor, SegmentKind, SegmentManifest, SnapshotPin, sha256_hex,
};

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
        index,
        row_count: 100,
        created_at_commit_seq: commit_seq,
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
                idx,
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
