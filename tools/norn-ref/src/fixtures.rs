use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value as Json, json};

use crate::{Fault, Result, execute, string};

fn compiled(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(|_| Fault::Code("fixture-directory"))? {
        let entry = entry.map_err(|_| Fault::Code("fixture-entry"))?;
        let kind = entry
            .file_type()
            .map_err(|_| Fault::Code("fixture-entry"))?;
        if kind.is_dir() {
            compiled(&entry.path(), out)?;
        } else if kind.is_file() && entry.file_name() == "compiled.json" {
            out.push(entry.path());
        }
    }
    Ok(())
}

fn named<'a>(v: &'a Json, rules: &mut BTreeMap<&'a str, &'a Json>) -> Result<()> {
    match v {
        Json::Object(_) if v.get("ruleVersion").is_some() => {
            let id = string(&v["ruleId"])?;
            if rules.insert(id, v).is_some_and(|prior| prior != v) {
                return Err(Fault::Code("duplicate-rule"));
            }
            Ok(())
        }
        Json::Object(map) => map.values().try_for_each(|v| named(v, rules)),
        Json::Array(list) => list.iter().try_for_each(|v| named(v, rules)),
        Json::Null | Json::Bool(_) | Json::Number(_) | Json::String(_) => Ok(()),
    }
}

/// Expectations are computed in integer cents, independently of the interpreted programs.
fn cents(n: i64) -> String {
    let a = n.unsigned_abs();
    let sign = if n < 0 { "-" } else { "" };
    format!("{sign}{}.{:02}", a / 100, a % 100)
}

fn observations(id: &str, delta: i64, status: &str) -> Result<(Json, Json)> {
    let counted = cents(10_000 + delta);
    let band = match delta.unsigned_abs() {
        0 => "exact",
        1..=5000 => "minor",
        _ => "major",
    };
    let expected = match id {
        "treasury.begin_count.refuse.shift_not_open" => json!(status != "open"),
        "treasury.begin_count.write.shift.status" => json!("counting"),
        "treasury.cash_count.counted_non_negative"
        | "treasury.cash_drawer.balance_non_negative"
        | "treasury.drawer_cash.non_negative" => json!(true),
        "treasury.no_major_variance" => json!(band != "major"),
        "treasury.reconcile_count.refuse.shift_not_counting" => json!(status != "counting"),
        "treasury.reconcile_count.refuse.variance_out_of_band" => json!(band == "major"),
        "treasury.reconcile_count.refuse.variance_out_of_band.band"
        | "treasury.reconcile_count.write.count.band" => json!(band),
        "treasury.reconcile_count.write.count.counted" => json!(counted),
        "treasury.reconcile_count.write.count.variance" => json!(cents(delta)),
        "treasury.reconcile_count.write.shift.status" => json!("closed"),
        _ => return Err(Fault::Code("missing-fixture-expectation")),
    };
    let request = json!({"input":{"counted":counted},"reads":{"shift":{"status":status},
        "count":{"counted":counted,"band":band},"drawer":{"expected_balance":"100.00"},
        "row":{"expected_balance":"100.00"}}});
    Ok((request, expected))
}

fn compare(pack: &Json) -> Result<(usize, usize)> {
    let mut rules = BTreeMap::new();
    named(&pack["definitions"], &mut rules)?;
    let cores = pack["corePrograms"]
        .as_object()
        .ok_or(Fault::Code("core-programs"))?;
    let expected_ids: BTreeSet<_> = rules.keys().copied().collect();
    if expected_ids.is_empty()
        || cores.keys().map(String::as_str).collect::<BTreeSet<_>>() != expected_ids
    {
        return Err(Fault::Code("fixture-rule-set"));
    }
    let mut cases = 0;
    for (id, rule) in rules {
        for delta in [-5001, -5000, -1, 0, 1, 5000, 5001] {
            for status in ["open", "counting", "closed"] {
                let (mut req, expected) = observations(id, delta, status)?;
                for core in [rule, &cores[id]] {
                    req["program"] = core.clone();
                    if execute("eval-program", &req)?["value"] != expected {
                        let detail = format!("fixture-mismatch {id} {delta} {status}");
                        return Err(Fault::Refused(detail));
                    }
                }
                cases += 1;
            }
        }
    }
    Ok((cores.len(), cases))
}

/// Compare committed compiler output to the integer-cents fixture oracle.
///
/// # Errors
/// Reports missing input, missing coverage, evaluator traps or mismatched values.
pub fn diff_fixtures(dir: &Path) -> Result<Json> {
    let mut files = Vec::new();
    compiled(dir, &mut files)?;
    files.sort();
    if files.is_empty() {
        return Err(Fault::Code("no-compiled-fixtures"));
    }
    let mut programs = 0;
    let mut cases = 0;
    for f in &files {
        let bytes = fs::read(f).map_err(|_| Fault::Code("fixture-read"))?;
        let pack = serde_json::from_slice(&bytes).map_err(|_| Fault::Code("fixture-json"))?;
        let (p, n) = compare(&pack)?;
        programs += p;
        cases += n;
    }
    Ok(json!({"files":files.len(),"programs":programs,"cases":cases,"evaluations":cases*2}))
}
