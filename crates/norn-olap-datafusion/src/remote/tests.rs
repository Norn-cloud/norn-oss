#![doc = " Integration and unit tests for serverless remote lake analytics,"]
#![doc = " authenticated range-read caching, CAS manifest advances, and elastic fan-out."]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test module helpers and assertions"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use datafusion::arrow::array::{ArrayRef, BooleanArray, Int64Array, StringArray, UInt64Array};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::object_store::local::LocalFileSystem;
use datafusion::object_store::memory::InMemory;
use datafusion::object_store::path::Path as ObjectPath;
use datafusion::object_store::{
    Error as ObjectStoreError, ObjectStore, ObjectStoreExt as _, PutMode, PutOptions, PutPayload,
};
use datafusion::prelude::{ParquetReadOptions, SessionConfig, SessionContext};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use tempfile::TempDir;

use crate::arrow_conv::{i64_at, text_at};

use super::{
    AggValue, AsOfQuerySpec, AuthenticatedLakeStore, DEFAULT_BLOCK_SIZE, DecomposableAgg,
    FanOutAggQuery, FanOutCoordinator, PartialAggregate, RemoteIoSnapshot, RemoteIoTelemetry,
    RemoteLakeError, RemoteLakeExecutor, RemoteLakeManifest, RemoteQueryBudget, RemoteSegment,
    RemoteSnapshotPin, VerifiedRangeCache, advance_manifest, build_as_of_sql, load_manifest,
    merge_partials, publish_parquet_segment,
};

const TEST_CACHE_BYTES: u64 = 4 * 1024 * 1024;
const SMALL_CACHE_BYTES: u64 = 1024 * 1024;

fn test_snapshot(frontier_commit_seq: u64) -> RemoteSnapshotPin {
    RemoteSnapshotPin {
        org_id: "org-alpha".to_owned(),
        environment_id: "env-prod".to_owned(),
        world: "main".to_owned(),
        frontier_commit_seq,
        definitions_version: 3,
        model_hash: "a".repeat(64),
        policy_hash: "b".repeat(64),
    }
}

fn versioned_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("object_id", DataType::Utf8, false),
        Field::new("commit_seq", DataType::UInt64, false),
        Field::new("is_deleted", DataType::Boolean, false),
        Field::new("region", DataType::Utf8, false),
        Field::new("status", DataType::Utf8, false),
        Field::new("amount", DataType::Int64, false),
    ]))
}

struct VersionedRow {
    object_id: &'static str,
    commit_seq: u64,
    is_deleted: bool,
    region: &'static str,
    status: &'static str,
    amount: i64,
}

fn encode_versioned_parquet(rows: &[VersionedRow]) -> Vec<u8> {
    let schema = versioned_schema();
    let arrays: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.object_id),
        )),
        Arc::new(UInt64Array::from_iter_values(
            rows.iter().map(|r| r.commit_seq),
        )),
        Arc::new(BooleanArray::from(
            rows.iter().map(|r| r.is_deleted).collect::<Vec<_>>(),
        )),
        Arc::new(StringArray::from_iter_values(rows.iter().map(|r| r.region))),
        Arc::new(StringArray::from_iter_values(rows.iter().map(|r| r.status))),
        Arc::new(Int64Array::from_iter_values(rows.iter().map(|r| r.amount))),
    ];
    let batch = RecordBatch::try_new(Arc::clone(&schema), arrays).expect("valid batch");
    encode_parquet_batches(&schema, &[batch], Compression::UNCOMPRESSED, 64)
}

fn encode_parquet_batches(
    schema: &SchemaRef,
    batches: &[RecordBatch],
    compression: Compression,
    max_row_group_rows: usize,
) -> Vec<u8> {
    let props = WriterProperties::builder()
        .set_compression(compression)
        .set_max_row_group_row_count(Some(max_row_group_rows))
        .build();
    let mut writer =
        ArrowWriter::try_new(Vec::new(), Arc::clone(schema), Some(props)).expect("parquet writer");
    for batch in batches {
        writer.write(batch).expect("write batch");
    }
    writer.into_inner().expect("finish parquet")
}

