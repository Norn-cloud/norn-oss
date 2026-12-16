#![doc = " Bounded `detail: \"summary\"` projections of MCP tool outputs."]
#![doc = ""]
#![doc = " Summaries only drop or count bulk (receipt hash trees, obligation goal lists, raw IR); every"]
#![doc = " verdict, code and identifier an agent acts on is kept, and `detail: \"full\"` returns the"]
#![doc = " command's output unchanged."]

use std::collections::BTreeMap;

use norn_api::mcp::CallOutput;
use norn_ir::{RuntimeObject, RuntimeValue};

#[doc = " Most diagnostics, artifact ids or explanation lines a summary carries."]
const SUMMARY_ITEM_CAP: usize = 50;
#[doc = " Most lines of text-format `norn.explain` output a summary carries."]
const SUMMARY_LINE_CAP: usize = 80;
#[doc = " Entries a `norn.explain` summary keeps at each end of every long list."]
const CLOSURE_EDGE: usize = 5;
#[doc = " Nesting kept when compacting an analysis report; deeper objects become key counts."]
const COMPACT_DEPTH: usize = 2;

#[doc = " MCP output size selector shared by `norn.check`, `norn.compile` and `norn.explain`."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Detail {
    Summary,
    Full,
}

fn count(n: usize) -> RuntimeValue {
    RuntimeValue::from(i64::try_from(n).unwrap_or(i64::MAX))
}

#[doc = " Drops null object entries recursively so summary responses omit absent optional fields."]
fn prune_nulls(value: RuntimeValue) -> RuntimeValue {
    match value {
        RuntimeValue::Object(obj) => RuntimeValue::Object(
            obj.into_iter()
                .filter_map(|(k, v)| {
                    (!matches!(v, RuntimeValue::Null)).then(|| (k, prune_nulls(v)))
                })
                .collect(),
        ),
        RuntimeValue::Array(items) => {
            RuntimeValue::Array(items.into_iter().map(prune_nulls).collect())
        }
        scalar @ (RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::String(_)) => scalar,
    }
}

#[doc = " Arrays become their length and objects past [`COMPACT_DEPTH`] their key count; scalars stay."]
fn compact(value: RuntimeValue, depth: usize) -> RuntimeValue {
    match value {
        RuntimeValue::Array(items) => count(items.len()),
        RuntimeValue::Object(obj) if depth >= COMPACT_DEPTH => count(obj.len()),
        RuntimeValue::Object(obj) => RuntimeValue::Object(
            obj.into_iter()
                .filter_map(|(key, val)| {
                    (!matches!(val, RuntimeValue::Null))
                        .then(|| (key, compact(val, depth.saturating_add(1))))
                })
                .collect(),
        ),
        scalar @ (RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::String(_)) => scalar,
    }
}

fn mark_summary(obj: &mut RuntimeObject, hint: &str) {
    obj.insert("detail".into(), RuntimeValue::String("summary".into()));
    obj.insert("fullHint".into(), RuntimeValue::String(hint.into()));
}

#[doc = " Caps a diagnostics list at [`SUMMARY_ITEM_CAP`], errors first, whether it is a flat array or"]
#[doc = " the checker's `{ \"format\", \"diagnostics\": [...] }` document; returns how many were dropped."]
fn cap_diagnostics(value: RuntimeValue) -> (RuntimeValue, usize) {
    let cap = |items: Vec<RuntimeValue>| {
        if items.len() <= SUMMARY_ITEM_CAP {
            return (items, 0);
        }
        let omitted = items.len().saturating_sub(SUMMARY_ITEM_CAP);
        let (mut kept, rest): (Vec<_>, Vec<_>) = items
            .into_iter()
            .partition(|item| item.get("severity").and_then(RuntimeValue::as_str) == Some("error"));
        kept.extend(rest);
        kept.truncate(SUMMARY_ITEM_CAP);
        (kept, omitted)
    };
    match value {
        RuntimeValue::Array(items) => {
            let (kept, omitted) = cap(items);
            (RuntimeValue::Array(kept), omitted)
        }
        RuntimeValue::Object(mut doc) => match doc.remove("diagnostics") {
            Some(RuntimeValue::Array(items)) => {
                let (kept, omitted) = cap(items);
                doc.insert("diagnostics".into(), RuntimeValue::Array(kept));
                (RuntimeValue::Object(doc), omitted)
            }
            other => {
                if let Some(inner) = other {
                    doc.insert("diagnostics".into(), inner);
                }
                (RuntimeValue::Object(doc), 0)
            }
        },
        other @ (RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::String(_)) => (other, 0),
    }
}

