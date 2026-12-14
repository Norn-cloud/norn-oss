//! Deterministic single-thread micro-benchmark of core Norn engine operations.
//!
//! Emits `METRIC {...}` JSON lines
//! (each metric is one batch run with `samples: 1` and operation counts in `workload`):
//! - `cell.memory.rss_per_cell.bytes` (`VmRSS` delta per open in-memory cell on Linux)
//! - `cell.commit.throughput.cmd_s` (single-cell governed commits/s)
//! - `cell.commit.size.bytes` (marginal `SQLite` bytes/commit)
//! - `cell.read.throughput.ops_s` (storage/cell `CellHost::load` reads/s, without caller-level PDP authz)
//! - `core.order_submit.throughput.ops_s` (typed conditional facts and commands)
//! - `core.discounted_total.throughput.ops_s` (exact decimal arithmetic)
//!
//! Both Core workloads time evaluation with validated inputs and full result checks.
//! They exclude admission and input validation. Start new series because the old
//! graph and expression workloads included different work.

use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::OsString;
use std::hint::black_box;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use norn_cell::{Model, SqliteCell, StoreOptions};
use norn_core::{
    AdmittedCore, CoreEnv, Dec, EvalExit, Totality, ValidatedInputs, Value, admit_core, eval,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost as _, Command, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
};
use serde_json::json;

type BenchResult<T> = std::result::Result<T, Box<dyn Error>>;
type BenchCell = SqliteCell<RuntimeValue, JsonObject, JsonObject>;

const BENCH_SCOPE: &str = "org_bench/dev";
const ORDER_TYPE: &str = "bench.Order";

const RSS_CELL_COUNT: u32 = 32;
const RSS_COMMITS_PER_CELL: u32 = 16;

const COMMIT_WARMUP: u32 = 100;
const COMMIT_MEASURED: u32 = 500;

const READ_WARMUP: u32 = 200;
const READ_MEASURED: u32 = 10_000;

const DECISION_WARMUP: u32 = 500;
const DECISION_MEASURED: u32 = 5_000;

const EXPR_WARMUP: u32 = 1_000;
const EXPR_MEASURED: u32 = 20_000;

struct MetricLine<'a> {
    metric: &'a str,
    value: f64,
    unit: &'a str,
    statistic: &'a str,
    samples: u32,
    workload: serde_json::Value,
}

fn echo_command(command: &Command<JsonObject>) -> JsonObject {
    command.payload.clone()
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn rate_per_sec(ops: u32, elapsed: Duration) -> BenchResult<f64> {
    if elapsed.is_zero() {
        return Err("benchmark elapsed duration was zero".into());
    }
    Ok(round2(f64::from(ops) / elapsed.as_secs_f64()))
}

fn emit_metric(stdout: &mut std::io::StdoutLock<'_>, entry: &MetricLine<'_>) -> BenchResult<()> {
    let payload = json!({
        "metric": entry.metric,
        "value": entry.value,
        "unit": entry.unit,
        "statistic": entry.statistic,
        "samples": entry.samples,
        "workload": entry.workload,
    });
    writeln!(stdout, "METRIC {}", serde_json::to_string(&payload)?)?;
    Ok(())
}

fn bench_model() -> BenchResult<Model> {
    let object_type: ObjectTypeDef = serde_json::from_value(json!({
        "name": ORDER_TYPE,
        "properties": [
            { "id": "order_no", "type": { "kind": "text" } },
            { "id": "amount", "type": { "kind": "integer" } },
            {
                "id": "status",
                "type": {
                    "kind": "enum",
                    "values": [{ "value": "draft" }, { "value": "submitted" }]
                },
                "default": "draft"
            }
        ],
        "lifecycles": [{
            "property": "status",
            "initial": ["draft"],
            "terminal": ["submitted"],
            "transitions": [{
                "id": "submit",
                "from": ["draft"],
                "to": "submitted",
                "guards":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":i64::MIN.to_string(),"hi":i64::MAX.to_string()},"op":{"kind":"read","path":{"alias":"self","property":"amount"}}},{"id":1,"ty":{"kind":"int","lo":i64::MIN.to_string(),"hi":i64::MAX.to_string()},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}]
            }]
        }]
    }))?;
    Ok(Model::from_definitions(&[object_type], &[])?)
}

fn commit_order(cell: &mut BenchCell, idx: u32) -> BenchResult<()> {
    let id = format!("order-{idx}");
    let ts_ms = u64::from(idx)
        .checked_add(1)
        .ok_or("logical clock overflow")?;
    let amount = i64::from(idx).checked_add(1).ok_or("amount overflow")?;
    cell.advance_to(LogicalTime::from_millis(ts_ms));
    let values: JsonObject = serde_json::from_value(json!({
        "order_no": &id,
        "amount": amount,
        "status": "draft",
    }))?;
    let event = RuntimeValue::from_json(json!({
        "kind": "bench.order.created",
        "id": &id,
        "amount": amount,
    }))?;
    let commit = CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(ORDER_TYPE, id),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put { values },
        }],
        events: vec![event],
        ..CellCommit::empty()
    };
    let receipt = cell.commit(commit)?;
    black_box(receipt);
    Ok(())
}

