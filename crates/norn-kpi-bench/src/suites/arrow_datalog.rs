//! `ArrowSnapshotBus` extraction and governed reads (cache miss against cache
//! hit), the two-stage `norn-datalog` recursive bill-of-materials closure over the
//! governed edge batch, and the governed SQL join of that closure with part
//! costs through the sandboxed compose engine.

use std::collections::BTreeMap;
use std::time::Instant;

use norn_cell::compose::{
    ComposeAdditivity, ComposeColumnMeta, ComposeInputView, ComposeLimits, DEFAULT_MAX_MEMORY_BYTES,
};
use norn_ir::v2::core::Footprint;
use norn_ir::v2::label::LabelSet;
use norn_olap_datafusion::compose::compose_views;
use norn_olap_datafusion::datalog_bridge::{
    DatalogBudget, DatalogColumnType, DatalogOutput, DatalogRelation, RecursiveBatch,
    evaluate_recursive,
};
use norn_olap_datafusion::snapshot_bus::{
    ArrowSnapshotBus, ColumnValues, GovernedSlice, SnapshotColumn, SnapshotTable, as_str_iter,
};
use serde_json::{Value, json};

use crate::report::{BenchmarkKpi, KpiError, SuiteConfig, fail};
use crate::stats::{elapsed_nanos, usize_to_u64};

const SUITE: &str = "arrow_datalog";
const CHAIN: usize = 5;
const COST_SPREAD: usize = 97;
const BASE_COST_MINOR: i64 = 100;
const CACHE_ENTRIES: usize = 16;
const MAX_COMPOSE_ROWS: usize = 4_000_000;
const SPEEDUP_FLOOR_MICROS: f64 = 0.001;
const REACH: &str = "reach(A, B) :- bom(A, B).\nreach(A, C) :- reach(A, B), bom(B, C).";
const JOIN_SQL: &str = "SELECT r.ancestor, r.component, c.cost_minor FROM bom_reach r \
                        JOIN part_cost c ON r.component = c.part_id \
                        ORDER BY r.ancestor, r.component";

fn part(index: usize) -> String {
    format!("p{index}")
}

fn cost_minor(index: usize) -> i64 {
    i64::try_from(index.wrapping_rem(COST_SPREAD))
        .unwrap_or_default()
        .saturating_add(BASE_COST_MINOR)
}

/// The bill-of-materials edges over `parts` parts: disjoint chains of
/// `CHAIN` parts, so the closure grows linearly with `parts`.
#[must_use]
pub fn bom_edges(parts: usize) -> Vec<(String, String)> {
    (1..parts)
        .filter(|child| child.wrapping_rem(CHAIN) != 0)
        .map(|child| (part(child.saturating_sub(1)), part(child)))
        .collect()
}

/// The closure size of [`bom_edges`]: each part reaches back to every
/// earlier part of its chain.
#[must_use]
pub fn closure_rows(parts: usize) -> usize {
    (0..parts)
        .map(|index| index.wrapping_rem(CHAIN))
        .fold(0, usize::saturating_add)
}

/// The `Part` and `Bom` snapshot tables of `parts` parts, all at the bottom label.
#[must_use]
pub fn snapshot(parts: usize) -> [SnapshotTable; 2] {
    let ids = (0..parts).map(|index| Some(part(index))).collect();
    let costs = (0..parts)
        .map(|index| Some(i128::from(cost_minor(index))))
        .collect();
    let edges = bom_edges(parts);
    let parents = edges.iter().map(|edge| Some(edge.0.clone())).collect();
    let children = edges.iter().map(|edge| Some(edge.1.clone())).collect();
    let quantities = vec![Some(2); edges.len()];
    let bottom = LabelSet::default();
    let cost = ColumnValues::Decimal {
        precision: 18,
        scale: 2,
        values: costs,
    };
    [
        SnapshotTable::new(
            "Part",
            Vec::new(),
            vec![
                SnapshotColumn::new("id", bottom.clone(), ColumnValues::Text(ids)),
                SnapshotColumn::new("cost", bottom.clone(), cost),
            ],
        ),
        SnapshotTable::new(
            "Bom",
            Vec::new(),
            vec![
                SnapshotColumn::new("parent", bottom.clone(), ColumnValues::Text(parents)),
                SnapshotColumn::new("child", bottom.clone(), ColumnValues::Text(children)),
                SnapshotColumn::new("qty", bottom, ColumnValues::Int(quantities)),
            ],
        ),
    ]
}

