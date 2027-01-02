#![cfg(not(target_arch = "wasm32"))]
#![allow(
    missing_docs,
    reason = "answers of parallel reads against one read at a time"
)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use hegel::generators as gs;
use norn_api::authz::ReadCapability;
use norn_api::host::Reads;
use norn_api::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalActor, LocalCell, LocalCellPacks};
use norn_api::object_query::ObjectQueryParams;
use norn_api::object_routes::{ObjectAccess, get_object_query, get_queried_object};
use norn_api::policy::{PolicyObjectAccess, with_actor};
use norn_api::refusal::Refusal;
use norn_api::runtime::HttpResponse;
use norn_api::scope::CellScope;
use norn_api::view_routes::query_view;
use norn_cell::ObjectRecord;
use norn_cell::engine::NativeEngine;
use serde_json::{Value, json, value::RawValue};

use crate::cell_fixture::{demo_query, demo_scope};

const TYPE: &str = "desk.Note";
const OPEN: &str = include_str!("fixtures/parallel_reads.json");
const WITHDRAWN: &str = include_str!("fixtures/parallel_reads_withdrawn.json");
const MARKED: [&str; 3] = [
    include_str!("fixtures/parallel_totals.json"),
    include_str!("fixtures/parallel_totals_closed.json"),
    include_str!("fixtures/parallel_totals_narrow.json"),
];
const ROLES: [&str; 3] = ["reader", "clerk", "keeper"];
const IDS: usize = 5;
const QUEUE: usize = 64;

struct EvenCountsOnly;

impl ObjectAccess for EvenCountsOnly {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        if row
            .and_then(|row| row.values.get("count"))
            .and_then(norn_ir::RuntimeValue::as_i64)
            .is_some_and(|count| count % 2 != 0)
        {
            return Err(Refusal::invalid("withdrawn on the record"));
        }
        PolicyObjectAccess.access(scope, actor, capability, object_type, row)
    }
}

#[derive(Debug, Clone, Copy)]
enum Question {
    List,
    One(usize),
    ByRecord,
    OneByRecord(usize),
    View(&'static str),
}

const QUESTIONS: [Question; 7] = [
    Question::List,
    Question::One(0),
    Question::ByRecord,
    Question::OneByRecord(0),
    Question::OneByRecord(1),
    Question::View("desk.recent"),
    Question::View("desk.tally"),
];

type Answers = Vec<String>;

fn plain(mut answer: HttpResponse) -> String {
    let mut body: Value = serde_json::from_str(&std::mem::take(&mut answer.body)).unwrap();
    if let Some(next) = body.get_mut("next") {
        *next = json!(!next.is_null());
    }
    format!("{} {body}", answer.status)
}

fn ask(reads: &Reads<'_, NativeEngine>, question: Question) -> String {
    plain(answer(reads, question))
}

fn answer(reads: &Reads<'_, NativeEngine>, question: Question) -> HttpResponse {
    let actor = LocalActor::new("reader-1", vec!["reader".to_owned()]);
    let (scope, user) = (demo_query(), Some("reader-1"));
    let list = |access: &dyn ObjectAccess| {
        let query = ObjectQueryParams {
            limit: Some("4".to_owned()),
            ..ObjectQueryParams::default()
        };
        get_object_query(reads, &scope, user, TYPE, &query, access).map_or_else(
            |refusal| HttpResponse::refusal(&refusal),
            |page| HttpResponse::disclosed(&page),
        )
    };
    let one = |id: usize, access: &dyn ObjectAccess| {
        get_queried_object(reads, &scope, user, TYPE, &format!("n{id}"), access).map_or_else(
            |refusal| HttpResponse::refusal(&refusal),
            |row| HttpResponse::disclosed(&row),
        )
    };
    with_actor(Some(&actor), || match question {
        Question::List => list(&PolicyObjectAccess),
        Question::One(id) => one(id, &PolicyObjectAccess),
        Question::ByRecord => list(&EvenCountsOnly),
        Question::OneByRecord(id) => one(id, &EvenCountsOnly),
        Question::View(id) => query_view(reads, (&scope, user), id, None, &PolicyObjectAccess)
            .map_or_else(
                |refusal| HttpResponse::refusal(&refusal),
                |rows| HttpResponse::json(200, serde_json::to_string(&rows).unwrap()),
            ),
    })
}

fn publish(cell: &LocalCell, set: &str) {
    let artifacts: Vec<Value> = serde_json::from_str(set).unwrap();
    let owner = LocalActor::new("owner-1", vec!["owner".to_owned(), "admin".to_owned()]);
    let version = cell.active_definitions_version().unwrap();
    let body = json!({"artifacts": artifacts, "expectedVersion": version}).to_string();
    let applied = cell.apply_definitions(&demo_query(), Some(&owner), &body);
    assert!(applied.is_ok(), "{:?}", applied.err());
}

fn act(cell: &LocalCell, action: &str, body: &Value) {
    let keeper = LocalActor::new("keeper-1", vec!["keeper".to_owned()]);
    let answer = cell.serve_v2_action(
        Some(&keeper),
        "POST",
        &format!("/v2/actions/desk.{action}"),
        &body.to_string(),
    );
    assert!(
        answer
            .as_ref()
            .is_some_and(|(status, _)| status.is_success()),
        "{answer:?}"
    );
}

fn open(folder: &std::path::Path) -> LocalCell {
    open_with(folder, OPEN)
}

fn open_with(folder: &std::path::Path, set: &str) -> LocalCell {
    let app: Vec<Box<RawValue>> = serde_json::from_str(set).unwrap();
    LocalCell::open_wal_file(
        &folder.join("cell.db"),
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            app_artifacts: &app,
            ..LocalCellPacks::default()
        },
    )
    .unwrap_or_else(|refusal| panic!("{refusal:?}"))
}