fn read_linux_vm_rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kib_text = rest.split_whitespace().next()?;
            let kib: u64 = kib_text.parse().ok()?;
            return kib.checked_mul(1_024);
        }
    }
    None
}

fn total_sqlite_bytes(db_path: &Path) -> BenchResult<u64> {
    let mut total = std::fs::metadata(db_path)?.len();
    for suffix in ["-wal", "-journal"] {
        let mut sidecar = OsString::from(db_path.as_os_str());
        sidecar.push(suffix);
        if let Ok(meta) = std::fs::metadata(PathBuf::from(sidecar)) {
            total = total
                .checked_add(meta.len())
                .ok_or("sqlite byte size overflow")?;
        }
    }
    Ok(total)
}

fn benchmark_memory_per_cell(
    model: &Model,
    stdout: &mut std::io::StdoutLock<'_>,
) -> BenchResult<()> {
    if read_linux_vm_rss_bytes().is_none() {
        return Ok(());
    }
    let mut warmup = BenchCell::open_in_memory(model.clone(), BENCH_SCOPE, echo_command)?;
    for idx in 0..RSS_COMMITS_PER_CELL {
        commit_order(&mut warmup, idx)?;
    }
    drop(warmup);

    let rss_before = read_linux_vm_rss_bytes().ok_or("failed to read VmRSS before cell open")?;
    let mut cells = Vec::with_capacity(usize::try_from(RSS_CELL_COUNT)?);
    for _ in 0..RSS_CELL_COUNT {
        let mut cell = BenchCell::open_in_memory(model.clone(), BENCH_SCOPE, echo_command)?;
        for idx in 0..RSS_COMMITS_PER_CELL {
            commit_order(&mut cell, idx)?;
        }
        cells.push(cell);
    }
    black_box(&cells);
    let rss_after = read_linux_vm_rss_bytes().ok_or("failed to read VmRSS after cell open")?;
    drop(cells);

    let delta = rss_after.saturating_sub(rss_before);
    let per_cell = round2(f64::from(u32::try_from(delta)?) / f64::from(RSS_CELL_COUNT));
    emit_metric(
        stdout,
        &MetricLine {
            metric: "cell.memory.rss_per_cell.bytes",
            value: per_cell,
            unit: "bytes",
            statistic: "single",
            samples: 1,
            workload: json!({
                "cells": RSS_CELL_COUNT,
                "commits_per_cell": RSS_COMMITS_PER_CELL,
                "source": "proc_self_status_vmrss",
            }),
        },
    )
}

