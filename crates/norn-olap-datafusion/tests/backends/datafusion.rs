//! Parity suites on `DataFusion`: the engine under test and the hooks a
//! suite uses to inject a fault into, or read back, the engine's JSON catalog
//! and objects.

use std::path::{Path, PathBuf};

use norn_cell::analytics::TenantId;
#[allow(unused_imports, reason = "each suite uses some of these")]
pub(crate) use norn_olap_datafusion::datafusion::{
    ATTEMPT_BUSY, ATTEMPT_UNKNOWN, DATASET_COLD, ENGINE_ID, Engine, Settings,
};

fn catalog_path(root: &Path, tenant: &TenantId) -> PathBuf {
    root.join("t").join(tenant.as_str()).join("catalog.json")
}

#[allow(clippy::expect_used, reason = "test support")]
fn read_catalog(root: &Path, tenant: &TenantId) -> serde_json::Value {
    let text = std::fs::read_to_string(catalog_path(root, tenant)).expect("catalog.json");
    serde_json::from_str(&text).expect("valid catalog JSON")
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

#[allow(dead_code, clippy::expect_used, reason = "a hook only some suites use")]
pub(crate) fn mirror_rows(root: &Path, tenant: &TenantId, table: &str) -> u64 {
    let cat = read_catalog(root, tenant);
    let mut total = 0_u64;
    if let Some(worlds) = cat
        .get("segments")
        .and_then(|s| s.get(table))
        .and_then(|v| v.as_object())
    {
        for segs in worlds.values().filter_map(|v| v.as_array()) {
            for seg in segs {
                if let Some(path) = seg.get("path").and_then(|p| p.as_str()) {
                    total = total.saturating_add(rows_of(path));
                }
            }
        }
    }
    total
}

#[allow(dead_code, clippy::expect_used, reason = "a hook only some suites use")]
pub(crate) fn refuse_meta_key(root: &Path, tenant: &TenantId, key: &str) {
    let dir = root.join("t").join(tenant.as_str());
    std::fs::create_dir_all(&dir).expect("tenant dir");
    std::fs::write(dir.join(".refuse-meta"), format!("{key}\n")).expect("refuse marker");
}

#[allow(dead_code, reason = "a hook only some suites use")]
pub(crate) fn meta(root: &Path, tenant: &TenantId, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(catalog_path(root, tenant)).ok()?;
    let cat: serde_json::Value = serde_json::from_str(&text).ok()?;
    cat.get("meta")?.get(key)?.as_str().map(str::to_owned)
}

#[allow(dead_code, clippy::expect_used, reason = "a hook only some suites use")]
pub(crate) fn dataset_rows(root: &Path, tenant: &TenantId, table: &str) -> u64 {
    let files: serde_json::Value = serde_json::from_str(
        &meta(root, tenant, &format!("files:{table}")).expect("published files"),
    )
    .expect("files");
    rows_of(
        files
            .get("data")
            .and_then(|v| v.as_str())
            .expect("data path"),
    )
}

#[allow(dead_code, reason = "a hook only some suites use")]
pub(crate) fn lineage_keys(root: &Path, tenant: &TenantId) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(catalog_path(root, tenant)) else {
        return Vec::new();
    };
    let Ok(cat) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let mut keys: Vec<String> = cat
        .get("meta")
        .and_then(|m| m.as_object())
        .map_or_default(|map| {
            map.keys()
                .filter(|k| k.starts_with("lineage:"))
                .cloned()
                .collect()
        });
    keys.sort();
    keys
}

#[allow(dead_code, reason = "a hook only some suites use")]
pub(crate) fn mirror_segments(root: &Path, tenant: &TenantId, table: &str) -> Option<u64> {
    let text = std::fs::read_to_string(catalog_path(root, tenant)).ok()?;
    let cat: serde_json::Value = serde_json::from_str(&text).ok()?;
    let count: usize = cat
        .get("segments")?
        .get(table)?
        .as_object()?
        .values()
        .filter_map(|v| v.as_array())
        .map(Vec::len)
        .sum();
    u64::try_from(count).ok()
}
