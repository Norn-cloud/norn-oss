//! Tests for lake segment manifests, CAS publication, pin-safe GC, and authenticated block cache.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test module helpers and assertions"
)]

use std::sync::Arc;

use object_store::memory::InMemory;
use object_store::{ObjectStore, ObjectStoreExt as _};

use super::{
    AuthenticatedRangeStore, BlockDigestIndex, CasManifestStore, DisposableBlockCache,
    LAKE_MANIFEST_FORMAT, LakeStoreError, MANIFEST_FILENAME, MIN_BLOCK_SIZE, ReaderPinRegistry,
    SegmentDescriptor, SegmentKind, SegmentManifest, SnapshotPin, sha256_hex,
};

const SCOPE: &str = "lake/org_demo/dev";

fn run_async<F>(fut: F)
where
    F: std::future::Future<Output = ()>,
{
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(fut);
}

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

async fn publish_segment_desc(
    cas: &CasManifestStore,
    segment_id: &str,
    kind: SegmentKind,
    path: &str,
    raw: &[u8],
    commit_seq: u64,
) -> SegmentDescriptor {
    let index = cas
        .publish_immutable_segment(path, raw, MIN_BLOCK_SIZE)
        .await
        .expect("publish segment");
    make_descriptor(segment_id, kind, path, index, commit_seq, None)
}

#[test]
fn cas_manifest_writers_conflict_on_genesis_and_update() {
    run_async(async {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let cas = CasManifestStore::new(store, SCOPE).expect("cas");
        assert!(
            cas.load_manifest().await.expect("load").is_none(),
            "fresh prefix must have no manifest"
        );

        let seg_a = publish_segment_desc(
            &cas,
            "seg-a",
            SegmentKind::Parquet,
            "segments/a.parquet",
            &deterministic_bytes(5_000, 1),
            10,
        )
        .await;
        let gen1 = make_manifest(1, None, 10, vec![seg_a], Vec::new());
        let loaded_gen1 = cas
            .advance_manifest(None, gen1.clone())
            .await
            .expect("gen1 writer A wins");
        assert!(
            matches!(
                cas.advance_manifest(None, gen1).await,
                Err(LakeStoreError::ManifestConflict(_))
            ),
            "second genesis writer must fail with ManifestConflict"
        );

        let reader_a = cas.load_manifest().await.expect("load a").expect("gen1");
        let reader_b = cas.load_manifest().await.expect("load b").expect("gen1");
        assert_eq!(reader_a.sha256, loaded_gen1.sha256);

        let seg_b = publish_segment_desc(
            &cas,
            "seg-b",
            SegmentKind::Vortex,
            "segments/b.vortex",
            &deterministic_bytes(4_500, 2),
            20,
        )
        .await;
        let gen2_winner = make_manifest(2, Some(reader_a.sha256.clone()), 20, vec![seg_b], vec![]);
        let winner = cas
            .advance_manifest(Some(&reader_a), gen2_winner.clone())
            .await
            .expect("writer A wins gen2");

        let seg_c = publish_segment_desc(
            &cas,
            "seg-c",
            SegmentKind::SearchSegment,
            "segments/c.search",
            &deterministic_bytes(4_200, 3),
            21,
        )
        .await;
        let gen2_loser = make_manifest(2, Some(reader_b.sha256.clone()), 21, vec![seg_c], vec![]);
        assert!(
            matches!(
                cas.advance_manifest(Some(&reader_b), gen2_loser).await,
                Err(LakeStoreError::ManifestConflict(_))
            ),
            "stale CAS writer must fail with ManifestConflict"
        );

        let current = cas.load_manifest().await.expect("reload").expect("gen2");
        assert_eq!(current.manifest, gen2_winner);
        assert_eq!(current.sha256, winner.sha256);
    });
}

