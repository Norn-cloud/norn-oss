//! MANIFEST-LAWS-1 and LAW-01 through LAW-05 across staged bulk and per-row evaluation.
#![cfg(all(feature = "duckdb", feature = "native"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines,
    missing_docs,
    reason = "set-based versus per-row correspondence"
)]

use super::dataset_cell as support;
use crate::hegel_support::{assert_hegel, draw, gs};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use super::analytics_backend::{Engine, Settings, lineage_keys};
use super::dataset_cell::{Cell, Field};
use norn_cell::analytics::{
    FileFormat, FileSource, LandRequest, LandResponse, LoadRequest, ResidueRow, SettleRequest,
    StoreRequest, StoredObject, TenantId,
};
use norn_cell::dataset_law_rule_key as rule_key;
use norn_ir::RuntimeValue as Value;
use norn_kernel::{LogicalTime, ObservationId, Observed, Provenance};
use norn_testkit::hegel::{Hegel, Settings as HegelSettings, generators as gs};
use serde_json::json;

const TYPE: &str = "bench.RetailLine";
const FIELDS: [&str; 8] = [
    "id",
    "invoice",
    "code",
    "quantity",
    "price",
    "customer",
    "country",
    "occurred_at",
];
type Law = (&'static str, &'static str, &'static str);
const FUNCTION: Law = (
    "retail_sign",
    "warning",
    r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":0,"lo":"-79228162514264337593543950335","hi":"79228162514264337593543950335"},"op":{"kind":"read","path":{"alias":"self","property":"quantity"}}},{"id":1,"ty":{"kind":"decimal","scale":0,"lo":"0","hi":"0"},"op":{"kind":"const","value":{"kind":"decimal","value":"0"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}},{"id":3,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"invoice"}}},{"id":4,"ty":{"kind":"int","lo":0,"hi":65536},"op":{"kind":"un","fun":"len","arg":3}},{"id":5,"ty":{"kind":"int","lo":2,"hi":2},"op":{"kind":"const","value":{"kind":"int","value":2}}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":4,"rhs":5}},{"id":7,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":2,"rhs":6}}],"result":7}}"#,
);
const COUNTRY: Law = (
    "country_known",
    "error",
    r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"country"}}},{"id":1,"ty":{"kind":"text","maxBytes":2},"op":{"kind":"const","value":{"kind":"text","value":"XX"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}},{"id":3,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"not","arg":2}}],"result":3}}"#,
);
const PRICE: Law = (
    "price_nonnegative",
    "error",
    r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"op":{"kind":"read","path":{"alias":"self","property":"price"}}},{"id":1,"ty":{"kind":"decimal","scale":3,"lo":"0.000","hi":"0.000"},"op":{"kind":"const","value":{"kind":"decimal","value":"0.000"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":0,"rhs":1}}],"result":2}}"#,
);
const LAWS: [Law; 7] = [
    PRICE,
    COUNTRY,
    (
        "customer_named",
        "warning",
        r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":65536}},"op":{"kind":"read","path":{"alias":"self","property":"customer"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":4,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":2,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"unwrap","value":0}}],"result":2},"otherwise":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":6},"op":{"kind":"const","value":{"kind":"text","value":"nobody"}}}],"result":3}}},{"id":5,"ty":{"kind":"text","maxBytes":4},"op":{"kind":"const","value":{"kind":"text","value":"void"}}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":4,"rhs":5}}],"result":6}}"#,
    ),
    (
        "line_total_bounded",
        "error",
        r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"op":{"kind":"read","path":{"alias":"self","property":"price"}}},{"id":1,"ty":{"kind":"decimal","scale":0,"lo":"-79228162514264337593543950335","hi":"79228162514264337593543950335"},"op":{"kind":"read","path":{"alias":"self","property":"quantity"}}},{"id":2,"ty":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"op":{"kind":"bin","fun":"mul","lhs":0,"rhs":1}},{"id":3,"ty":{"kind":"decimal","scale":3,"lo":"12.000","hi":"12.000"},"op":{"kind":"const","value":{"kind":"decimal","value":"12.000"}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"le","lhs":2,"rhs":3}},{"id":5,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"invoice"}}},{"id":6,"ty":{"kind":"text","maxBytes":2},"op":{"kind":"const","value":{"kind":"text","value":"C1"}}},{"id":7,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":5,"rhs":6}},{"id":8,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":4,"rhs":7}}],"result":8}}"#,
    ),
    (
        "nested_connectives",
        "error",
        r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"country"}}},{"id":1,"ty":{"kind":"text","maxBytes":2},"op":{"kind":"const","value":{"kind":"text","value":"XX"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}},{"id":3,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"invoice"}}},{"id":4,"ty":{"kind":"text","maxBytes":2},"op":{"kind":"const","value":{"kind":"text","value":"C1"}}},{"id":5,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":3,"rhs":4}},{"id":6,"ty":{"kind":"decimal","scale":0,"lo":"-79228162514264337593543950335","hi":"79228162514264337593543950335"},"op":{"kind":"read","path":{"alias":"self","property":"quantity"}}},{"id":7,"ty":{"kind":"decimal","scale":0,"lo":"2","hi":"2"},"op":{"kind":"const","value":{"kind":"decimal","value":"2"}}},{"id":8,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":6,"rhs":7}},{"id":9,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"not","arg":8}},{"id":10,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":5,"rhs":9}},{"id":11,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":2,"rhs":10}},{"id":12,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"not","arg":11}}],"result":12}}"#,
    ),
    (
        "customer_null_or_named",
        "warning",
        r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":65536}},"op":{"kind":"read","path":{"alias":"self","property":"customer"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"not","arg":1}},{"id":5,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"unwrap","value":0}}],"result":3},"otherwise":{"lets":[{"id":4,"ty":{"kind":"text","maxBytes":0},"op":{"kind":"const","value":{"kind":"text","value":""}}}],"result":4}}},{"id":6,"ty":{"kind":"text","maxBytes":4},"op":{"kind":"const","value":{"kind":"text","value":"void"}}},{"id":7,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":5,"rhs":6}},{"id":8,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"or","lhs":2,"rhs":7}}],"result":8}}"#,
    ),
    (
        "customer_not_composed",
        "warning",
        r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":65536}},"op":{"kind":"read","path":{"alias":"self","property":"customer"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":4,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":2,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"unwrap","value":0}}],"result":2},"otherwise":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":0},"op":{"kind":"const","value":{"kind":"text","value":""}}}],"result":3}}},{"id":5,"ty":{"kind":"text","maxBytes":2},"op":{"kind":"const","value":{"kind":"text","value":"\u00e9"}}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":4,"rhs":5}}],"result":6}}"#,
    ),
];