struct Seen {
    question: usize,
    from: usize,
    to: usize,
    answer: String,
}

struct Writing<'a>(&'a AtomicBool);

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[hegel::test(crate::hegel_cases(24))]
fn a_parallel_read_answers_as_one_state_between_its_start_and_its_end(tc: hegel::TestCase) {
    let steps = tc.draw(
        gs::vecs(norn_testkit::hegel::tuples!(
            crate::ints::<usize>(0, IDS),
            crate::ints::<u64>(0, 9)
        ))
        .min_size(8)
        .max_size(32),
    );
    let dir = tempfile::tempdir().unwrap();
    let cell = open(dir.path());
    let alone = || -> Answers {
        QUESTIONS
            .iter()
            .map(|question| {
                let with_writes = answer(&cell.host().reads_with_writes(), *question);
                for _ in 0..2 {
                    let beside = answer(&cell.host().reads(), *question);
                    assert_eq!(beside.body, with_writes.body, "{question:?} between saves");
                }
                plain(with_writes)
            })
            .collect()
    };
    let states = Mutex::new(vec![alone()]);
    let (started, confirmed) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let done = AtomicBool::new(false);
    let logs = std::thread::scope(|scope| {
        let writing = Writing(&done);
        let readers: Vec<_> = (0..6_usize)
            .map(|reader| {
                let (cell, started, confirmed, done) = (&cell, &started, &confirmed, &done);
                scope.spawn(move || {
                    let mut log = Vec::new();
                    let mut turn = reader;
                    while !done.load(Ordering::Acquire) || log.len() < QUESTIONS.len() {
                        let question = turn.checked_rem(QUESTIONS.len()).unwrap_or_default();
                        turn = turn.wrapping_add(1);
                        let from = confirmed.load(Ordering::Acquire);
                        let answer = ask(&cell.host().reads(), QUESTIONS[question]);
                        let to = started.load(Ordering::Acquire);
                        log.push(Seen {
                            question,
                            from,
                            to,
                            answer,
                        });
                    }
                    log
                })
            })
            .collect();
        let mut written = [false; IDS];
        for (step, (id, value)) in steps.iter().enumerate() {
            started.fetch_add(1, Ordering::AcqRel);
            let key = format!("k{step}");
            match written.get_mut(*id) {
                None => publish(&cell, if value % 2 == 0 { WITHDRAWN } else { OPEN }),
                Some(known) if !*known => {
                    *known = true;
                    act(
                        &cell,
                        "write",
                        &json!({"ids":{"note":format!("n{id}")},"input":{"body":format!("b{value}")},"idempotencyKey":key}),
                    );
                }
                Some(_) => act(
                    &cell,
                    "count",
                    &json!({"ids":{"note":format!("n{id}")},"input":{"count":value},"idempotencyKey":key}),
                ),
            }
            confirmed.fetch_add(1, Ordering::AcqRel);
            if *value > 2 {
                finish_counting(&cell);
            }
            states.lock().unwrap().push(alone());
        }
        drop(writing);
        readers
            .into_iter()
            .map(|reader| reader.join().unwrap())
            .collect::<Vec<_>>()
    });
    let states = states.into_inner().unwrap();
    for log in &logs {
        let mut latest = 0;
        for seen in log {
            if seen.answer.contains("object.snapshot_moved") {
                assert!(
                    (seen.from..seen.to)
                        .any(|step| steps.get(step).is_some_and(|(id, _)| *id == IDS)),
                    "refused as moved although no definitions were published"
                );
                continue;
            }
            let state = (seen.from.max(latest)..=seen.to)
                .find(|state| states[*state][seen.question] == seen.answer);
            let Some(state) = state else {
                panic!(
                    "{:?} between {} and {} (last state seen {latest}): {}",
                    QUESTIONS[seen.question], seen.from, seen.to, seen.answer
                );
            };
            latest = state;
        }
    }
}