fn decode_region_summary(batches: &[RecordBatch]) -> Vec<(String, i64, i64)> {
    let mut rows = Vec::new();
    for batch in batches {
        let region_col = batch.column_by_name("region").expect("region column");
        let cnt_col = batch.column_by_name("cnt").expect("cnt column");
        let total_col = batch.column_by_name("total").expect("total column");
        for row in 0..batch.num_rows() {
            rows.push((
                text_at(region_col.as_ref(), row).expect("region text"),
                i64_at(cnt_col.as_ref(), row).expect("cnt i64"),
                i64_at(total_col.as_ref(), row).expect("total i64"),
            ));
        }
    }
    rows
}

fn decode_single_i64(batches: &[RecordBatch], col_name: &str) -> i64 {
    let batch = batches.first().expect("at least one batch");
    let col = batch.column_by_name(col_name).expect("named column");
    i64_at(col.as_ref(), 0).expect("i64 value")
}

fn decode_grouped_i64(
    batches: &[RecordBatch],
    key_col: &str,
    val_col: &str,
) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new();
    for batch in batches {
        let keys = batch.column_by_name(key_col).expect("key column");
        let vals = batch.column_by_name(val_col).expect("val column");
        for row in 0..batch.num_rows() {
            let key = text_at(keys.as_ref(), row).expect("key text");
            let val = i64_at(vals.as_ref(), row).expect("val i64");
            out.insert(key, val);
        }
    }
    out
}

fn build_wide_telemetry_parquet(num_rows: u64, row_group_rows: usize) -> Vec<u8> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("region", DataType::Utf8, false),
        Field::new("metric", DataType::Int64, false),
        Field::new("blob_payload", DataType::Utf8, false),
    ]));
    let mut ids = Vec::new();
    let mut regions = Vec::new();
    let mut metrics = Vec::new();
    let mut payloads = Vec::new();
    for idx in 0..num_rows {
        let id = i64::try_from(idx.saturating_add(1)).expect("fits i64");
        ids.push(id);
        regions.push(if idx.checked_rem(2) == Some(0) {
            "us"
        } else {
            "eu"
        });
        metrics.push(id.saturating_mul(10));
        payloads.push(format!("payload-{idx:06}-{}", "x".repeat(240)));
    }
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(Int64Array::from(ids)),
            Arc::new(StringArray::from(regions)),
            Arc::new(Int64Array::from(metrics)),
            Arc::new(StringArray::from(payloads)),
        ],
    )
    .expect("wide batch");
    encode_parquet_batches(&schema, &[batch], Compression::UNCOMPRESSED, row_group_rows)
}

fn as_of_fixture_segments() -> (Vec<u8>, Vec<u8>) {
    let seg1 = encode_versioned_parquet(&[
        VersionedRow {
            object_id: "obj-1",
            commit_seq: 1,
            is_deleted: false,
            region: "us",
            status: "open",
            amount: 100,
        },
        VersionedRow {
            object_id: "obj-2",
            commit_seq: 1,
            is_deleted: false,
            region: "us",
            status: "open",
            amount: 200,
        },
        VersionedRow {
            object_id: "obj-3",
            commit_seq: 2,
            is_deleted: false,
            region: "eu",
            status: "open",
            amount: 300,
        },
        VersionedRow {
            object_id: "obj-4",
            commit_seq: 2,
            is_deleted: false,
            region: "eu",
            status: "open",
            amount: 400,
        },
    ]);
    let seg2 = encode_versioned_parquet(&[
        VersionedRow {
            object_id: "obj-1",
            commit_seq: 3,
            is_deleted: false,
            region: "us",
            status: "closed",
            amount: 150,
        },
        VersionedRow {
            object_id: "obj-3",
            commit_seq: 4,
            is_deleted: true,
            region: "eu",
            status: "open",
            amount: 300,
        },
        VersionedRow {
            object_id: "obj-5",
            commit_seq: 4,
            is_deleted: false,
            region: "eu",
            status: "open",
            amount: 500,
        },
        VersionedRow {
            object_id: "obj-2",
            commit_seq: 5,
            is_deleted: false,
            region: "us",
            status: "closed",
            amount: 999,
        },
    ]);
    (seg1, seg2)
}