fn field(id: &'static str, kind: serde_json::Value) -> Field {
    Field {
        id,
        kind,
        required: id != "customer",
    }
}
fn decimal(id: &'static str, scale: u32, kind: &str) -> Field {
    field(
        id,
        json!({"kind":"decimal","scale":scale,"unit":{"system":"ucum","code":"1"},"additivity":{"kind":kind}}),
    )
}
fn text(id: &'static str) -> Field {
    field(id, json!({"kind":"text"}))
}
fn fields() -> Vec<Field> {
    FIELDS
        .into_iter()
        .map(|id| match id {
            "quantity" => decimal(id, 0, "additive"),
            "price" => decimal(id, 3, "non_additive"),
            "occurred_at" => field(id, json!({"kind":"timestamp","timezone":"utc"})),
            _ => text(id),
        })
        .collect()
}
fn cell(laws: &[Law]) -> (tempfile::TempDir, Cell) {
    support::cell(TYPE, &fields(), laws)
}
fn laws(extra: &[Law]) -> Vec<Law> {
    LAWS.into_iter().chain(extra.iter().copied()).collect()
}

#[derive(Debug, Clone)]
struct Line<'a> {
    invoice: &'a str,
    quantity: i64,
    price: String,
    customer: Option<&'a str>,
    country: &'a str,
    occurred_at: &'a str,
}

impl Line<'_> {
    fn values(&self, row: u64) -> [Option<String>; FIELDS.len()] {
        [
            Some(format!("line-{row}")),
            Some(self.invoice.into()),
            Some("c".into()),
            Some(self.quantity.to_string()),
            Some(self.price.clone()),
            self.customer.map(str::to_owned),
            Some(self.country.into()),
            Some(self.occurred_at.into()),
        ]
    }
}

const INSTANTS: [&str; 4] = [
    "2026-10-01T09:30:00Z",
    "2026-10-01T11:30:00+02:00",
    "2026-10-01T09:30:00.123456789Z",
    "2026-10-01T04:30:00.000000001-05:00",
];

type Finding = (u64, String, bool);

fn per_row(
    cell: &mut Cell,
    lines: &[Line<'_>],
) -> (BTreeSet<Finding>, BTreeSet<u64>, BTreeSet<u64>) {
    let input = norn_cell::mapping_bundle::MappingInput {
        mapping: "bench.dataset.mapping".into(),
        dataset: "Rows".into(),
        connector_instance: "public".into(),
        partition: "sample".into(),
        recorded_at: norn_ir::provenance::UtcTimestamp("2026-11-04T00:00:00Z".into()),
    };
    let mut findings = BTreeSet::new();
    let mut held = BTreeSet::new();
    let mut trusted = BTreeSet::new();
    for (index, line) in lines.iter().enumerate() {
        let row = u64::try_from(index + 1).expect("row");
        let id = format!("line-{row}");
        let mut payload = json!({"id":id,"invoice":line.invoice,"code":"c","quantity":line.quantity,
            "price":"__PRICE__","country":line.country,"occurred_at":line.occurred_at});
        if let Some(customer) = line.customer {
            payload["customer"] = json!(customer);
        }
        let text = payload.to_string().replace("\"__PRICE__\"", &line.price);
        let Ok(payload) = Value::from_json_text(&text) else {
            held.insert(row);
            continue;
        };
        let observed = Observed {
            id: ObservationId(format!("row-{row}")),
            provenance: Provenance {
                source: "Bench".into(),
                source_id: id.clone(),
                mapping_version: "pipeline/1".into(),
                observed_at: LogicalTime::from_millis(1_793_750_400_000),
            },
            input: norn_ir::runtime_object! {"contract"=>"norn.raw_observation/v1", "source"=>"Bench",
            "source_id"=>id, "event_id"=>format!("row-{row}"), "source_version"=>"2",
            "pipeline_version"=>"pipeline/1", "kind"=>"upsert", "extracted_at"=>1_793_750_400_000u64,
            "payload"=>payload,
            "payload_digest"=>norn_ir::canonical::HashProfile::Norn1.hash_json(&text).expect("digest")},
        };
        let (bundle, _) = cell
            .inject_mapping_bundle(&observed, &input)
            .expect("captured");
        let _processed = cell.process_mapping_bundle(&bundle);
        let model = cell.owner().model().clone();
        let catalog = norn_kernel::TypeCatalog::new(model.object_types())
            .with_interfaces(model.interfaces())
            .with_property_types(model.property_types())
            .with_governing_laws(model.law_artifacts());
        let reader = cell.owner().read();
        let Some(record) = reader.object("main", TYPE, &id).expect("read") else {
            held.insert(row);
            continue;
        };
        for finding in reader
            .observation_findings("main", TYPE, &id)
            .expect("findings")
        {
            let holds = norn_kernel::snapshot_observe::finding_quarantines(
                &catalog,
                &finding.rule_ref,
                finding.severity,
            )
            .expect("hold class");
            findings.insert((row, rule_key(&finding.rule_ref).expect("rule"), holds));
        }
        if reader
            .observation_is_quarantined("main", &record)
            .expect("quarantine")
        {
            held.insert(row);
        } else {
            trusted.insert(row);
        }
    }
    (findings, held, trusted)
}

fn engine() -> (tempfile::TempDir, Engine) {
    engine_with("256MB")
}

fn engine_with(memory: &str) -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().expect("engine dir");
    let engine = Engine::new(Settings {
        root: dir.path().to_path_buf(),
        memory_limit: memory.into(),
        threads: 1,
    })
    .expect("engine");
    (dir, engine)
}

fn tenant() -> TenantId {
    TenantId::of_scope("synthetic")
}

