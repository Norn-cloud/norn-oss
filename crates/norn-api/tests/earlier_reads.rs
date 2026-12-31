#![cfg(not(target_arch = "wasm32"))]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, FactWriteRow, StoreOptions};
use serde_json::{Value, json};

use crate::carried_markings::{Failure, filled, kept, opened};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::later_markings::{Place, documents as marked_documents, without_target_marking};

const RECORD: &str = r#"SELECT "hash", "record" FROM "_norn_export_journal""#;
const SET: &str = r#"SELECT "version","receipt_sha256","canonical_set""#;
const ONE: &str = r#"WHERE "version"=?1"#;
const SAVED: &str = r#"SELECT k."object_type", r."commit_seq", r."subject", r."version""#;

#[derive(Debug, Default)]
struct Reads {
    records: BTreeMap<i64, usize>,
    sets: BTreeSet<i64>,
    asked: usize,
    saved: usize,
}

struct Switch {
    commit: i64,
    stored: PathBuf,
    sets: Vec<Vec<Value>>,
}

struct Counting {
    inner: NativeEngine,
    switch: Rc<RefCell<Option<Switch>>>,
    reads: Rc<RefCell<Reads>>,
}

impl SqlEngine for Counting {
    forward_engine_metadata!();
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        let mut reads = self.reads.borrow_mut();
        if sql.starts_with(RECORD)
            && let Some(SqlValue::Integer(commit)) = params.first()
        {
            let count = reads.records.entry(*commit).or_default();
            *count = count.saturating_add(1);
            let mut switch = self.switch.borrow_mut();
            let now = switch.take_if(|switch| switch.commit == *commit);
            if let Some(switch) = now {
                installed(&switch.stored, &switch.sets)
                    .map_err(|error| CellError::Engine(error.to_string()))?;
            }
        }
        if sql.starts_with(SET)
            && sql.contains(ONE)
            && let Some(SqlValue::Integer(version)) = params.first()
        {
            reads.sets.insert(*version);
        }
        let found = self.inner.query(sql, params)?;
        if sql.starts_with(SAVED) {
            reads.asked = reads.asked.saturating_add(1);
            reads.saved = reads.saved.saturating_add(found.len());
        }
        Ok(found)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner.transaction(f)
    }
}

type Counted = (CellRuntime<Counting>, Rc<RefCell<Reads>>);

fn counting(stored: &Path) -> Result<Counted, Failure> {
    switching(stored, None)
}

fn switching(stored: &Path, switch: Option<Switch>) -> Result<Counted, Failure> {
    let reads = Rc::new(RefCell::new(Reads::default()));
    let after_opening = Rc::new(RefCell::new(None));
    let engine = Counting {
        inner: NativeEngine::open(stored, StoreOptions::default())?,
        switch: Rc::clone(&after_opening),
        reads: Rc::clone(&reads),
    };
    let packs = LocalCellPacks {
        base_artifacts: &[],
        app_artifacts: &[],
    };
    let runtime =
        CellRuntime::open_engine(engine, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs, None)
            .map_err(|error| format!("{error:?}"))?;
    *after_opening.borrow_mut() = switch;
    Ok((runtime, reads))
}

pub(crate) fn answered<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    verb: &str,
    artifacts: &[Value],
    version: Option<u64>,
) -> (u16, String) {
    let request = HttpRequest {
        method: "POST".to_owned(),
        path: format!("/v1/cell/definitions:{verb}"),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: json!({"artifacts": artifacts, "expectedVersion": version}).to_string(),
    };
    let admin = LocalActor::new("admin@demo", vec!["admin".to_owned()]);
    let answer = runtime.dispatch(&request, Some(&admin));
    (answer.status, answer.body)
}

fn asked(
    cell: &Counted,
    verb: &str,
    artifacts: &[Value],
    version: Option<u64>,
) -> Result<Reads, Failure> {
    let (reads, _body) = asked_and_told(cell, verb, artifacts, version)?;
    Ok(reads)
}

fn asked_and_told(
    cell: &Counted,
    verb: &str,
    artifacts: &[Value],
    version: Option<u64>,
) -> Result<(Reads, String), Failure> {
    drop(cell.1.take());
    match answered(&cell.0, verb, artifacts, version) {
        (200, body) => Ok((cell.1.take(), body)),
        (status, body) => Err(format!("{verb} {status}: {body}").into()),
    }
}

