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
use norn_cell::analytics::{FileFormat, ValidRange, Value, dataset_cache_id};
use norn_cell::dataset_manifest::{
    DatasetManifest, MANIFEST_VERSION, ManifestCounts, ManifestFile, ManifestSource,
};
use norn_cell::{CellError, CellStore, MAIN_WORLD, Model};
use norn_ir::ObjectTypeDef;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn sale_object_def() -> Result<ObjectTypeDef, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(json!({
        "name": "shop.Sale",
        "properties": [
            {"id": "sku", "type": {"kind": "text"}, "constraints": {"nullable": false}},
            {"id": "region", "type": {"kind": "text"}, "constraints": {"nullable": false}},
            {"id": "amount", "type": {"kind": "decimal", "scale": 2}, "constraints": {"nullable": false}},
            {"id": "qty", "type": {"kind": "integer"}, "constraints": {"nullable": false}},
            {"id": "settled", "type": {"kind": "boolean"}, "constraints": {"nullable": false}},
            {"id": "saleDate", "type": {"kind": "date"}, "constraints": {"nullable": true}},
            {"id": "recordedAt", "type": {"kind": "timestamp", "timezone": "utc"}, "constraints": {"nullable": true}}
        ]
    }))?)
}

fn open_sale_store() -> Result<CellStore, Box<dyn std::error::Error>> {
    let model = Model::from_definitions(&[sale_object_def()?], &[])?;
    Ok(CellStore::open_in_memory(model)?)
}

fn build_manifest(
    store: &CellStore,
    data: ManifestFile,
    held: ManifestFile,
    valid_time: Vec<ValidRange>,
) -> Result<DatasetManifest, Box<dyn std::error::Error>> {
    let table = store.analytics_table("shop.Sale")?;
    let binding = BTreeMap::new();
    let pins = store.dataset_pins("shop.Sale", &binding, "shop.Sale.map@v1")?;
    let markings = store.dataset_markings("shop.Sale", &table)?;
    let load = dataset_cache_id_for_format(&table, &data.sha256, &held.sha256, data.format);
    let admitted = data.rows;
    let source_bytes = data.bytes;
    Ok(DatasetManifest {
        version: MANIFEST_VERSION.to_owned(),
        object_type: "shop.Sale".to_owned(),
        load,
        source: ManifestSource {
            uri: "s3://uploads/shop/sales.parquet".to_owned(),
            sha256: "aa".repeat(32),
            format: FileFormat::Parquet,
            bytes: source_bytes,
        },
        binding,
        table,
        pins,
        data,
        held,
        counts: ManifestCounts {
            source: admitted,
            admitted,
            held: BTreeMap::new(),
            findings: BTreeMap::new(),
            held_by_rules: 0,
        },
        valid_time,
        markings,
    })
}

fn sample_sale_rows() -> Vec<BTreeMap<String, Value>> {
    let row = |sku: &str, reg: &str, amt: &str, qty: &str, settled: bool, date: Option<&str>| {
        BTreeMap::from([
            ("sku".to_owned(), Value::Text(sku.to_owned())),
            ("region".to_owned(), Value::Text(reg.to_owned())),
            ("amount".to_owned(), Value::Number(amt.to_owned())),
            ("qty".to_owned(), Value::Number(qty.to_owned())),
            ("settled".to_owned(), Value::Bool(settled)),
            (
                "saleDate".to_owned(),
                date.map_or(Value::Null, |d| Value::Text(d.to_owned())),
            ),
            (
                "recordedAt".to_owned(),
                date.map_or(Value::Null, |d| Value::Text(format!("{d}T09:00:00Z"))),
            ),
        ])
    };
    vec![
        row("A-1", "emea", "100.50", "2", true, Some("2026-01-10")),
        row("A-1", "emea", "-12.35", "1", true, Some("2026-01-11")),
        row("B-2", "apac", "45.05", "3", true, Some("2026-01-12")),
        row("B-2", "apac", "999.99", "9", false, None),
    ]
}