fn csv(lines: &[Line<'_>]) -> String {
    let mut out = format!("{}\n", FIELDS.join(","));
    for (index, line) in lines.iter().enumerate() {
        let values = line.values(u64::try_from(index + 1).expect("row"));
        let fields = values.map(Option::unwrap_or_default);
        writeln!(out, "{}", fields.join(",")).expect("write row");
    }
    out
}

fn land(
    engine: &Engine,
    cell: &Cell,
    bytes: &[u8],
    format: FileFormat,
    page: u32,
) -> (
    LandRequest,
    Result<LandResponse, norn_cell::analytics::EngineRefusal>,
) {
    let mut request = land_request(cell, bytes, format);
    request.residue_page = page;
    let landed = engine.land(&request, |mut file| {
        file.write_all(bytes).expect("source");
        Ok(())
    });
    if let Ok(landed) = &landed {
        request.attempt.clone_from(&landed.attempt);
    }
    (request, landed)
}

fn scratch(root: &Path) -> PathBuf {
    root.join("t").join(tenant().as_str()).join("scratch")
}
fn files(root: &Path, attempt: &str) -> (PathBuf, PathBuf) {
    let dir = scratch(root).join(attempt);
    (dir.join("data.parquet"), dir.join("held.parquet"))
}

fn land_request(cell: &Cell, bytes: &[u8], format: FileFormat) -> LandRequest {
    let store = cell.owner();
    let table = store.analytics_table(TYPE).expect("table");
    let checks = store.dataset_checks(TYPE, &table).expect("checks");
    LandRequest {
        load: LoadRequest {
            tenant: tenant(),
            table,
            load: "land-1".into(),
            file: FileSource {
                url: String::new(),
                uri: "s3://synthetic/uploads/lines".into(),
                sha256: norn_cell::analytics::hex_digest(bytes),
                format,
            },
            headers: BTreeMap::new(),
        },
        pins: store
            .dataset_pins(TYPE, &BTreeMap::new(), "bench.dataset.mapping@test")
            .expect("pins"),
        landing: "landing-1".into(),
        attempt: String::new(),
        checks,
        residue_page: 7,
    }
}

fn settle_all(
    engine: &Engine,
    cell: &Cell,
    request: &LandRequest,
    mut landed: LandResponse,
) -> (LandResponse, u64, Vec<ResidueRow>) {
    let store = cell.owner();
    let mut residue_rows = 0;
    let mut seen = Vec::new();
    while landed.residue_total > 0 {
        let page = std::mem::take(&mut landed.residue);
        assert!(
            serde_json::to_string(&page).expect("page").len()
                <= norn_cell::analytics::RESIDUE_PAGE_BYTES
        );
        residue_rows += u64::try_from(page.len()).expect("page");
        let findings = store
            .residue_findings(TYPE, &request.load.table, &page)
            .expect("per-row residue");
        for finding in &findings {
            let row = page
                .iter()
                .find(|r| r.row == finding.row)
                .expect("a residue row");
            assert!(row.rules.contains(&finding.rule), "{finding:?}");
        }
        let through = page.last().expect("a residue page").row;
        seen.extend(page);
        landed = engine
            .settle(&SettleRequest {
                land: request.clone(),
                through,
                findings,
            })
            .expect("settled");
    }
    (landed, residue_rows, seen)
}

fn parquet_rows(path: &Path, column: &str) -> Vec<(u64, Option<String>, bool)> {
    let conn = duckdb::Connection::open_in_memory().expect("reader");
    let mut statement = conn
        .prepare(&format!(
            "SELECT \":row\", {column} FROM read_parquet('{}') ORDER BY 1",
            path.display()
        ))
        .expect("rows");
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, Option<String>>(1).unwrap_or(None),
                row.get::<_, Option<bool>>(2)
                    .unwrap_or(None)
                    .unwrap_or(false),
            ))
        })
        .expect("rows");
    rows.map(|row| row.expect("row")).collect()
}

fn parquet_query(query: &str) -> Vec<u8> {
    let scratch = tempfile::tempdir().expect("scratch");
    let path = scratch.path().join("lines.parquet");
    duckdb::Connection::open_in_memory()
        .expect("writer")
        .execute_batch(&format!(
            "COPY ({query}) TO '{}' (FORMAT parquet)",
            path.display()
        ))
        .expect("parquet written");
    std::fs::read(path).expect("parquet")
}

fn parquet(lines: &[Line<'_>]) -> Vec<u8> {
    let quote = |value: Option<String>| {
        value.map_or_else(
            || "CAST(NULL AS VARCHAR)".into(),
            |value| format!("'{}'", value.replace('\'', "''")),
        )
    };
    let rows = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let row = line
                .values(u64::try_from(index + 1).expect("row"))
                .map(quote);
            format!("({})", row.join(", "))
        })
        .collect::<Vec<_>>();
    parquet_query(&format!(
        "SELECT * FROM (VALUES {}) AS t({})",
        rows.join(", "),
        FIELDS.join(", ")
    ))
}

struct SetBased {
    findings: BTreeSet<Finding>,
    held: BTreeSet<u64>,
    data: BTreeSet<u64>,
    residue: u64,
    rows: Vec<ResidueRow>,
}