#[doc = " `norn.check`: drops the raw `receipt` (keeps `receiptSha256`), compacts the obligation and"]
#[doc = " red-team reports to counts, and caps `diagnostics`."]
pub(crate) fn summarize_check(call: CallOutput, detail: Detail) -> CallOutput {
    let CallOutput { value, is_error } = call;
    let RuntimeValue::Object(report) = value else {
        return CallOutput { value, is_error };
    };
    if detail == Detail::Full {
        return CallOutput {
            value: RuntimeValue::Object(report),
            is_error,
        };
    }
    let mut out = RuntimeObject::new();
    for (key, val) in report {
        match key.as_str() {
            "receipt" => {}
            "obligations" => {
                out.insert("obligationsSummary".into(), compact(val, 0));
            }
            "redTeam" => {
                out.insert("redTeamSummary".into(), compact(val, 0));
            }
            "diagnostics" => {
                let (kept, omitted) = cap_diagnostics(prune_nulls(val));
                out.insert("diagnostics".into(), kept);
                if omitted > 0 {
                    out.insert("diagnosticsOmitted".into(), count(omitted));
                }
            }
            "verification" if matches!(&val, RuntimeValue::Array(items) if items.is_empty()) => {}
            _ if matches!(val, RuntimeValue::Null) => {}
            _ => {
                out.insert(key, prune_nulls(val));
            }
        }
    }
    mark_summary(
        &mut out,
        "detail:\"full\" for receipt, all diagnostics, full reports",
    );
    CallOutput {
        value: RuntimeValue::Object(out),
        is_error,
    }
}

#[doc = " `norn.compile`: replaces the raw IR array with its count, per-kind counts and the first"]
#[doc = " artifact ids."]
pub(crate) fn summarize_compile(call: CallOutput, detail: Detail) -> CallOutput {
    let CallOutput { value, is_error } = call;
    if detail == Detail::Full {
        return CallOutput { value, is_error };
    }
    let RuntimeValue::Object(mut obj) = value else {
        return CallOutput { value, is_error };
    };
    let Some(RuntimeValue::Array(artifacts)) = obj.remove("artifacts") else {
        return CallOutput {
            value: RuntimeValue::Object(obj),
            is_error,
        };
    };
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut ids = Vec::new();
    for artifact in &artifacts {
        let kind = artifact
            .get("kind")
            .and_then(RuntimeValue::as_str)
            .unwrap_or("unknown");
        let slot = kinds.entry(kind.to_owned()).or_default();
        *slot = slot.saturating_add(1);
        if ids.len() < SUMMARY_ITEM_CAP
            && let Some(id) = artifact.get("artifactId").and_then(RuntimeValue::as_str)
        {
            ids.push(RuntimeValue::String(id.to_owned()));
        }
    }
    obj.insert("count".into(), count(artifacts.len()));
    obj.insert(
        "kinds".into(),
        RuntimeValue::Object(kinds.into_iter().map(|(k, n)| (k, count(n))).collect()),
    );
    let shown = ids.len();
    if !ids.is_empty() {
        obj.insert("artifactIds".into(), RuntimeValue::Array(ids));
    }
    if artifacts.len() > shown {
        obj.insert("more".into(), count(artifacts.len().saturating_sub(shown)));
    }
    mark_summary(&mut obj, "detail:\"full\" for raw IR");
    CallOutput {
        value: RuntimeValue::Object(obj),
        is_error,
    }
}