#[hegel::test(crate::hegel_cases(4))]
fn reads_beyond_the_queue_are_refused_and_the_queue_is_answered(tc: hegel::TestCase) {
    let extra = tc.draw(crate::ints::<usize>(1, 8));
    let dir = tempfile::tempdir().unwrap();
    let cell = open(dir.path());
    let connections = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(4);
    let held: Vec<_> = (0..connections)
        .map(|_| {
            let reads = cell.host().reads();
            assert!(ask(&reads, Question::List).starts_with("200"));
            reads
        })
        .collect();
    let (send, answers) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..QUEUE.saturating_add(extra) {
            let (cell, send) = (&cell, send.clone());
            scope.spawn(move || {
                send.send(ask(&cell.host().reads(), Question::List))
                    .unwrap();
            });
        }
        for _ in 0..extra {
            let refused = answers.recv().unwrap();
            assert!(
                refused.starts_with("503") && refused.contains("object.reads_busy"),
                "{refused}"
            );
        }
        drop(held);
        for _ in 0..QUEUE {
            let answered = answers.recv().unwrap();
            assert!(answered.starts_with("200"), "{answered}");
        }
    });
}

#[hegel::test(crate::hegel_cases(3))]
fn a_first_page_under_constant_commits_is_never_refused(tc: hegel::TestCase) {
    let batches = tc.draw(crate::ints::<usize>(1, 3));
    let sort = tc.draw(gs::sampled_from(vec![
        None,
        Some("body:asc"),
        Some("count:desc"),
    ]));
    let dir = tempfile::tempdir().unwrap();
    let cell = open(dir.path());
    let write = |id: usize| {
        act(
            &cell,
            "write",
            &json!({"ids":{"note":format!("n{id}")},"input":{"body":format!("b{}", id % 7)},"idempotencyKey":format!("w{id}")}),
        );
    };
    let records = batches.saturating_mul(256).saturating_add(8);
    (0..records).for_each(write);
    let (commits, done) = (AtomicUsize::new(0), AtomicBool::new(false));
    std::thread::scope(|scope| {
        let readers: Vec<_> = (0..3)
            .map(|_| {
                let (cell, commits) = (&cell, &commits);
                scope.spawn(move || {
                    let actor = LocalActor::new("reader-1", vec!["reader".to_owned()]);
                    let query = ObjectQueryParams {
                        limit: Some("50".to_owned()),
                        sort: sort.map(str::to_owned),
                        ..ObjectQueryParams::default()
                    };
                    let mut overtaken = 0;
                    for _ in 0..400 {
                        let before = commits.load(Ordering::Acquire);
                        let page = with_actor(Some(&actor), || {
                            get_object_query(
                                &cell.host().reads(),
                                &demo_query(),
                                Some("reader-1"),
                                TYPE,
                                &query,
                                &PolicyObjectAccess,
                            )
                        });
                        assert!(page.is_ok(), "{:?}", page.err());
                        for view in ["desk.recent", "desk.tally"] {
                            let rows = ask(&cell.host().reads(), Question::View(view));
                            assert!(rows.starts_with("200"), "{rows}");
                        }
                        overtaken = usize::from(commits.load(Ordering::Acquire) > before)
                            .saturating_add(overtaken);
                        if overtaken >= 10 {
                            break;
                        }
                    }
                    overtaken
                })
            })
            .collect();
        let writer = scope.spawn(|| {
            let mut step = 0_usize;
            while !done.load(Ordering::Acquire) {
                act(
                    &cell,
                    "count",
                    &json!({"ids":{"note":format!("n{}", step.checked_rem(records).unwrap_or_default())},"input":{"count":step % 1000},"idempotencyKey":format!("c{step}")}),
                );
                step = step.saturating_add(1);
                commits.fetch_add(1, Ordering::AcqRel);
            }
        });
        let overtaken: Vec<_> = readers
            .into_iter()
            .map(std::thread::ScopedJoinHandle::join)
            .collect();
        done.store(true, Ordering::Release);
        writer.join().unwrap();
        for reader in overtaken {
            assert!(reader.unwrap() > 0, "no commit landed during a read");
        }
    });
}