fn assert_held_values(held: &Path, lines: &[Line<'_>]) {
    let conn = duckdb::Connection::open_in_memory().expect("reader");
    let mut statement = conn
        .prepare(&format!(
            "SELECT \":row\", {} FROM read_parquet('{}') WHERE \":rule\" IS NOT NULL ORDER BY 1",
            FIELDS.join(", "),
            held.display()
        ))
        .expect("held values");
    let rows = statement
        .query_map([], |row| {
            let mut values = Vec::new();
            for i in 1..=FIELDS.len() {
                values.push(row.get::<_, Option<String>>(i)?);
            }
            Ok((row.get::<_, u64>(0)?, values))
        })
        .expect("held values");
    for row in rows {
        let (row, values) = row.expect("held row");
        let line = &lines[usize::try_from(row - 1).expect("row")];
        let mut expected = line.values(row);
        expected[4] = Some(
            norn_ir::Decimal::parse(&line.price)
                .expect("typed price")
                .canonical(),
        );
        assert_eq!(values, expected, "the held values of row {row}");
    }
}

fn set_based(cell: &Cell, bytes: &[u8], format: FileFormat, lines: &[Line<'_>]) -> SetBased {
    let (dir, engine) = engine();
    let (request, landed) = land(&engine, cell, bytes, format, 7);
    let (landed, residue, rows) = settle_all(&engine, cell, &request, landed.expect("land"));
    let (data, held_path) = files(dir.path(), &landed.attempt);
    assert_held_values(&held_path, lines);
    let mut findings = BTreeSet::new();
    let mut held = BTreeSet::new();
    for (row, rule, holds) in parquet_rows(&held_path, "\":rule\", \":holds\"") {
        if let Some(rule) = rule {
            findings.insert((row, rule, holds));
        }
        if holds {
            held.insert(row);
        }
    }
    let data: BTreeSet<u64> = parquet_rows(&data, "CAST(NULL AS VARCHAR), CAST(NULL AS BOOLEAN)")
        .into_iter()
        .map(|(row, _, _)| row)
        .collect();
    let held_by_rules = findings
        .iter()
        .filter(|(_, _, holds)| *holds)
        .map(|(row, _, _)| *row)
        .collect::<BTreeSet<_>>();
    let count = |n: usize| u64::try_from(n).expect("row count");
    assert_eq!(landed.held_by_rules, count(held_by_rules.len()));
    assert_eq!(landed.data.as_ref().expect("data").rows, count(data.len()));
    assert_eq!(landed.load.rows, count(data.len() + held_by_rules.len()));
    assert!(data.is_disjoint(&held), "held row in data file");
    SetBased {
        findings,
        held,
        data,
        residue,
        rows,
    }
}

fn plain(customer: Option<&str>) -> Line<'_> {
    Line {
        invoice: "A1",
        quantity: 1,
        price: "1.5".into(),
        customer,
        country: "GB",
        occurred_at: INSTANTS[0],
    }
}

fn parity(cell: &mut Cell, lines: &[Line<'_>], format: FileFormat) -> SetBased {
    let bytes = match format {
        FileFormat::Csv => csv(lines).into_bytes(),
        FileFormat::Parquet => parquet(lines),
    };
    let set = set_based(cell, &bytes, format, lines);
    let (findings, held, trusted) = per_row(cell, lines);
    assert_eq!(set.findings, findings);
    assert_eq!(set.held, held);
    assert_eq!(set.data, trusted);
    set
}

#[test]
fn lowered_and_residual_laws_match_per_row_evaluation() {
    const PRICES: [&str; 6] = [
        "79228162514264337593543950.335",
        "-79228162514264337593543950.335",
        "0.001",
        "-0.001",
        "80000000000000000000000000000",
        "-79228162514264337593543950.336",
    ];
    for extra in [&[][..], &[FUNCTION][..]] {
        Hegel::new(|tc| {
            let n = tc.draw(gs::integers::<usize>().min_value(1).max_value(23));
            let ordinary = (0..n).map(|_| Line {
                invoice: tc.draw(gs::sampled_from(&["A1", "A2", "C1", "C9"])),
                quantity: tc.draw(gs::integers::<i64>().min_value(-3).max_value(5)),
                price: norn_ir::Decimal::parse(&format!(
                    "{}e-3",
                    tc.draw(gs::integers::<i64>().min_value(-2_000).max_value(4_999))
                ))
                .expect("price")
                .canonical(),
                customer: tc.draw(gs::sampled_from(&[
                    None,
                    Some("ann"),
                    Some("void"),
                    Some("bob"),
                    Some("é"),
                    Some("e\u{301}"),
                ])),
                country: tc.draw(gs::sampled_from(&["GB", "FR", "XX"])),
                occurred_at: tc.draw(gs::sampled_from(&INSTANTS)),
            });
            let edges = PRICES.into_iter().map(|price| Line {
                invoice: tc.draw(gs::sampled_from(&["A1", "C1"])),
                quantity: tc.draw(gs::integers::<i64>().min_value(-1).max_value(1)),
                price: price.into(),
                customer: tc.draw(gs::sampled_from(&[None, Some("ann"), Some("é")])),
                country: tc.draw(gs::sampled_from(&["GB", "XX"])),
                occurred_at: tc.draw(gs::sampled_from(&INSTANTS)),
            });
            let lines = ordinary.chain(edges).collect::<Vec<_>>();
            let decided =
                |line: &Line<'_>| line.customer.is_some_and(|customer| customer != "e\u{301}");
            let (_dir, mut cell) = cell(&laws(extra));
            let set = parity(&mut cell, &lines, FileFormat::Csv);
            let remaining = lines
                .iter()
                .filter(|line| {
                    norn_ir::Decimal::parse(&line.price).is_ok()
                        && (!extra.is_empty() || !decided(line))
                })
                .count();
            assert_eq!(set.residue, u64::try_from(remaining).expect("count"));
            if !extra.is_empty() {
                let store = cell.owner();
                let table = store.analytics_table(TYPE).expect("table");
                let rule = store
                    .dataset_checks(TYPE, &table)
                    .expect("checks")
                    .into_iter()
                    .find(|check| check.label == "law:retail_sign")
                    .expect("function law")
                    .rule;
                for row in &set.rows {
                    if decided(&lines[usize::try_from(row.row - 1).expect("row")]) {
                        assert_eq!(row.rules.as_slice(), std::slice::from_ref(&rule));
                    }
                }
            }
        })
        .settings(
            HegelSettings::new()
                .test_cases(16)
                .derandomize(true)
                .database(None),
        )
        .run();
    }
}

#[test]
fn parquet_text_and_out_of_range_decimals_match_per_row() {
    assert_hegel(5, |tc| {
        let customer = draw(&tc, "[a-z]{3,12}");
        let (_dir, mut cell_with_blanks) = cell(&laws(&[
            (
                "customer_not_empty",
                "error",
                r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":65536}},"op":{"kind":"read","path":{"alias":"self","property":"customer"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":4,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":2,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"unwrap","value":0}}],"result":2},"otherwise":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":5},"op":{"kind":"const","value":{"kind":"text","value":"guest"}}}],"result":3}}},{"id":5,"ty":{"kind":"text","maxBytes":0},"op":{"kind":"const","value":{"kind":"text","value":""}}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":4,"rhs":5}}],"result":6}}"#,
            ),
            (
                "customer_not_blank",
                "warning",
                r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":65536}},"op":{"kind":"read","path":{"alias":"self","property":"customer"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":4,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":2,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"unwrap","value":0}}],"result":2},"otherwise":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":5},"op":{"kind":"const","value":{"kind":"text","value":"guest"}}}],"result":3}}},{"id":5,"ty":{"kind":"text","maxBytes":1},"op":{"kind":"const","value":{"kind":"text","value":" "}}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":4,"rhs":5}}],"result":6}}"#,
            ),
        ]));
        let lines = [
            Some(""),
            Some(" "),
            Some("  "),
            None,
            Some(customer.as_str()),
        ]
        .map(plain);
        let set = parity(&mut cell_with_blanks, &lines, FileFormat::Parquet);
        assert!(set.held.contains(&1));
        assert!(set.findings.iter().any(|(row, _, _)| *row == 2));
        assert!(set.data.contains(&4));

        let (_dir, mut cell) = cell(&[COUNTRY]);
        let lines = [
            "80000000000000000000000000000",
            "-79228162514264337593543950.336",
            "1.5",
        ]
        .map(|price| Line {
            price: price.into(),
            ..plain(Some(customer.as_str()))
        });
        let (_dir, engine) = engine();
        let (_, landed) = land(&engine, &cell, csv(&lines).as_bytes(), FileFormat::Csv, 7);
        assert_eq!(
            landed.expect("land").load.reasons.get("bulk.out_of_range"),
            Some(&2)
        );
        let set = parity(&mut cell, &lines, FileFormat::Csv);
        assert_eq!(set.held, BTreeSet::from([1, 2]));
        assert_eq!(set.data, BTreeSet::from([3]));
    });
}

