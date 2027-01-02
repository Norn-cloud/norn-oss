#![cfg(not(target_arch = "wasm32"))]
#![allow(missing_docs, reason = "checks over synthetic definitions")]

use std::collections::BTreeSet;
use std::path::Path;

use norn_api::fork_rebase::{RebaseSource, SOURCE_PATH};
use norn_api::runtime::DEFAULT_LOCAL_CLOCK_MS;
use serde_json::{Value, json};

use crate::carried_markings::{Failure, filled, opened};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::fork_access::{
    Cell, SLOT, WORLD, asked, entered, forked_as, nth, part, put, through, with_hidden,
};

const SECOND: u64 = 1_000;
const FIRST_ROLES: &str = "/payload/rules/0/allOf/0/role/anyOf";
const OWNER: &str = "admin+clerk+auditor";
const LATER: &str = "fedcba9876543210fedcba9876543210";

fn fixture() -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/hosted_fork.json"))?;
    with_hidden(&mut documents)?;
    Ok(documents)
}

fn stored_with(stored: &Path, documents: &[Value]) -> Result<(), Failure> {
    let row = |name: &str, id: &str| {
        let values = [("note", id.into()), ("status", "open".into())];
        put_row(name, id, values)
    };
    let rows = vec![row("bench.Order", "o2"), row("bench.Hidden", "s1")];
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    filled(stored, documents, &writes(demo_scope().key(), time, rows))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Timed {
    Runs,
    PostsToLedger,
    NotPermitted,
}

#[test]
fn a_fork_reaches_a_later_time_one_timer_at_a_time() -> Result<(), Failure> {
    norn_testkit::finite::check_oracle(
        [Timed::Runs, Timed::PostsToLedger, Timed::NotPermitted],
        reaches,
    )
}

fn reaches(timed: Timed) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("main.sqlite");
    let copied = directory.path().join("fork.sqlite");
    let mut documents = fixture()?;
    let waits = format!("{SLOT}/action/timers");
    let timers = part(nth(&mut documents, 3)?, &waits).clone();
    put(nth(&mut documents, 1)?, &waits, timers)?;
    match timed {
        Timed::Runs => {}
        Timed::PostsToLedger => {
            let posts = json!([{"ledger": "stock", "template": "receive", "parameters": {}}]);
            let effects = format!("{SLOT}/quantityEffects");
            put(nth(&mut documents, 1)?, &effects, posts)?;
        }
        Timed::NotPermitted => {
            put(nth(&mut documents, 4)?, FIRST_ROLES, json!(["member"]))?;
        }
    }
    stored_with(&stored, &documents)?;
    forked_as(&stored, &copied, WORLD)?;
    let (main, fork) = (opened(&stored, &[])?, opened(&copied, &[])?);
    let order = asked("GET", "/v1/objects/bench.Order/o2", "", &Value::Null);
    let wait = json!({"ids": {"order": "o2"}, "input": {}, "idempotencyKey": "k"});
    let wait = asked("POST", "/v2/actions/bench.wait", "", &wait);
    let (status, told) = through(&main, &fork, "member+clerk", &wait);
    assert_eq!(status, 200, "{told}");
    let start = fork.clock_ms();
    let _ignored = fork.advance_clock_to(start.saturating_add(3_600 * SECOND));
    assert_eq!(fork.clock_ms(), start, "the wall clock moved the fork");
    let to = |role: &str, cell: &Cell, seconds: u64| {
        let at = start.saturating_add(seconds.saturating_mul(SECOND));
        let request = asked("POST", "/v1/cell/clock:advance", "", &json!({"toMs": at}));
        through(&main, cell, role, &request)
    };
    for role in ["visitor", "member+clerk", "admin"] {
        let (status, told) = to(role, &fork, 10);
        assert_eq!(status, 403, "{role}: {told}");
    }
    assert_eq!(through(&main, &fork, "member+clerk", &order).0, 200);
    let look = asked("POST", "/v1/cell/clock:advance", "", &json!({}));
    let (status, told) = through(&main, &fork, "admin+clerk+auditor", &look);
    let found = (status, part(&told, "/nowMs"), part(&told, "/done"));
    assert_eq!(found, (200, &json!(start), &json!(true)), "{told}");
    let owner = OWNER;
    let runs = timed == Timed::Runs;
    let steps = [
        (10, 0, 0),
        (69, if runs { 3 } else { 0 }, usize::from(!runs)),
        (69, 0, 0),
    ];
    for (seconds, ran, not_run) in steps {
        let (status, told) = to(owner, &fork, seconds);
        let found = (
            status,
            part(&told, "/done"),
            part(&told, "/ran"),
            part(&told, "/notRun"),
        );
        let expected = (200, &json!(true), &json!(ran), &json!(not_run));
        assert_eq!(found, expected, "{timed:?} {seconds}: {told}");
        assert_eq!(part(&told, "/nextDueMs"), &Value::Null, "{told}");
    }
    assert_eq!(part(&to(owner, &fork, 60).1, "/code"), "fork.clock_back");
    assert_eq!(
        part(&to(owner, &fork, 400_000_000).1, "/code"),
        "fork.clock_limit"
    );
    let at = fork.clock_ms();
    drop(fork);
    let fork = opened(&copied, &[])?;
    assert_eq!(fork.clock_ms(), at, "a restart moved the fork's time");
    let (status, told) = through(&main, &fork, owner, &order);
    let now = if runs { "expired" } else { "pending" };
    let held = part(&told, "/properties/status")
        .as_str()
        .or_else(|| part(&told, "/values/status").as_str());
    assert_eq!((status, held), (200, Some(now)), "{told}");
    let (status, told) = through(&main, &fork, "member+clerk", &order);
    assert_eq!(status, if runs { 403 } else { 200 }, "{told}");
    if runs {
        let answers = ["o2", "nobody"].map(|id| {
            let look = asked(
                "GET",
                &format!("/v1/objects/bench.Order/{id}"),
                "",
                &Value::Null,
            );
            let save = json!({"ids": {"order": id}, "input": {"note": "n"}, "idempotencyKey": "n"});
            let save = asked("POST", "/v2/actions/bench.open", "", &save);
            [look, save].map(|request| through(&main, &fork, "member+clerk", &request))
        });
        let [taken, free] = answers;
        assert_eq!(taken, free, "a taken name can be told apart");
        assert!(taken.iter().all(|answer| answer.0 == 403), "{taken:?}");
    }
    let again = json!({"ids": {"order": "o2"}, "input": {}, "idempotencyKey": "k2"});
    let again = asked("POST", "/v2/actions/bench.wait", "", &again);
    let (status, told) = through(&main, &fork, "member+clerk", &again);
    assert_eq!(status, if runs { 403 } else { 200 }, "{told}");
    let (status, told) = to(owner, &main, 10);
    assert_ne!(status, 200, "{told}");
    Ok(())
}

