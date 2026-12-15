//! Deterministic single-thread micro-benchmark of core Norn engine operations.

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
use serde_json::{Value as Json, json};

type BenchResult<T> = Result<T, Box<dyn Error>>;
type BenchCell = SqliteCell<RuntimeValue, JsonObject, JsonObject>;

const BENCH_SCOPE: &str = "org_bench/dev";
const ORDER_TYPE: &str = "bench.Order";
const RSS_CELLS: u32 = 32;
const RSS_COMMITS: u32 = 16;
const COMMIT_WARMUP: u32 = 100;
const COMMIT_MEASURED: u32 = 500;
const READ_WARMUP: u32 = 200;
const READ_MEASURED: u32 = 10_000;
const DECISION_WARMUP: u32 = 500;
const DECISION_MEASURED: u32 = 5_000;
const EXPR_WARMUP: u32 = 1_000;
const EXPR_MEASURED: u32 = 20_000;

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

fn emit_metric(
    out: &mut std::io::StdoutLock<'_>,
    metric: &str,
    value: f64,
    unit: &str,
    workload: &Json,
) -> BenchResult<()> {
    let payload = json!({"metric": metric, "value": value, "unit": unit, "statistic": "single", "samples": 1, "workload": workload});
    writeln!(out, "METRIC {}", serde_json::to_string(&payload)?)?;
    Ok(())
}

fn bench_model() -> BenchResult<Model> {
    let ty: ObjectTypeDef = serde_json::from_value(json!({
        "name": ORDER_TYPE,
        "properties": [
            {"id": "order_no", "type": {"kind": "text"}},
            {"id": "amount", "type": {"kind": "integer"}},
            {"id": "status", "type": {"kind": "enum", "values": [{"value": "draft"}, {"value": "submitted"}]}, "default": "draft"}
        ],
        "lifecycles": [{"property": "status", "initial": ["draft"], "terminal": ["submitted"], "transitions": [{
            "id": "submit", "from": ["draft"], "to": "submitted",
            "guards": [{"params": [], "body": {"lets": [
                {"id": 0, "ty": {"kind": "int", "lo": i64::MIN.to_string(), "hi": i64::MAX.to_string()}, "op": {"kind": "read", "path": {"alias": "self", "property": "amount"}}},
                {"id": 1, "ty": {"kind": "int", "lo": i64::MIN.to_string(), "hi": i64::MAX.to_string()}, "op": {"kind": "const", "value": {"kind": "int", "value": 0}}},
                {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "gt", "lhs": 0, "rhs": 1}}
            ], "result": 2}}]
        }]}]
    }))?;
    Ok(Model::from_definitions(&[ty], &[])?)
}

fn commit_order(cell: &mut BenchCell, idx: u32) -> BenchResult<()> {
    let id = format!("order-{idx}");
    let ts_ms = u64::from(idx)
        .checked_add(1)
        .ok_or("logical clock overflow")?;
    let amount = i64::from(idx).checked_add(1).ok_or("amount overflow")?;
    cell.advance_to(LogicalTime::from_millis(ts_ms));
    let values: JsonObject =
        serde_json::from_value(json!({"order_no": &id, "amount": amount, "status": "draft"}))?;
    let event = RuntimeValue::from_json(
        json!({"kind": "bench.order.created", "id": &id, "amount": amount}),
    )?;
    let write = FactWrite {
        key: FactKey::new(ORDER_TYPE, id),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put { values },
    };
    black_box(cell.commit(CellCommit {
        writes: vec![write],
        events: vec![event],
        ..CellCommit::empty()
    })?);
    Ok(())
}

fn read_linux_vm_rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status.lines().find_map(|l| {
        l.strip_prefix("VmRSS:")?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?
            .checked_mul(1_024)
    })
}

fn total_sqlite_bytes(db_path: &Path) -> BenchResult<u64> {
    let mut total = std::fs::metadata(db_path)?.len();
    for suffix in ["-wal", "-journal"] {
        let mut side = OsString::from(db_path.as_os_str());
        side.push(suffix);
        if let Ok(meta) = std::fs::metadata(PathBuf::from(side)) {
            total = total
                .checked_add(meta.len())
                .ok_or("sqlite byte size overflow")?;
        }
    }
    Ok(total)
}