async fn publish_fanout_fixture(
    store: &Arc<dyn ObjectStore>,
) -> (RemoteLakeManifest, Vec<RemoteSegment>) {
    let seg_inputs = [
        ("seg-001", "north", &[10_i64, 25, 40][..]),
        ("seg-002", "south", &[5_i64, 30][..]),
        ("seg-003", "north", &[15_i64, 50][..]),
        ("seg-004", "south", &[2_i64, 98, 100][..]),
    ];
    let mut segments = Vec::new();
    for (idx, (seg_id, region, amounts)) in seg_inputs.iter().enumerate() {
        let base_seq = u64::try_from(idx.saturating_mul(10).saturating_add(1)).expect("seq");
        let rows: Vec<VersionedRow> = amounts
            .iter()
            .enumerate()
            .map(|(j, &amount)| VersionedRow {
                object_id: seg_id,
                commit_seq: base_seq.saturating_add(u64::try_from(j).expect("j")),
                is_deleted: false,
                region,
                status: "open",
                amount,
            })
            .collect();
        let bytes = encode_versioned_parquet(&rows);
        let seg = publish_parquet_segment(
            store,
            "lake/fanout",
            seg_id,
            bytes,
            u64::try_from(rows.len()).expect("rows"),
            (base_seq, base_seq.saturating_add(9)),
            4096,
        )
        .await
        .expect("publish segment");
        segments.push(seg);
    }
    let manifest = RemoteLakeManifest::initial(test_snapshot(100), segments.clone());
    (manifest, segments)
}

#[tokio::test]
async fn local_vs_remote_as_of_parity() {
    let (seg1_bytes, seg2_bytes) = as_of_fixture_segments();
    let local_dir = TempDir::new().expect("temp dir");
    std::fs::write(local_dir.path().join("seg-001.parquet"), &seg1_bytes).expect("write seg1");
    std::fs::write(local_dir.path().join("seg-002.parquet"), &seg2_bytes).expect("write seg2");

    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let seg1 = publish_parquet_segment(&store, "lake/v1", "seg-001", seg1_bytes, 4, (1, 2), 4096)
        .await
        .expect("publish seg1");
    let seg2 = publish_parquet_segment(&store, "lake/v1", "seg-002", seg2_bytes, 4, (3, 5), 4096)
        .await
        .expect("publish seg2");
    let manifest = RemoteLakeManifest::initial(test_snapshot(4), vec![seg1, seg2]);
    let _loaded = advance_manifest(&store, "lake/v1", None, &manifest)
        .await
        .expect("publish manifest");

    let spec = AsOfQuerySpec {
        table_name: "orders".to_owned(),
        object_id_column: "object_id".to_owned(),
        commit_seq_column: "commit_seq".to_owned(),
        tombstone_column: Some("is_deleted".to_owned()),
        tie_breaker_column: None,
        select_sql: "region, CAST(COUNT(*) AS BIGINT) AS cnt, CAST(SUM(amount) AS BIGINT) AS total"
            .to_owned(),
        where_sql: Some("status = 'open'".to_owned()),
        group_by_sql: Some("region".to_owned()),
        order_by_sql: Some("region ASC".to_owned()),
    };

    let sql = build_as_of_sql(&spec, 4).expect("as-of sql");
    let mut local_cfg = SessionConfig::new().with_target_partitions(1);
    local_cfg
        .options_mut()
        .execution
        .parquet
        .schema_force_view_types = false;
    let local_ctx = SessionContext::new_with_config(local_cfg);
    let local_path = format!("{}/", local_dir.path().to_str().expect("utf8 path"));
    local_ctx
        .register_parquet("orders", local_path, ParquetReadOptions::default())
        .await
        .expect("register local parquet");
    let local_batches = local_ctx
        .sql(&sql)
        .await
        .expect("plan local")
        .collect()
        .await
        .expect("collect local");
    let local_rows = decode_region_summary(&local_batches);

    let cache = Arc::new(VerifiedRangeCache::new_in_memory(TEST_CACHE_BYTES));
    let executor =
        RemoteLakeExecutor::new(store, cache, RemoteQueryBudget::default()).expect("executor");
    let remote = executor
        .query_as_of_telemetry(&manifest, &spec)
        .await
        .expect("remote query");
    let remote_rows = decode_region_summary(&remote.batches);

    assert_eq!(local_rows, remote_rows);
    assert_eq!(
        remote_rows,
        vec![("eu".to_owned(), 2, 900), ("us".to_owned(), 1, 200)]
    );
}