const AT_ONCE: u64 = 64;

#[test]
fn a_long_advance_goes_on_after_a_restart_and_tries_each_timer_once() -> Result<(), Failure> {
    norn_testkit::finite::check_oracle([1, 6], goes_on)
}

fn goes_on(left_over: u64) -> Result<(), Failure> {
    let waiting = AT_ONCE.saturating_add(left_over);
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("main.sqlite");
    let copied = directory.path().join("fork.sqlite");
    let mut documents = fixture()?;
    put(nth(&mut documents, 4)?, FIRST_ROLES, json!(["member"]))?;
    let rows = (0..waiting).map(|n| {
        let values = [("note", "n".into()), ("status", "open".into())];
        put_row("bench.Order", &format!("w{n}"), values)
    });
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    let rows = writes(demo_scope().key(), time, rows.collect());
    filled(&stored, &documents, &rows)?;
    forked_as(&stored, &copied, WORLD)?;
    let (main, fork) = (opened(&stored, &[])?, opened(&copied, &[])?);
    for n in 0..waiting {
        let order = format!("w{n}");
        let wait = json!({"ids": {"order": order}, "input": {}, "idempotencyKey": order});
        let wait = asked("POST", "/v2/actions/bench.wait", "", &wait);
        let (status, told) = through(&main, &fork, "member+clerk", &wait);
        assert_eq!(status, 200, "{told}");
    }
    let start = fork.clock_ms();
    let ask = |cell: &Cell, body: &Value| {
        let request = asked("POST", "/v1/cell/clock:advance", "", body);
        through(&main, cell, "admin+clerk+auditor", &request).1
    };
    let to = |seconds: u64| json!({"toMs": start.saturating_add(seconds.saturating_mul(SECOND))});
    let counted = |told: &Value| (part(told, "/done").clone(), part(told, "/notRun").clone());
    let first = ask(&fork, &to(20));
    assert_eq!(counted(&first), (json!(false), json!(64)), "{first}");
    assert_eq!(part(&ask(&fork, &json!({})), "/done"), false);
    drop(fork);
    let fork = opened(&copied, &[])?;
    assert_eq!(fork.clock_ms(), start.saturating_add(20 * SECOND));
    assert_eq!(part(&ask(&fork, &json!({})), "/done"), false);
    for left in [left_over, 0, 0] {
        let next = ask(&fork, &to(20));
        assert_eq!(counted(&next), (json!(true), json!(left)), "{next}");
    }
    let later = ask(&fork, &to(21));
    assert_eq!(counted(&later), (json!(false), json!(64)), "{later}");
    assert_eq!(part(&ask(&fork, &to(22)), "/done"), false);
    assert_eq!(part(&ask(&fork, &to(21)), "/code"), "fork.clock_open");
    Ok(())
}

