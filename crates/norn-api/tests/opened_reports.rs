#![allow(
    clippy::indexing_slicing,
    missing_docs,
    reason = "property checks over synthetic definitions"
)]

use std::collections::BTreeMap;
use std::path::Path;

use hegel::generators as gs;
use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest};
use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::{MAIN_WORLD, OpenedReports};
use norn_kernel::{FactExpectation, FactKey, FactVersion};
use serde_json::{Value, json};

use crate::carried_markings::{EXTENSION, Failure, VAULT, kept, opened, view};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::kept_reports::fill;
use crate::query_support::governed::commit_owned;

const LABELS: &str = "/v1/views/treasury.labels";
const COUNT: &str = "/v1/views/treasury.count";
const SAFE: &str = "treasury.Safe";
const CHEST: &str = "treasury.Chest";
const SOURCE: &str = "treasury.Source";
const LOOKUP: &str = "/v1/views/treasury.labels/lookup";
pub(crate) const REVEAL: &str = "/v1/views/reveal";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    Open,
    Derived,
    SavedAgain,
    OwnKey,
    MarkedType,
}

impl Kept {
    const ALL: [Self; 5] = [
        Self::Open,
        Self::Derived,
        Self::SavedAgain,
        Self::OwnKey,
        Self::MarkedType,
    ];

    const fn object_type(self) -> &'static str {
        match self {
            Self::Open | Self::Derived | Self::SavedAgain => VAULT,
            Self::OwnKey => SAFE,
            Self::MarkedType => CHEST,
        }
    }

    fn hidden(self) -> bool {
        self != Self::Open
    }
}

fn extending(vault: &Value, name: &str) -> Result<Value, Failure> {
    let mut entity = vault.clone();
    entity["artifactId"] = json!(format!("{name}.entity"));
    entity["name"] = json!(name.trim_start_matches("treasury."));
    let marks = json!(["treasury.balance"]);
    for form in [
        "/payload/objectType",
        "/payload/extensions/norn.v2~11.0.0/object",
    ] {
        let list = form.ends_with("objectType");
        let object = entity
            .pointer_mut(form)
            .and_then(Value::as_object_mut)
            .ok_or("no object")?;
        for inherited in ["implements", "identity", "markings"] {
            object.remove(inherited);
        }
        object.insert("name".to_owned(), json!(name));
        object.insert("extends".to_owned(), json!(VAULT));
        let own = name == SAFE;
        let properties = match (list, own) {
            (true, true) => json!([{"id": "code", "type": {"kind": "text"}, "markings": marks}]),
            (true, false) => json!([]),
            (false, true) => {
                json!({"code": {"type": {"kind": "text", "maxBytes": 32}, "markings": marks}})
            }
            (false, false) => json!({}),
        };
        object.insert("properties".to_owned(), properties);
        if !own {
            object.insert("markings".to_owned(), marks.clone());
        } else if list {
            let identity = json!([{"name": "coded", "properties": ["code"]}]);
            object.insert("identity".to_owned(), identity);
        }
    }
    Ok(entity)
}

fn documents(named: bool) -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    let more = [SAFE, CHEST]
        .into_iter()
        .map(|name| extending(&documents[2], name))
        .collect::<Result<Vec<_>, _>>()?;
    let rules = documents[4]["payload"]["rules"]
        .as_array_mut()
        .ok_or("no rules")?;
    let read = rules
        .iter()
        .find(|rule| rule["ruleId"] == json!("read_Vault"))
        .cloned()
        .ok_or("no read rule")?;
    for name in [SAFE, CHEST] {
        let mut rule = read.clone();
        rule["ruleId"] = json!(format!("read_{}", name.trim_start_matches("treasury.")));
        rule["resourceType"] = json!(name);
        rules.push(rule);
    }
    let vault = &mut documents[2]["payload"];
    if named {
        vault["objectType"]["identity"] = json!([{"name": "named", "properties": ["label"]}]);
    }
    vault["extensions"][EXTENSION]["views"] = json!([
        view("treasury.labels", &["label"]),
        {
            "viewId": "treasury.count", "from": VAULT, "access": "treasury.policy",
            "filter": null, "groupBy": [], "orderBy": [], "defaultLimit": 10, "maxLimit": 100,
            "select": [{
                "name": "vaults", "ty": {"kind": "int", "lo": 0, "hi": 9_007_199_254_740_991_u64},
                "value": {"kind": "aggregate", "fun": "count"}
            }]
        },
    ]);
    documents.extend(more);
    Ok(documents)
}