fn first_page(reads: &Reads<'_, NativeEngine>, role: &str, pending: bool) -> Value {
    let user = format!("{role}-1");
    let actor = LocalActor::new(user.clone(), vec![role.to_owned()]);
    let query = ObjectQueryParams {
        limit: Some("2".to_owned()),
        total_pending: pending.then(|| "true".to_owned()),
        ..ObjectQueryParams::default()
    };
    let page = with_actor(Some(&actor), || {
        get_object_query(
            reads,
            &demo_query(),
            Some(&user),
            TYPE,
            &query,
            &PolicyObjectAccess,
        )
    });
    let page = page.unwrap_or_else(|refusal| panic!("{role}: {refusal:?}"));
    let mut page = serde_json::to_value(&page).unwrap();
    let next = page.as_object_mut().unwrap().remove("next");
    page["more"] = json!(next.is_some_and(|next| !next.is_null()));
    page
}

fn totals_beside_the_saves(cell: &LocalCell) -> (usize, Vec<Value>) {
    let mut pending = 0_usize;
    let mut totals = Vec::new();
    for role in ROLES {
        let alone = cell.host().reads_with_writes();
        let full = first_page(&alone, role, false);
        let kept = first_page(&alone, role, true);
        let read = first_page(&cell.host().reads(), role, true);
        if read["totalPending"] == json!(true) {
            assert_eq!(read, kept, "{role}: still counting beside the saves only");
            pending = pending.saturating_add(1);
        } else {
            assert_eq!(read, full, "{role}");
        }
        totals.push(full["total"].clone());
    }
    (pending, totals)
}

fn finish_counting(cell: &LocalCell) {
    let rested = (0..256).any(|_| {
        cell.prove_next_records(Duration::ZERO, 0).unwrap() == norn_cell::ProofStep::Rested
    });
    assert!(rested, "the count did not finish");
}

#[hegel::test(crate::hegel_cases(16))]
fn a_total_beside_the_saves_is_the_total_of_the_saves(tc: hegel::TestCase) {
    let steps = tc.draw(
        gs::vecs(norn_testkit::hegel::tuples!(
            crate::ints::<u8>(0, 7),
            crate::ints::<usize>(0, 99)
        ))
        .min_size(4)
        .max_size(20),
    );
    let dir = tempfile::tempdir().unwrap();
    let cell = open_with(dir.path(), MARKED[0]);
    let mut set = 0;
    let mut notes = 0;
    let write = |note: usize, key: &str| {
        act(
            &cell,
            "write",
            &json!({"ids":{"note":format!("n{note}")},"input":{"body":format!("b{note}"),"cost":note},"idempotencyKey":key}),
        );
    };
    for (step, (kind, value)) in steps.iter().enumerate() {
        let key = format!("k{step}");
        match kind {
            0 => {
                set = if set == 1 { 2 } else { 1 };
                publish(&cell, MARKED[set]);
            }
            1 => finish_counting(&cell),
            2 => {
                let _step = cell.prove_next_records(Duration::ZERO, 0).unwrap();
            }
            3 | 4 if notes > 0 => {
                let note = format!("n{}", value.checked_rem(notes).unwrap_or_default());
                let (action, input) = if *kind == 3 {
                    ("count", json!({"count": value}))
                } else {
                    ("settle", json!({}))
                };
                act(
                    &cell,
                    action,
                    &json!({"ids":{"note":note},"input":input,"idempotencyKey":key}),
                );
            }
            _ => {
                write(notes, &key);
                notes = notes.saturating_add(1);
            }
        }
        let _seen = totals_beside_the_saves(&cell);
    }
    for turn in 0..2 {
        write(notes, &format!("last{turn}"));
        notes = notes.saturating_add(1);
        set = if set == 1 { 2 } else { 1 };
        publish(&cell, MARKED[set]);
        let (pending, before) = totals_beside_the_saves(&cell);
        assert_eq!(pending, ROLES.len(), "nothing was left to count");
        let counts: Vec<_> = before.iter().map(|total| total["count"].as_u64()).collect();
        let all = u64::try_from(notes).ok();
        let reader = if set == 1 { all } else { Some(0) };
        assert_eq!(
            counts,
            [reader, Some(0), all],
            "each role has its own total"
        );
        finish_counting(&cell);
        assert_eq!(totals_beside_the_saves(&cell), (0, before));
    }
}

