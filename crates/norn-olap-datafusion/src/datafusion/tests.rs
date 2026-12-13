//! B1 bounds on the adapter: a load past a cell or footer bound refuses and
//! leaves nothing behind; an engine holds a bounded number of landings and
//! evicts idle ones past their time to live, their directories with them.

use std::collections::BTreeMap;
use std::io::Write as _;

use parquet::file::properties::WriterProperties;

use super::{EXHAUSTED, Engine, Settings};
use norn_cell::analytics::{
    FileFormat, FileSource, LandRequest, LoadRequest, TableSchema, TenantId,
};

pub(super) fn engine(memory: &str) -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().expect("engine dir");
    let root = dir.path().to_path_buf();
    let s = Settings {
        root,
        memory_limit: memory.into(),
        threads: 1,
    };
    (dir, Engine::new(s).expect("engine"))
}
fn tenant() -> TenantId {
    TenantId::of_scope("bounds")
}
fn table() -> TableSchema {
    let s =
        r#"{"name":"t.Wide","columns":[{"id":"text","kind":"text","nullable":true}],"pin":"wide"}"#;
    serde_json::from_str(s).expect("table")
}
pub(super) fn source(
    engine: &Engine,
    bytes: &[u8],
    format: FileFormat,
) -> (std::path::PathBuf, LoadRequest) {
    let sha256 = norn_cell::analytics::hex_digest(bytes);
    let load = format!("load-{sha256}");
    let path = engine.scratch(&tenant()).expect("scratch").join(&load);
    std::fs::write(&path, bytes).expect("source");
    let file = FileSource {
        url: String::new(),
        uri: "s3://synthetic/source".into(),
        sha256,
        format,
    };
    let req = LoadRequest {
        tenant: tenant(),
        table: table(),
        load,
        file,
        headers: BTreeMap::new(),
    };
    (path, req)
}
fn staging_is_empty(dir: &std::path::Path) -> bool {
    let staging = dir.join("t").join(tenant().as_str()).join("staging");
    std::fs::read_dir(staging).map_or(true, |mut entries| entries.next().is_none())
}

fn a_cell_past_its_bound_refuses_and_leaves_nothing_staged(size: usize) {
    let (dir, engine) = engine("8MB");
    let mut csv = b"text\n".to_vec();
    csv.extend(std::iter::repeat_n(b'w', size));
    csv.push(b'\n');
    let (path, request) = source(&engine, &csv, FileFormat::Csv);
    let refused = engine
        .load(&request, &path)
        .expect_err("a 3 MiB cell under 8MB");
    assert_eq!(refused.code, EXHAUSTED);
    assert!(staging_is_empty(dir.path()));
}

fn a_footer_past_its_bound_refuses_before_it_is_parsed() {
    let (_dir, engine) = engine("8MB");
    let mut file = b"PAR1".to_vec();
    file.extend([0_u8; 64]);
    file.extend((64_u32 << 20).to_le_bytes());
    file.extend(b"PAR1");
    let (path, request) = source(&engine, &file, FileFormat::Parquet);
    let refused = engine.load(&request, &path).expect_err("a 64 MiB footer");
    assert_eq!(refused.code, EXHAUSTED);
}

/// A landing whose one row is left as residue, so the engine holds it.
fn held_landing(
    engine: &Engine,
    landing: usize,
) -> super::Outcome<norn_cell::analytics::LandResponse> {
    let csv = b"text\nann\n".to_vec();
    let (_path, load) = source(engine, &csv, FileFormat::Csv);
    let req: LandRequest = serde_json::from_value(serde_json::json!({
        "load": load,
        "pins": {"definitionsVersion": 1, "modelHash": "m", "binding": "b", "mapping": "p", "laws": "l"},
        "landing": format!("landing-{landing}"),
        "attempt": "",
        "checks": [{"rule": "r", "label": "l", "holds": true, "expect": true, "fuel": 1}],
        "residuePage": 10
    }))
    .map_err(|e| super::engine_error(e.to_string()))?;
    engine.land(&req, |mut file| {
        file.write_all(&csv)
            .map_err(|e| super::engine_error(e.to_string()))
    })
}

fn landings_are_bounded_and_idle_ones_expire_with_their_files() {
    let (dir, mut engine) = engine("64MB");
    for landing in 0..16 {
        let result = held_landing(&engine, landing).expect("residue");
        assert_eq!(result.residue_total, 1);
    }
    assert_eq!(held_landing(&engine, 16).expect_err("17th").code, EXHAUSTED);
    let scratch = dir.path().join("t").join(tenant().as_str()).join("scratch");
    let count = || std::fs::read_dir(&scratch).map_or(0, Iterator::count);
    assert_eq!(count(), 16);
    engine.attempt_ttl = std::time::Duration::ZERO;
    held_landing(&engine, 17).expect("expired landings make room");
    assert_eq!(count(), 1, "the expired landings' directories are removed");
}