fn store(path: &Path, named: bool, vaults: &[(String, Kept)]) -> Result<(), Failure> {
    drop(opened(path, &documents(named)?)?);
    let mut saves = vec![("source", Kept::Open, false)];
    for (label, kept) in vaults {
        saves.push((label.as_str(), *kept, *kept == Kept::Derived));
        if *kept == Kept::SavedAgain {
            saves.push((label.as_str(), *kept, true));
        }
    }
    for (tick, (label, vault, derived)) in (1_u64..).zip(saves) {
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick);
        let object_type = vault.object_type();
        let row = if vault == Kept::OwnKey {
            let values = [
                ("label", label.into()),
                ("balance", 7_i64.into()),
                ("code", label.into()),
            ];
            put_row(object_type, label, values)
        } else {
            let values = [("label", label.into()), ("balance", 7_i64.into())];
            put_row(object_type, label, values)
        };
        let mut batch = writes(demo_scope().key(), time, vec![row]);
        if derived {
            batch.marking_reads = vec![FactExpectation {
                key: FactKey::new(VAULT, "source"),
                expected: FactVersion(1),
            }];
        }
        drop(commit_owned(kept(path)?, &batch)?);
    }
    Ok(())
}

pub(crate) fn told<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    role: &str,
    path: &str,
    body: Option<&Value>,
) -> (u16, Value) {
    let request = HttpRequest {
        method: body.map_or("GET", |_| "POST").to_owned(),
        path: path.to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: body.map_or_else(String::new, Value::to_string),
    };
    let actor = LocalActor::new(format!("{role}@demo"), vec![role.to_owned()]);
    let answer = runtime.dispatch(&request, Some(&actor));
    let mut told = serde_json::from_str(&answer.body).unwrap_or(Value::String(answer.body));
    if let Some(fields) = told.as_object_mut() {
        fields.remove("snapshotVersion");
    }
    (answer.status, told)
}

fn labels<'a>(vaults: impl Iterator<Item = &'a String>) -> Value {
    let mut labels: Vec<&str> = vaults.map(String::as_str).chain(["source"]).collect();
    labels.sort_unstable();
    labels.iter().map(|label| json!({"label": label})).collect()
}

fn counted(labels: &Value) -> Value {
    json!([{"vaults": labels.as_array().map_or(0, Vec::len)}])
}

type Entry<'a> = (&'a str, Vec<&'a str>, bool);

