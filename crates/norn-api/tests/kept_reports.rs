use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use hegel::generators as gs;
use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, ProofStep, StoreOptions};
use norn_ir::v2::ty::{CoreType, DecimalTy, widest_decimal};
use norn_ir::{Rounding, RuntimeValue};
use norn_kernel::{FactExpectation, FactKey, FactVersion};
use serde_json::{Value, json};

use crate::carried_markings::{EXTENSION, Failure, kept, opened};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::opened_reports::{ITEM, REVEAL, told};
use crate::query_support::governed::commit_owned;

const STEPS: usize = 10_000;
pub(crate) const LABELS: [&str; 4] = ["north", "caf\u{e9}", "cafe\u{301}", ""];
pub(crate) const STATES: [&str; 3] = ["closed", "old", "open"];
const REPORTS: [&str; 8] = [
    "grouped", "total", "teams", "means", "prices", "costs", "cheapest", "average",
];
const LONG_REPORTS: [&str; 4] = ["shown", "grouped", "total", "teams"];
pub(crate) const ROLES: [&str; 3] = ["clerk", "lead", "auditor"];
pub(crate) const TOOL: &str = "shelf.Tool";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tools {
    Hidden,
    Shown,
    ShownByGrade,
    Private,
}

struct Watched {
    inner: NativeEngine,
    reads: Rc<Cell<usize>>,
    fails_at: Rc<Cell<Option<usize>>>,
}

impl SqlEngine for Watched {
    forward_engine_metadata!();
    fn external_data_version(&self) -> Result<Option<u64>, CellError> {
        self.inner.external_data_version()
    }
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        if sql.contains(ITEM) {
            self.reads.set(self.reads.get().saturating_add(1));
            if self.fails_at.get() == Some(self.reads.get()) {
                return Err(CellError::StorageBusy);
            }
        }
        self.inner.query(sql, params)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner.transaction(f)
    }
}

pub(crate) fn fill<E: SqlEngine>(runtime: &CellRuntime<E>) -> Result<(), Failure> {
    for _ in 0..STEPS {
        let step = runtime.prove_next_records(Duration::ZERO, 0);
        if step.map_err(|refusal| refusal.message)? == ProofStep::Rested {
            return Ok(());
        }
    }
    Err("the totals are not ready".into())
}

fn follow<E: SqlEngine>(runtime: &CellRuntime<E>, may_fail: bool) -> Result<(), Failure> {
    for _ in 0..STEPS {
        if runtime.next_proof_turn().is_none() {
            return Ok(());
        }
        match runtime.prove_next_records(Duration::ZERO, 0) {
            Err(refusal) if !may_fail => return Err(refusal.message.into()),
            Ok(_) | Err(_) => {}
        }
    }
    Err("the turns do not end".into())
}

pub(crate) fn at<'v>(value: &'v mut Value, path: &[&str]) -> Result<&'v mut Value, Failure> {
    path.iter()
        .try_fold(value, |value, key| value.get_mut(*key))
        .ok_or_else(|| format!("no {}", path.join(" ")).into())
}

fn put(value: &mut Value, path: &[&str], new: Value) -> Result<(), Failure> {
    let (name, path) = path.split_last().ok_or("no name")?;
    let object = at(value, path)?.as_object_mut().ok_or("no object")?;
    object.insert((*name).to_owned(), new);
    Ok(())
}

pub(crate) fn list<'v>(value: &'v mut Value, path: &[&str]) -> Result<&'v mut Vec<Value>, Failure> {
    let found = at(value, path)?.as_array_mut();
    found.ok_or_else(|| format!("no list {}", path.join(" ")).into())
}

pub(crate) fn find<'v>(documents: &'v mut [Value], id: &str) -> Result<&'v mut Value, Failure> {
    let found = documents
        .iter_mut()
        .find(|one| one.get("artifactId") == Some(&json!(id)));
    found.ok_or_else(|| format!("no {id}").into())
}