/// The read footprint of `properties` of table `alias`.
///
/// # Errors
///
/// A [`KpiError`] when the footprint does not decode.
pub fn footprint(alias: &str, properties: &[&str]) -> Result<Footprint, KpiError> {
    let reads: Vec<Value> = properties
        .iter()
        .map(|property| json!({"alias": alias, "property": property}))
        .collect();
    serde_json::from_value(json!({ "reads": reads })).map_err(fail(SUITE))
}

/// The recursive closure of the governed `Bom` batch of `slice`, checked
/// against [`closure_rows`] of `parts`.
///
/// # Errors
///
/// A [`KpiError`] when the bus withheld the table, the bridge refused, or the
/// closure has the wrong size.
pub fn closure_of(slice: &GovernedSlice, parts: usize) -> Result<RecursiveBatch, KpiError> {
    let bom = slice
        .table("Bom")
        .ok_or_else(|| KpiError::new(SUITE, "the bus withheld Bom"))?;
    let relation = DatalogRelation {
        predicate: "bom",
        batch: bom,
        columns: &["parent", "child"],
        acyclic: true,
    };
    let columns = [
        ("ancestor", DatalogColumnType::Text),
        ("component", DatalogColumnType::Text),
    ];
    let output = DatalogOutput {
        predicate: "reach",
        columns: &columns,
    };
    let want = closure_rows(parts);
    let budget = DatalogBudget::new(parts, want.max(1));
    let closure = evaluate_recursive(REACH, &[relation], &output, budget).map_err(fail(SUITE))?;
    let got = closure.batch.num_rows();
    if got != want {
        let detail = format!("closure of {parts} parts has {got} rows, want {want}");
        return Err(KpiError::new(SUITE, detail));
    }
    Ok(closure)
}

struct BusSamples {
    extract: Vec<u64>,
    miss: Vec<u64>,
    hit: Vec<u64>,
}

fn bus_samples(
    bus: &ArrowSnapshotBus,
    tables: &[SnapshotTable],
    edges: &Footprint,
    samples: usize,
) -> Result<BusSamples, KpiError> {
    let clearance = LabelSet::default();
    let mut out = BusSamples {
        extract: Vec::with_capacity(samples),
        miss: Vec::with_capacity(samples),
        hit: Vec::with_capacity(samples),
    };
    for index in 0..samples {
        let version = usize_to_u64(index).saturating_add(1);
        let start = Instant::now();
        bus.publish(version, tables).map_err(fail(SUITE))?;
        out.extract.push(elapsed_nanos(start));
        let start = Instant::now();
        bus.read(&clearance, edges).map_err(fail(SUITE))?;
        out.miss.push(elapsed_nanos(start));
        let start = Instant::now();
        bus.read(&clearance, edges).map_err(fail(SUITE))?;
        out.hit.push(elapsed_nanos(start));
    }
    let stats = bus.stats().map_err(fail(SUITE))?;
    let rounds = usize_to_u64(samples);
    if stats.cache_hits != rounds || stats.cache_misses != rounds {
        let detail = format!("bus counted {stats:?} over {rounds} miss/hit rounds");
        return Err(KpiError::new(SUITE, detail));
    }
    Ok(out)
}

fn reach_view(closure: &RecursiveBatch) -> Result<ComposeInputView, KpiError> {
    let ancestors = as_str_iter(&closure.batch, "ancestor").map_err(fail(SUITE))?;
    let components = as_str_iter(&closure.batch, "component").map_err(fail(SUITE))?;
    let rows = ancestors
        .zip(components)
        .map(|(ancestor, component)| {
            BTreeMap::from([
                ("ancestor".to_owned(), json!(ancestor)),
                ("component".to_owned(), json!(component)),
            ])
        })
        .collect();
    Ok(view(
        "bom_reach",
        &[("ancestor", true), ("component", true)],
        rows,
    ))
}