fn rebase(
    main: &Cell,
    fork: &Cell,
    role: &str,
    (from, source): (&str, Option<&RebaseSource>),
) -> (u16, Value) {
    let body = json!({"from": from});
    let request = asked("POST", "/v1/cell/definitions:rebase", "", &body);
    entered(main, fork, role, &request, |person, question, answer| {
        let _sought = fork.fork_to_rebase(&request, Some(person), question, answer.clone())?;
        Ok(fork.rebase_in_fork(&request, Some(person), (question, answer), source))
    })
}

fn told_by(main: &Cell, fork: &Cell, role: &str) -> Result<RebaseSource, Failure> {
    let request = asked("POST", SOURCE_PATH, "", &json!({}));
    let (status, told) = entered(main, fork, role, &request, |person, question, answer| {
        Ok(fork.tell_rebase_source(&request, Some(person), (question, answer)))
    });
    if status != 200 {
        return Err(format!("{status}: {told}").into());
    }
    Ok(serde_json::from_value(told)?)
}

#[test]
fn a_new_fork_takes_over_tested_definitions_with_their_authors() -> Result<(), Failure> {
    norn_testkit::finite::check_oracle([OWNER, "owner+clerk+auditor"], takes_over)
}

fn takes_over(other: &'static str) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let at = |name: &str| directory.path().join(name);
    let (stored, first, second) = (at("main.sqlite"), at("first.sqlite"), at("second.sqlite"));
    let documents = fixture()?;
    stored_with(&stored, &documents)?;
    forked_as(&stored, &first, WORLD)?;
    let owner = OWNER;
    let (main, old) = (opened(&stored, &[])?, opened(&first, &[])?);
    let mut desk = documents
        .into_iter()
        .filter(|document| part(document, "/artifactId") == "bench.desk.policy")
        .collect::<Vec<_>>();
    put(nth(&mut desk, 0)?, FIRST_ROLES, json!(["clerk", "visitor"]))?;
    let active = old.active_definitions_version();
    let version = active.map_err(|error| format!("{error:?}"))?;
    let body = json!({"artifacts": desk, "expectedVersion": version});
    let apply = asked("POST", "/v1/cell/definitions:apply", "", &body);
    let (status, told) = through(&main, &old, owner, &apply);
    assert_eq!(status, 200, "{told}");
    let save = json!({"ids": {"order": "n1"}, "input": {"note": "n"}, "idempotencyKey": "n"});
    let save = asked("POST", "/v2/actions/bench.open", "", &save);
    let clerk = norn_api::policy::LocalActor::new("c@demo", vec!["clerk".to_owned()]);
    let saved = main.dispatch(&save, Some(&clerk));
    assert_eq!(saved.status, 200, "{}", saved.body);
    drop(main);
    forked_as(&stored, &second, LATER)?;
    let (main, new) = (opened(&stored, &[])?, opened(&second, &[])?);
    for role in ["visitor", "member+clerk", "admin"] {
        let told = told_by(&main, &old, role);
        assert!(told.is_err_and(|told| told.to_string().starts_with("403")));
    }
    let source = told_by(&main, &old, owner)?;
    let given = (WORLD, Some(&source));
    assert_eq!(rebase(&main, &new, "member+clerk", given).0, 403);
    let backwards = told_by(&main, &new, owner)?;
    let (status, told) = rebase(&main, &new, other, (LATER, Some(&backwards)));
    assert_eq!(
        (status, part(&told, "/code")),
        (409, &json!("fork.not_rebased"))
    );
    let (status, told) = rebase(&main, &old, owner, (LATER, Some(&backwards)));
    assert_eq!(
        (status, part(&told, "/code")),
        (409, &json!("fork.not_rebased"))
    );
    let (status, done) = rebase(&main, &new, other, given);
    assert_eq!(status, 200, "{done}");
    assert_eq!(rebase(&main, &new, other, (WORLD, None)), (200, done));
    let (status, told) = rebase(&main, &new, other, ("0".repeat(32).as_str(), None));
    assert_eq!(
        (status, part(&told, "/code")),
        (409, &json!("fork.rebased_from_another"))
    );
    let moved = told_by(&main, &new, owner)?;
    let authors = |source: &RebaseSource| source.fork.authors.clone();
    assert_eq!(moved.canonical_set, source.canonical_set);
    assert!(authors(&source).is_subset(&authors(&moved)));
    assert_eq!(
        authors(&moved).len(),
        authors(&source)
            .len()
            .saturating_add(usize::from(other != owner)),
        "{:?}",
        BTreeSet::from([authors(&source), authors(&moved)])
    );
    Ok(())
}