#[test]
fn crash_before_manifest_publish_is_invisible_and_retry_is_idempotent() {
    run_async(async {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let cas = CasManifestStore::new(store, SCOPE).expect("cas");

        let seg1 = publish_segment_desc(
            &cas,
            "seg-1",
            SegmentKind::Parquet,
            "segments/v1.parquet",
            &deterministic_bytes(6_000, 11),
            1,
        )
        .await;
        let gen1 = cas
            .advance_manifest(None, make_manifest(1, None, 1, vec![seg1], Vec::new()))
            .await
            .expect("gen1");

        // Crash simulation: publish segment object for v2, but do NOT advance manifest.
        let bytes_v2 = deterministic_bytes(9_000, 22);
        let idx_v2_first = cas
            .publish_immutable_segment("segments/v2.parquet", &bytes_v2, MIN_BLOCK_SIZE)
            .await
            .expect("publish v2 before crash");

        let visible = cas.load_manifest().await.expect("load").expect("gen1");
        assert_eq!(visible.manifest.generation, 1);
        assert_eq!(visible.manifest.segments.len(), 1);

        // Retry with identical bytes succeeds idempotently.
        let idx_v2_retry = cas
            .publish_immutable_segment("segments/v2.parquet", &bytes_v2, MIN_BLOCK_SIZE)
            .await
            .expect("idempotent retry");
        assert_eq!(idx_v2_retry, idx_v2_first);

        // Retry with different bytes at the same immutable path fails closed.
        let conflicting = deterministic_bytes(9_000, 99);
        assert!(
            matches!(
                cas.publish_immutable_segment("segments/v2.parquet", &conflicting, MIN_BLOCK_SIZE)
                    .await,
                Err(LakeStoreError::DigestMismatch { .. })
            ),
            "mismatched immutable retry must fail with DigestMismatch"
        );

        let seg2 = make_descriptor(
            "seg-2",
            SegmentKind::Parquet,
            "segments/v2.parquet",
            idx_v2_retry,
            2,
            None,
        );
        let gen2 = cas
            .advance_manifest(
                Some(&gen1),
                make_manifest(
                    2,
                    Some(gen1.sha256.clone()),
                    2,
                    vec![seg2],
                    vec!["seg-1".to_owned()],
                ),
            )
            .await
            .expect("advance after retry");
        assert_eq!(gen2.manifest.generation, 2);
    });
}

#[test]
fn corrupt_remote_bytes_fail_closed_and_are_not_cached() {
    run_async(async {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let cas = CasManifestStore::new(Arc::clone(&store), SCOPE).expect("cas");
        let raw = deterministic_bytes(10_000, 42);
        let desc = publish_segment_desc(
            &cas,
            "seg-tamper",
            SegmentKind::Parquet,
            "segments/tamper.parquet",
            &raw,
            5,
        )
        .await;

        let mut tampered = raw;
        tampered[5_000] ^= 0xFF;
        let obj_path = cas.scoped_path("segments/tamper.parquet").expect("path");
        store
            .put(&obj_path, tampered.into())
            .await
            .expect("overwrite remote");

        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Arc::new(
            DisposableBlockCache::new(Some(dir.path().to_path_buf()), 65_536).expect("cache"),
        );
        let reader = AuthenticatedRangeStore::with_scope_prefix(store, SCOPE, Arc::clone(&cache))
            .expect("reader");

        assert!(
            matches!(
                reader.read_verified_range(&desc, 1_000, 9_500).await,
                Err(LakeStoreError::DigestMismatch { .. })
            ),
            "tampered remote block must fail with DigestMismatch"
        );
        assert_eq!(reader.stats().cached_bytes, 0);
        assert_eq!(reader.stats().remote_gets, 1);
        let blk1_path = cache
            .block_file_path(&desc.index.whole_sha256, 1, &desc.index.block_sha256s[1])
            .expect("path")
            .expect("disk path");
        assert!(
            !blk1_path.exists(),
            "corrupted remote block must not be written to local disk cache"
        );
    });
}