fn check_entries(store: &Path, entries: &[Entry<'_>]) -> Result<(), Failure> {
    let recorded: Vec<OpenedReports> = kept(store)?
        .read()
        .ledger(1)?
        .iter()
        .filter_map(|entry| OpenedReports::from_ledger_event(&entry.event))
        .collect();
    assert_eq!(recorded.len(), entries.len());
    for (entry, (role, reports, protected)) in recorded.iter().zip(entries) {
        assert_eq!(
            (entry.actor.as_str(), entry.purpose.as_str()),
            (format!("{role}@demo").as_str(), "audit")
        );
        let named: Vec<&str> = entry
            .reports
            .iter()
            .map(|report| report.view_id.as_str())
            .collect();
        assert_eq!(&named, reports);
        let expected: &[&str] = if *protected && *role == "auditor" {
            &["treasury.balance"]
        } else {
            &[]
        };
        for report in &entry.reports {
            assert_eq!(report.markings, expected, "{role}");
        }
    }
    Ok(())
}

fn check(named: bool, vaults: &[(String, Kept)]) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let (full, plain) = (
        directory.path().join("full.sqlite"),
        directory.path().join("plain.sqlite"),
    );
    let open: Vec<_> = vaults
        .iter()
        .filter(|(_, vault)| !vault.hidden())
        .cloned()
        .collect();
    store(&full, named, vaults)?;
    store(&plain, named, &open)?;
    let (runtime, without) = (opened(&full, &[])?, opened(&plain, &[])?);
    let marked = open.len() < vaults.len();
    let everyone = labels(vaults.iter().map(|(label, _)| label));
    let visible = labels(open.iter().map(|(label, _)| label));
    let reports = [
        (LABELS, visible.clone(), everyone.clone()),
        (COUNT, counted(&visible), counted(&everyone)),
    ];
    for (filled, (report, seen, every)) in [false, true]
        .into_iter()
        .flat_map(|filled| reports.iter().map(move |report| (filled, report)))
    {
        if filled {
            fill(&runtime)?;
            fill(&without)?;
        }
        let page = told(&runtime, "operator", report, None);
        assert_eq!(page, told(&without, "operator", report, None));
        assert_eq!((page.0, &page.1["rows"]), (200, seen), "{report}");
        let page = told(&runtime, "auditor", report, None);
        if marked {
            assert_eq!(
                (page.0, &page.1["code"]),
                (403, &json!("view.reveal_required")),
                "{report}"
            );
        } else {
            assert_eq!((page.0, &page.1["rows"]), (200, every), "{report}");
        }
    }
    let asked = |key: &str| {
        json!({
            "views": [{"viewId": "treasury.labels"}, {"viewId": "treasury.count"}],
            "purpose": "audit", "idempotencyKey": key
        })
    };
    let mut entries = Vec::new();
    for (role, key, rows) in [
        ("auditor", "all", &everyone),
        ("auditor", "all", &everyone),
        ("operator", "mine", &visible),
    ] {
        let (status, answer) = told(&runtime, role, REVEAL, Some(&asked(key)));
        assert_eq!((status, &answer["views"][0]["rows"]), (200, rows), "{role}");
        assert_eq!(answer["views"][1]["rows"], counted(rows), "{role}");
        for report in [0_usize, 1] {
            assert_eq!(answer["views"][report]["withheld"], Value::Null);
            assert!(answer["views"][report]["fieldMarkings"].is_object());
        }
        entries.push((role, vec!["treasury.labels", "treasury.count"], marked));
    }
    for (label, vault) in vaults.iter().filter(|_| named) {
        let key = |label: &str| json!({"key": {"label": label}});
        let unknown = key("unknown");
        for role in ["operator", "auditor"] {
            let found = told(&runtime, role, LOOKUP, Some(&key(label)));
            assert_eq!(found.0, 200);
            if vault.hidden() {
                assert_eq!(found, told(&runtime, role, LOOKUP, Some(&unknown)));
            } else {
                assert_eq!(found.1["rows"], json!([{"label": label}]));
            }
        }
        let asked = json!({
            "views": [{"viewId": "treasury.labels", "key": {"label": label}}],
            "purpose": "audit", "idempotencyKey": label
        });
        let (status, answer) = told(&runtime, "auditor", REVEAL, Some(&asked));
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["views"][0]["rows"], json!([{"label": label}]));
        entries.push(("auditor", vec!["treasury.labels"], vault.hidden()));
    }
    drop((runtime, without));
    check_entries(&full, &entries)
}

#[test]
fn every_kind_of_record_opens_alone_with_and_without_a_key() {
    for vault in Kept::ALL {
        for named in [false, true] {
            let checked = check(named, &[("vault".to_owned(), vault)]);
            let checked = checked.map_err(|error| error.to_string());
            assert_eq!(checked, Ok(()), "{named} {vault:?}");
        }
    }
}

#[hegel::test(crate::hegel_cases(24))]
fn a_report_opens_for_those_who_may_and_tells_nobody_else_of_a_hidden_record(tc: hegel::TestCase) {
    let named = tc.draw(gs::booleans());
    let vaults: Vec<(String, Kept)> = tc
        .draw(gs::vecs(gs::sampled_from(Kept::ALL.to_vec())).max_size(4))
        .into_iter()
        .zip(0_u8..)
        .map(|(vault, index)| (format!("vault-{index}"), vault))
        .collect();
    let checked = check(named, &vaults).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{named} {vaults:?}");
}