fn store(engine: &Engine, land: LandRequest, landed: LandResponse) -> String {
    let object = |sha: &str| StoredObject {
        uri: format!("s3://synthetic/{sha}.parquet"),
        url: String::new(),
    };
    let data = object(&landed.data.as_ref().expect("data").sha256);
    let held = object(&landed.held.as_ref().expect("held").sha256);
    engine
        .store(
            &StoreRequest {
                land,
                landed,
                data,
                held,
            },
            |_, _| Ok(()),
        )
        .expect("store")
        .stored
        .expect("cache identity")
}

fn through(landed: &LandResponse) -> u64 {
    landed.residue.last().expect("residue page").row
}

#[test]
fn settled_pages_are_bound_to_the_attempt_and_publication_waits_for_store() {
    assert_hegel(5, |tc| {
        let other = draw(&tc, "other-[a-z]{1,14}");
        use norn_cell::analytics::{ProfileRequest, RowFinding, Source};
        let (_dir, cell) = cell(&laws(&[FUNCTION]));
        let (root, engine) = engine();
        let first = ["XX", "GB", "GB"].map(|country| Line {
            country,
            ..plain(Some("ann"))
        });
        let (request, first) = land(&engine, &cell, csv(&first).as_bytes(), FileFormat::Csv, 7);
        let (first, _, _) = settle_all(&engine, &cell, &request, first.expect("first"));
        let stored = store(&engine, request, first);
        let read = || {
            engine
                .profile(&ProfileRequest {
                    tenant: tenant(),
                    source: Source::Dataset {
                        table: TYPE.into(),
                        load: stored.clone(),
                    },
                    columns: vec!["country".into()],
                    model_pin: String::new(),
                    cell_revision: String::new(),
                })
                .expect("current dataset")
        };
        let current = read();
        let line = Line {
            invoice: "C9",
            quantity: 2,
            price: "3".into(),
            customer: Some("bob"),
            country: "FR",
            occurred_at: INSTANTS[2],
        };
        let bytes = csv(&vec![line; 9]);
        let start = || {
            let (request, landed) = land(&engine, &cell, bytes.as_bytes(), FileFormat::Csv, 7);
            let landed = landed.expect("stage");
            assert_eq!(landed.residue_total, 9);
            assert!(landed.data.is_none());
            assert_eq!(through(&landed), 7);
            (request, landed)
        };
        let (request, pending) = start();
        let (other, retry) = start();
        assert_eq!(read(), current);
        let settle = |land, through, findings| {
            engine.settle(&SettleRequest {
                land,
                through,
                findings,
            })
        };
        let mut load = request.clone();
        load.load.load = "land-2".into();
        let mut pins = request.clone();
        pins.pins.laws = other.into();
        let mut file = request.clone();
        file.load.file.uri = "s3://synthetic/uploads/other".into();
        let findings = cell
            .owner()
            .residue_findings(TYPE, &request.load.table, &pending.residue)
            .expect("findings");
        for (forged, end, findings) in [
            (load, 7, Vec::new()),
            (pins, 7, Vec::new()),
            (file, 7, Vec::new()),
            (request.clone(), 9, findings.clone()),
            (request.clone(), 6, findings),
        ] {
            assert_eq!(
                settle(forged, end, findings)
                    .expect_err("wrong contract or page")
                    .code,
                "core.compute.stale_input"
            );
            assert!(scratch(root.path()).join(&pending.attempt).is_dir());
        }
        let forgery = RowFinding {
            row: pending.residue[0].row,
            rule: "not a rule left to the row".into(),
            label: "law:forged".into(),
            holds: true,
        };
        assert_eq!(
            settle(other.clone(), 7, vec![forgery])
                .expect_err("forged finding")
                .code,
            "bulk.invalid_finding"
        );
        assert_eq!(
            settle(other, 7, vec![]).expect_err("attempt removed").code,
            super::analytics_backend::ATTEMPT_UNKNOWN
        );
        assert_eq!(read(), current);

        let (settled, residue, _) = settle_all(&engine, &cell, &request, pending);
        assert_eq!(residue, retry.residue_total);
        assert_eq!(
            settle(request, 0, vec![]).expect_err("replay").code,
            "core.compute.stale_input"
        );
        let (data, held) = files(root.path(), &settled.attempt);
        assert!(data.exists() && held.exists());
        let (fresh, clean) = start();
        let (clean, _, _) = settle_all(&engine, &cell, &fresh, clean);
        assert_eq!(
            (settled.data, settled.held, settled.findings),
            (clean.data, clean.held, clean.findings)
        );

        let bytes = csv(&[Line {
            quantity: 0,
            ..plain(Some("ann"))
        }]);
        for hold in [false, true] {
            let (request, pending) = land(&engine, &cell, bytes.as_bytes(), FileFormat::Csv, 7);
            let pending = pending.expect("stage");
            let mut findings = cell
                .owner()
                .residue_findings(TYPE, &request.load.table, &pending.residue)
                .expect("findings");
            assert_eq!(findings.len(), 1);
            assert!(findings[0].holds);
            if hold {
                findings[0].holds = false;
            } else {
                findings[0].label = "another rule".into();
            }
            assert_eq!(
                settle(request, through(&pending), findings)
                    .expect_err("forged metadata")
                    .code,
                "bulk.invalid_finding"
            );
            assert!(!scratch(root.path()).join(&pending.attempt).exists());
        }
    });
}

