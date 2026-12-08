//! Parity suites on `DataFusion`: the engine under test and the hooks a
//! suite uses to inject a fault into, or read back, the engine's catalog and
//! objects. Every answer a suite checks must name `datafusion`, so `DuckDB`
//! can never satisfy these suites.

use std::path::Path;

use norn_cell::analytics::TenantId;
#[allow(unused_imports, reason = "each suite uses some of these")]
pub(crate) use norn_olap_datafusion::datafusion::{
    ATTEMPT_BUSY, ATTEMPT_UNKNOWN, DATASET_COLD, ENGINE_ID, Engine, Settings,
};
use redb::{Database, ReadableDatabase as _, ReadableTable as _, TableDefinition};

const META: TableDefinition<'static, &str, &str> = TableDefinition::new("meta");
type SegmentKey<'a> = (&'a str, &'a str, u64);
type SegmentValue<'a> = (&'a str, &'a str);
const SEGMENTS: TableDefinition<'static, SegmentKey<'_>, SegmentValue<'_>> =
    TableDefinition::new("segment");

fn catalog_path(root: &Path, tenant: &TenantId) -> std::path::PathBuf {
    root.join("t").join(tenant.as_str()).join("catalog.redb")
}

#[allow(clippy::expect_used, reason = "test support")]
fn open(root: &Path, tenant: &TenantId) -> (tempfile::NamedTempFile, Database) {
    let copy = tempfile::NamedTempFile::new().expect("temp catalog copy");
    std::fs::copy(catalog_path(root, tenant), copy.path()).expect("copy catalog");
    let db = Database::open(copy.path()).expect("the tenant's catalog");
    (copy, db)
}

#[allow(clippy::expect_used, reason = "test support")]
fn rows_of(path: &str) -> u64 {
    let file = std::fs::File::open(path).expect("an object");
    let reader = parquet::file::reader::SerializedFileReader::new(file).expect("parquet");
    let rows = parquet::file::reader::FileReader::metadata(&reader)
        .file_metadata()
        .num_rows();
    u64::try_from(rows).expect("rows")
}

/// Rows of the mirror table `table` a reader could see: every version in
/// the segments the catalog publishes.
#[allow(dead_code, clippy::expect_used, reason = "a hook only some suites use")]
pub(crate) fn mirror_rows(root: &Path, tenant: &TenantId, table: &str) -> u64 {
    let (_guard, db) = open(root, tenant);
    let tx = db.begin_read().expect("read tx");
    let segs = tx.open_table(SEGMENTS).expect("segments");
    let mut total = 0_u64;
    for row in segs.iter().expect("iter") {
        let (key, val) = row.expect("row");
        if key.value().0 == table {
            total = total.saturating_add(rows_of(val.value().0));
        }
    }
    total
}

/// Make the tenant's catalog refuse to record `key`.
#[allow(dead_code, clippy::expect_used, reason = "a hook only some suites use")]
pub(crate) fn refuse_meta_key(root: &Path, tenant: &TenantId, key: &str) {
    let dir = root.join("t").join(tenant.as_str());
    std::fs::create_dir_all(&dir).expect("tenant dir");
    std::fs::write(dir.join(".refuse-meta"), format!("{key}\n")).expect("refuse marker");
}

/// One catalog record.
#[allow(dead_code, clippy::expect_used, reason = "a hook only some suites use")]
pub(crate) fn meta(root: &Path, tenant: &TenantId, key: &str) -> Option<String> {
    let (_guard, db) = open(root, tenant);
    let tx = db.begin_read().expect("read tx");
    let table = tx.open_table(META).expect("meta");
    table.get(key).expect("meta").map(|v| v.value().to_owned())
}

/// Rows of the current dataset `table`: its published data file's rows.
#[allow(dead_code, clippy::expect_used, reason = "a hook only some suites use")]
pub(crate) fn dataset_rows(root: &Path, tenant: &TenantId, table: &str) -> u64 {
    let files: serde_json::Value = serde_json::from_str(
        &meta(root, tenant, &format!("files:{table}")).expect("published files"),
    )
    .expect("files");
    rows_of(
        files
            .get("data")
            .and_then(serde_json::Value::as_str)
            .expect("data path"),
    )
}

/// Every `lineage:` record key, in order.
#[allow(dead_code, clippy::expect_used, reason = "a hook only some suites use")]
pub(crate) fn lineage_keys(root: &Path, tenant: &TenantId) -> Vec<String> {
    if !catalog_path(root, tenant).exists() {
        return Vec::new();
    }
    let (_guard, db) = open(root, tenant);
    let tx = db.begin_read().expect("read tx");
    let table = tx.open_table(META).expect("meta");
    let mut keys = Vec::new();
    for row in table.range("lineage:"..).expect("lineage") {
        let (k, _) = row.expect("key");
        let key = k.value();
        if !key.starts_with("lineage:") {
            break;
        }
        keys.push(key.to_owned());
    }
    keys
}

/// The segments the catalog publishes for the mirror table `table`.
#[allow(dead_code, reason = "a hook only some suites use")]
pub(crate) fn mirror_segments(root: &Path, tenant: &TenantId, table: &str) -> Option<u64> {
    let copy = tempfile::NamedTempFile::new().ok()?;
    std::fs::copy(catalog_path(root, tenant), copy.path()).ok()?;
    let db = Database::open(copy.path()).ok()?;
    let tx = db.begin_read().ok()?;
    let segs = tx.open_table(SEGMENTS).ok()?;
    let mut count = 0_u64;
    for row in segs.iter().ok()? {
        let (key, _) = row.ok()?;
        if key.value().0 == table {
            count = count.saturating_add(1);
        }
    }
    Some(count)
}