fn told_page(
    runtime: &CellRuntime<NativeEngine>,
    limit: usize,
    after: Option<&str>,
) -> Result<(Value, Option<String>), Failure> {
    let request = HttpRequest {
        method: "GET".to_owned(),
        path: format!("/v1/objects/{VAULT}"),
        query: after.map_or_else(
            || format!("orgId=org_demo&environmentId=dev&limit={limit}"),
            |after| format!("orgId=org_demo&environmentId=dev&limit={limit}&after={after}"),
        ),
        ..HttpRequest::default()
    };
    let actor = LocalActor::new("operator@demo", vec!["operator".to_owned()]);
    let answer = runtime.dispatch(&request, Some(&actor));
    assert_eq!(answer.status, 200, "{}", answer.body);
    let mut page: Value = serde_json::from_str(&answer.body)?;
    let next = page.as_object_mut().and_then(|page| page.remove("next"));
    let next = next.and_then(|next| next.as_str().map(str::to_owned));
    Ok((page, next))
}

fn first_totals(open: usize, hidden_every: Option<usize>, limit: usize) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let mut rows = Vec::new();
    let mut shown = Vec::new();
    let mut place = 0_usize;
    while shown.len() < open {
        let id = format!("v-{place:04}");
        let hidden = hidden_every.is_some_and(|every| place.is_multiple_of(every));
        if !hidden {
            shown.push(id.clone());
        }
        rows.push((id, hidden));
        place = place.saturating_add(1);
    }
    for _ in 0..hidden_every.unwrap_or_default() {
        rows.push((format!("v-{place:04}"), true));
        place = place.saturating_add(1);
    }
    let filled = |name: &str, with_hidden: bool| {
        let path = directory.path().join(name);
        drop(opened(&path, &documents(false)?)?);
        let rows = rows.iter().filter(|(_, hidden)| with_hidden || !hidden);
        let rows = rows.map(|(id, hidden)| {
            let values = [("label", id.as_str().into()), ("balance", 7_i64.into())];
            put_row(if *hidden { CHEST } else { VAULT }, id, values)
        });
        let rows: Vec<_> = rows.collect();
        if !rows.is_empty() {
            let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(1);
            let batch = writes(demo_scope().key(), time, rows);
            drop(commit_owned(kept(&path)?, &batch)?);
        }
        opened(&path, &[])
    };
    let (full, plain) = (filled("full.sqlite", true)?, filled("plain.sqlite", false)?);
    let most = limit.saturating_add(1).max(256);
    let (page, next) = told_page(&full, limit, None)?;
    let (same, _) = told_page(&plain, limit, None)?;
    assert_eq!(page, same);
    assert_eq!(
        page["total"],
        json!({"count": open.min(most), "approximate": open >= most})
    );
    assert_eq!(page["quarantineCount"], json!(0));
    assert_eq!(next.is_some(), open > limit);
    let ids = |page: &Value| -> Vec<String> {
        let records = page["records"].as_array().into_iter().flatten();
        let ids = records.filter_map(|record| record["id"].as_str());
        ids.map(str::to_owned).collect()
    };
    let mut following = shown.chunks(limit);
    assert_eq!(ids(&page), following.next().unwrap_or_default());
    if let Some(next) = next {
        let (second, _) = told_page(&full, limit, Some(&next))?;
        assert_eq!(ids(&second), following.next().unwrap_or_default());
    }
    let counted = (0..10_000).any(|_| {
        let step = full.prove_next_records(std::time::Duration::ZERO, 0);
        matches!(step, Ok(norn_cell::ProofStep::Counted))
    });
    assert!(counted, "the count did not finish");
    let (mut last, more) = told_page(&full, limit, None)?;
    assert_eq!(last["total"], json!({"count": open, "approximate": false}));
    last["total"] = page["total"].clone();
    assert_eq!((last, more.is_some()), (page, open > limit));
    Ok(())
}