fn benchmark_commit_and_read(
    model: &Model,
    stdout: &mut std::io::StdoutLock<'_>,
) -> BenchResult<()> {
    let temp = tempfile::TempDir::new()?;
    let db_path = temp.path().join("bench.sqlite");
    let mut cell = BenchCell::open(
        &db_path,
        model.clone(),
        StoreOptions::default(),
        BENCH_SCOPE,
        echo_command,
    )?;

    for idx in 0..COMMIT_WARMUP {
        commit_order(&mut cell, idx)?;
    }

    let size_before = total_sqlite_bytes(&db_path)?;
    let commit_start = Instant::now();
    for offset in 0..COMMIT_MEASURED {
        let idx = COMMIT_WARMUP
            .checked_add(offset)
            .ok_or("commit index overflow")?;
        commit_order(&mut cell, idx)?;
    }
    let commit_elapsed = commit_start.elapsed();
    let size_after = total_sqlite_bytes(&db_path)?;

    let commit_cmd_s = rate_per_sec(COMMIT_MEASURED, commit_elapsed)?;
    let size_delta = size_after.saturating_sub(size_before);
    let bytes_per_commit =
        round2(f64::from(u32::try_from(size_delta)?) / f64::from(COMMIT_MEASURED));
    let commit_workload = json!({
        "warmup_operations": COMMIT_WARMUP,
        "operations": COMMIT_MEASURED,
        "journal_mode": "delete",
    });

    emit_metric(
        stdout,
        &MetricLine {
            metric: "cell.commit.throughput.cmd_s",
            value: commit_cmd_s,
            unit: "per_s",
            statistic: "single",
            samples: 1,
            workload: commit_workload.clone(),
        },
    )?;
    emit_metric(
        stdout,
        &MetricLine {
            metric: "cell.commit.size.bytes",
            value: bytes_per_commit,
            unit: "bytes",
            statistic: "single",
            samples: 1,
            workload: commit_workload,
        },
    )?;

    let total_objects = COMMIT_WARMUP
        .checked_add(COMMIT_MEASURED)
        .ok_or("object count overflow")?;
    benchmark_reads(&cell, total_objects, stdout)
}

fn benchmark_reads(
    cell: &BenchCell,
    total_objects: u32,
    stdout: &mut std::io::StdoutLock<'_>,
) -> BenchResult<()> {
    let keys: Vec<FactKey> = (0..total_objects)
        .map(|idx| FactKey::new(ORDER_TYPE, format!("order-{idx}")))
        .collect();

    for step in 0..READ_WARMUP {
        let slot = usize::try_from(step.checked_rem(total_objects).ok_or("modulo zero")?)?;
        let key = keys.get(slot).ok_or("missing warmup key")?;
        let state = cell.load(key)?;
        if !state.exists() {
            return Err("warmup read returned absent object".into());
        }
        black_box(state);
    }

    let read_start = Instant::now();
    for step in 0..READ_MEASURED {
        let slot = usize::try_from(step.checked_rem(total_objects).ok_or("modulo zero")?)?;
        let key = keys.get(slot).ok_or("missing read key")?;
        let state = cell.load(key)?;
        if !state.exists() {
            return Err("measured read returned absent object".into());
        }
        black_box(state);
    }
    let read_elapsed = read_start.elapsed();
    let read_ops_s = rate_per_sec(READ_MEASURED, read_elapsed)?;

    emit_metric(
        stdout,
        &MetricLine {
            metric: "cell.read.throughput.ops_s",
            value: read_ops_s,
            unit: "per_s",
            statistic: "single",
            samples: 1,
            workload: json!({
                "objects": total_objects,
                "warmup_operations": READ_WARMUP,
                "operations": READ_MEASURED,
                "read_path": "cell_host_load_no_pdp",
            }),
        },
    )
}