pub(crate) fn documents() -> Result<Vec<Value>, Failure> {
    Ok(serde_json::from_str(include_str!(
        "fixtures/later_markings.json"
    ))?)
}

fn renamed<T: serde::de::DeserializeOwned>(
    given: &impl serde::Serialize,
    from: &str,
    to: &str,
) -> Result<T, Failure> {
    let given = serde_json::to_string(given)?;
    let changed = given.replace(from, to);
    assert_ne!(given, changed);
    Ok(serde_json::from_str(&changed)?)
}

fn named<'a>(documents: &'a [Value], id: &str) -> Result<&'a Value, Failure> {
    let found = documents
        .iter()
        .find(|document| document.get("artifactId").and_then(Value::as_str) == Some(id));
    Ok(found.ok_or("no such document")?)
}

pub(crate) fn installed(stored: &Path, sets: &[Vec<Value>]) -> Result<(), Failure> {
    let mut store = kept(stored)?;
    let head = store.read().head_commit_seq()?;
    for (set, tick) in sets.iter().zip(head.saturating_mul(10)..) {
        let artifacts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_value(json!(set))?;
        let admitted = norn_api::kernel_set::admit_kernel_set(&artifacts)
            .map_err(|refusal| format!("{refusal:?}"))?;
        let stated = norn_api::kernel_set::retained_artifacts(admitted.canonical_set())?;
        let model = norn_api::kernel_set::serving_model(&stated)?;
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick);
        let input = norn_api::provision::install_input(&admitted, time);
        let version = store.read().active_definitions_version()?;
        let _installed = store.install_definitions(model, input, version, &demo_scope().key())?;
    }
    Ok(())
}

pub(crate) fn card_saved_and_removed(stored: &Path) -> Result<(), Failure> {
    let saved = put_row(
        "sample.Card",
        "c1",
        [("label", "one".into()), ("cost", 5_i64.into())],
    );
    let removed = FactWriteRow::Delete {
        object_type: "sample.Card".to_owned(),
        key: "c1".to_owned(),
    };
    for (row, tick) in [(saved, 10), (removed, 11)] {
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick);
        filled(stored, &[], &writes(demo_scope().key(), time, vec![row]))?;
    }
    Ok(())
}

fn returning(versions: usize) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let first = documents()?;
    drop(opened(&stored, &first)?);
    card_saved_and_removed(&stored)?;
    let mut held = first.clone();
    let mut sets = Vec::new();
    for number in 3..versions {
        let more = renamed(
            named(&first, "sample.Carded.entity")?,
            "Carded",
            &format!("More{number}"),
        )?;
        held.push(more);
        sets.push(held.clone());
    }
    let gone: Vec<Value> = renamed(&held, r#""sample.Card""#, r#""sample.Note""#)?;
    sets.push(gone.clone());
    installed(&stored, &sets)?;

    let cell = counting(&stored)?;
    let active = cell.0.active_definitions_version();
    let active = active.map_err(|refusal| refusal.message)?;
    let store = kept(&stored)?;
    let mut earlier = store.read().installed_definition_versions()?;
    assert_eq!(earlier.len(), versions);
    let _active = earlier.pop();
    drop(store);
    let back: Vec<Value> = held
        .iter()
        .filter(|document| !gone.contains(document))
        .cloned()
        .collect();
    let last = i64::try_from(active.ok_or("no active version")?)?;
    let before: BTreeSet<i64> = (1..last).collect();
    let layouts: BTreeSet<&str> = earlier
        .iter()
        .skip(1)
        .map(|set| set.ddl_hash.as_str())
        .collect();
    assert_eq!(layouts.len(), 1, "{versions}");
    let mut read = BTreeMap::new();
    let mut sets = Vec::new();
    for (verb, version) in [("plan", None), ("plan", None), ("apply", active)] {
        let found = asked(&cell, verb, &back, version)?;
        assert!(found.asked <= 1, "{versions} {verb}: {found:?}");
        sets.push(&found.sets & &before);
        for (commit, count) in found.records {
            let total: &mut usize = read.entry(commit).or_default();
            *total = total.saturating_add(count);
        }
    }
    let none = BTreeSet::new();
    assert_eq!(sets, [before, none.clone(), none], "{versions}");
    for version in &earlier {
        let commit = i64::try_from(version.commit_seq)?;
        assert_eq!(read.get(&commit), Some(&1), "{versions} {commit}: {read:?}");
    }
    Ok(())
}