fn benchmark_memory_per_cell(model: &Model, out: &mut std::io::StdoutLock<'_>) -> BenchResult<()> {
    if read_linux_vm_rss_bytes().is_none() {
        return Ok(());
    }
    let open_fill = || -> BenchResult<BenchCell> {
        let mut cell = BenchCell::open_in_memory(model.clone(), BENCH_SCOPE, echo_command)?;
        for idx in 0..RSS_COMMITS {
            commit_order(&mut cell, idx)?;
        }
        Ok(cell)
    };
    drop(open_fill()?);
    let before = read_linux_vm_rss_bytes().ok_or("failed to read VmRSS before cell open")?;
    let mut cells = Vec::with_capacity(usize::try_from(RSS_CELLS)?);
    for _ in 0..RSS_CELLS {
        cells.push(open_fill()?);
    }
    black_box(&cells);
    let after = read_linux_vm_rss_bytes().ok_or("failed to read VmRSS after cell open")?;
    drop(cells);
    let per_cell =
        round2(f64::from(u32::try_from(after.saturating_sub(before))?) / f64::from(RSS_CELLS));
    emit_metric(
        out,
        "cell.memory.rss_per_cell.bytes",
        per_cell,
        "bytes",
        &json!({"cells": RSS_CELLS, "commits_per_cell": RSS_COMMITS, "source": "proc_self_status_vmrss"}),
    )
}

fn benchmark_commit_and_read(model: &Model, out: &mut std::io::StdoutLock<'_>) -> BenchResult<()> {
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
    let started = Instant::now();
    for offset in 0..COMMIT_MEASURED {
        commit_order(
            &mut cell,
            COMMIT_WARMUP
                .checked_add(offset)
                .ok_or("commit index overflow")?,
        )?;
    }
    let elapsed = started.elapsed();
    let size_delta = total_sqlite_bytes(&db_path)?.saturating_sub(size_before);
    let bytes_per = round2(f64::from(u32::try_from(size_delta)?) / f64::from(COMMIT_MEASURED));
    let wl = json!({"warmup_operations": COMMIT_WARMUP, "operations": COMMIT_MEASURED, "journal_mode": "delete"});
    emit_metric(
        out,
        "cell.commit.throughput.cmd_s",
        rate_per_sec(COMMIT_MEASURED, elapsed)?,
        "per_s",
        &wl,
    )?;
    emit_metric(out, "cell.commit.size.bytes", bytes_per, "bytes", &wl)?;

    let total_objects = COMMIT_WARMUP
        .checked_add(COMMIT_MEASURED)
        .ok_or("object count overflow")?;
    let keys: Vec<_> = (0..total_objects)
        .map(|i| FactKey::new(ORDER_TYPE, format!("order-{i}")))
        .collect();
    let run_reads = |count: u32, label: &str| -> BenchResult<()> {
        for step in 0..count {
            let slot = usize::try_from(step.checked_rem(total_objects).ok_or("modulo zero")?)?;
            let state = cell.load(keys.get(slot).ok_or("missing key")?)?;
            if !state.exists() {
                return Err(format!("{label} read returned absent object").into());
            }
            black_box(state);
        }
        Ok(())
    };
    run_reads(READ_WARMUP, "warmup")?;
    let read_start = Instant::now();
    run_reads(READ_MEASURED, "measured")?;
    let rwl = json!({"objects": total_objects, "warmup_operations": READ_WARMUP, "operations": READ_MEASURED, "read_path": "cell_host_load_no_pdp"});
    emit_metric(
        out,
        "cell.read.throughput.ops_s",
        rate_per_sec(READ_MEASURED, read_start.elapsed())?,
        "per_s",
        &rwl,
    )
}