#[test]
fn load_bounds_and_keyless_filters() {
    norn_testkit::assert_hegel(3, |tc| {
        use norn_testkit::hegel::generators as gs;
        let day = tc.draw(gs::integers::<u8>().min_value(1).max_value(28));
        let size = tc.draw(
            gs::integers::<usize>()
                .min_value(3_145_728)
                .max_value(4_194_303),
        );

        use super::query::{Typed, TypedFilter, filters_hold};
        use super::values::Cell;
        let keyless = [Cell::Text(format!("2024-01-{day:02}"))];
        for negate in [false, true] {
            let f = TypedFilter {
                index: 0,
                negate,
                test: Typed::Instant(0, 0),
            };
            assert_eq!(filters_hold(&[f], &keyless), (false, false));
        }
        a_cell_past_its_bound_refuses_and_leaves_nothing_staged(size);
        a_footer_past_its_bound_refuses_before_it_is_parsed();
        landings_are_bounded_and_idle_ones_expire_with_their_files();
        a_parquet_source_decodes_only_declared_columns_as_dictionary_views();
        wide_parquet_rows_load_in_batches_their_size_allows();
    });
}

/// Blocker R2: a Parquet source decodes only its declared columns, and a
/// dictionary-encoded string column is read as views of its dictionary: an
/// undeclared 32 MiB column and a 32 KiB value repeated 1,024 times load
/// under a 16 MiB chunk bound.
fn a_parquet_source_decodes_only_declared_columns_as_dictionary_views() {
    use super::tests_bounds::array_ref;
    use datafusion::arrow::{array::StringArray, record_batch::RecordBatch};
    let (_dir, engine) = engine("64MB");
    let wide = "w".repeat(32 << 10);
    let distinct = (0..1024_u32).map(|i| format!("{i:08}{}", "u".repeat(32 << 10)));
    let repeated = std::iter::repeat_n(wide.as_str(), 1024);
    let extra = array_ref(StringArray::from_iter_values(distinct));
    let text = array_ref(StringArray::from_iter_values(repeated));
    let columns = [("undeclared", extra, true), ("text", text, true)];
    let batch = RecordBatch::try_from_iter_with_nullable(columns).expect("batch");
    let bytes = super::tests_bounds::parquet(&batch, WriterProperties::default());
    let (path, request) = source(&engine, &bytes, FileFormat::Parquet);
    let loaded = engine.load(&request, &path).expect("a bounded load");
    assert_eq!((loaded.rows, loaded.rejected), (1024, 0));
}

/// R3 (B2, B3): wide plain-encoded Parquet rows load in small batches.
fn wide_parquet_rows_load_in_batches_their_size_allows() {
    use super::tests_bounds::{parquet, text_batch};
    let (_dir, engine) = engine("64MB");
    let p = "p".repeat(200 << 10);
    let rows: Vec<String> = (0..300_u32).map(|i| format!("{i:08}{p}")).collect();
    let props = WriterProperties::builder()
        .set_dictionary_enabled(false)
        .build();
    let bytes = parquet(&text_batch(&rows), props);
    let (path, request) = source(&engine, &bytes, FileFormat::Parquet);
    let loaded = engine.load(&request, &path).expect("wide load");
    assert_eq!((loaded.rows, loaded.rejected), (300, 0));
}

#[test]
fn held_merge_matches_in_memory_sort() {
    norn_testkit::assert_hegel(6, |tc| {
        use norn_testkit::hegel::generators as gs;
        let parts = tc.draw(
            gs::vecs(
                gs::vecs(gs::tuples!(
                    gs::integers::<u64>().min_value(1).max_value(4),
                    gs::optional(gs::from_regex("r[0-2]")),
                    gs::from_regex("[a-c]")
                ))
                .min_size(1)
                .max_size(11),
            )
            .min_size(2)
            .max_size(5),
        );

        use super::columnar::{self, Sink};
        use super::files::{Caps, Meter};
        use super::laws::HeldRow;
        use super::staging::{held_schema, write_held};
        let dir = tempfile::tempdir().expect("dir");
        let table = table();
        let mut expected = Vec::new();
        let mut paths = Vec::new();
        for (at, rows) in parts.iter().enumerate() {
            let path = dir.path().join(format!("part-{at}.parquet"));
            let mut sink = Sink::create(&path, &held_schema(&table)).expect("part");
            let mut part = rows.clone();
            part.sort();
            let held = part
                .into_iter()
                .map(|(row, rule, reason)| {
                    expected.push((Some(row), rule.clone(), Some(reason.clone())));
                    HeldRow {
                        row,
                        rule,
                        reason,
                        holds: true,
                        values: vec![Some(row.to_string())],
                    }
                })
                .collect::<Vec<_>>();
            write_held(&mut sink, &table, &held).expect("rows");
            sink.finish().expect("finish");
            paths.push(path);
        }
        let out = dir.path().join("held.parquet");
        let mut sink = Sink::create(&out, &held_schema(&table)).expect("out");
        let meter = Meter::new(Caps::of(1 << 20));
        super::merge::merge_held(&table, &paths, &meter, &mut sink).expect("merge");
        assert_eq!(
            sink.finish().expect("finish"),
            u64::try_from(expected.len()).expect("count")
        );
        let file = std::fs::File::open(&out).expect("open");
        let b = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(file)
            .expect("r");
        let mut keys = Vec::new();
        for batch in b.build().expect("build") {
            let batch = batch.expect("batch");
            let rows = columnar::system(&batch, ":row", columnar::u64_at).expect("rows");
            let rules = columnar::system(&batch, ":rule", columnar::text_at).expect("rules");
            let reasons = columnar::system(&batch, ":reason", columnar::text_at).expect("reasons");
            let pairs = rows.into_iter().zip(rules);
            keys.extend(pairs.zip(reasons).map(|((r, u), s)| (r, u, s)));
        }
        expected.sort();
        assert_eq!(keys, expected);
    });
}