fn joining(first: &[Value], types: usize, roots: &[&str]) -> Result<Vec<Value>, Failure> {
    let mut new = Vec::new();
    for root in roots {
        let base = named(first, &format!("sample.{root}.entity"))?;
        for number in 0..types {
            let name = format!("{root}{number}");
            let mut more = base.clone();
            for (from, to) in [
                ("artifactId", format!("sample.{name}.entity")),
                ("name", name),
            ] {
                *more.get_mut(from).ok_or("no field")? = json!(to);
            }
            for path in [
                "/payload/objectType",
                "/payload/extensions/norn.v2~11.0.0/object",
            ] {
                let part = more.pointer_mut(path).and_then(Value::as_object_mut);
                let part = part.ok_or("no part")?;
                let own = part.get("properties").ok_or("no fields")?.is_array();
                part.insert("name".to_owned(), json!(format!("sample.{root}{number}")));
                part.insert("extends".to_owned(), json!(format!("sample.{root}")));
                if own {
                    part.insert("properties".to_owned(), json!([]));
                }
            }
            new.push(more);
        }
    }
    Ok(new)
}

fn added(types: usize, roots: &[&str]) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let first = documents()?;
    drop(opened(&stored, &first)?);
    let new = joining(&first, types, roots)?;
    let cell = counting(&stored)?;
    let active = cell.0.active_definitions_version();
    let active = active.map_err(|refusal| refusal.message)?;
    for (verb, version) in [("plan", None), ("plan", None), ("apply", active)] {
        let found = asked(&cell, verb, &new, version)?;
        assert!(
            found.asked <= roots.len(),
            "{types} {roots:?} {verb}: {found:?}"
        );
    }
    Ok(())
}

#[test]
fn each_earlier_version_is_read_once() -> Result<(), Failure> {
    for versions in [10, 50] {
        returning(versions)?;
    }
    Ok(())
}

#[test]
fn saved_types_are_asked_once_per_root_type() -> Result<(), Failure> {
    for types in [1, 20] {
        added(types, &["Scan"])?;
        added(types, &["Scan", "Card"])?;
    }
    Ok(())
}

fn scans_saved(stored: &Path, tick: u64, count: usize) -> Result<(), Failure> {
    let rows = (0..count)
        .map(|row| {
            let key = format!("s{tick}-{row}");
            put_row("sample.Scan", &key, [("graph", "one".into())])
        })
        .collect();
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick);
    filled(stored, &[], &writes(demo_scope().key(), time, rows))
}

#[test]
fn a_plan_after_a_save_looks_at_the_new_records_only() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let first = documents()?;
    drop(opened(&stored, &first)?);
    scans_saved(&stored, 10, 7)?;
    let new = joining(&first, 2, &["Scan"])?;
    let cell = counting(&stored)?;
    let mut looked_at = Vec::new();
    for (tick, saved) in [(20, 0), (30, 0), (40, 1), (50, 3)] {
        if saved > 0 {
            scans_saved(&stored, tick, saved)?;
        }
        looked_at.push(asked(&cell, "plan", &new, None)?.saved);
    }
    assert_eq!(looked_at, [7, 0, 1, 3]);
    Ok(())
}

pub(crate) fn more(held: &[Value], number: usize) -> Result<Vec<Value>, Failure> {
    let mut held = held.to_vec();
    let carded = named(&held, "sample.Carded.entity")?;
    let added = renamed(carded, "Carded", &format!("More{number}"))?;
    held.push(added);
    Ok(held)
}

fn commits(stored: &Path) -> Result<Vec<(i64, String)>, Failure> {
    let store = kept(stored)?;
    let versions = store.read().installed_definition_versions()?;
    versions
        .into_iter()
        .map(|version| Ok((i64::try_from(version.commit_seq)?, version.canonical_set)))
        .collect()
}