fn column(name: &str, ty: &Value, fun: Option<&str>, property: Option<&str>) -> Value {
    let kind = fun.map_or("field", |_| "aggregate");
    let fields = [
        ("kind", Some(json!(kind))),
        ("fun", fun.map(|fun| json!(fun))),
        (
            "path",
            property.map(|property| json!({"property": property})),
        ),
    ];
    let value = fields
        .into_iter()
        .filter_map(|(name, value)| Some((name.to_owned(), value?)))
        .collect::<serde_json::Map<_, _>>();
    json!({"name": name, "ty": ty, "value": value})
}

fn with_tools(documents: &mut Vec<Value>, tools: Tools) -> Result<(), Failure> {
    let named = |id: &str| json!(format!("shelf.{id}"));
    let object = ["payload", "extensions", EXTENSION, "object"];
    let access = ["extensions", EXTENSION, "access"];
    let mut tool = find(documents, "shelf.Item.entity")?.clone();
    put(&mut tool, &["artifactId"], named("Tool.entity"))?;
    put(&mut tool, &["name"], json!("Tool"))?;
    let declared = json!({"name": TOOL, "extends": ITEM, "properties": []});
    put(&mut tool, &["payload", "objectType"], declared)?;
    let extended = json!({"object": {"name": TOOL, "extends": ITEM,
        "scope": ["org", "environment"], "version": "1.0.0", "properties": {}}});
    put(&mut tool, &["payload", "extensions", EXTENSION], extended)?;
    if tools == Tools::Private {
        let marks = json!(["shelf.private"]);
        put(at(&mut tool, &object)?, &["markings"], marks.clone())?;
        put(&mut tool, &["payload", "objectType", "markings"], marks)?;
    }
    documents.push(tool);
    let desk = find(documents, "shelf.desk.policy")?;
    let mut audit = desk.clone();
    let everyone = json!({"role": {"anyOf": ROLES}});
    let policy = at(desk, &["payload"])?;
    put(at(policy, &access)?, &["roles"], json!(ROLES))?;
    let rules = list(policy, &["rules"])?;
    let read = rules.first_mut().ok_or("no read rule")?;
    put(read, &["allOf"], json!([everyone]))?;
    let mut other = read.clone();
    put(&mut other, &["resourceType"], json!(TOOL))?;
    put(&mut other, &["ruleId"], json!("read_Tool"))?;
    match tools {
        Tools::Hidden => {
            let lead = json!([{"role": {"anyOf": ["lead"]}}]);
            put(&mut other, &["allOf"], lead)?;
        }
        Tools::ShownByGrade => {
            let low = json!({"resource": {"name": "grade", "op": "lt", "value": 5}});
            put(&mut other, &["allOf"], json!([everyone, low]))?;
        }
        Tools::Shown | Tools::Private => {}
    }
    rules.push(other);
    put(&mut audit, &["artifactId"], named("audit.policy"))?;
    put(&mut audit, &["name"], json!("audit"))?;
    let policy = at(&mut audit, &["payload"])?;
    put(policy, &["policyId"], named("audit"))?;
    let granted = at(policy, &access)?;
    put(granted, &["policyId"], named("audit"))?;
    put(granted, &["roles"], json!(["auditor"]))?;
    put(granted, &["reveal"], json!({"auditor": ["shelf.private"]}))?;
    let domain = ["extensions", EXTENSION, "domain", "access"];
    put(policy, &domain, named("audit"))?;
    for rule in list(policy, &["rules"])? {
        let asked = list(rule, &["allOf"])?.first_mut().ok_or("no condition")?;
        *asked = json!({"role": {"anyOf": ["auditor"]}});
        let id = rule.get("ruleId").and_then(Value::as_str);
        let id = json!(format!("audit_{}", id.unwrap_or_default()));
        put(rule, &["ruleId"], id)?;
    }
    documents.push(audit);
    Ok(())
}