#[hegel::test(crate::hegel_cases(16))]
fn a_first_total_is_exact_or_says_at_least_and_tells_nobody_of_a_hidden_record(
    tc: hegel::TestCase,
) {
    let open = if tc.draw(gs::booleans()) {
        tc.draw(crate::ints(0_usize, 9))
    } else {
        tc.draw(crate::ints(250_usize, 262))
    };
    let hidden = tc
        .draw(gs::booleans())
        .then(|| tc.draw(crate::ints(2_usize, 6)));
    let limit = tc.draw(gs::sampled_from(vec![1_usize, 7, 50, 200]));
    let checked = first_totals(open, hidden, limit).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{open} {hidden:?} {limit}");
}

fn report_keys_are_kept_as_given_or_refused(
    asked: &[Vec<(&'static str, bool)>],
) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("full.sqlite");
    store(&path, false, &[("vault".to_owned(), Kept::Open)])?;
    let runtime = opened(&path, &[])?;
    let mut expected = std::collections::BTreeSet::new();
    for letters in asked {
        let key = crate::joined(letters);
        let accepted = letters.iter().all(|(_, accepted)| *accepted);
        let body = json!({
            "views": [{"viewId": "treasury.labels"}], "purpose": "re\u{301}vision", "idempotencyKey": key
        });
        let before = runtime.head_commit_seq();
        let (status, answer) = told(&runtime, "auditor", REVEAL, Some(&body));
        assert_eq!(status, if accepted { 200 } else { 400 }, "{answer}");
        assert_eq!(runtime.head_commit_seq() != before, accepted, "{key:?}");
        if accepted {
            expected.insert(format!("reports:auditor@demo:{key}"));
        }
    }
    drop(runtime);
    let receipts = kept(&path)?.read().receipts_after(0, 256)?;
    let keys = receipts.into_iter().filter_map(|r| r.body.idempotency_key);
    let keys = keys.filter(|key| key.starts_with("reports:") && !key.starts_with("reports::"));
    assert_eq!(keys.collect::<std::collections::BTreeSet<_>>(), expected);
    Ok(())
}

#[hegel::test(crate::hegel_cases(24))]
fn an_opened_report_keeps_its_key_as_given_or_is_refused(tc: hegel::TestCase) {
    let asked: Vec<_> = (0..tc.draw(crate::ints(1_u8, 5)))
        .map(|_| tc.draw(crate::letters()))
        .collect();
    let checked = report_keys_are_kept_as_given_or_refused(&asked);
    let checked = checked.map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{asked:?}");
}

pub(crate) const ITEM: &str = "shelf.Item";
const REPORTS: [&str; 5] = ["shown", "high", "ordered", "grouped", "total"];

fn shelf(
    path: &Path,
    items: &[(bool, i64)],
    sources: bool,
) -> Result<CellRuntime<NativeEngine>, Failure> {
    let documents: Vec<Value> = serde_json::from_str(include_str!("fixtures/opened_reports.json"))?;
    drop(opened(path, &documents)?);
    let row = |id: &str, grade: i64| {
        let values = [
            ("label", id.into()),
            ("grade", grade.into()),
            ("cost", 7_i64.into()),
        ];
        put_row(ITEM, id, values)
    };
    let mut rows = vec![(row("base", 0), false)];
    for (index, (marked, grade)) in items.iter().enumerate() {
        let item = format!("item-{index}");
        if *marked {
            if sources {
                rows.push((row(&format!("source-{index}"), *grade), true));
            }
            rows.push((row(&item, 9_i64.saturating_sub(*grade)), false));
        }
        rows.push((row(&item, *grade), *marked));
    }
    for (tick, (row, marked)) in (1_u64..).zip(rows) {
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick);
        let mut batch = writes(demo_scope().key(), time, vec![row]);
        if marked {
            batch.marking_reads = vec![FactExpectation {
                key: FactKey::new(ITEM, "base"),
                expected: FactVersion(1),
            }];
        }
        drop(commit_owned(kept(path)?, &batch)?);
    }
    let store = kept(path)?;
    for (index, (marked, _)) in items.iter().enumerate() {
        let item = format!("item-{index}");
        let (held, record) = store
            .read()
            .field_and_occurrence_markings(MAIN_WORLD, ITEM, &item, None)?
            .ok_or("an item has no markings")?;
        let on = |field: &str| held.get(field).is_some_and(|ids| !ids.is_empty());
        assert_eq!((on("grade"), on("label")), (*marked, false));
        assert!(record.is_empty(), "{record:?}");
    }
    drop(store);
    opened(path, &[])
}