#[cfg(feature = "datafusion")]
fn seed_notes(folder: &std::path::Path, records: usize) {
    drop(open(folder));
    let path = folder.join("cell.db");
    for (tick, from) in (1_u64..).zip((0..records).step_by(500)) {
        let rows = (from..records.min(from.saturating_add(500)))
            .map(|id| {
                let first = if id < CHANGING { 'a' } else { 'b' };
                let body = format!("{first}{id:05}");
                let values = [("body", body.as_str().into()), ("count", 0_i64.into())];
                crate::cell_fixture::put_row(TYPE, &format!("n{id}"), values)
            })
            .collect();
        let batch = crate::cell_fixture::writes(
            demo_scope().key(),
            DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick),
            rows,
        );
        let store = crate::carried_markings::kept(&path).unwrap();
        drop(crate::query_support::governed::commit_owned(store, &batch).unwrap());
    }
}

#[cfg(feature = "datafusion")]
const CHANGING: usize = 10;

#[cfg(feature = "datafusion")]
#[hegel::test(crate::hegel_cases(2))]
fn views_over_many_records_open_together_at_one_version_during_saves(tc: hegel::TestCase) {
    let records = tc.draw(crate::ints::<usize>(5_001, 5_200));
    let recent_first = tc.draw(gs::booleans());
    let dir = tempfile::tempdir().unwrap();
    seed_notes(dir.path(), records);
    let cell = open(dir.path());
    let reader = LocalActor::new("reader-1", vec!["reader".to_owned()]);
    let mut views = ["desk.tally", "desk.recent"];
    if recent_first {
        views.reverse();
    }
    let (commits, done) = (AtomicUsize::new(0), AtomicBool::new(false));
    std::thread::scope(|scope| {
        let _writing = Writing(&done);
        scope.spawn(|| {
            let mut step = 0_usize;
            while !done.load(Ordering::Acquire) {
                act(
                    &cell,
                    "count",
                    &json!({"ids":{"note":format!("n{}", step % CHANGING)},"input":{"count":step % 1000},"idempotencyKey":format!("c{step}")}),
                );
                step = step.saturating_add(1);
                commits.fetch_add(1, Ordering::AcqRel);
            }
        });
        let mut overtaken = 0;
        for turn in 0..12 {
            let before = commits.load(Ordering::Acquire);
            let asked = views
                .iter()
                .map(|view| json!({"viewId": view}))
                .collect::<Vec<_>>();
            let body =
                json!({"views": asked, "purpose": "audit", "idempotencyKey": format!("o{turn}")});
            let opened = cell.reveal_views(&demo_query(), Some(&reader), &body.to_string());
            let opened = opened.unwrap_or_else(|refusal| panic!("opening {turn}: {refusal:?}"));
            let later = commits.load(Ordering::Acquire) > before.saturating_add(1);
            overtaken = usize::from(later).saturating_add(overtaken);
            let rows = |id: &str| {
                let view = opened.views.iter().find(|view| view.view_id == id).unwrap();
                assert_eq!(view.snapshot_version, opened.snapshot_version);
                json!(view.rows)
            };
            let (recent, tally) = (rows("desk.recent"), rows("desk.tally"));
            let recent = recent.as_array().unwrap();
            let sum = recent
                .iter()
                .map(|row| row["count"].as_u64().unwrap())
                .sum::<u64>();
            assert_eq!(recent.len(), CHANGING);
            assert_eq!(tally, json!([{"total": sum, "notes": records}]));
            if overtaken >= 4 {
                break;
            }
        }
        assert!(overtaken > 0, "no commit landed during an opening");
    });
}