#[tokio::test]
async fn range_read_projection_and_warm_cache_telemetry() {
    let parquet_bytes = build_wide_telemetry_parquet(400, 50);
    let total_file_bytes = u64::try_from(parquet_bytes.len()).expect("len fits u64");
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let seg = publish_parquet_segment(
        &store,
        "lake/range",
        "wide-001",
        parquet_bytes,
        400,
        (1, 400),
        4096,
    )
    .await
    .expect("publish wide segment");
    let manifest = RemoteLakeManifest::initial(test_snapshot(400), vec![seg]);

    let cache = Arc::new(VerifiedRangeCache::new_in_memory(TEST_CACHE_BYTES));
    let executor =
        RemoteLakeExecutor::new(store, cache, RemoteQueryBudget::default()).expect("executor");
    let sql = "SELECT CAST(COUNT(*) AS BIGINT) AS cnt, CAST(SUM(metric) AS BIGINT) AS total \
               FROM telemetry WHERE metric > 0";

    let cold = executor
        .execute_sql(&manifest, "telemetry", sql)
        .await
        .expect("cold query");
    assert_eq!(decode_single_i64(&cold.batches, "cnt"), 400);
    assert_eq!(decode_single_i64(&cold.batches, "total"), 802_000);
    assert!(
        cold.telemetry.get_requests > 0,
        "cold run must fetch from remote object store"
    );
    assert!(
        cold.telemetry.bytes_fetched < total_file_bytes.checked_div(2).unwrap_or(total_file_bytes),
        "projected range read fetched {} bytes out of {total_file_bytes} total bytes",
        cold.telemetry.bytes_fetched
    );

    let warm = executor
        .execute_sql(&manifest, "telemetry", sql)
        .await
        .expect("warm query");
    assert_eq!(decode_single_i64(&warm.batches, "cnt"), 400);
    assert_eq!(decode_single_i64(&warm.batches, "total"), 802_000);
    assert_eq!(warm.telemetry.get_requests, 0);
    assert_eq!(warm.telemetry.bytes_fetched, 0);
    assert!(
        warm.telemetry.cache_hits > 0,
        "warm run must serve blocks from cache"
    );
    assert!(
        warm.telemetry.bytes_from_cache > 0,
        "warm run must count cached bytes"
    );
}

#[tokio::test]
async fn cold_restart_after_cache_wipe_in_memory_and_local_fs() {
    let sample_bytes = build_wide_telemetry_parquet(100, 25);
    let lake_dir = TempDir::new().expect("lake dir");
    let cache_dir = TempDir::new().expect("cache dir");
    let stores: Vec<Arc<dyn ObjectStore>> = vec![
        Arc::new(InMemory::new()),
        Arc::new(LocalFileSystem::new_with_prefix(lake_dir.path()).expect("local fs store")),
    ];
    let sql = "SELECT CAST(COUNT(*) AS BIGINT) AS cnt, CAST(SUM(metric) AS BIGINT) AS total \
               FROM metrics";

    for (idx, store) in stores.into_iter().enumerate() {
        let seg = publish_parquet_segment(
            &store,
            "lake/restart",
            "seg-001",
            sample_bytes.clone(),
            100,
            (1, 100),
            DEFAULT_BLOCK_SIZE,
        )
        .await
        .expect("publish segment");
        let manifest = RemoteLakeManifest::initial(test_snapshot(100), vec![seg]);
        let cache = Arc::new(
            VerifiedRangeCache::new_local_dir(
                cache_dir.path().join(format!("c-{idx}")),
                TEST_CACHE_BYTES,
            )
            .expect("disk cache"),
        );
        let exec_before = RemoteLakeExecutor::new(
            Arc::clone(&store),
            Arc::clone(&cache),
            RemoteQueryBudget::default(),
        )
        .expect("executor before");
        let before = exec_before
            .execute_sql(&manifest, "metrics", sql)
            .await
            .expect("query before wipe");
        assert!(cache.entry_count() > 0, "cache should populate blocks");

        cache.wipe().expect("wipe cache");
        assert_eq!(cache.entry_count(), 0);
        assert_eq!(cache.cached_bytes(), 0);

        let exec_after = RemoteLakeExecutor::new(store, cache, RemoteQueryBudget::default())
            .expect("exec after");
        let after = exec_after
            .execute_sql(&manifest, "metrics", sql)
            .await
            .expect("query after cold restart");

        assert_eq!(
            decode_single_i64(&before.batches, "cnt"),
            decode_single_i64(&after.batches, "cnt")
        );
        assert_eq!(
            decode_single_i64(&before.batches, "total"),
            decode_single_i64(&after.batches, "total")
        );
        assert!(
            after.telemetry.get_requests > 0,
            "cold restart must re-fetch from remote store after cache wipe"
        );
    }
}