#[test]
fn parquet_instants_import_with_every_nanosecond_and_their_instant() {
    assert_hegel(5, |tc| {
        let fraction = draw(&tc, 0u32..1_000_000_000);
        let (_dir, cell) = cell(&[]);
        let (root, engine) = engine();
        let mut actual = Vec::new();
        for instants in [
            "TIMESTAMP_NS '2026-10-01 09:30:00.123456789', TIMESTAMP_NS '1969-12-31 23:59:59.999999999'",
            "TIMESTAMPTZ '2026-10-01 11:30:00.5+02:00', TIMESTAMPTZ '2026-10-01 04:30:00-05:00'",
            "TIMESTAMP_NS '1677-09-21 00:12:43.9', TIMESTAMP_NS '1677-09-21 00:12:43.5'",
        ] {
            let instants = instants.replace("123456789", &format!("{fraction:09}"));
            let bytes = parquet_query(&format!("SELECT 'line-' || CAST(i AS VARCHAR) AS id, 'A1' AS invoice,
                    'c' AS code, 1 AS quantity, CAST('1.5' AS DECIMAL(18,3)) AS price, CAST(NULL AS VARCHAR) AS customer,
                    'GB' AS country, [{instants}][i] AS occurred_at FROM range(1, 3) AS r(i)"));
            let (_, landed) = land(&engine, &cell, &bytes, FileFormat::Parquet, 7);
            let landed = landed.expect("land");
            assert_eq!(landed.residue_total, 0);
            let (data, _) = files(root.path(), &landed.attempt);
            actual.extend(
                parquet_rows(&data, "occurred_at, CAST(NULL AS BOOLEAN)")
                    .into_iter()
                    .map(|(_, text, _)| text.expect("instant")),
            );
        }
        let expected = [
            format!("2026-10-01T09:30:00.{fraction:09}Z"),
            "1969-12-31T23:59:59.999999999Z".to_owned(),
            "2026-10-01T09:30:00.500000Z".to_owned(),
            "2026-10-01T09:30:00.000000Z".to_owned(),
            "1677-09-21T00:12:43.900000000Z".to_owned(),
            "1677-09-21T00:12:43.500000000Z".to_owned(),
        ];
        assert_eq!(actual, expected);
    });
}

#[test]
fn residue_page_count_and_byte_ceiling_refuse_cleanly() {
    assert_hegel(5, |tc| {
        let sample = draw(&tc, 256usize..4096);
        use norn_cell::analytics::{
            MAX_ENGINE_STEPS, MAX_RESIDUE_PAGES, RESIDUE_EXCEEDED, RESIDUE_PAGE_BYTES,
        };
        assert_eq!(MAX_RESIDUE_PAGES + 2, MAX_ENGINE_STEPS);
        let (_dir, cell) = cell(&laws(&[FUNCTION]));
        let pages = usize::try_from(MAX_RESIDUE_PAGES).expect("pages");
        let wide = "w".repeat(RESIDUE_PAGE_BYTES);
        let over = vec![plain(Some("ann")); pages + 1];
        let (root, engine) = engine();
        for (bytes, format, page) in [
            (csv(&over).into_bytes(), FileFormat::Csv, 1),
            (parquet(&over), FileFormat::Parquet, 1),
            (parquet(&[plain(Some(&wide))]), FileFormat::Parquet, 7),
        ] {
            let (_, landed) = land(&engine, &cell, &bytes, format, page);
            assert_eq!(landed.expect_err("preflight").code, RESIDUE_EXCEEDED);
            assert_eq!(
                std::fs::read_dir(scratch(root.path())).map_or(0, Iterator::count),
                0
            );
        }
        drop(engine);
        assert!(lineage_keys(root.path(), &tenant()).is_empty());

        let (root, engine) = engine_with("256MB");
        let bytes = csv(&over[..pages]);
        let (request, landed) = land(&engine, &cell, bytes.as_bytes(), FileFormat::Csv, 1);
        let (landed, residue, _) = settle_all(
            &engine,
            &cell,
            &request,
            landed.expect("at page count bound"),
        );
        assert_eq!(residue, u64::try_from(pages).expect("pages"));
        assert!(landed.data.is_some());
        store(&engine, request, landed);
        drop(engine);
        assert_eq!(lineage_keys(root.path(), &tenant()), ["lineage:land-1"]);

        let (_root, engine) = engine_with("256MB");
        let page_bytes = |width| {
            let customer = "w".repeat(width);
            let bytes = parquet(&[plain(Some(&customer))]);
            land(&engine, &cell, &bytes, FileFormat::Parquet, 7).1
        };

        let base = page_bytes(sample).expect("small residual row");
        let overhead = serde_json::to_string(&base.residue).expect("page").len() - sample;
        let fits = RESIDUE_PAGE_BYTES - overhead;
        let exact = page_bytes(fits).expect("exact serialized byte limit");
        assert_eq!(
            serde_json::to_string(&exact.residue).expect("page").len(),
            RESIDUE_PAGE_BYTES
        );
        assert_eq!(
            page_bytes(fits + 1)
                .expect_err("page one byte too wide")
                .code,
            RESIDUE_EXCEEDED
        );
    });
}

#[test]
fn wide_residue_rows_page_early_and_settle_once() {
    assert_hegel(5, |tc| {
        let excess = draw(&tc, 1usize..512);
        let (_dir, cell) = cell(&[FUNCTION]);
        let (_root, engine) = engine();
        let width =
            usize::try_from(norn_ir::limit_profile::DEFAULT_STRING_MAX_CHARS).expect("width");
        let count = norn_cell::analytics::RESIDUE_PAGE_BYTES / width + 1;
        let page = u32::try_from(count).expect("page");
        assert!(page <= norn_cell::analytics::RESIDUE_PAGE_ROWS);
        let wide = "w".repeat(width);
        let bytes = csv(&vec![plain(Some(&wide)); count]);
        let (request, landed) = land(&engine, &cell, bytes.as_bytes(), FileFormat::Csv, page);
        let landed = landed.expect("land");
        assert!(landed.residue.len() < count, "byte cap ends the page early");
        let mut invalid = landed.residue[0].clone();
        invalid.values.insert(
            "customer".into(),
            norn_cell::analytics::Value::Text(wide + &"w".repeat(excess)),
        );
        let refusal = cell
            .owner()
            .residue_findings(TYPE, &request.load.table, &[invalid])
            .expect_err("over maxLength");
        assert!(
            matches!(refusal, norn_cell::CellError::DatasetRefused { code: "bulk.unsupported_law", ref detail } if detail.contains("customer") && detail.contains("maxLength")),
            "{refusal}"
        );
        let (_, _, rows) = settle_all(&engine, &cell, &request, landed);
        assert!(rows.iter().map(|row| row.row).eq(1..=u64::from(page)));
    });
}

#[test]
fn a_row_past_the_fuel_budget_is_left_to_the_per_row_path() {
    assert_hegel(5, |tc| {
        let size = draw(&tc, 560_000usize..=600_000);
        let (artifacts, base) = support::artifacts_with(
            TYPE,
            &fields(),
            &[(
                "customer_is_invoice",
                "warning",
                r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":1048576}},"op":{"kind":"read","path":{"alias":"self","property":"customer"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":4,"ty":{"kind":"text","maxBytes":1048576},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":2,"ty":{"kind":"text","maxBytes":1048576},"op":{"kind":"unwrap","value":0}}],"result":2},"otherwise":{"lets":[{"id":3,"ty":{"kind":"text","maxBytes":0},"op":{"kind":"const","value":{"kind":"text","value":""}}}],"result":3}}},{"id":5,"ty":{"kind":"text","maxBytes":1048576},"op":{"kind":"read","path":{"alias":"self","property":"invoice"}}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":4,"rhs":5}}],"result":6}}"#,
            )],
            &[],
            &[("customer", 600_000), ("invoice", 600_000)],
        );
        let (_dir, cell) = support::cell_from_artifacts(&artifacts, &base);
        let (_root, engine) = engine_with("256MB");
        let wide = "a".repeat(size);
        let lines = [
            Line {
                invoice: &wide,
                ..plain(Some(&wide))
            },
            plain(Some("A1")),
        ];
        let (request, landed) = land(&engine, &cell, csv(&lines).as_bytes(), FileFormat::Csv, 7);
        let landed = landed.expect("land");
        assert_eq!(landed.residue_total, 1);
        assert_eq!(landed.residue[0].row, 1);
        assert_fuel_refusal(&cell, &request, &landed);
    });
}