#[test]
fn corrupt_local_disk_cache_is_discarded_and_healed_from_remote() {
    run_async(async {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let cas = CasManifestStore::new(Arc::clone(&store), SCOPE).expect("cas");
        let raw = deterministic_bytes(10_000, 7);
        let desc = publish_segment_desc(
            &cas,
            "seg-heal",
            SegmentKind::Parquet,
            "segments/heal.parquet",
            &raw,
            3,
        )
        .await;

        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Arc::new(
            DisposableBlockCache::new(Some(dir.path().to_path_buf()), 65_536).expect("cache"),
        );
        let reader = AuthenticatedRangeStore::with_scope_prefix(store, SCOPE, Arc::clone(&cache))
            .expect("reader");

        assert_eq!(
            reader
                .read_verified_range(&desc, 0, 10_000)
                .await
                .expect("cold read"),
            raw
        );
        assert_eq!(reader.stats().remote_gets, 1);

        let blk1 = cache
            .block_file_path(&desc.index.whole_sha256, 1, &desc.index.block_sha256s[1])
            .expect("path")
            .expect("disk path");
        let mut disk_bytes = std::fs::read(&blk1).expect("read cached block");
        disk_bytes[123] ^= 0x55;
        std::fs::write(&blk1, &disk_bytes).expect("corrupt cached block");

        let healed = reader
            .read_verified_range(&desc, 4_096, 8_192)
            .await
            .expect("heal from remote");
        assert_eq!(healed, raw[4_096..8_192]);
        assert_eq!(reader.stats().corrupt_rejections, 1);
        assert_eq!(reader.stats().remote_gets, 2);

        let warm = reader
            .read_verified_range(&desc, 4_096, 8_192)
            .await
            .expect("warm read after heal");
        assert_eq!(warm, raw[4_096..8_192]);
        assert_eq!(reader.stats().remote_gets, 2);
        assert!(
            reader.stats().hits >= 1,
            "healed block must be served from cache"
        );
    });
}

#[test]
fn cold_restart_wipe_and_warm_cache_hit_counters() {
    run_async(async {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let cas = CasManifestStore::new(Arc::clone(&store), SCOPE).expect("cas");
        let raw = deterministic_bytes(11_000, 19);
        let desc = publish_segment_desc(
            &cas,
            "seg-restart",
            SegmentKind::Parquet,
            "segments/restart.parquet",
            &raw,
            4,
        )
        .await;

        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Arc::new(
            DisposableBlockCache::new(Some(dir.path().to_path_buf()), 65_536).expect("cache"),
        );
        let reader = AuthenticatedRangeStore::with_scope_prefix(
            Arc::clone(&store),
            SCOPE,
            Arc::clone(&cache),
        )
        .expect("reader");

        let cold = reader
            .read_verified_range(&desc, 500, 9_500)
            .await
            .expect("cold read");
        assert_eq!(cold, raw[500..9_500]);
        assert_eq!(reader.stats().remote_gets, 1);

        let warm = reader
            .read_verified_range(&desc, 1_000, 9_000)
            .await
            .expect("warm read");
        assert_eq!(warm, raw[1_000..9_000]);
        assert_eq!(reader.stats().remote_gets, 1);
        assert_eq!(reader.stats().hits, 3);

        cache.wipe().expect("wipe");
        assert_eq!(cache.stats().cached_bytes, 0);

        let fresh_cache = Arc::new(
            DisposableBlockCache::new(Some(dir.path().to_path_buf()), 65_536).expect("fresh cache"),
        );
        let fresh_reader = AuthenticatedRangeStore::with_scope_prefix(store, SCOPE, fresh_cache)
            .expect("fresh reader");

        let after_restart = fresh_reader
            .read_verified_range(&desc, 500, 9_500)
            .await
            .expect("cold restart read");
        assert_eq!(after_restart, cold);
        assert_eq!(fresh_reader.stats().remote_gets, 1);
    });
}