#[tokio::test]
async fn corrupt_range_is_refused_and_counted() {
    let raw = build_wide_telemetry_parquet(80, 40);
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let seg = publish_parquet_segment(
        &store,
        "lake/corrupt",
        "seg-001",
        raw.clone(),
        80,
        (1, 80),
        4096,
    )
    .await
    .expect("publish segment");
    let manifest = RemoteLakeManifest::initial(test_snapshot(80), vec![seg.clone()]);

    let mut tampered = raw;
    let flip_idx = tampered.len().saturating_sub(12);
    if let Some(byte) = tampered.get_mut(flip_idx) {
        *byte ^= 0x01;
    }
    let _put = store
        .put_opts(
            &ObjectPath::parse(&seg.object_path).expect("valid path"),
            PutPayload::from(tampered),
            PutOptions::from(PutMode::Overwrite),
        )
        .await
        .expect("overwrite tampered bytes");

    let executor = RemoteLakeExecutor::new(
        store,
        Arc::new(VerifiedRangeCache::new_in_memory(SMALL_CACHE_BYTES)),
        RemoteQueryBudget::default(),
    )
    .expect("corrupt executor");
    let err = executor
        .execute_sql(&manifest, "metrics", "SELECT COUNT(*) FROM metrics")
        .await
        .expect_err("corrupt segment must be refused");
    assert!(
        matches!(err, RemoteLakeError::DigestMismatch { .. }),
        "expected DigestMismatch, got {err:?}"
    );
    assert!(
        executor.telemetry().corrupt_rejections >= 1,
        "corrupt rejection counter must increment"
    );
}

#[tokio::test]
async fn unlisted_path_budget_and_read_only_refusals() {
    let raw = build_wide_telemetry_parquet(80, 40);
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let seg = publish_parquet_segment(&store, "lake/sec", "seg-001", raw, 80, (1, 80), 4096)
        .await
        .expect("publish segment");
    let manifest = RemoteLakeManifest::initial(test_snapshot(80), vec![seg]);

    let auth_store = AuthenticatedLakeStore::from_manifest(
        Arc::clone(&store),
        &manifest,
        Arc::new(VerifiedRangeCache::new_in_memory(SMALL_CACHE_BYTES)),
        Arc::new(RemoteIoTelemetry::new()),
        SMALL_CACHE_BYTES,
    )
    .expect("auth store");
    let unlisted = auth_store
        .get(&ObjectPath::from("lake/sec/secret.parquet"))
        .await;
    assert!(
        matches!(unlisted, Err(ObjectStoreError::NotFound { .. })),
        "unlisted path must be refused with NotFound, got {unlisted:?}"
    );

    let executor = RemoteLakeExecutor::new(
        Arc::clone(&store),
        Arc::new(VerifiedRangeCache::new_in_memory(SMALL_CACHE_BYTES)),
        RemoteQueryBudget::default(),
    )
    .expect("executor");
    let dml_err = executor
        .execute_sql(&manifest, "metrics", "DROP TABLE metrics")
        .await
        .expect_err("DDL must be rejected");
    assert!(
        matches!(dml_err, RemoteLakeError::ReadOnlyViolation(_)),
        "expected ReadOnlyViolation, got {dml_err:?}"
    );

    let tight_exec = RemoteLakeExecutor::new(
        store,
        Arc::new(VerifiedRangeCache::new_in_memory(SMALL_CACHE_BYTES)),
        RemoteQueryBudget {
            max_bytes_fetched: 16,
            ..RemoteQueryBudget::default()
        },
    )
    .expect("tight executor");
    let budget_err = tight_exec
        .execute_sql(&manifest, "metrics", "SELECT COUNT(*) FROM metrics")
        .await
        .expect_err("budget must be enforced");
    assert!(
        matches!(budget_err, RemoteLakeError::IoBudgetExceeded { .. }),
        "expected IoBudgetExceeded, got {budget_err:?}"
    );
}