#[test]
fn parquet_manifest_backward_compatibility_and_vortex_cache_id_isolation() -> TestResult {
    let mut store = open_sale_store()?;
    let data_sha = "11".repeat(32);
    let held_sha = "22".repeat(32);
    let parquet_manifest = build_manifest(
        &store,
        ManifestFile::parquet(
            "s3://datasets/sale.parquet".to_owned(),
            data_sha.clone(),
            4,
            128,
        ),
        ManifestFile::parquet(
            "s3://datasets/sale.held.parquet".to_owned(),
            held_sha.clone(),
            0,
            0,
        ),
        Vec::new(),
    )?;
    let legacy_load = dataset_cache_id(&parquet_manifest.table, &data_sha, &held_sha);
    assert_eq!(parquet_manifest.load, legacy_load);

    let serialized = serde_json::to_value(&parquet_manifest)?;
    assert!(
        serialized
            .get("data")
            .and_then(|v| v.get("format"))
            .is_none()
    );
    assert!(
        serialized
            .get("held")
            .and_then(|v| v.get("format"))
            .is_none()
    );
    let round_tripped: DatasetManifest = serde_json::from_value(serialized)?;
    assert_eq!(round_tripped.data.format, ColumnarFormat::Parquet);
    assert_eq!(round_tripped.hash()?, parquet_manifest.hash()?);

    let vortex_manifest = build_manifest(
        &store,
        ManifestFile::vortex("s3://datasets/sale.vortex".to_owned(), data_sha, 4, 96),
        ManifestFile::vortex("s3://datasets/sale.held.vortex".to_owned(), held_sha, 0, 0),
        Vec::new(),
    )?;
    assert_ne!(vortex_manifest.load, legacy_load);
    let vortex_json = serde_json::to_value(&vortex_manifest)?;
    assert_eq!(
        vortex_json.get("data").and_then(|v| v.get("format")),
        Some(&json!("vortex"))
    );

    let mut bad_load = vortex_manifest.clone();
    bad_load.load = legacy_load;
    let refused = store.commit_dataset_manifest(MAIN_WORLD, "org_demo/dev", 1_000, &bad_load, None);
    assert!(matches!(
        refused,
        Err(CellError::DatasetRefused {
            code: "dataset.invalid",
            ..
        })
    ));

    let (committed_hash, _receipt) =
        store.commit_dataset_manifest(MAIN_WORLD, "org_demo/dev", 1_001, &vortex_manifest, None)?;
    let loaded = store
        .dataset_manifest(MAIN_WORLD, "shop.Sale")?
        .ok_or("committed manifest missing")?;
    assert_eq!(loaded.hash, committed_hash);
    assert_eq!(loaded.manifest, vortex_manifest);
    Ok(())
}