#[test]
fn lru_eviction_strictly_respects_max_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let budget = u64::from(MIN_BLOCK_SIZE).checked_mul(2).expect("budget");
    let cache =
        DisposableBlockCache::new(Some(dir.path().to_path_buf()), budget).expect("disk cache");

    let payload = deterministic_bytes(12_288, 33);
    let idx = BlockDigestIndex::from_bytes(&payload, MIN_BLOCK_SIZE).expect("index");
    let (b0, b1, b2) = (
        &payload[0..4_096],
        &payload[4_096..8_192],
        &payload[8_192..12_288],
    );

    cache.put(&idx.whole_sha256, 0, b0).expect("put 0");
    cache.put(&idx.whole_sha256, 1, b1).expect("put 1");
    assert_eq!(cache.stats().cached_bytes, budget);
    assert_eq!(cache.stats().evictions, 0);

    // Touch block 0 so block 1 becomes least recently used.
    assert_eq!(
        cache
            .get(&idx.whole_sha256, 0, &idx.block_sha256s[0])
            .expect("get 0")
            .as_deref(),
        Some(b0)
    );

    cache.put(&idx.whole_sha256, 2, b2).expect("put 2");
    assert_eq!(cache.stats().cached_bytes, budget);
    assert_eq!(cache.stats().evictions, 1);
    assert!(
        cache
            .get(&idx.whole_sha256, 1, &idx.block_sha256s[1])
            .expect("get 1")
            .is_none(),
        "LRU block 1 must be evicted"
    );
    let blk1_path = cache
        .block_file_path(&idx.whole_sha256, 1, &idx.block_sha256s[1])
        .expect("path")
        .expect("disk path");
    assert!(!blk1_path.exists(), "evicted disk file must be deleted");
    assert_eq!(
        cache
            .get(&idx.whole_sha256, 0, &idx.block_sha256s[0])
            .expect("get 0 again")
            .as_deref(),
        Some(b0)
    );
    assert_eq!(
        cache
            .get(&idx.whole_sha256, 2, &idx.block_sha256s[2])
            .expect("get 2")
            .as_deref(),
        Some(b2)
    );
}

async fn seed_three_segments(
    cas: &CasManifestStore,
) -> (SegmentDescriptor, SegmentDescriptor, SegmentDescriptor) {
    let s1 = publish_segment_desc(
        cas,
        "seg-1",
        SegmentKind::Parquet,
        "segments/s1.parquet",
        &deterministic_bytes(4_096, 1),
        1,
    )
    .await;
    let s2 = publish_segment_desc(
        cas,
        "seg-2",
        SegmentKind::Parquet,
        "segments/s2.parquet",
        &deterministic_bytes(4_096, 2),
        2,
    )
    .await;
    let s3 = publish_segment_desc(
        cas,
        "seg-3",
        SegmentKind::SearchSegment,
        "segments/s3.parquet",
        &deterministic_bytes(4_096, 3),
        3,
    )
    .await;
    (s1, s2, s3)
}

#[test]
fn reader_pin_registry_protects_gc_until_guard_drops() {
    run_async(async {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let cas = CasManifestStore::new(Arc::clone(&store), SCOPE).expect("cas");
        let pins = ReaderPinRegistry::new();
        let (seg1, seg2, seg3) = seed_three_segments(&cas).await;
        let mut seg1_superseded = seg1.clone();
        seg1_superseded.superseded_by = Some(2);

        let gen1 = cas
            .advance_manifest(None, make_manifest(1, None, 1, vec![seg1], Vec::new()))
            .await
            .expect("gen1");
        let guard = pins.pin(gen1.manifest.generation);
        assert_eq!(pins.oldest_pinned_generation(), Some(1));

        let gen2 = cas
            .advance_manifest(
                Some(&gen1),
                make_manifest(
                    2,
                    Some(gen1.sha256.clone()),
                    2,
                    vec![seg2.clone()],
                    vec!["seg-1".to_owned()],
                ),
            )
            .await
            .expect("gen2");
        let gen3 = cas
            .advance_manifest(
                Some(&gen2),
                make_manifest(
                    3,
                    Some(gen2.sha256.clone()),
                    3,
                    vec![seg2.clone(), seg3],
                    vec!["seg-1".to_owned()],
                ),
            )
            .await
            .expect("gen3");

        let candidates = vec![seg1_superseded, seg2];
        let blocked = cas
            .gc_unreferenced_segments(&gen3.manifest, pins.oldest_pinned_generation(), &candidates)
            .await
            .expect("gc while pinned");
        assert!(blocked.is_empty(), "active reader pin must protect seg-1");
        let s1_path = cas.scoped_path("segments/s1.parquet").expect("s1 path");
        assert!(store.head(&s1_path).await.is_ok(), "seg-1 must exist");

        drop(guard);
        assert_eq!(pins.oldest_pinned_generation(), None);

        let reclaimed = cas
            .gc_unreferenced_segments(&gen3.manifest, pins.oldest_pinned_generation(), &candidates)
            .await
            .expect("gc after unpin");
        assert_eq!(reclaimed, vec!["seg-1".to_owned()]);
        assert!(matches!(
            store.head(&s1_path).await,
            Err(object_store::Error::NotFound { .. })
        ));
        let s2_path = cas.scoped_path("segments/s2.parquet").expect("s2 path");
        assert!(store.head(&s2_path).await.is_ok(), "seg-2 must remain");
    });
}