pub(crate) fn documents(tools: Tools) -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/opened_reports.json"))?;
    with_tools(&mut documents, tools)?;
    let item = find(&mut documents, "shelf.Item.entity")?;
    list(item, &["payload", "objectType", "properties"])?.extend([
        json!({"id": "weight", "type": {"kind": "decimal", "scale": 2},
            "constraints": {"min": "0.00", "max": "1000.00"}}),
        json!({"id": "price", "type": {"kind": "decimal", "scale": 2},
            "constraints": {"nullable": true, "min": "-1000.00", "max": "1000.00"}}),
        json!({"id": "note", "type": {"kind": "text"}, "constraints": {"nullable": true}}),
        json!({"id": "state", "type": {"kind": "enum",
            "values": STATES.map(|state| json!({"value": state}))},
            "constraints": {"nullable": true}}),
    ]);
    let extension = at(item, &["payload", "extensions", EXTENSION])?;
    let price = json!({"kind": "decimal", "scale": 2, "lo": "-1000.00", "hi": "1000.00"});
    let weight = json!({"kind": "decimal", "scale": 2, "lo": "0.00", "hi": "1000.00"});
    let properties = at(extension, &["object", "properties"])?;
    put(properties, &["weight"], json!({"type": weight}))?;
    let price = json!({"type": {"kind": "option", "inner": price}});
    put(properties, &["price"], price)?;
    let note = json!({"kind": "text", "maxBytes": 32});
    let note = json!({"type": {"kind": "option", "inner": note}});
    put(properties, &["note"], note)?;
    let state = json!({"kind": "enum", "values": STATES});
    let state = json!({"type": {"kind": "option", "inner": state}});
    put(properties, &["state"], state)?;
    let views = list(extension, &["views"])?;
    let high = views
        .iter()
        .find(|view| view.get("viewId") == Some(&json!("shelf.high")))
        .cloned()
        .ok_or("no filter")?;
    let wide =
        json!({"kind": "int", "lo": -9_007_199_254_740_991_i64, "hi": 9_007_199_254_740_991_i64});
    let grade = json!({"kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 9}});
    let label = json!({"kind": "text", "maxBytes": 32});
    let mean = CoreType::Option {
        inner: Box::new(CoreType::Decimal(Box::new(DecimalTy {
            rounding: Some(Rounding::HalfEven),
            ..widest_decimal(6)
        }))),
    };
    let mean = serde_json::to_value(mean)?;
    let mut sum = json!({"kind": "option", "inner": widest_decimal(2)});
    put(&mut sum, &["inner", "kind"], json!("decimal"))?;
    let count = column("items", &wide, Some("count"), None);
    let named = column("label", &label, None, Some("label"));
    let grades = column("grades", &wide, Some("sum"), Some("grade"));
    let lowest = column("lowest", &grade, Some("min"), Some("grade"));
    let highest = column("highest", &grade, Some("max"), Some("grade"));
    let middle = column("middle", &mean, Some("avg"), Some("grade"));
    let average = column("average", &mean, Some("avg"), Some("weight"));
    let prices = column("prices", &sum, Some("sum"), Some("price"));
    let costs = column("costs", &wide, Some("sum"), Some("cost"));
    let cheapest = column("cheapest", &grade, Some("min"), Some("cost"));
    for (report, filtered, select) in [
        (
            "teams",
            true,
            vec![&named, &count, &grades, &lowest, &highest],
        ),
        ("means", false, vec![&named, &middle]),
        ("prices", true, vec![&named, &count, &prices]),
        ("costs", false, vec![&count, &costs]),
        ("cheapest", false, vec![&named, &count, &cheapest]),
        ("average", false, vec![&named, &average]),
    ] {
        let mut view = high.clone();
        put(&mut view, &["viewId"], json!(format!("shelf.{report}")))?;
        put(&mut view, &["select"], json!(select))?;
        let grouped = select.contains(&&named);
        let keys = if grouped { json!(["label"]) } else { json!([]) };
        put(&mut view, &["groupBy"], keys)?;
        if !grouped {
            put(&mut view, &["orderBy"], json!([]))?;
        }
        if !filtered && let Some(view) = view.as_object_mut() {
            view.remove("filter");
        }
        views.push(view);
    }
    Ok(documents)
}

fn chosen(from: &[&str], at: i64) -> RuntimeValue {
    let chosen = usize::try_from(at).ok().and_then(|at| from.get(at));
    chosen.map_or(RuntimeValue::Null, |chosen| (*chosen).into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Marked {
    Missing,
    Not,
    Grade,
    Record,
}

#[derive(Debug, Clone)]
pub(crate) struct Item {
    pub(crate) label: usize,
    pub(crate) grade: i64,
    pub(crate) price: Option<i64>,
    pub(crate) marked: Marked,
    pub(crate) tool: bool,
}

pub(crate) fn id_at(index: usize) -> String {
    if index == 1 {
        String::new()
    } else {
        format!("item-{index}")
    }
}

pub(crate) fn store(path: &Path, items: &[Item], tools: Tools) -> Result<(), Failure> {
    drop(opened(path, &documents(tools)?)?);
    let mut rows = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let id = id_at(index);
        let row = |grade: i64| {
            let price = item.price.map_or(RuntimeValue::Null, |price| {
                let price = if price % 10 == 0 {
                    format!("{}.{}", price / 100, price / 10 % 10)
                } else {
                    format!("{}.{:02}", price / 100, price % 100)
                };
                RuntimeValue::from(price)
            });
            let label = LABELS.get(item.label).copied().unwrap_or_default();
            let fields = [
                ("label", label.into()),
                ("grade", grade.into()),
                ("cost", item.grade.into()),
                ("price", price),
                ("weight", format!("{}.5", item.grade).into()),
                ("note", chosen(&LABELS, item.grade)),
                ("state", chosen(&STATES, item.grade)),
            ];
            let object_type = if item.tool { TOOL } else { ITEM };
            put_row(object_type, &id, fields)
        };
        match item.marked {
            Marked::Missing => continue,
            Marked::Not => {}
            Marked::Grade => rows.push((row(9_i64.saturating_sub(item.grade)), false)),
            Marked::Record => rows.push((row(item.grade), false)),
        }
        rows.push((row(item.grade), item.marked != Marked::Not));
    }
    let base = [
        ("label", "base".into()),
        ("grade", 0_i64.into()),
        ("cost", 7_i64.into()),
        ("weight", "1.20".into()),
    ];
    rows.insert(0, (put_row(ITEM, "base", base), false));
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
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct Trouble {
    limit: Option<u32>,
    fails_at: Option<usize>,
    outside: bool,
}

#[cfg(feature = "scenario-harness")]
fn limited<E: SqlEngine>(mut runtime: CellRuntime<E>, limit: Option<u32>) -> CellRuntime<E> {
    if let Some(limit) = limit {
        runtime.scan_at_most(limit);
    }
    runtime
}

#[cfg(not(feature = "scenario-harness"))]
fn limited<E: SqlEngine>(runtime: CellRuntime<E>, _: Option<u32>) -> CellRuntime<E> {
    runtime
}

fn served<E: SqlEngine>(engine: E, limit: Option<u32>) -> Result<CellRuntime<E>, Failure> {
    let packs = LocalCellPacks {
        base_artifacts: &[],
        app_artifacts: &[],
    };
    let runtime =
        CellRuntime::open_engine(engine, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs, None)
            .map_err(|error| format!("{error:?}"))?;
    Ok(limited(runtime, limit))
}

fn clerk_reads(item: &Item, tools: Tools) -> bool {
    item.marked != Marked::Record
        && (!item.tool
            || match tools {
                Tools::Shown => true,
                Tools::ShownByGrade => item.grade < 5,
                Tools::Hidden | Tools::Private => false,
            })
}

fn told_of_readable(
    items: &[Item],
    tools: Tools,
    limit: Option<u32>,
) -> Result<Vec<(u16, Value)>, Failure> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("readable.sqlite");
    let shown: Vec<Item> = items
        .iter()
        .map(|item| Item {
            marked: if clerk_reads(item, tools) {
                item.marked
            } else {
                Marked::Missing
            },
            ..item.clone()
        })
        .collect();
    store(&path, &shown, tools)?;
    let engine = NativeEngine::open_unsynced(&path, StoreOptions::default())?;
    let runtime = served(engine, limit)?;
    Ok(REPORTS
        .map(|report| {
            told(
                &runtime,
                "clerk",
                &format!("/v1/views/shelf.{report}"),
                None,
            )
        })
        .into())
}

fn check(items: &[Item], tools: Tools, trouble: Trouble) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("shelf.sqlite");
    store(&path, items, tools)?;
    let (reads, fails_at) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(None)));
    let engine = Watched {
        inner: NativeEngine::open_unsynced(&path, StoreOptions::default())?,
        reads: Rc::clone(&reads),
        fails_at: Rc::clone(&fails_at),
    };
    let runtime = served(engine, trouble.limit)?;
    let answers = || {
        let mut answers = Vec::new();
        for role in ROLES {
            for report in REPORTS {
                runtime.shrink_memory();
                reads.set(0);
                let view = format!("/v1/views/shelf.{report}");
                let answer = told(&runtime, role, &view, None);
                answers.push(((role, report, answer), reads.get()));
            }
        }
        answers
    };
    let openings = |time: &str| {
        ROLES.map(|role| {
            REPORTS.map(|report| {
                let asked = json!({
                    "views": [{"viewId": format!("shelf.{report}")}], "purpose": "audit",
                    "idempotencyKey": format!("{time}-{role}-{report}")
                });
                let (status, mut answer) = told(&runtime, role, REVEAL, Some(&asked));
                let views = answer.get_mut("views").and_then(Value::as_array_mut);
                for view in views.into_iter().flatten() {
                    if let Some(version) = view.get_mut("snapshotVersion") {
                        *version = Value::Null;
                    }
                }
                (
                    role,
                    report,
                    status,
                    answer.get("views").cloned(),
                    answer.get("code").cloned(),
                )
            })
        })
    };
    let (scanned, opened) = (answers(), openings("before"));
    let clerk = scanned
        .iter()
        .filter(|((role, ..), _)| *role == "clerk")
        .map(|((.., answer), _)| answer.clone())
        .collect::<Vec<_>>();
    assert_eq!(clerk, told_of_readable(items, tools, trouble.limit)?);
    let same = |filled: bool| {
        for ((answer, reads), (expected, scan)) in answers().into_iter().zip(&scanned) {
            assert_eq!(&answer, expected);
            let (role, report, (status, _)) = answer;
            if filled && status == 200 && tools != Tools::ShownByGrade {
                assert_eq!((reads, *scan > 0), (0, true), "{role} {report}");
            }
        }
    };
    reads.set(0);
    fails_at.set(trouble.fails_at);
    follow(&runtime, trouble.fails_at.is_some())?;
    fails_at.set(None);
    same(trouble.fails_at.is_none());
    assert_eq!(openings("after"), opened);
    follow(&runtime, false)?;
    same(true);
    if trouble.outside {
        NativeEngine::open_unsynced(&path, StoreOptions::default())?.execute_batch(
            "INSERT INTO _norn_meta (key, value) VALUES ('outside', 'x');
                DELETE FROM _norn_meta WHERE key = 'outside'",
        )?;
        same(false);
        assert!(runtime.next_proof_turn().is_some());
        follow(&runtime, false)?;
        same(true);
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(24))]
fn a_kept_report_tells_what_the_records_tell_and_reads_none(tc: hegel::TestCase) {
    let items: Vec<Item> = tc
        .draw(gs::vecs(gs::booleans()).max_size(12))
        .into_iter()
        .map(|priced| Item {
            label: tc.draw(crate::ints(0_usize, 3)),
            grade: tc.draw(crate::ints(0_i64, 9)),
            price: priced.then(|| tc.draw(crate::ints(0_i64, 9_999))),
            marked: match tc.draw(crate::ints(0_u8, 7)) {
                0 => Marked::Grade,
                1 => Marked::Record,
                _ => Marked::Not,
            },
            tool: tc.draw(crate::ints(0_u8, 2)) == 0,
        })
        .collect();
    let tools = match tc.draw(crate::ints(0_u8, 3)) {
        0 => Tools::Hidden,
        1 => Tools::Shown,
        2 => Tools::Private,
        _ => Tools::ShownByGrade,
    };
    let readable = items
        .iter()
        .filter(|item| clerk_reads(item, tools))
        .count()
        .saturating_add(1);
    let trouble = Trouble {
        limit: match tc.draw(crate::ints(0_u8, 2)) {
            0 => None,
            1 => Some(tc.draw(crate::ints(1_u32, 14))),
            _ => u32::try_from(readable).ok(),
        },
        fails_at: tc
            .draw(gs::booleans())
            .then(|| tc.draw(crate::ints(1_usize, 12))),
        outside: tc.draw(gs::booleans()),
    };
    let checked = check(&items, tools, trouble).map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{tools:?} {trouble:?} {items:?}");
}