#[test]
fn vortex_container_adaptive_encodings_projection_and_fail_closed_verification() -> TestResult {
    let fields = vec![
        VortexFieldMeta {
            name: "region".to_owned(),
            column_type: VortexColumnType::Utf8,
            nullable: false,
        },
        VortexFieldMeta {
            name: "amount".to_owned(),
            column_type: VortexColumnType::Decimal128 {
                precision: 38,
                scale: 2,
            },
            nullable: true,
        },
        VortexFieldMeta {
            name: "seq".to_owned(),
            column_type: VortexColumnType::Int64,
            nullable: false,
        },
    ];
    let segment = vec![
        VortexColumnData::Utf8(vec![
            Some("emea".to_owned()),
            Some("emea".to_owned()),
            Some("apac".to_owned()),
            Some("emea".to_owned()),
            Some("apac".to_owned()),
            Some("emea".to_owned()),
        ]),
        VortexColumnData::Decimal128 {
            precision: 38,
            scale: 2,
            values: vec![
                Some(10_050),
                Some(10_050),
                None,
                Some(10_050),
                Some(-250),
                Some(10_050),
            ],
        },
        VortexColumnData::Int64(vec![
            Some(100),
            Some(101),
            Some(102),
            Some(103),
            Some(104),
            Some(105),
        ]),
    ];

    let (bytes, sha256, footer) = encode_vortex_container(
        "shop.Sale",
        "pin-v1",
        &fields,
        std::slice::from_ref(&segment),
    )?;
    assert_eq!(bytes.get(0..4), Some(VORTEX_MAGIC.as_slice()));
    assert_eq!(
        bytes.get(bytes.len().saturating_sub(4)..),
        Some(VORTEX_MAGIC.as_slice())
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

    let (parsed_footer, projected) = decode_vortex_container(&bytes, Some(&sha256), Some(&[1]))?;
    assert_eq!(parsed_footer.row_count, 6);
    assert_eq!(
        projected.first().and_then(|seg| seg.first()),
        segment.get(1)
    );

    let mut tampered = bytes;
    if let Some(slot) = tampered.get_mut(10) {
        *slot ^= 0xFF;
    }
    assert!(matches!(
        decode_vortex_container(&tampered, Some(&sha256), None),
        Err(VortexError::DigestMismatch { .. })
    ));
    assert!(matches!(
        parse_vortex_footer(b"PAR1notvortexPAR1"),
        Err(VortexError::InvalidMagic(_))
    ));
    Ok(())
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
type RegionTotal = (String, i128, i64);

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn extract_region_totals(
    batches: &[datafusion::arrow::record_batch::RecordBatch],
) -> Result<Vec<RegionTotal>, Box<dyn std::error::Error>> {
    use datafusion::arrow::array::{Decimal128Array, Int64Array, StringArray, StringViewArray};

    let mut out = Vec::new();
    for b in batches {
        let totals = b
            .column(1)
            .as_any()
            .downcast_ref::<Decimal128Array>()
            .ok_or("total col")?;
        let counts = b
            .column(2)
            .as_any()
            .downcast_ref::<Int64Array>()
            .ok_or("count col")?;
        for i in 0..b.num_rows() {
            let region = if let Some(arr) = b.column(0).as_any().downcast_ref::<StringArray>() {
                arr.value(i).to_owned()
            } else if let Some(arr) = b.column(0).as_any().downcast_ref::<StringViewArray>() {
                arr.value(i).to_owned()
            } else {
                return Err("region col".into());
            };
            out.push((region, totals.value(i), counts.value(i)));
        }
    }
    Ok(out)
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
#[test]
fn vortex_datafusion_table_provider_matches_parquet_exactly() -> TestResult {
    use std::sync::Arc;

    use datafusion::prelude::{ParquetReadOptions, SessionContext};
    use norn_cell::analytics::vortex_format::{
        batches_from_table_rows, register_vortex_dataset, write_vortex_batches,
    };
    use parquet::arrow::ArrowWriter;

    let mut store = open_sale_store()?;
    let table = store.analytics_table("shop.Sale")?;
    let batch = batches_from_table_rows(&table, &sample_sale_rows())?;
    let dir = tempfile::tempdir()?;
    let vortex_path = dir.path().join("sales.vortex");
    let parquet_path = dir.path().join("sales.parquet");

    let summary = write_vortex_batches(&vortex_path, &table, std::slice::from_ref(&batch))?;
    let repeat = write_vortex_batches(
        &dir.path().join("sales_repeat.vortex"),
        &table,
        std::slice::from_ref(&batch),
    )?;
    assert_eq!(summary.sha256, repeat.sha256);
    assert_eq!(summary.rows, 4);

    let mut writer = ArrowWriter::try_new(
        std::fs::File::create(&parquet_path)?,
        Arc::clone(&batch.schema()),
        None,
    )?;
    writer.write(&batch)?;
    let _closed = writer.close()?;

    let held = write_vortex_batches(&dir.path().join("held.vortex"), &table, &[])?;
    let manifest = build_manifest(
        &store,
        summary.to_manifest_file(vortex_path.to_string_lossy().into_owned()),
        held.to_manifest_file("s3://datasets/held.vortex"),
        vec![ValidRange {
            column: "saleDate".to_owned(),
            from: "2026-01-10".to_owned(),
            to: "2026-01-12".to_owned(),
        }],
    )?;
    let (hash, _receipt) =
        store.commit_dataset_manifest(MAIN_WORLD, "org_demo/dev", 2_000, &manifest, None)?;
    let committed = store
        .dataset_manifest(MAIN_WORLD, "shop.Sale")?
        .ok_or("reloaded manifest")?;
    assert_eq!(committed.hash, hash);

    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let (vortex_rows, parquet_rows) = rt.block_on(async {
        let ctx = SessionContext::new();
        let _reg = register_vortex_dataset(
            &ctx,
            "sales_vortex",
            std::path::Path::new(&committed.manifest.data.uri),
            Some(&committed.manifest.data.sha256),
        )?;
        ctx.register_parquet(
            "sales_parquet",
            parquet_path.to_string_lossy().as_ref(),
            ParquetReadOptions::default(),
        )
        .await?;
        let sql_for = |tbl: &str| {
            format!(
                "SELECT region, SUM(amount) AS total_amount, COUNT(*) AS cnt \
                 FROM {tbl} WHERE settled = true GROUP BY region ORDER BY region"
            )
        };
        let v_batches = ctx.sql(&sql_for("sales_vortex")).await?.collect().await?;
        let p_batches = ctx.sql(&sql_for("sales_parquet")).await?.collect().await?;
        Ok::<_, Box<dyn std::error::Error>>((
            extract_region_totals(&v_batches)?,
            extract_region_totals(&p_batches)?,
        ))
    })?;

    assert_eq!(vortex_rows, parquet_rows);
    assert_eq!(
        vortex_rows,
        vec![
            ("apac".to_owned(), 4_505_i128, 1_i64),
            ("emea".to_owned(), 8_815_i128, 2_i64),
        ]
    );
    Ok(())
}

struct CommittedSaleFixture {
    manifest: DatasetManifest,
    hash: String,
    held: ManifestFile,
    valid_time: Vec<ValidRange>,
}

fn committed_vortex_sale_manifest(
    store: &mut CellStore,
) -> Result<CommittedSaleFixture, Box<dyn std::error::Error>> {
    let data = ManifestFile::vortex(
        "s3://lake/shop_sale/data/part-000.vortex".to_owned(),
        "33".repeat(32),
        10,
        4096,
    );
    let held = ManifestFile::vortex(
        "s3://lake/shop_sale/held/empty.vortex".to_owned(),
        "44".repeat(32),
        0,
        64,
    );
    let valid_time = vec![ValidRange {
        column: "saleDate".to_owned(),
        from: "2026-01-01".to_owned(),
        to: "2026-01-31".to_owned(),
    }];
    let manifest = build_manifest(store, data, held.clone(), valid_time.clone())?;
    let (hash, _receipt) =
        store.commit_dataset_manifest(MAIN_WORLD, "org_demo/dev", 3_000, &manifest, None)?;
    Ok(CommittedSaleFixture {
        manifest,
        hash,
        held,
        valid_time,
    })
}

#[test]
fn iceberg_v2_export_and_import_round_trip() -> TestResult {
    let mut store = open_sale_store()?;
    let CommittedSaleFixture {
        manifest,
        hash: manifest_hash,
        held,
        valid_time,
    } = committed_vortex_sale_manifest(&mut store)?;

    let export =
        export_manifest_to_iceberg_v2(&manifest, "s3://lake/shop_sale/", 1_770_000_000_000)?;
    assert_eq!(export.metadata.format_version, ICEBERG_FORMAT_VERSION_V2);
    assert_eq!(
        export
            .metadata
            .properties
            .get("norn.manifest.hash")
            .map(String::as_str),
        Some(manifest_hash.as_str())
    );
    assert_eq!(
        export
            .metadata
            .properties
            .get("norn.pins.definitions_version")
            .map(String::as_str),
        Some("0")
    );
    assert_eq!(
        export
            .metadata
            .properties
            .get("norn.pins.model_hash")
            .map(String::as_str),
        Some(manifest.pins.model_hash.as_str())
    );
    assert_eq!(
        export
            .metadata
            .properties
            .get("norn.pins.laws")
            .map(String::as_str),
        Some(manifest.pins.laws.as_str())
    );
    assert_eq!(
        export
            .metadata
            .properties
            .get("norn.valid_time.saleDate.from")
            .map(String::as_str),
        Some("2026-01-01")
    );
    assert_eq!(
        export
            .manifest_entries
            .first()
            .map(|e| e.file_format.as_str()),
        Some("VORTEX")
    );
    let export_again =
        export_manifest_to_iceberg_v2(&manifest, "s3://lake/shop_sale", 1_770_000_000_000)?;
    assert_eq!(export.metadata_sha256, export_again.metadata_sha256);

    let target_table = store.analytics_table("shop.Sale")?;
    let plan = import_iceberg_v2_to_dataset_plan(
        &export.metadata_json,
        &export.manifest_entries,
        &target_table,
        export.metadata.current_snapshot_id,
    )?;
    assert_eq!(plan.total_rows, 10);
    assert_eq!(
        plan.files.first().map(|f| f.format),
        Some(ColumnarFormat::Vortex)
    );

    let mut fresh_store = open_sale_store()?;
    let binding = BTreeMap::new();
    let fresh_pins = fresh_store.dataset_pins("shop.Sale", &binding, "iceberg.import@v1")?;
    let fresh_markings = fresh_store.dataset_markings("shop.Sale", &target_table)?;
    let imported =
        plan.to_dataset_manifest(fresh_pins, binding, fresh_markings, held, valid_time)?;
    let (imported_hash, _receipt) =
        fresh_store.commit_dataset_manifest(MAIN_WORLD, "org_demo/dev", 4_000, &imported, None)?;
    assert_eq!(
        fresh_store
            .dataset_manifest(MAIN_WORLD, "shop.Sale")?
            .map(|c| c.hash),
        Some(imported_hash)
    );
    Ok(())
}

#[test]
fn iceberg_v2_import_fails_closed_on_drift_and_bad_inputs() -> TestResult {
    let mut store = open_sale_store()?;
    let fixture = committed_vortex_sale_manifest(&mut store)?;
    let export =
        export_manifest_to_iceberg_v2(&fixture.manifest, "s3://lake/shop_sale", 1_770_000_000_000)?;
    let target_table = store.analytics_table("shop.Sale")?;
    let base_entry = export.manifest_entries.first().cloned().ok_or("entry")?;

    let mut bad_v1 = export.metadata.clone();
    bad_v1.format_version = 1;
    let err_v1 = import_iceberg_v2_to_dataset_plan(
        &serde_json::to_string(&bad_v1)?,
        &export.manifest_entries,
        &target_table,
        None,
    );
    assert!(matches!(
        err_v1,
        Err(IcebergFederationError::UnsupportedFormatVersion(1))
    ));
    assert_eq!(
        err_v1.err().map(|e| e.code()),
        Some("iceberg.unsupported_format_version")
    );

    let err_snap = import_iceberg_v2_to_dataset_plan(
        &export.metadata_json,
        &export.manifest_entries,
        &target_table,
        Some(999_999_999),
    );
    assert_eq!(
        err_snap.err().map(|e| e.code()),
        Some("iceberg.missing_snapshot")
    );

    let mut drifted_scale = export.metadata.clone();
    if let Some(schema) = drifted_scale.schemas.first_mut()
        && let Some(field) = schema.fields.iter_mut().find(|f| f.name == "amount")
    {
        field.field_type = "decimal(38, 4)".to_owned();
    }
    let err_type = import_iceberg_v2_to_dataset_plan(
        &serde_json::to_string(&drifted_scale)?,
        &export.manifest_entries,
        &target_table,
        None,
    );
    assert_eq!(
        err_type.err().map(|e| e.code()),
        Some("iceberg.schema_drift.incompatible_type")
    );

    let mut missing_col = export.metadata;
    if let Some(schema) = missing_col.schemas.first_mut() {
        schema.fields.retain(|f| f.name != "sku");
    }
    let err_missing = import_iceberg_v2_to_dataset_plan(
        &serde_json::to_string(&missing_col)?,
        &export.manifest_entries,
        &target_table,
        None,
    );
    assert_eq!(
        err_missing.err().map(|e| e.code()),
        Some("iceberg.schema_drift.missing_column")
    );

    let bad_fmt = vec![IcebergDataFileEntry {
        file_format: "ORC".to_owned(),
        ..base_entry.clone()
    }];
    let err_fmt =
        import_iceberg_v2_to_dataset_plan(&export.metadata_json, &bad_fmt, &target_table, None);
    assert_eq!(
        err_fmt.err().map(|e| e.code()),
        Some("iceberg.unsupported_file_format")
    );

    let bad_sha = vec![IcebergDataFileEntry {
        sha256: "not-a-valid-sha".to_owned(),
        ..base_entry
    }];
    let err_sha =
        import_iceberg_v2_to_dataset_plan(&export.metadata_json, &bad_sha, &target_table, None);
    assert_eq!(
        err_sha.err().map(|e| e.code()),
        Some("iceberg.invalid_data_file")
    );
    Ok(())
}