#[test]
fn multi_block_unaligned_boundaries_empty_and_oob_ranges() {
    run_async(async {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let cas = CasManifestStore::new(Arc::clone(&store), SCOPE).expect("cas");
        let raw = deterministic_bytes(10_000, 55);
        let desc = publish_segment_desc(
            &cas,
            "seg-multi",
            SegmentKind::Parquet,
            "segments/multi.parquet",
            &raw,
            7,
        )
        .await;
        assert_eq!(desc.index.block_sha256s.len(), 3);

        let cache = Arc::new(DisposableBlockCache::new(None, 65_536).expect("mem cache"));
        let reader =
            AuthenticatedRangeStore::with_scope_prefix(store, SCOPE, cache).expect("reader");

        let empty = reader
            .read_verified_range(&desc, 4_096, 4_096)
            .await
            .expect("empty range");
        assert!(empty.is_empty(), "empty range must return empty vec");
        assert_eq!(reader.stats().remote_gets, 0);

        for (start, end) in [(9_000, 10_001), (5_000, 4_999), (10_001, 10_001)] {
            assert!(matches!(
                reader.read_verified_range(&desc, start, end).await,
                Err(LakeStoreError::InvalidRange { .. })
            ));
        }

        let mid = reader
            .read_verified_range(&desc, 4_096, 8_192)
            .await
            .expect("exact block 1");
        assert_eq!(mid, raw[4_096..8_192]);
        assert_eq!(reader.stats().remote_gets, 1);

        // Block 1 is warm; blocks 0 and 2 are fetched separately without refetching block 1.
        let unaligned = reader
            .read_verified_range(&desc, 3_000, 9_500)
            .await
            .expect("unaligned multi-block");
        assert_eq!(unaligned, raw[3_000..9_500]);
        assert_eq!(reader.stats().remote_gets, 3);
        assert_eq!(reader.stats().hits, 1);

        assert_eq!(
            reader
                .read_verified_range(&desc, 0, 4_096)
                .await
                .expect("b0"),
            raw[0..4_096]
        );
        assert_eq!(
            reader
                .read_verified_range(&desc, 8_192, 10_000)
                .await
                .expect("short final block"),
            raw[8_192..10_000]
        );
        assert_eq!(reader.stats().remote_gets, 3);
    });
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
    run_async(async {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let cas = CasManifestStore::new(Arc::clone(&store), SCOPE).expect("cas");
        let payload = deterministic_bytes(64, 9);
        assert!(matches!(
            cas.publish_immutable_segment(MANIFEST_FILENAME, &payload, MIN_BLOCK_SIZE)
                .await,
            Err(LakeStoreError::InvalidPath { .. })
        ));

        let seg1 = publish_segment_desc(
            &cas,
            "seg-1",
            SegmentKind::Parquet,
            "segments/s1.parquet",
            &payload,
            1,
        )
        .await;
        let gen1 = cas
            .advance_manifest(None, make_manifest(1, None, 1, vec![seg1.clone()], vec![]))
            .await
            .expect("gen1");

        let mut manifest_target = seg1.clone();
        manifest_target.segment_id = "seg-manifest".to_owned();
        manifest_target.object_path = MANIFEST_FILENAME.to_owned();
        manifest_target.superseded_by = Some(1);
        assert!(matches!(
            cas.gc_unreferenced_segments(&gen1.manifest, Some(1), &[manifest_target])
                .await,
            Err(LakeStoreError::InvalidPath { .. })
        ));

        let mut zero_superseded = seg1;
        zero_superseded.segment_id = "seg-zero".to_owned();
        zero_superseded.object_path = "segments/s0.parquet".to_owned();
        zero_superseded.superseded_by = Some(0);
        assert!(matches!(
            cas.gc_unreferenced_segments(&gen1.manifest, Some(1), &[zero_superseded])
                .await,
            Err(LakeStoreError::InvalidManifest(_))
        ));
    });
}
