//! Integration tests for Vortex columnar format under `DatasetManifest` and
//! Apache Iceberg v2 external import/export federation (#26).

#![cfg(feature = "native")]

use std::collections::BTreeMap;

use norn_cell::analytics::iceberg_federation::{
    ICEBERG_FORMAT_VERSION_V2, IcebergDataFileEntry, IcebergFederationError,
    export_manifest_to_iceberg_v2, import_iceberg_v2_to_dataset_plan,
};
use norn_cell::analytics::vortex_format::{
    ColumnarFormat, VORTEX_MAGIC, VortexColumnData, VortexColumnType, VortexEncoding, VortexError,
    VortexFieldMeta, dataset_cache_id_for_format, decode_vortex_container, encode_vortex_container,
    parse_vortex_footer,
};
use norn_cell::analytics::{FileFormat, ValidRange, dataset_cache_id};
use norn_cell::dataset_manifest::{
    DatasetManifest, MANIFEST_VERSION, ManifestCounts, ManifestFile, ManifestSource,
};
use norn_cell::{CellError, CellStore, MAIN_WORLD, Model};
use norn_ir::ObjectTypeDef;
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn open_sale_store() -> TestResult<CellStore> {
    let def: ObjectTypeDef = serde_json::from_str(
        r#"{"name":"shop.Sale","properties":[{"id":"sku","type":{"kind":"text"},"constraints":{"nullable":false}},{"id":"region","type":{"kind":"text"},"constraints":{"nullable":false}},{"id":"amount","type":{"kind":"decimal","scale":2},"constraints":{"nullable":false}},{"id":"qty","type":{"kind":"integer"},"constraints":{"nullable":false}},{"id":"settled","type":{"kind":"boolean"},"constraints":{"nullable":false}},{"id":"saleDate","type":{"kind":"date"},"constraints":{"nullable":true}},{"id":"recordedAt","type":{"kind":"timestamp","timezone":"utc"},"constraints":{"nullable":true}}]}"#,
    )?;
    Ok(CellStore::open_in_memory(Model::from_definitions(
        &[def],
        &[],
    )?)?)
}

fn vf(uri: &str, byte: &str, rows: u64, bytes: u64) -> ManifestFile {
    ManifestFile::vortex(uri.to_owned(), byte.repeat(32), rows, bytes)
}

fn valid_range(from: &str, to: &str) -> Vec<ValidRange> {
    vec![ValidRange {
        column: "saleDate".to_owned(),
        from: from.to_owned(),
        to: to.to_owned(),
    }]
}

fn build_manifest(
    store: &CellStore,
    data: ManifestFile,
    held: ManifestFile,
    valid_time: Vec<ValidRange>,
) -> TestResult<DatasetManifest> {
    let table = store.analytics_table("shop.Sale")?;
    let binding = BTreeMap::new();
    let pins = store.dataset_pins("shop.Sale", &binding, "shop.Sale.map@v1")?;
    let markings = store.dataset_markings("shop.Sale", &table)?;
    let load = dataset_cache_id_for_format(&table, &data.sha256, &held.sha256, data.format);
    let source = ManifestSource {
        uri: "s3://uploads/shop/sales.parquet".to_owned(),
        sha256: "aa".repeat(32),
        format: FileFormat::Parquet,
        bytes: data.bytes,
    };
    let counts = ManifestCounts {
        source: data.rows,
        admitted: data.rows,
        held: BTreeMap::new(),
        findings: BTreeMap::new(),
        held_by_rules: 0,
    };
    Ok(DatasetManifest {
        version: MANIFEST_VERSION.to_owned(),
        object_type: "shop.Sale".to_owned(),
        load,
        source,
        binding,
        table,
        pins,
        data,
        held,
        counts,
        valid_time,
        markings,
    })
}

fn commit_sale(store: &mut CellStore, ts: u64, m: &DatasetManifest) -> Result<String, CellError> {
    store
        .commit_dataset_manifest(MAIN_WORLD, "org_demo/dev", ts, m, None)
        .map(|(h, _)| h)
}