#[tokio::test]
async fn cas_manifest_conflict_on_concurrent_advance() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let seg1 = publish_parquet_segment(
        &store,
        "lake/cas",
        "seg-001",
        build_wide_telemetry_parquet(10, 10),
        10,
        (1, 10),
        4096,
    )
    .await
    .expect("publish seg1");
    let seg2 = publish_parquet_segment(
        &store,
        "lake/cas",
        "seg-002",
        build_wide_telemetry_parquet(10, 10),
        10,
        (11, 20),
        4096,
    )
    .await
    .expect("publish seg2");

    let gen1 = RemoteLakeManifest::initial(test_snapshot(10), vec![seg1.clone()]);
    let _created = advance_manifest(&store, "lake/cas", None, &gen1)
        .await
        .expect("create gen1");

    let reader_a = load_manifest(&store, "lake/cas").await.expect("load A");
    let reader_b = load_manifest(&store, "lake/cas").await.expect("load B");
    assert_eq!(reader_a.manifest.generation, 1);

    let next_a =
        RemoteLakeManifest::next_generation(&reader_a, test_snapshot(20), vec![seg1.clone(), seg2])
            .expect("next A");
    let next_b = RemoteLakeManifest::next_generation(&reader_b, test_snapshot(15), vec![seg1])
        .expect("next B");

    let committed_a = advance_manifest(&store, "lake/cas", Some(&reader_a), &next_a)
        .await
        .expect("writer A wins CAS");
    assert_eq!(committed_a.manifest.generation, 2);

    let conflict_b = advance_manifest(&store, "lake/cas", Some(&reader_b), &next_b)
        .await
        .expect_err("writer B must lose CAS");
    assert!(
        matches!(conflict_b, RemoteLakeError::ManifestConflict { .. }),
        "expected ManifestConflict, got {conflict_b:?}"
    );

    let final_loaded = load_manifest(&store, "lake/cas").await.expect("reload");
    assert_eq!(final_loaded.manifest, next_a);
}

#[tokio::test]
async fn fanout_parity_against_single_executor() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let (manifest, _segments) = publish_fanout_fixture(&store).await;
    let budget = RemoteQueryBudget {
        max_concurrency: 2,
        ..RemoteQueryBudget::default()
    };
    let single_exec = RemoteLakeExecutor::new(
        Arc::clone(&store),
        Arc::new(VerifiedRangeCache::new_in_memory(TEST_CACHE_BYTES)),
        budget,
    )
    .expect("single executor");
    let coordinator = FanOutCoordinator::new(
        store,
        Arc::new(VerifiedRangeCache::new_in_memory(TEST_CACHE_BYTES)),
        budget,
    )
    .expect("coordinator");

    let single_sum = single_exec
        .execute_sql(
            &manifest,
            "t",
            "SELECT region, CAST(SUM(amount) AS BIGINT) AS total FROM t GROUP BY region",
        )
        .await
        .expect("single sum");
    let single_map = decode_grouped_i64(&single_sum.batches, "region", "total");

    let sum_query = FanOutAggQuery::new(DecomposableAgg::SumInt64 {
        column: "amount".to_owned(),
    })
    .with_group_by("region");
    let fanout_sum = coordinator
        .execute(&manifest, &sum_query)
        .await
        .expect("fanout sum");
    assert_eq!(fanout_sum.merged_partitions, vec![0, 1]);
    assert_eq!(fanout_sum.deduplicated_retries, 0);
    for (region, expected_total) in &single_map {
        assert_eq!(
            fanout_sum.groups.get(&Some(region.clone())),
            Some(&AggValue::SumInt64 {
                value: Some(*expected_total),
            })
        );
    }

    let checks = [
        (DecomposableAgg::Count, AggValue::Count { value: 10 }),
        (
            DecomposableAgg::MinInt64 {
                column: "amount".to_owned(),
            },
            AggValue::MinInt64 { value: Some(2) },
        ),
        (
            DecomposableAgg::MaxInt64 {
                column: "amount".to_owned(),
            },
            AggValue::MaxInt64 { value: Some(100) },
        ),
    ];
    for (agg, expected) in checks {
        let merged = coordinator
            .execute(&manifest, &FanOutAggQuery::new(agg))
            .await
            .expect("fanout scalar agg");
        assert_eq!(merged.groups.get(&None), Some(&expected));
    }
}