fn answers(runtime: &CellRuntime<NativeEngine>, role: &str) -> Vec<(u16, Value)> {
    REPORTS
        .iter()
        .map(|report| told(runtime, role, &format!("/v1/views/shelf.{report}"), None))
        .collect()
}

fn expected(items: &[(String, i64)], report: &str) -> Value {
    let mut items = items.to_vec();
    items.sort();
    let row = |(label, grade): &(String, i64)| json!({"label": label, "grade": grade});
    match report {
        "shown" => items.iter().map(row).collect(),
        "high" => items
            .iter()
            .filter(|(_, grade)| *grade >= 5)
            .map(|(label, _)| json!({"label": label}))
            .collect(),
        "ordered" => {
            items.sort_by_key(|(label, grade)| (*grade, label.clone()));
            items.iter().map(row).collect()
        }
        "grouped" => {
            let mut groups: BTreeMap<i64, i64> = BTreeMap::new();
            for (_, grade) in &items {
                let count = groups.entry(*grade).or_default();
                *count = count.saturating_add(1);
            }
            groups
                .iter()
                .map(|(grade, count)| json!({"grade": grade, "items": count}))
                .collect()
        }
        _ => json!([{
            "items": items.len(),
            "grades": items.iter().map(|(_, grade)| grade).sum::<i64>()
        }]),
    }
}

fn check_fields(items: &[(bool, i64)], sources: bool) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let runtime = shelf(&directory.path().join("full.sqlite"), items, sources)?;
    let named = |kind: &str, index: usize| format!("{kind}-{index}");
    let mut visible = vec![("base".to_owned(), 0)];
    let mut every = visible.clone();
    for (index, (marked, grade)) in items.iter().enumerate() {
        visible.push((named("item", index), *grade));
        every.push((named("item", index), *grade));
        if *marked && sources {
            every.push((named("source", index), *grade));
        }
    }
    let marked = items.iter().any(|(marked, _)| *marked);
    let closed = |report: &str| match report {
        "shown" => Some("grade"),
        "total" => Some("grades"),
        _ => None,
    };
    let (clerk, lead) = (answers(&runtime, "clerk"), answers(&runtime, "lead"));
    fill(&runtime)?;
    assert_eq!(
        (&clerk, &lead),
        (&answers(&runtime, "clerk"), &answers(&runtime, "lead"))
    );
    for (report, (status, answer)) in REPORTS.iter().zip(&lead) {
        if !marked {
            let rows = expected(&every, report);
            assert_eq!((*status, &answer["rows"]), (200, &rows), "{report}");
        } else if let (Some(column), false) = (closed(report), sources) {
            assert_eq!(
                (*status, &answer["withheld"], &answer["revealable"]),
                (200, &json!([column]), &json!(true)),
                "{report}"
            );
        } else {
            assert_eq!(
                (*status, &answer["code"]),
                (403, &json!("view.reveal_required")),
                "{report}"
            );
        }
    }
    for (report, (status, answer)) in REPORTS.iter().zip(&clerk) {
        let mut rows = expected(&visible, report);
        if let (true, Some(column)) = (marked, closed(report)) {
            for row in rows.as_array_mut().ok_or("no rows")? {
                let _hidden = row.as_object_mut().and_then(|row| row.remove(column));
            }
            assert_eq!((*status, &answer["rows"]), (200, &rows), "{report}");
            assert_eq!(answer["withheld"], json!([column]));
            assert_eq!(answer["revealable"], Value::Null);
        } else if marked {
            assert_eq!(
                (*status, &answer["code"]),
                (403, &json!("view.withheld")),
                "{report}"
            );
        } else {
            assert_eq!((*status, &answer["rows"]), (200, &rows), "{report}");
            assert_eq!(answer["withheld"], Value::Null);
        }
    }
    if marked {
        let other: Vec<(bool, i64)> = items
            .iter()
            .map(|(marked, grade)| {
                (
                    *marked,
                    if *marked {
                        9_i64.saturating_sub(*grade)
                    } else {
                        *grade
                    },
                )
            })
            .collect();
        let other = shelf(&directory.path().join("other.sqlite"), &other, sources)?;
        assert_eq!(clerk, answers(&other, "clerk"));
        fill(&other)?;
        assert_eq!(clerk, answers(&other, "clerk"));
    }
    let views: Vec<Value> = REPORTS
        .iter()
        .map(|report| json!({"viewId": format!("shelf.{report}")}))
        .collect();
    let asked = json!({"views": views, "purpose": "audit", "idempotencyKey": "all"});
    let (status, answer) = told(&runtime, "lead", REVEAL, Some(&asked));
    assert_eq!(status, 200, "{answer}");
    for (index, report) in REPORTS.iter().enumerate() {
        let rows = &answer["views"][index]["rows"];
        assert_eq!(rows, &expected(&every, report), "{report}");
    }
    let (status, answer) = told(&runtime, "clerk", REVEAL, Some(&asked));
    assert_eq!(status, if marked { 403 } else { 200 }, "{answer}");
    Ok(())
}