#[test]
fn parquet_manifest_backward_compatibility_and_vortex_cache_id_isolation() -> TestResult {
    let mut store = open_sale_store()?;
    let (dsha, hsha) = ("11".repeat(32), "22".repeat(32));
    let p_data = ManifestFile::parquet(
        "s3://datasets/sale.parquet".to_owned(),
        dsha.clone(),
        4,
        128,
    );
    let p_held = ManifestFile::parquet(
        "s3://datasets/sale.held.parquet".to_owned(),
        hsha.clone(),
        0,
        0,
    );
    let pq = build_manifest(&store, p_data, p_held, Vec::new())?;
    let legacy = dataset_cache_id(&pq.table, &dsha, &hsha);
    assert_eq!(pq.load, legacy);
    let ser = serde_json::to_value(&pq)?;
    assert!(ser.get("data").and_then(|v| v.get("format")).is_none());
    assert!(ser.get("held").and_then(|v| v.get("format")).is_none());
    let rt: DatasetManifest = serde_json::from_value(ser)?;
    assert_eq!(
        (rt.data.format, rt.hash()?),
        (ColumnarFormat::Parquet, pq.hash()?)
    );

    let v_data = vf("s3://datasets/sale.vortex", "11", 4, 96);
    let v_held = vf("s3://datasets/sale.held.vortex", "22", 0, 0);
    let vx = build_manifest(&store, v_data, v_held, Vec::new())?;
    assert_ne!(vx.load, legacy);
    let vx_json = serde_json::to_value(&vx)?;
    assert_eq!(
        vx_json.get("data").and_then(|v| v.get("format")),
        Some(&json!("vortex"))
    );

    let mut bad = vx.clone();
    bad.load = legacy;
    let refused = commit_sale(&mut store, 1_000, &bad);
    assert!(matches!(
        refused,
        Err(CellError::DatasetRefused {
            code: "dataset.invalid",
            ..
        })
    ));

    let hash = commit_sale(&mut store, 1_001, &vx)?;
    let loaded = store
        .dataset_manifest(MAIN_WORLD, "shop.Sale")?
        .ok_or("missing")?;
    assert_eq!((loaded.hash, loaded.manifest), (hash, vx));
    Ok(())
}