#[doc = " `norn.explain`: keeps the first and last [`CLOSURE_EDGE`] entries of every closure array"]
#[doc = " (JSON) and of every long closure, writer, read or effect list (text) so subject, verdict,"]
#[doc = " scope, effects and laws survive, then caps text at [`SUMMARY_LINE_CAP`] lines."]
pub(crate) fn summarize_explain(call: CallOutput, detail: Detail) -> CallOutput {
    let CallOutput { value, is_error } = call;
    if detail == Detail::Full {
        return CallOutput { value, is_error };
    }
    let RuntimeValue::Object(mut obj) = value else {
        return CallOutput { value, is_error };
    };
    let mut closure_omitted = elide_json_closure(&mut obj);
    if let Some(RuntimeValue::String(text)) = obj.get_mut("text") {
        let (elided, omitted) = elide_long_runs(text);
        closure_omitted = closure_omitted.saturating_add(omitted);
        let total = elided.lines().count();
        if omitted > 0 || total > SUMMARY_LINE_CAP {
            *text = elided
                .lines()
                .take(SUMMARY_LINE_CAP)
                .collect::<Vec<_>>()
                .join("\n");
        }
        if total > SUMMARY_LINE_CAP {
            obj.insert("truncated".into(), RuntimeValue::Bool(true));
            obj.insert("totalLines".into(), count(total));
        }
    }
    if closure_omitted > 0 {
        obj.insert("closureOmitted".into(), count(closure_omitted));
    }
    if closure_omitted > 0 || obj.contains_key("truncated") {
        mark_summary(&mut obj, "detail:\"full\" for all lines/closure");
    }
    CallOutput {
        value: prune_nulls(RuntimeValue::Object(obj)),
        is_error,
    }
}

#[doc = " Keeps the ends of every array under `report.closure`; returns how many entries were dropped."]
fn elide_json_closure(obj: &mut RuntimeObject) -> usize {
    let Some(RuntimeValue::Object(report)) = obj.get_mut("report") else {
        return 0;
    };
    let Some(RuntimeValue::Object(closure)) = report.get_mut("closure") else {
        return 0;
    };
    let mut omitted = 0usize;
    for list in closure.values_mut() {
        if let RuntimeValue::Array(items) = list {
            let dropped = items.len().saturating_sub(CLOSURE_EDGE.saturating_mul(2));
            if dropped > 0 {
                let tail = items.split_off(items.len().saturating_sub(CLOSURE_EDGE));
                items.truncate(CLOSURE_EDGE);
                items.extend(tail);
                omitted = omitted.saturating_add(dropped);
            }
        }
    }
    omitted
}

#[doc = " The list a text-explain line belongs to: indented entries (closure, effects, edges) or one"]
#[doc = " line per writer or read; `None` for a heading."]
fn run_kind(line: &str) -> Option<&'static str> {
    ["  ", "Writer: ", "Read: "]
        .into_iter()
        .find(|prefix| line.starts_with(prefix))
}

#[doc = " Keeps the first and last [`CLOSURE_EDGE`] lines of every long run of one list kind, so a"]
#[doc = " long closure, writer or read list cannot push scope, effects or laws past the line cap."]
fn elide_long_runs(text: &str) -> (String, usize) {
    let lines: Vec<&str> = text.lines().collect();
    let mut kept: Vec<String> = Vec::with_capacity(lines.len());
    let mut omitted = 0usize;
    let mut rest = lines.as_slice();
    while let Some((&first, _)) = rest.split_first() {
        let kind = run_kind(first);
        let run = kind.map_or(1, |prefix| {
            rest.iter()
                .take_while(|line| run_kind(line) == Some(prefix))
                .count()
        });
        let (block, tail) = rest.split_at(run);
        let dropped = block.len().saturating_sub(CLOSURE_EDGE.saturating_mul(2));
        match kind {
            Some(prefix) if dropped > 0 => {
                kept.extend(
                    block
                        .iter()
                        .take(CLOSURE_EDGE)
                        .map(|line| (*line).to_owned()),
                );
                kept.push(format!("{prefix}... {dropped} more"));
                kept.extend(
                    block
                        .iter()
                        .skip(CLOSURE_EDGE.saturating_add(dropped))
                        .map(|line| (*line).to_owned()),
                );
                omitted = omitted.saturating_add(dropped);
            }
            _ => kept.extend(block.iter().map(|line| (*line).to_owned())),
        }
        rest = tail;
    }
    if omitted == 0 {
        return (text.to_owned(), 0);
    }
    (kept.join("\n"), omitted)
}