fn assert_fuel_refusal(cell: &Cell, request: &LandRequest, landed: &LandResponse) {
    let refusal = cell
        .owner()
        .residue_findings(TYPE, &request.load.table, &landed.residue)
        .expect_err("fuel exhausted");
    assert!(refusal.to_string().contains("budget"), "{refusal}");
}

#[test]
fn the_fuel_bound_pays_the_typed_property_charge() {
    assert_hegel(5, |tc| {
        let over = draw(&tc, 499_944usize..=500_000);
        const TYPED: usize = 120;
        let mut fields = vec![text("id"), text("a"), text("b")];
        fields.extend(
            (0..TYPED).map(|i| decimal(Box::leak(format!("d{i}").into_boxed_str()), 0, "additive")),
        );
        let (artifacts, base) = support::artifacts_with(
            TYPE,
            &fields,
            &[],
            &[("a_is_b", "self.a == self.b")],
            &[("a", 500_000), ("b", 500_000)],
        );
        let (_dir, typed_cell) = support::cell_from_artifacts(&artifacts, &base);
        let store = typed_cell.owner();
        let table = store.analytics_table(TYPE).expect("table");
        let checks = store.dataset_checks(TYPE, &table).expect("checks");
        assert_eq!(checks.len(), 1);
        let at = usize::try_from((norn_cell::analytics::row_fuel() - checks[0].fuel) / 2)
            .expect("width");

        assert!(over > at + 1);
        let csv = |widths: &[usize]| {
            let columns = fields
                .iter()
                .map(|field| field.id)
                .collect::<Vec<_>>()
                .join(",");
            let mut bytes = format!("{columns}\n");
            let suffix = ["1"; TYPED].join(",");
            for (i, width) in widths.iter().enumerate() {
                let text = "x".repeat(*width);
                writeln!(bytes, "line-{},{text},{text},{suffix}", i + 1).expect("row");
            }
            bytes
        };
        for (widths, row, valid) in [(&[over][..], 1, false), (&[at, at + 1][..], 2, true)] {
            let (root, engine) = engine_with("2GB");
            let bytes = csv(widths);
            let (request, landed) =
                land(&engine, &typed_cell, bytes.as_bytes(), FileFormat::Csv, 7);
            let landed = landed.expect("land");
            assert_eq!(landed.residue_total, 1);
            assert_eq!(landed.residue[0].row, row);
            if valid {
                let mut boundary = landed.residue[0].clone();
                boundary.row = 1;
                for property in ["a", "b"] {
                    boundary.values.insert(
                        property.into(),
                        norn_cell::analytics::Value::Text("x".repeat(at)),
                    );
                }
                assert_eq!(
                    store
                        .residue_findings(TYPE, &request.load.table, &[boundary])
                        .expect("at budget"),
                    Vec::new()
                );
            } else {
                assert_fuel_refusal(&typed_cell, &request, &landed);
                drop(engine);
                assert!(lineage_keys(root.path(), &tenant()).is_empty());
            }
        }
    });
}