fn admit(params: &Json, lets: &Json, result: u32) -> BenchResult<AdmittedCore> {
    let prog = serde_json::from_value(
        json!({"params": params, "body": {"lets": lets, "result": result}}),
    )?;
    let core = admit_core(
        prog,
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
    let record = |names: &[&str]| json!({"kind":"record","members":names.iter().map(|n| ((*n).to_owned(), &text)).collect::<BTreeMap<_, _>>()});
    let list = |elem: &Json| json!({"kind":"list","elem":elem,"maxLen":1});
    let fact = record(&["op", "objectType", "key", "lifecycle", "transition"]);
    let command = record(&["kind", "order"]);
    let timer = json!({"kind":"record","members":{"kind":text,"afterMillis":{"kind":"int","lo":0,"hi":60000}}});
    let output = json!({"kind":"record","members":{"facts":list(&fact),"commands":list(&command),"timers":list(&timer)}});
    let str_const = |id: u32, v: &str| json!({"id":id,"ty":text,"op":{"kind":"const","value":{"kind":"text","value":v}}});
    let bin = |id: u32, fun: &str, lhs: u32, rhs: u32| json!({"id":id,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":fun,"lhs":lhs,"rhs":rhs}});
    let sel = |[item, yes, no, id]: [u32; 4], elem: &Json, cond: u32| {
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
            str_const(3,"submit"), str_const(4,"draft"), str_const(5,"transition"), str_const(6,ORDER_TYPE), str_const(7,"status"), str_const(8,"notify"),
            bin(9,"eq",1,3), bin(10,"eq",0,4), bin(11,"and",9,10),
            {"id":12,"ty":fact,"op":{"kind":"record","fields":{"op":5,"objectType":6,"key":2,"lifecycle":7,"transition":3}}},
            sel([12,13,14,15],&fact,11),
            {"id":16,"ty":command,"op":{"kind":"record","fields":{"kind":8,"order":2}}},
            sel([16,17,18,19],&command,9),
            {"id":20,"ty":list(&timer),"op":{"kind":"list","items":[]}},
            {"id":21,"ty":output,"op":{"kind":"record","fields":{"facts":15,"commands":19,"timers":20}}}
        ]),
        21,
    )
}

fn measure(
    out: &mut std::io::StdoutLock<'_>,
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    expected: &EvalExit,
    metric: &str,
    warmup: u32,
    ops: u32,
) -> BenchResult<()> {
    for _ in 0..warmup {
        black_box(eval(core, inputs)?);
    }
    let started = Instant::now();
    for _ in 0..ops {
        let report = eval(core, inputs)?;
        if &report.exit != expected {
            return Err(format!("unexpected {metric} result: {:?}", report.exit).into());
        }
        black_box(report);
    }
    let wl = json!({"warmup_operations": warmup, "operations": ops, "validated_inputs": true, "output_check": "full", "fuel_budget": core.budget()});
    emit_metric(
        out,
        metric,
        rate_per_sec(ops, started.elapsed())?,
        "per_s",
        &wl,
    )
}

fn benchmark_decision(out: &mut std::io::StdoutLock<'_>) -> BenchResult<()> {
    let core = decision_rule()?;
    let txt = |s: &str| Value::Text(s.to_owned());
    let fact = Value::Record(
        [
            ("op".into(), txt("transition")),
            ("objectType".into(), txt(ORDER_TYPE)),
            ("key".into(), txt("order-1")),
            ("lifecycle".into(), txt("status")),
            ("transition".into(), txt("submit")),
        ]
        .into(),
    );
    let cmd = Value::Record(
        [
            ("kind".into(), txt("notify")),
            ("order".into(), txt("order-1")),
        ]
        .into(),
    );
    for (status, kind, facts, cmds) in [
        ("draft", "cancel", vec![], vec![]),
        ("submitted", "submit", vec![], vec![cmd.clone()]),
        ("draft", "submit", vec![fact], vec![cmd]),
    ] {
        let inputs = ValidatedInputs::new(
            &core,
            vec![txt(status), txt(kind), txt("order-1")],
            BTreeMap::new(),
        )?;
        let exp = EvalExit::Value(Value::Record(
            [
                ("facts".into(), Value::List(facts)),
                ("commands".into(), Value::List(cmds)),
                ("timers".into(), Value::List(vec![])),
            ]
            .into(),
        ));
        if eval(&core, &inputs)?.exit != exp {
            return Err(format!("unexpected decision for {status}/{kind}").into());
        }
        if status == "draft" && kind == "submit" {
            measure(
                out,
                &core,
                &inputs,
                &exp,
                "core.order_submit.throughput.ops_s",
                DECISION_WARMUP,
                DECISION_MEASURED,
            )?;
        }
    }
    Ok(())
}

fn benchmark_expression(out: &mut std::io::StdoutLock<'_>) -> BenchResult<()> {
    let (money, qty) = (
        json!({"kind":"decimal","scale":2,"lo":"0","hi":"100"}),
        json!({"kind":"int","lo":0,"hi":10}),
    );
    let core = admit(
        &json!([{"name":"price","ty":money},{"name":"quantity","ty":qty},{"name":"discount","ty":money}]),
        &json!([
            {"id":0,"ty":money,"op":{"kind":"param","param":0}},
            {"id":1,"ty":qty,"op":{"kind":"param","param":1}},
            {"id":2,"ty":money,"op":{"kind":"param","param":2}},
            {"id":3,"ty":{"kind":"decimal","scale":2,"lo":"0","hi":"1000"},"op":{"kind":"bin","fun":"mul","lhs":0,"rhs":1}},
            {"id":4,"ty":{"kind":"decimal","scale":2,"lo":"-100","hi":"1000"},"op":{"kind":"bin","fun":"sub","lhs":3,"rhs":2}}
        ]),
        4,
    )?;
    let cents = |a| Dec::new(a, 2).map(Value::Dec).ok_or("invalid cents");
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
        out,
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
    let mut out = std::io::stdout().lock();
    benchmark_memory_per_cell(&model, &mut out)?;
    benchmark_commit_and_read(&model, &mut out)?;
    benchmark_decision(&mut out)?;
    benchmark_expression(&mut out)
}