#[test]
fn vortex_container_adaptive_encodings_projection_and_fail_closed_verification() -> TestResult {
    let dec = VortexColumnType::Decimal128 {
        precision: 38,
        scale: 2,
    };
    let defs = [
        ("region", VortexColumnType::Utf8, false),
        ("amount", dec, true),
        ("seq", VortexColumnType::Int64, false),
    ];
    let fields: Vec<_> = defs
        .into_iter()
        .map(|(n, column_type, nullable)| VortexFieldMeta {
            name: n.to_owned(),
            column_type,
            nullable,
        })
        .collect();
    let regs = ["emea", "emea", "apac", "emea", "apac", "emea"].map(|s| Some(s.to_owned()));
    let amts = vec![
        Some(10_050),
        Some(10_050),
        None,
        Some(10_050),
        Some(-250),
        Some(10_050),
    ];
    let segment = vec![
        VortexColumnData::Utf8(regs.into()),
        VortexColumnData::Decimal128 {
            precision: 38,
            scale: 2,
            values: amts,
        },
        VortexColumnData::Int64((100..=105).map(Some).collect()),
    ];
    let segs = std::slice::from_ref(&segment);
    let (bytes, sha, footer) = encode_vortex_container("shop.Sale", "pin-v1", &fields, segs)?;
    let magic = Some(VORTEX_MAGIC.as_slice());
    assert_eq!(
        (bytes.get(0..4), bytes.get(bytes.len().saturating_sub(4)..)),
        (magic, magic)
    );
    let chunks = &footer.segments.first().ok_or("missing segment")?.chunks;
    assert_eq!(
        chunks.first().map(|c| c.encoding),
        Some(VortexEncoding::Dictionary)
    );
    assert_eq!(
        chunks.get(2).map(|c| c.encoding),
        Some(VortexEncoding::BitPacked)
    );

    let (parsed, projected) = decode_vortex_container(&bytes, Some(&sha), Some(&[1]))?;
    assert_eq!(
        (parsed.row_count, projected.first().and_then(|s| s.first())),
        (6, segment.get(1))
    );

    let mut tampered = bytes;
    if let Some(slot) = tampered.get_mut(10) {
        *slot ^= 0xFF;
    }
    let bad_digest = decode_vortex_container(&tampered, Some(&sha), None);
    assert!(matches!(
        bad_digest,
        Err(VortexError::DigestMismatch { .. })
    ));
    assert!(matches!(
        parse_vortex_footer(b"PAR1notvortexPAR1"),
        Err(VortexError::InvalidMagic(_))
    ));
    Ok(())
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn extract_region_totals(
    batches: &[datafusion::arrow::record_batch::RecordBatch],
) -> TestResult<Vec<(String, i128, i64)>> {
    use datafusion::arrow::array::{Decimal128Array, Int64Array, StringArray, StringViewArray};
    let mut out = Vec::new();
    for b in batches {
        let sums = b
            .column(1)
            .as_any()
            .downcast_ref::<Decimal128Array>()
            .ok_or("sum")?;
        let cnts = b
            .column(2)
            .as_any()
            .downcast_ref::<Int64Array>()
            .ok_or("cnt")?;
        for i in 0..b.num_rows() {
            let c0 = b.column(0).as_any();
            let reg = c0
                .downcast_ref::<StringArray>()
                .map(|a| a.value(i).to_owned())
                .or_else(|| {
                    c0.downcast_ref::<StringViewArray>()
                        .map(|a| a.value(i).to_owned())
                })
                .ok_or("region")?;
            out.push((reg, sums.value(i), cnts.value(i)));
        }
    }
    Ok(out)
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
#[test]
fn vortex_datafusion_table_provider_matches_parquet_exactly() -> TestResult {
    use std::sync::Arc;

    use datafusion::prelude::{ParquetReadOptions, SessionContext};
    use norn_cell::analytics::Value;
    use norn_cell::analytics::vortex_format::{
        batches_from_table_rows, register_vortex_dataset, write_vortex_batches,
    };
    use parquet::arrow::ArrowWriter;

    let rows: Vec<_> = [
        ("A-1", "emea", "100.50", "2", true, Some("2026-01-10")),
        ("A-1", "emea", "-12.35", "1", true, Some("2026-01-11")),
        ("B-2", "apac", "45.05", "3", true, Some("2026-01-12")),
        ("B-2", "apac", "999.99", "9", false, None),
    ]
    .into_iter()
    .map(|(sku, reg, amt, qty, settled, d)| {
        let s = |x: &str| Value::Text(x.to_owned());
        BTreeMap::from([
            ("sku".to_owned(), s(sku)),
            ("region".to_owned(), s(reg)),
            ("amount".to_owned(), Value::Number(amt.to_owned())),
            ("qty".to_owned(), Value::Number(qty.to_owned())),
            ("settled".to_owned(), Value::Bool(settled)),
            ("saleDate".to_owned(), d.map_or(Value::Null, s)),
            (
                "recordedAt".to_owned(),
                d.map_or(Value::Null, |x| Value::Text(format!("{x}T09:00:00Z"))),
            ),
        ])
    })
    .collect();

    let mut store = open_sale_store()?;
    let table = store.analytics_table("shop.Sale")?;
    let batch = batches_from_table_rows(&table, &rows)?;
    let dir = tempfile::tempdir()?;
    let (vp, pp) = (
        dir.path().join("sales.vortex"),
        dir.path().join("sales.parquet"),
    );
    let summary = write_vortex_batches(&vp, &table, std::slice::from_ref(&batch))?;
    let rp = dir.path().join("sales_repeat.vortex");
    let repeat = write_vortex_batches(&rp, &table, std::slice::from_ref(&batch))?;
    assert_eq!(
        (summary.sha256.as_str(), summary.rows),
        (repeat.sha256.as_str(), 4)
    );

    let f = std::fs::File::create(&pp)?;
    let mut w = ArrowWriter::try_new(f, Arc::clone(&batch.schema()), None)?;
    w.write(&batch)?;
    let _closed = w.close()?;

    let held = write_vortex_batches(&dir.path().join("held.vortex"), &table, &[])?;
    let d_file = summary.to_manifest_file(vp.to_string_lossy().into_owned());
    let h_file = held.to_manifest_file("s3://datasets/held.vortex");
    let manifest = build_manifest(
        &store,
        d_file,
        h_file,
        valid_range("2026-01-10", "2026-01-12"),
    )?;
    let hash = commit_sale(&mut store, 2_000, &manifest)?;
    let committed = store
        .dataset_manifest(MAIN_WORLD, "shop.Sale")?
        .ok_or("reloaded")?;
    assert_eq!(committed.hash, hash);

    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let (v_rows, p_rows) = rt.block_on(async {
        let ctx = SessionContext::new();
        let data = &committed.manifest.data;
        let uri = std::path::Path::new(&data.uri);
        let _r = register_vortex_dataset(&ctx, "sales_vortex", uri, Some(&data.sha256))?;
        let p_str = pp.to_string_lossy();
        ctx.register_parquet("sales_parquet", p_str.as_ref(), ParquetReadOptions::default()).await?;
        let q = |tbl| format!("SELECT region, SUM(amount) AS total_amount, COUNT(*) AS cnt FROM {tbl} WHERE settled = true GROUP BY region ORDER BY region");
        let vb = ctx.sql(&q("sales_vortex")).await?.collect().await?;
        let pb = ctx.sql(&q("sales_parquet")).await?.collect().await?;
        Ok::<_, Box<dyn std::error::Error>>((extract_region_totals(&vb)?, extract_region_totals(&pb)?))
    })?;
    assert_eq!(v_rows, p_rows);
    assert_eq!(
        v_rows,
        vec![
            ("apac".to_owned(), 4_505_i128, 1),
            ("emea".to_owned(), 8_815_i128, 2)
        ]
    );
    Ok(())
}

type SaleFixture = (DatasetManifest, String, ManifestFile, Vec<ValidRange>);

fn committed_vortex_sale_manifest(store: &mut CellStore) -> TestResult<SaleFixture> {
    let data = vf("s3://lake/shop_sale/data/part-000.vortex", "33", 10, 4096);
    let held = vf("s3://lake/shop_sale/held/empty.vortex", "44", 0, 64);
    let vt = valid_range("2026-01-01", "2026-01-31");
    let manifest = build_manifest(store, data, held.clone(), vt.clone())?;
    let hash = commit_sale(store, 3_000, &manifest)?;
    Ok((manifest, hash, held, vt))
}

#[test]
fn iceberg_v2_export_and_import_round_trip() -> TestResult {
    let mut store = open_sale_store()?;
    let (manifest, hash, held, vt) = committed_vortex_sale_manifest(&mut store)?;
    let exp = export_manifest_to_iceberg_v2(&manifest, "s3://lake/shop_sale/", 1_770_000_000_000)?;
    assert_eq!(exp.metadata.format_version, ICEBERG_FORMAT_VERSION_V2);
    for (k, want) in [
        ("norn.manifest.hash", hash.as_str()),
        ("norn.pins.definitions_version", "0"),
        ("norn.pins.model_hash", manifest.pins.model_hash.as_str()),
        ("norn.pins.laws", manifest.pins.laws.as_str()),
        ("norn.valid_time.saleDate.from", "2026-01-01"),
    ] {
        assert_eq!(
            exp.metadata.properties.get(k).map(String::as_str),
            Some(want)
        );
    }
    assert_eq!(
        exp.manifest_entries.first().map(|e| e.file_format.as_str()),
        Some("VORTEX")
    );
    let again = export_manifest_to_iceberg_v2(&manifest, "s3://lake/shop_sale", 1_770_000_000_000)?;
    assert_eq!(exp.metadata_sha256, again.metadata_sha256);

    let table = store.analytics_table("shop.Sale")?;
    let snap = exp.metadata.current_snapshot_id;
    let plan =
        import_iceberg_v2_to_dataset_plan(&exp.metadata_json, &exp.manifest_entries, &table, snap)?;
    assert_eq!(
        (plan.total_rows, plan.files.first().map(|f| f.format)),
        (10, Some(ColumnarFormat::Vortex))
    );

    let mut fresh = open_sale_store()?;
    let binding = BTreeMap::new();
    let pins = fresh.dataset_pins("shop.Sale", &binding, "iceberg.import@v1")?;
    let markings = fresh.dataset_markings("shop.Sale", &table)?;
    let imported = plan.to_dataset_manifest(pins, binding, markings, held, vt)?;
    let ihash = commit_sale(&mut fresh, 4_000, &imported)?;
    assert_eq!(
        fresh
            .dataset_manifest(MAIN_WORLD, "shop.Sale")?
            .map(|c| c.hash),
        Some(ihash)
    );
    Ok(())
}

#[test]
fn iceberg_v2_import_fails_closed_on_drift_and_bad_inputs() -> TestResult {
    let mut store = open_sale_store()?;
    let (manifest, _, _, _) = committed_vortex_sale_manifest(&mut store)?;
    let exp = export_manifest_to_iceberg_v2(&manifest, "s3://lake/shop_sale", 1_770_000_000_000)?;
    let table = store.analytics_table("shop.Sale")?;
    let base = exp.manifest_entries.first().cloned().ok_or("entry")?;
    let check = |json: &str, entries: &[IcebergDataFileEntry], snap: Option<i64>, code: &str| {
        let err = import_iceberg_v2_to_dataset_plan(json, entries, &table, snap).err();
        assert_eq!(err.as_ref().map(IcebergFederationError::code), Some(code));
        err
    };
    let meta = |f: fn(&mut _)| -> TestResult<String> {
        let mut m = exp.metadata.clone();
        f(&mut m);
        Ok(serde_json::to_string(&m)?)
    };

    let v1 = meta(|m| m.format_version = 1)?;
    let err_v1 = check(
        &v1,
        &exp.manifest_entries,
        None,
        "iceberg.unsupported_format_version",
    );
    assert!(matches!(
        err_v1,
        Some(IcebergFederationError::UnsupportedFormatVersion(1))
    ));
    check(
        &exp.metadata_json,
        &exp.manifest_entries,
        Some(999_999_999),
        "iceberg.missing_snapshot",
    );
    let drifted = meta(|m| {
        if let Some(f) = m
            .schemas
            .first_mut()
            .and_then(|s| s.fields.iter_mut().find(|f| f.name == "amount"))
        {
            f.field_type = "decimal(38, 4)".to_owned();
        }
    })?;
    check(
        &drifted,
        &exp.manifest_entries,
        None,
        "iceberg.schema_drift.incompatible_type",
    );
    let missing = meta(|m| {
        if let Some(s) = m.schemas.first_mut() {
            s.fields.retain(|f| f.name != "sku");
        }
    })?;
    check(
        &missing,
        &exp.manifest_entries,
        None,
        "iceberg.schema_drift.missing_column",
    );
    for (entry, code) in [
        (
            IcebergDataFileEntry {
                file_format: "ORC".to_owned(),
                ..base.clone()
            },
            "iceberg.unsupported_file_format",
        ),
        (
            IcebergDataFileEntry {
                sha256: "not-a-valid-sha".to_owned(),
                ..base
            },
            "iceberg.invalid_data_file",
        ),
    ] {
        check(&exp.metadata_json, &[entry], None, code);
    }
    Ok(())
}