#[hegel::test(crate::hegel_cases(12))]
fn a_marking_on_one_field_closes_what_it_decides_and_tells_no_value(tc: hegel::TestCase) {
    let items: Vec<(bool, i64)> = tc
        .draw(gs::vecs(gs::booleans()).min_size(1).max_size(4))
        .into_iter()
        .map(|marked| (marked, tc.draw(crate::ints(0_i64, 9))))
        .collect();
    let sources = tc.draw(gs::booleans());
    let checked = check_fields(&items, sources).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{sources} {items:?}");
}

const FIELD_MARKINGS: [(&str, &str, &str); 3] = [
    ("treasury.first", "untrusted", "low"),
    ("treasury.second", "untrusted", "high"),
    ("treasury.third", "treasury", "critical"),
];

fn held_markings(chosen: usize) -> Vec<&'static str> {
    FIELD_MARKINGS
        .iter()
        .enumerate()
        .filter(|(index, _)| chosen & (1_usize << index) != 0)
        .map(|(_, (id, _, _))| *id)
        .collect()
}

fn marked_source(ledger: &Value, chosen: usize) -> Result<Value, Failure> {
    let text = ledger.to_string().replace("treasury.Ledger", SOURCE);
    let mut source: Value = serde_json::from_str(&text)?;
    let marks = json!(held_markings(chosen));
    source["name"] = json!("Source");
    let payload = &mut source["payload"];
    payload["objectType"]["properties"][0]["markings"] = marks.clone();
    payload["extensions"][EXTENSION]["object"]["properties"]["note"]["markings"] = marks;
    Ok(source)
}