fn cost_view(parts: usize) -> ComposeInputView {
    let rows = (0..parts)
        .map(|index| {
            BTreeMap::from([
                ("part_id".to_owned(), json!(part(index))),
                ("cost_minor".to_owned(), json!(cost_minor(index))),
            ])
        })
        .collect();
    let mut view = view(
        "part_cost",
        &[("part_id", true), ("cost_minor", false)],
        rows,
    );
    for column in &mut view.columns {
        if !column.is_key {
            column.currency = Some("EGP".to_owned());
            column.additivity = ComposeAdditivity::Additive;
        }
    }
    view
}

fn view(
    name: &str,
    columns: &[(&str, bool)],
    rows: Vec<BTreeMap<String, Value>>,
) -> ComposeInputView {
    ComposeInputView {
        view_name: name.to_owned(),
        snapshot_seq: 1,
        read_receipt_sha256: "ab".repeat(32),
        columns: columns
            .iter()
            .map(|(column, is_key)| ComposeColumnMeta {
                name: (*column).to_owned(),
                currency: None,
                unit: None,
                additivity: ComposeAdditivity::NonAdditive,
                is_key: *is_key,
            })
            .collect(),
        rows,
    }
}

fn sql_join(
    closure: &RecursiveBatch,
    parts: usize,
    samples: usize,
) -> Result<BenchmarkKpi, KpiError> {
    let views = [reach_view(closure)?, cost_view(parts)];
    let limits = ComposeLimits {
        max_input_rows: MAX_COMPOSE_ROWS,
        max_output_rows: MAX_COMPOSE_ROWS,
        max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES.saturating_mul(4),
    };
    let want = closure.batch.num_rows();
    let mut nanos = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        let receipt = compose_views(&views, JOIN_SQL, limits).map_err(fail(SUITE))?;
        nanos.push(elapsed_nanos(start));
        if receipt.row_count != want {
            let detail = format!("join returned {} rows, want {want}", receipt.row_count);
            return Err(KpiError::new(SUITE, detail));
        }
    }
    Ok(BenchmarkKpi::from_samples(
        "arrow_datalog.sql_join",
        "row",
        &mut nanos,
        usize_to_u64(want),
    ))
}

/// Run the suite over `max(N, 2)` parts.
///
/// # Errors
///
/// A [`KpiError`] when the bus, the bridge or the compose engine refuses, or
/// a result has the wrong size.
pub fn run(config: &SuiteConfig) -> Result<Vec<BenchmarkKpi>, KpiError> {
    let parts = config.n.max(2);
    let samples = config.samples.max(1);
    let bus = ArrowSnapshotBus::new(CACHE_ENTRIES);
    let edges = footprint("Bom", &["parent", "child"])?;
    let mut rounds = bus_samples(&bus, &snapshot(parts), &edges, samples)?;
    let extract =
        BenchmarkKpi::from_samples("arrow_datalog.extract", "table", &mut rounds.extract, 2);
    let hit = BenchmarkKpi::from_samples("arrow_datalog.bus_hit", "read", &mut rounds.hit, 1);
    let miss = BenchmarkKpi::from_samples("arrow_datalog.bus_read", "read", &mut rounds.miss, 1);
    let speedup = miss.p50_us / hit.p50_us.max(SPEEDUP_FLOOR_MICROS);
    let slice = bus
        .read(&LabelSet::default(), &edges)
        .map_err(fail(SUITE))?;
    let mut nanos = Vec::with_capacity(samples);
    let mut closure = closure_of(&slice, parts)?;
    for _ in 0..samples {
        let start = Instant::now();
        closure = closure_of(&slice, parts)?;
        nanos.push(elapsed_nanos(start));
    }
    let rows = usize_to_u64(closure.batch.num_rows());
    let recursive =
        BenchmarkKpi::from_samples("arrow_datalog.bom_closure", "row", &mut nanos, rows);
    Ok(vec![
        extract,
        miss.with_metric("cache_hit_speedup", speedup),
        hit,
        recursive,
        sql_join(&closure, parts, samples)?,
    ])
}