#[test]
fn fanout_retry_deduplication_prevents_double_counting() {
    let p0 = PartialAggregate {
        partition_id: 0,
        agg: DecomposableAgg::SumInt64 {
            column: "amount".to_owned(),
        },
        group_by: None,
        groups: BTreeMap::from([(None, AggValue::SumInt64 { value: Some(110) })]),
        telemetry: RemoteIoSnapshot::default(),
    };
    let p1 = PartialAggregate {
        partition_id: 1,
        agg: DecomposableAgg::SumInt64 {
            column: "amount".to_owned(),
        },
        group_by: None,
        groups: BTreeMap::from([(None, AggValue::SumInt64 { value: Some(265) })]),
        telemetry: RemoteIoSnapshot::default(),
    };
    let deduped = merge_partials(&[p0.clone(), p1, p0.clone()]).expect("merge with retry");
    assert_eq!(deduped.deduplicated_retries, 1);
    assert_eq!(
        deduped.groups.get(&None),
        Some(&AggValue::SumInt64 { value: Some(375) })
    );

    let conflicting = PartialAggregate {
        groups: BTreeMap::from([(None, AggValue::SumInt64 { value: Some(999) })]),
        ..p0.clone()
    };
    let conflict_err =
        merge_partials(&[p0, conflicting]).expect_err("conflicting retry must fail closed");
    assert!(
        matches!(conflict_err, RemoteLakeError::FanOut(_)),
        "expected FanOut conflict error, got {conflict_err:?}"
    );
}

#[tokio::test]
async fn fanout_fails_closed_on_corrupt_partition() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let (manifest, segments) = publish_fanout_fixture(&store).await;
    let target_path = ObjectPath::parse(&segments[3].object_path).expect("seg3 path");
    let mut bad_bytes = store
        .get(&target_path)
        .await
        .expect("read seg3")
        .bytes()
        .await
        .expect("seg3 bytes")
        .to_vec();
    let tail_pos = bad_bytes.len().saturating_sub(10);
    if let Some(byte) = bad_bytes.get_mut(tail_pos) {
        *byte ^= 0xff;
    }
    let _overwrite = store
        .put_opts(
            &target_path,
            PutPayload::from(bad_bytes),
            PutOptions::from(PutMode::Overwrite),
        )
        .await
        .expect("corrupt seg3");

    let budget = RemoteQueryBudget {
        max_concurrency: 2,
        ..RemoteQueryBudget::default()
    };
    let coordinator = FanOutCoordinator::new(
        store,
        Arc::new(VerifiedRangeCache::new_in_memory(TEST_CACHE_BYTES)),
        budget,
    )
    .expect("cold coordinator");
    let failed = coordinator
        .execute(&manifest, &FanOutAggQuery::new(DecomposableAgg::Count))
        .await
        .expect_err("corrupt partition must fail entire fan-out");
    assert!(
        matches!(failed, RemoteLakeError::DigestMismatch { .. }),
        "expected DigestMismatch from failed partition, got {failed:?}"
    );
}