fn long_report(path: &Path, shown: usize, aside: usize) -> Result<(), Failure> {
    store(path, &[], Tools::Hidden)?;
    let row = |object_type: &str, id: &str, grade: usize| -> Result<_, Failure> {
        let grade = i64::try_from(grade.rem_euclid(9))?;
        let fields = [
            ("label", chosen(&LABELS, grade.rem_euclid(3))),
            ("grade", grade.into()),
            ("cost", 1_i64.into()),
            ("weight", "2.50".into()),
        ];
        Ok(put_row(object_type, id, fields))
    };
    let mut rows = Vec::new();
    for place in 0..shown {
        for beside in 0..aside {
            rows.push(row(TOOL, &format!("r-{place:04}-{beside}"), place)?);
        }
        rows.push(row(ITEM, &format!("r-{place:04}-x"), place)?);
    }
    let batches = rows.chunks(256).map(|rows| (rows.to_vec(), false));
    let last = (vec![row(ITEM, "s", 0)?], true);
    for (tick, (rows, marked)) in (100_u64..).zip(batches.chain([last])) {
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick);
        let mut batch = writes(demo_scope().key(), time, rows);
        if marked {
            batch.marking_reads = vec![FactExpectation {
                key: FactKey::new(ITEM, "base"),
                expected: FactVersion(1),
            }];
        }
        drop(commit_owned(kept(path)?, &batch)?);
    }
    Ok(())
}

