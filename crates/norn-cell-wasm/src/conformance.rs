use std::collections::BTreeMap;

use norn_core::{ContractError, CoreEnv, Dec, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_expr::Number;
use norn_expr::lower_core::lower_core_source;
use norn_ir::v2::core::{ReadPath, ReadSource};
use norn_ir::v2::ty::CoreType;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::{CellError, FUEL_BUDGET, input_error};

#[derive(Deserialize)]
struct Manifest {
    parity: Vec<ParityRow>,
    unsupported: Vec<UnsupportedRow>,
}

#[derive(Deserialize)]
struct ParityRow {
    source: String,
    c: Option<i64>,
}

#[derive(Deserialize)]
struct UnsupportedRow {
    source: String,
}

pub fn conformance_json(manifest: &str) -> Result<String, CellError> {
    let manifest: Manifest =
        serde_json::from_str(manifest).map_err(|e| input_error("manifest", e))?;
    let columns: BTreeMap<String, CoreType> = serde_json::from_value(json!({
        "a": {"kind": "int", "lo": -10, "hi": 10},
        "b": {"kind": "decimal", "scale": 2, "lo": "-100.00", "hi": "100.00"},
        "c": {"kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 9}},
    }))
    .map_err(|e| input_error("columns", e))?;
    let mut parity = Vec::new();
    for row in &manifest.parity {
        parity.push(core_row(&row.source, row.c, &columns));
    }
    let unsupported: Vec<Json> = manifest
        .unsupported
        .iter()
        .map(|row| {
            let construct = lower_core_source(&row.source, "root", &columns)
                .err()
                .map(|e| e.construct);
            json!({"source": row.source, "construct": construct})
        })
        .collect();
    serde_json::to_string(&json!({"parity": parity, "unsupported": unsupported}))
        .map_err(|e| input_error("conformance", e))
}

fn core_row(source: &str, c: Option<i64>, columns: &BTreeMap<String, CoreType>) -> Json {
    let env = CoreEnv {
        aliases: BTreeMap::from([("root".to_owned(), ReadSource::Snapshot)]),
        budget: FUEL_BUDGET,
    };
    let path = |property: &str| -> Option<ReadPath> {
        serde_json::from_value(json!({"alias": "root", "property": property})).ok()
    };
    let run = || -> Option<Json> {
        let core = admit_core(
            lower_core_source(source, "root", columns).ok()?.program,
            &env,
        )
        .ok()?;
        let mut reads = BTreeMap::from([
            (path("a")?, Value::Int(3)),
            (path("b")?, Value::Dec(Dec::parse("1.25")?)),
        ]);
        if let Some(n) = c {
            reads.insert(path("c")?, Value::Int(n));
        }
        let snapshot = core
            .footprints()
            .prefetch
            .by_source
            .get(&ReadSource::Snapshot);
        reads.retain(|key, _| {
            snapshot.is_some_and(|set| set.reads.contains(key) || set.exists.contains(key))
        });
        // The manifest declares a and b as required and c as optional.
        for key in [path("a")?, path("b")?] {
            if reads.contains_key(&key) {
                let mut missing = reads.clone();
                missing.remove(&key);
                if !matches!(ValidatedInputs::new(&core, Vec::new(), missing),
                    Err(ContractError::MissingRead(found)) if found == key)
                {
                    return None;
                }
            }
        }
        let extra = path("undeclared")?;
        let mut unrelated = reads.clone();
        unrelated.insert(extra.clone(), Value::Int(1));
        if !matches!(ValidatedInputs::new(&core, Vec::new(), unrelated),
            Err(ContractError::UnexpectedRead(found)) if found == extra)
        {
            return None;
        }
        let inputs = ValidatedInputs::new(&core, Vec::new(), reads).ok()?;
        let report = eval(&core, &inputs).ok()?;
        let prefetch = &core.footprints().prefetch;
        if !prefetch.whole_aliases.is_empty() || !prefetch.covers(&report.executed_reads) {
            return None;
        }
        // Validated inputs bind to the same program digest at both fuel limits.
        let at_budget = |budget| {
            let limited = admit_core(
                core.program().clone(),
                &CoreEnv {
                    budget,
                    aliases: env.aliases.clone(),
                },
            )
            .ok()?;
            eval(&limited, &inputs).ok()
        };
        if at_budget(report.fuel_used)? != report
            || at_budget(report.fuel_used.checked_sub(1)?)?.exit != EvalExit::OutOfFuel
        {
            return None;
        }
        let EvalExit::Value(value) = report.exit else {
            return None;
        };
        let observed = match value {
            Value::Int(n) => json!(n.to_string()),
            Value::Dec(d) => json!(d.to_string().parse::<Number>().ok()?.as_str()),
            Value::Bool(b) => json!(b),
            Value::None => Json::Null,
            Value::Text(_)
            | Value::Date(_)
            | Value::Instant(_)
            | Value::Duration(_)
            | Value::Some(_)
            | Value::List(_)
            | Value::Record(_)
            | Value::Json(_) => json!({"unexpected": format!("{value:?}")}),
        };
        Some(json!({
            "source": source, "value": observed, "fuel": report.fuel_used,
            "executed": report.executed_reads, "prefetch": snapshot,
        }))
    };
    run().unwrap_or_else(|| json!({"source": source, "value": {"refused": source}}))
}