fn marked_columns(source: usize) -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    let declared = documents[0]["payload"]["markings"]
        .as_array_mut()
        .ok_or("no markings")?;
    declared.extend(FIELD_MARKINGS.map(|(id, category, severity)| {
        json!({
            "id": id, "label": id, "severity": severity, "category": category,
            "mask": {"kind": "null"}
        })
    }));
    let columns: Vec<String> = (1..8).map(|chosen| format!("field_{chosen}")).collect();
    let vault = &mut documents[2]["payload"];
    for (chosen, column) in (1_usize..).zip(&columns) {
        let marks = json!(held_markings(chosen));
        vault["objectType"]["properties"]
            .as_array_mut()
            .ok_or("no properties")?
            .push(json!({"id": column, "type": {"kind": "integer"}, "markings": marks}));
        vault["extensions"][EXTENSION]["object"]["properties"][column] =
            json!({"type": {"kind": "int", "lo": 0, "hi": 1000}, "markings": marks});
    }
    vault["objectType"]["properties"]
        .as_array_mut()
        .ok_or("no properties")?
        .push(json!({"id": "copied", "type": {"kind": "integer"}}));
    vault["extensions"][EXTENSION]["object"]["properties"]["copied"] =
        json!({"type": {"kind": "int", "lo": 0, "hi": 1000}});
    vault["extensions"][EXTENSION]["views"] = columns
        .iter()
        .map(String::as_str)
        .chain(["copied"])
        .map(|column| view(&format!("treasury.{column}"), &["label", column]))
        .collect();
    let source = marked_source(&documents[1], source)?;
    documents.push(source);
    let access = &mut documents[4]["payload"];
    let rules = access["rules"].as_array_mut().ok_or("no rules")?;
    let read = rules
        .iter()
        .find(|rule| rule["ruleId"] == json!("read_Ledger"));
    let mut read = read.cloned().ok_or("no read rule")?;
    read["ruleId"] = json!("read_Source");
    read["resourceType"] = json!(SOURCE);
    rules.push(read);
    for chosen in 0..8 {
        let role = json!(format!("reader_{chosen}"));
        access["extensions"][EXTENSION]["access"]["roles"]
            .as_array_mut()
            .ok_or("no roles")?
            .push(role.clone());
        let rules = access["rules"].as_array_mut().ok_or("no rules")?;
        rules
            .iter_mut()
            .find(|rule| rule["ruleId"] == json!("read_Vault"))
            .and_then(|rule| rule.pointer_mut("/allOf/0/role/anyOf"))
            .and_then(Value::as_array_mut)
            .ok_or("no read rule")?
            .push(role.clone());
        let marks = held_markings(chosen);
        if marks.is_empty() {
            continue;
        }
        rules.push(json!({
            "ruleId": format!("reveal_{chosen}"), "actions": ["norn.reveal"],
            "resourceType": "norn.Marking", "scope": {"dimensions": ["org", "environment"]},
            "allOf": [{"role": {"anyOf": [role]}}, {"marking": {"anyOf": marks}}]
        }));
        access["extensions"][EXTENSION]["access"]["reveal"][format!("reader_{chosen}")] =
            json!(marks);
    }
    Ok(documents)
}

fn opened_columns(path: &Path, field: usize) -> Result<CellRuntime<NativeEngine>, Failure> {
    drop(opened(path, &marked_columns(field)?)?);
    let row = |copied: i64| {
        let values = [
            ("label", "main".into()),
            ("balance", 7_i64.into()),
            ("copied", copied.into()),
            ("field_1", 1_i64.into()),
            ("field_2", 2_i64.into()),
            ("field_3", 3_i64.into()),
            ("field_4", 4_i64.into()),
            ("field_5", 5_i64.into()),
            ("field_6", 6_i64.into()),
            ("field_7", 7_i64.into()),
        ];
        put_row(VAULT, "main", values)
    };
    for (tick, copied) in [(1, 0), (2, i64::try_from(field)?)] {
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick);
        let mut batch = writes(demo_scope().key(), time, vec![row(copied)]);
        if copied > 0 {
            batch.marking_reads = vec![FactExpectation {
                key: FactKey::new(SOURCE, "source"),
                expected: FactVersion(1),
            }];
        } else {
            let source = put_row(SOURCE, "source", [("note", "main".into())]);
            batch.writes.push(source);
        }
        drop(commit_owned(kept(path)?, &batch)?);
    }
    opened(path, &[])
}

#[test]
fn an_opened_report_needs_every_marking_of_its_fields() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    norn_testkit::finite::check_oracle(1_usize..8, |field| -> Result<(), Failure> {
        let own = format!("field_{field}");
        let runtime = opened_columns(&directory.path().join(&own), field)?;
        for (held, column) in (0_usize..8).flat_map(|held| [(held, own.as_str()), (held, "copied")])
        {
            let body = json!({
                "views": [{"viewId": format!("treasury.{column}")}],
                "purpose": "audit", "idempotencyKey": column
            });
            let (status, answer) = told(&runtime, &format!("reader_{held}"), REVEAL, Some(&body));
            if field & !held == 0 {
                let mut row = json!({"label": "main"});
                row[column] = json!(field);
                assert_eq!((status, &answer["views"][0]["rows"]), (200, &json!([row])));
            } else {
                assert_eq!(
                    (status, &answer["code"]),
                    (403, &json!("view.withheld")),
                    "{column} {held:03b} {field:03b}"
                );
            }
        }
        Ok(())
    })
}