#[test]
fn as_of_sql_rejects_clause_injection_and_frontier_bypass() {
    let base = AsOfQuerySpec {
        table_name: "orders".to_owned(),
        object_id_column: "order_id".to_owned(),
        commit_seq_column: "commit_seq".to_owned(),
        tombstone_column: Some("is_deleted".to_owned()),
        tie_breaker_column: Some("version".to_owned()),
        select_sql: "region, COUNT(*) AS cnt".to_owned(),
        where_sql: Some("status = 'open'".to_owned()),
        group_by_sql: Some("region".to_owned()),
        order_by_sql: Some("region ASC".to_owned()),
    };

    let reserved = AsOfQuerySpec {
        table_name: "__norn_ranked".to_owned(),
        ..base.clone()
    };
    assert!(
        matches!(
            build_as_of_sql(&reserved, 4),
            Err(RemoteLakeError::InvalidInput(_))
        ),
        "reserved CTE table name must be rejected"
    );

    let union_bypass = AsOfQuerySpec {
        where_sql: Some("1 = 1 UNION ALL SELECT region, 1 FROM orders".to_owned()),
        ..base.clone()
    };
    assert!(
        matches!(
            build_as_of_sql(&union_bypass, 4),
            Err(RemoteLakeError::ReadOnlyViolation(_))
        ),
        "UNION ALL bypass in where_sql must be rejected"
    );

    let subquery_bypass = AsOfQuerySpec {
        where_sql: Some("order_id IN (SELECT order_id FROM orders)".to_owned()),
        ..base.clone()
    };
    assert!(
        matches!(
            build_as_of_sql(&subquery_bypass, 4),
            Err(RemoteLakeError::ReadOnlyViolation(_))
        ),
        "subquery referencing raw base table must be rejected"
    );

    let comment_bypass = AsOfQuerySpec {
        where_sql: Some("status = 'open' --".to_owned()),
        ..base.clone()
    };
    assert!(
        matches!(
            build_as_of_sql(&comment_bypass, 4),
            Err(RemoteLakeError::ReadOnlyViolation(_))
        ),
        "SQL comment truncation in where_sql must be rejected"
    );

    let paren_comment_bypass = AsOfQuerySpec {
        where_sql: Some("status = 'open') --".to_owned()),
        ..base.clone()
    };
    assert!(
        matches!(
            build_as_of_sql(&paren_comment_bypass, 4),
            Err(RemoteLakeError::ReadOnlyViolation(_))
        ),
        "balanced-paren comment truncation in where_sql must be rejected"
    );

    let fetch_bypass = AsOfQuerySpec {
        where_sql: Some("status = 'open') FETCH FIRST 1 ROWS ONLY --".to_owned()),
        ..base.clone()
    };
    assert!(
        matches!(
            build_as_of_sql(&fetch_bypass, 4),
            Err(RemoteLakeError::ReadOnlyViolation(_))
        ),
        "FETCH FIRST injection in where_sql must be rejected"
    );

    let select_subquery = AsOfQuerySpec {
        select_sql: "(SELECT COUNT(*) FROM __norn_ranked) AS leaked".to_owned(),
        group_by_sql: None,
        order_by_sql: None,
        ..base
    };
    assert!(
        matches!(
            build_as_of_sql(&select_subquery, 4),
            Err(RemoteLakeError::ReadOnlyViolation(_))
        ),
        "scalar subquery against __norn_ranked in select_sql must be rejected"
    );
}

#[tokio::test]
async fn fanout_rejects_filter_sql_injection_and_ungrouped_keys() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let (manifest, _segments) = publish_fanout_fixture(&store).await;
    let coordinator = FanOutCoordinator::new(
        store,
        Arc::new(VerifiedRangeCache::new_in_memory(TEST_CACHE_BYTES)),
        RemoteQueryBudget::default(),
    )
    .expect("coordinator");
    let injected = FanOutAggQuery::new(DecomposableAgg::Count)
        .with_filter_sql("amount > 0) UNION ALL SELECT 999 --");
    let err = coordinator
        .execute(&manifest, &injected)
        .await
        .expect_err("injected filter_sql must be rejected");
    assert!(
        matches!(err, RemoteLakeError::ReadOnlyViolation(_)),
        "expected ReadOnlyViolation for filter_sql injection, got {err:?}"
    );

    let bad_partial = PartialAggregate {
        partition_id: 0,
        agg: DecomposableAgg::Count,
        group_by: None,
        groups: BTreeMap::from([(Some("us".to_owned()), AggValue::Count { value: 1 })]),
        telemetry: RemoteIoSnapshot::default(),
    };
    let merge_err =
        merge_partials(&[bad_partial]).expect_err("ungrouped partial with Some key must fail");
    assert!(
        matches!(merge_err, RemoteLakeError::FanOut(_)),
        "expected FanOut error for unexpected group key, got {merge_err:?}"
    );
}