fn marking_after(versions: usize) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let mut held = documents()?;
    without_target_marking(&mut held)?;
    drop(opened(&stored, &held)?);
    scans_saved(&stored, 10, 1)?;
    let mut sets = Vec::new();
    for number in 2..versions {
        held = more(&held, number)?;
        sets.push(held.clone());
    }
    installed(&stored, &sets)?;
    let mut earlier = commits(&stored)?;
    assert_eq!(earlier.len(), versions);
    let _active = earlier.pop();

    let mut marked = marked_documents(Some(Place::Field))?;
    without_target_marking(&mut marked)?;
    let unmarked = more(&held, versions)?;
    let cell = counting(&stored)?;
    let active = u64::try_from(versions)?;
    let mut told = Vec::new();
    for (verb, artifacts, version, expected) in [
        ("plan", &unmarked, None, None),
        ("plan", &marked, None, Some(1)),
        ("plan", &marked, None, None),
        ("apply", &marked, Some(active), None),
        ("plan", &marked, None, None),
    ] {
        let (found, body) = asked_and_told(&cell, verb, artifacts, version)?;
        for (commit, _) in &earlier {
            let count = found.records.get(commit).copied();
            assert_eq!(count, expected, "{versions} {verb} {commit}");
        }
        let body: Value = serde_json::from_str(&body)?;
        told.push(body.get("diagnostics").cloned());
    }
    let first = told.get(1).ok_or("no first plan")?;
    let text = json!(first).to_string();
    let copied = "sample.Payment may hold values copied from, calculated from or compared with values this marks: allocated from sample.Scan.graph";
    assert!(text.contains(copied), "{versions}: {text}");
    assert_eq!(told.get(2), Some(first), "{versions}");
    Ok(())
}

#[test]
fn a_new_marking_reads_each_earlier_version_once() -> Result<(), Failure> {
    for versions in [3, 10, 50] {
        marking_after(versions)?;
    }
    Ok(())
}

fn changed_there_and_back(during_the_plan: bool, comes_back: bool) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let first = documents()?;
    drop(opened(&stored, &first)?);
    card_saved_and_removed(&stored)?;
    scans_saved(&stored, 20, 1)?;
    let other = if comes_back {
        renamed(&first, r#""sample.Card""#, r#""sample.Note""#)?
    } else {
        more(&first, 1)?
    };
    installed(&stored, &[other.clone(), first.clone(), other.clone()])?;
    let before = commits(&stored)?;
    let marked = marked_documents(Some(Place::Field))?;
    let (second, _) = before.get(1).ok_or("no second version")?;
    let back = [first, other];
    let (status, answer) = if during_the_plan {
        let switch = Switch {
            commit: *second,
            stored: stored.clone(),
            sets: back.to_vec(),
        };
        answered(&switching(&stored, Some(switch))?.0, "plan", &marked, None)
    } else {
        let _planned = asked(&counting(&stored)?, "plan", &marked, None)?;
        installed(&stored, &back)?;
        answered(&counting(&stored)?.0, "apply", &marked, Some(5))
    };
    let after = commits(&stored)?;
    let given = format!("{during_the_plan} {comes_back}: {answer}");
    assert_eq!(after.len(), 7, "{given}");
    let active = |versions: &[(i64, String)]| versions.last().map(|(_, set)| set.clone());
    assert_eq!(active(&after), active(&before), "{given}");
    assert_eq!(status, 409, "{given}");
    assert!(answer.contains("defs.stale"), "{given}");
    Ok(())
}

#[test]
fn definitions_changed_there_and_back_make_a_plan_stale() -> Result<(), Failure> {
    for during_the_plan in [true, false] {
        for comes_back in [true, false] {
            changed_there_and_back(during_the_plan, comes_back)?;
        }
    }
    Ok(())
}

#[test]
fn an_earlier_version_that_cannot_be_read_is_named() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let first = documents()?;
    drop(opened(&stored, &first)?);
    scans_saved(&stored, 10, 1)?;
    installed(&stored, &[more(&first, 1)?, more(&first, 2)?])?;
    let versions = commits(&stored)?;
    let (second, _) = versions.get(1).ok_or("no second version")?;
    let marked = marked_documents(Some(Place::Field))?;
    let runtime = opened(&stored, &[])?;
    let text =
        "these could not be checked for copies of the values this marks: definitions version 2";
    for damaged in [false, true, true] {
        if damaged {
            let other = NativeEngine::open(&stored, StoreOptions::default())?;
            other.execute(
                r#"UPDATE "_norn_export_journal" SET "hash" = 'other' WHERE "commit_seq" = ?1"#,
                &[SqlValue::Integer(*second)],
            )?;
        }
        let (status, answer) = answered(&runtime, "plan", &marked, None);
        assert_eq!(status, 200, "{damaged}: {answer}");
        assert_eq!(answer.contains(text), damaged, "{damaged}: {answer}");
    }
    Ok(())
}