fn long_answers(path: &Path, limit: Option<u32>) -> Result<Vec<(u16, Value)>, Failure> {
    let engine = NativeEngine::open_unsynced(path, StoreOptions::default())?;
    let runtime = served(engine, limit)?;
    let mut answers = Vec::new();
    for role in ["clerk", "auditor"] {
        let actor = LocalActor::new(format!("{role}@demo"), vec![role.to_owned()]);
        for report in LONG_REPORTS {
            for most in ["", "&limit=20000"] {
                let request = HttpRequest {
                    method: "GET".to_owned(),
                    path: format!("/v1/views/shelf.{report}"),
                    query: format!("orgId=org_demo&environmentId=dev{most}"),
                    ..HttpRequest::default()
                };
                let answer = runtime.dispatch(&request, Some(&actor));
                let mut told: Value = serde_json::from_str(&answer.body)?;
                if let Some(fields) = told.as_object_mut() {
                    fields.remove("snapshotVersion");
                }
                answers.push((answer.status, told));
            }
        }
    }
    Ok(answers)
}

fn compare_long_reports(shown: usize, aside: usize, less: usize) -> Result<(), Failure> {
    let readable = shown.saturating_add(1);
    let limit = match less {
        0 => None,
        1 => Some(u32::try_from(readable)?),
        _ => Some(u32::try_from(shown)?),
    };
    let told = |aside: usize| -> Result<_, Failure> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("long.sqlite");
        long_report(&path, shown, aside)?;
        long_answers(&path, limit)
    };
    let long = told(aside)?;
    assert_eq!(long, told(0)?);
    if limit.is_none() || cfg!(feature = "scenario-harness") {
        let expected = if less == 2 { 413 } else { 200 };
        let clerk = long.iter().take(LONG_REPORTS.len().saturating_mul(2));
        for (at, (status, told)) in clerk.step_by(2).enumerate() {
            assert_eq!(*status, expected, "{:?} {told}", LONG_REPORTS.get(at));
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(6))]
fn a_long_report_tells_what_its_readable_records_tell(tc: hegel::TestCase) {
    let shown = tc.draw(crate::ints(150_usize, 560));
    let aside = tc.draw(crate::ints(1_usize, 2));
    let less = tc.draw(crate::ints(0_usize, 2));
    let compared = compare_long_reports(shown, aside, less).map_err(|error| error.to_string());
    assert_eq!(compared, Ok(()), "{shown} {aside} {less}");
}