fn admit(
    params: &serde_json::Value,
    lets: &serde_json::Value,
    result: u32,
) -> BenchResult<AdmittedCore> {
    let program =
        serde_json::from_value(json!({"params":params,"body":{"lets":lets,"result":result}}))?;
    let core = admit_core(
        program,
        &CoreEnv {
            aliases: BTreeMap::new(),
            budget: 10_000,
        },
    )?;
    if core.totality() != Totality::Total {
        return Err(format!("benchmark program must be total: {:?}", core.totality()).into());
    }
    Ok(core)
}

fn decision_rule() -> BenchResult<AdmittedCore> {
    let text = json!({"kind":"text","maxBytes":64});
    let record = |names: &[&str]| {
        let members: BTreeMap<_, _> = names
            .iter()
            .map(|name| ((*name).to_owned(), &text))
            .collect();
        json!({"kind":"record","members":members})
    };
    let list = |elem: &serde_json::Value| json!({"kind":"list","elem":elem,"maxLen":1});
    let fact = record(&["op", "objectType", "key", "lifecycle", "transition"]);
    let command = record(&["kind", "order"]);
    let timer = json!({"kind":"record","members":{"kind":text,"afterMillis":{"kind":"int","lo":0,"hi":60000}}});
    let output = json!({"kind":"record","members":{"facts":list(&fact),"commands":list(&command),"timers":list(&timer)}});
    let literal = |id: u32, value: &str| json!({"id":id,"ty":text,"op":{"kind":"const","value":{"kind":"text","value":value}}});
    let boolean = |id: u32, fun: &str, lhs: u32, rhs: u32| json!({"id":id,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":fun,"lhs":lhs,"rhs":rhs}});
    let selected = |[item, yes, no, id]: [u32; 4], elem: &serde_json::Value, cond: u32| {
        let ty = list(elem);
        json!({"id":id,"ty":ty,"op":{"kind":"if","cond":cond,
            "then":{"lets":[{"id":yes,"ty":ty,"op":{"kind":"list","items":[item]}}],"result":yes},
            "otherwise":{"lets":[{"id":no,"ty":ty,"op":{"kind":"list","items":[]}}],"result":no}}})
    };
    admit(
        &json!([{"name":"status","ty":text},{"name":"kind","ty":text},{"name":"key","ty":text}]),
        &json!([
            {"id":0,"ty":text,"op":{"kind":"param","param":0}},
            {"id":1,"ty":text,"op":{"kind":"param","param":1}},
            {"id":2,"ty":text,"op":{"kind":"param","param":2}},
            literal(3,"submit"),literal(4,"draft"),literal(5,"transition"),literal(6,ORDER_TYPE),literal(7,"status"),literal(8,"notify"),
            boolean(9,"eq",1,3),boolean(10,"eq",0,4),boolean(11,"and",9,10),
            {"id":12,"ty":fact,"op":{"kind":"record","fields":{"op":5,"objectType":6,"key":2,"lifecycle":7,"transition":3}}},
            selected([12,13,14,15],&fact,11),
            {"id":16,"ty":command,"op":{"kind":"record","fields":{"kind":8,"order":2}}},
            selected([16,17,18,19],&command,9),
            {"id":20,"ty":list(&timer),"op":{"kind":"list","items":[]}},
            {"id":21,"ty":output,"op":{"kind":"record","fields":{"facts":15,"commands":19,"timers":20}}}
        ]),
        21,
    )
}

fn measure(
    stdout: &mut std::io::StdoutLock<'_>,
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    expected: &EvalExit,
    metric: &str,
    warmup: u32,
    operations: u32,
) -> BenchResult<()> {
    for _ in 0..warmup {
        black_box(eval(core, inputs)?);
    }
    let started = Instant::now();
    for _ in 0..operations {
        let report = eval(core, inputs)?;
        if &report.exit != expected {
            return Err(format!("unexpected {metric} result: {:?}", report.exit).into());
        }
        black_box(report);
    }
    let elapsed = started.elapsed();
    emit_metric(
        stdout,
        &MetricLine {
            metric,
            value: rate_per_sec(operations, elapsed)?,
            unit: "per_s",
            statistic: "single",
            samples: 1,
            workload: json!({"warmup_operations":warmup,"operations":operations,"validated_inputs":true,"output_check":"full","fuel_budget":core.budget()}),
        },
    )
}

fn benchmark_decision(stdout: &mut std::io::StdoutLock<'_>) -> BenchResult<()> {
    let core = decision_rule()?;
    let text = |s: &str| Value::Text(s.to_owned());
    let fact = Value::Record(
        [
            ("op".into(), text("transition")),
            ("objectType".into(), text(ORDER_TYPE)),
            ("key".into(), text("order-1")),
            ("lifecycle".into(), text("status")),
            ("transition".into(), text("submit")),
        ]
        .into(),
    );
    let command = Value::Record(
        [
            ("kind".into(), text("notify")),
            ("order".into(), text("order-1")),
        ]
        .into(),
    );
    for (status, kind, facts, commands) in [
        ("draft", "cancel", vec![], vec![]),
        ("submitted", "submit", vec![], vec![command.clone()]),
        ("draft", "submit", vec![fact], vec![command]),
    ] {
        let inputs = ValidatedInputs::new(
            &core,
            vec![text(status), text(kind), text("order-1")],
            BTreeMap::new(),
        )?;
        let expected = EvalExit::Value(Value::Record(
            [
                ("facts".into(), Value::List(facts)),
                ("commands".into(), Value::List(commands)),
                ("timers".into(), Value::List(vec![])),
            ]
            .into(),
        ));
        if eval(&core, &inputs)?.exit != expected {
            return Err(format!("unexpected decision for {status}/{kind}").into());
        }
        if status == "draft" && kind == "submit" {
            measure(
                stdout,
                &core,
                &inputs,
                &expected,
                "core.order_submit.throughput.ops_s",
                DECISION_WARMUP,
                DECISION_MEASURED,
            )?;
        }
    }
    Ok(())
}

fn benchmark_expression(stdout: &mut std::io::StdoutLock<'_>) -> BenchResult<()> {
    let money = json!({"kind":"decimal","scale":2,"lo":"0","hi":"100"});
    let quantity = json!({"kind":"int","lo":0,"hi":10});
    let core = admit(
        &json!([{"name":"price","ty":money},{"name":"quantity","ty":quantity},{"name":"discount","ty":money}]),
        &json!([
            {"id":0,"ty":money,"op":{"kind":"param","param":0}},
            {"id":1,"ty":quantity,"op":{"kind":"param","param":1}},
            {"id":2,"ty":money,"op":{"kind":"param","param":2}},
            {"id":3,"ty":{"kind":"decimal","scale":2,"lo":"0","hi":"1000"},"op":{"kind":"bin","fun":"mul","lhs":0,"rhs":1}},
            {"id":4,"ty":{"kind":"decimal","scale":2,"lo":"-100","hi":"1000"},"op":{"kind":"bin","fun":"sub","lhs":3,"rhs":2}}
        ]),
        4,
    )?;
    let cents = |amount| Dec::new(amount, 2).map(Value::Dec).ok_or("invalid cents");
    let inputs = ValidatedInputs::new(
        &core,
        vec![cents(1250)?, Value::Int(3), cents(225)?],
        BTreeMap::new(),
    )?;
    let expected = EvalExit::Value(cents(3525)?);
    if eval(&core, &inputs)?.exit != expected {
        return Err("unexpected exact decimal result".into());
    }
    measure(
        stdout,
        &core,
        &inputs,
        &expected,
        "core.discounted_total.throughput.ops_s",
        EXPR_WARMUP,
        EXPR_MEASURED,
    )
}

fn main() -> BenchResult<()> {
    let model = bench_model()?;
    let mut stdout = std::io::stdout().lock();
    benchmark_memory_per_cell(&model, &mut stdout)?;
    benchmark_commit_and_read(&model, &mut stdout)?;
    benchmark_decision(&mut stdout)?;
    benchmark_expression(&mut stdout)?;
    Ok(())
}