#[test]
fn an_integer_is_typed_in_the_signed_64_bit_range() {
    assert_hegel(5, |tc| {
        let distance = draw(&tc, 1i128..100_000);
        let (_dir, cell) = support::cell(
            TYPE,
            &[
                text("id"),
                field(
                    "count",
                    json!({"kind":"integer","additivity":{"kind":"additive"}}),
                ),
            ],
            &[],
        );
        let min = i128::from(i64::MIN);
        let max = i128::from(i64::MAX);
        let mut bytes = "id,count\n".to_owned();
        for (index, value) in [min, max, min - distance, max + distance]
            .into_iter()
            .enumerate()
        {
            writeln!(bytes, "line-{},{value}", index + 1).expect("row");
            let number = Value::from_json_text(value.to_string()).expect("JSON number");
            assert_eq!(
                norn_checker::property_codec::encode(norn_ir::PropertyKind::Integer, &number)
                    .is_ok(),
                index < 2
            );
        }
        let (root, engine) = engine();
        let (request, landed) = land(&engine, &cell, bytes.as_bytes(), FileFormat::Csv, 7);
        let landed = landed.expect("land");
        assert_eq!(landed.load.reasons.get("bulk.out_of_range"), Some(&2));
        assert_eq!(landed.load.rejected, 2);
        let (landed, _, _) = settle_all(&engine, &cell, &request, landed);
        let (data, _) = files(root.path(), &landed.attempt);
        assert_eq!(
            parquet_rows(&data, "CAST(\"count\" AS VARCHAR), CAST(NULL AS BOOLEAN)"),
            [
                (1, Some(min.to_string()), false),
                (2, Some(max.to_string()), false)
            ]
        );
    });
}

#[test]
fn excepted_predicate_laws_match_per_row_evaluation_across_nested_overrides() {
    assert_hegel(5, |tc| {
        let wholesale = draw(&tc, 10i64..500);
        let (cap_p, blk_p, not_xx, whl_p, aud_p, uk_p) = (
            r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"},"op":{"kind":"read","path":{"alias":"self","property":"price"}}},{"id":1,"ty":{"kind":"decimal","scale":3,"lo":"10.000","hi":"10.000"},"op":{"kind":"const","value":{"kind":"decimal","value":"10.000"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"le","lhs":0,"rhs":1}}],"result":2}}"#,
            r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"invoice"}}},{"id":1,"ty":{"kind":"text","maxBytes":5},"op":{"kind":"const","value":{"kind":"text","value":"BLOCK"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}}"#,
            r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"country"}}},{"id":1,"ty":{"kind":"text","maxBytes":2},"op":{"kind":"const","value":{"kind":"text","value":"XX"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}],"result":2}}"#,
            r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"decimal","scale":0,"lo":"-79228162514264337593543950335","hi":"79228162514264337593543950335"},"op":{"kind":"read","path":{"alias":"self","property":"quantity"}}},{"id":1,"ty":{"kind":"decimal","scale":0,"lo":"10","hi":"10"},"op":{"kind":"const","value":{"kind":"decimal","value":"10"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":0,"rhs":1}}],"result":2}}"#,
            r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"invoice"}}},{"id":1,"ty":{"kind":"text","maxBytes":5},"op":{"kind":"const","value":{"kind":"text","value":"AUDIT"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}}"#,
            r#"{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"read","path":{"alias":"self","property":"country"}}},{"id":1,"ty":{"kind":"text","maxBytes":2},"op":{"kind":"const","value":{"kind":"text","value":"UK"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}}"#,
        );
        let defs = [
            PRICE,
            ("price_capped", "error", cap_p),
            ("no_blocked_invoice", "warning", blk_p),
        ];
        let (mut artifacts, base) = support::artifacts(TYPE, &fields(), &defs);
        let ex1 = [
            ("wholesale", "price_capped", whl_p),
            ("audit_block", "wholesale", aud_p),
        ];
        let ex2 = [("allow_uk", "no_blocked_invoice", uk_p)];
        for (law, cond, exs) in [
            ("price_capped", Some(not_xx), &ex1[..]),
            ("no_blocked_invoice", None, &ex2[..]),
        ] {
            let aid = format!("bench.{law}.law");
            let art = artifacts
                .iter_mut()
                .find(|a| a.artifact_id.as_str() == aid)
                .expect("law");
            let mut wire = serde_json::to_value(&*art).expect("law JSON");
            if let Some(c) = cond {
                wire["payload"]["condition"] = serde_json::from_str(c).expect("c");
            } else {
                wire["payload"]["modality"] = json!({"kind":"never"});
            }
            wire["payload"]["exceptions"] = json!(exs.iter().enumerate().map(|(i, (id, par, c))| json!({"id":id,"overrides":par,"condition":serde_json::from_str::<serde_json::Value>(c).expect("e"),"rationale":id,"source":{"artifactId":&aid,"pointer":format!("/payload/exceptions/{i}")}})).collect::<Vec<_>>());
            *art = serde_json::from_value(wire).expect("law");
        }
        let (_dir, mut cell) = support::cell_from_artifacts(&artifacts, &base);
        let table = cell.owner().analytics_table(TYPE).expect("table");
        let checks = cell.owner().dataset_checks(TYPE, &table).expect("checks");
        let check = |label| checks.iter().find(|c| c.label == label).expect("check");
        let cap = check("law:price_capped");
        assert!(check("law:price_nonnegative").predicate.is_some());
        assert!(cap.condition.is_none() && cap.predicate.is_none());
        assert!(
            cap.fuel >= norn_cell::analytics::rule_fuel(0) + 2 * norn_cell::analytics::RULE_FUEL
        );
        let lines = [
            ("IN1", 1, "50", "ann", "XX"),
            ("BLOCK", 1, "5", "bob", "UK"),
            ("IN3", 1, "50", "cat", "FR"),
            ("OK1", wholesale, "50", "dan", "FR"),
            ("AUDIT", wholesale, "50", "eve", "FR"),
            ("BLOCK", 1, "5", "fay", "FR"),
            ("NEG1", 1, "-1", "gus", "FR"),
        ]
        .map(|(invoice, quantity, price, customer, country)| Line {
            invoice,
            quantity,
            price: price.into(),
            country,
            ..plain(Some(customer))
        });
        let set = parity(&mut cell, &lines, FileFormat::Csv);
        assert_eq!(set.residue, 7);
        assert_eq!(set.held, BTreeSet::from([3, 5, 6, 7]));
        assert_eq!(set.data, BTreeSet::from([1, 2, 4]));
    });
}
