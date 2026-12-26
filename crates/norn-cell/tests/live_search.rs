use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, DisclosureRole};
use norn_cell::engine::{NativeEngine, ReadIsolation, SqlEngine, SqlValue};
use norn_cell::search::{
    Asking, CandidateSource as _, Candidates, Disclosed, LiveQuery, Meaning, Proposal, SearchScope,
    confirm_candidate, search_terms, search_words,
};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CheckpointKey, CommitBatch, CommitOutcome, CommitPoint, FactWriteRow, HostStore,
    MAIN_WORLD, Model, ProofStep, StoreOptions,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::json;

use super::builders::{delete_row, put_row, writes_batch};
use crate::hegel_support::{TestCase, assert_hegel, draw};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const NOTE: &str = "shelf.Note";
const MEMO: &str = "shelf.Memo";
const SCOPE: &str = "example/a";
const RECORDS: usize = 24;
const STEPS_TO_FINISH: usize = 512;
const WAITING_RECORDS: usize = 4_096;
const LATER_MS: u64 = 3_600_000;
const WORDS: &str = "[abc]{1,3}";

fn model() -> Outcome<Model> {
    let types: Vec<ObjectTypeDef> = serde_json::from_value(json!([
        {"name": NOTE, "properties": [
            {"id": "title", "type": {"kind": "text"}},
            {"id": "body", "type": {"kind": "text"}}
        ]},
        {"name": MEMO, "extends": NOTE, "properties": []},
    ]))?;
    Ok(Model::from_definitions(&types, &[])?)
}

fn options() -> StoreOptions {
    StoreOptions {
        checkpoint_key: Some(CheckpointKey::from_bytes([7_u8; 32])),
        ..StoreOptions::default()
    }
}

fn everything() -> SearchScope {
    let mut scope = SearchScope::default();
    for name in [NOTE, MEMO] {
        let properties = ["title", "body"].map(str::to_owned);
        scope.allow(name, properties, &BTreeSet::from(["title".to_owned()]));
    }
    scope
}

fn wanted(text: &str) -> LiveQuery {
    let slots = search_terms(text)
        .into_iter()
        .map(|term| vec![Meaning::Text(vec![term])])
        .collect();
    LiveQuery { slots }
}

fn drawn_text(tc: &TestCase, longest: usize) -> String {
    (0..draw(tc, 1..=longest))
        .map(|_| draw(tc, WORDS))
        .collect::<Vec<String>>()
        .join(" ")
}

fn key(record: usize) -> String {
    format!("n{record:02}")
}

const fn kind(record: usize) -> &'static str {
    if record.is_multiple_of(3) { MEMO } else { NOTE }
}

fn note(record: usize, title: &str, body: &str) -> FactWriteRow {
    let values = [("title", title), ("body", body)]
        .map(|(name, value)| (name.to_owned(), RuntimeValue::from(value)));
    put_row(kind(record), key(record), BTreeMap::from(values))
}

fn proposal<E: SqlEngine>(
    store: &HostStore<E>,
    text: &str,
    proceeds: &dyn Fn() -> bool,
) -> Outcome<Proposal> {
    let authority = store.issue_caller_authority(AuthorityGrants {
        principal: "reader".to_owned(),
        clearance: ClassificationLabel::default(),
        roles: BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([SCOPE.to_owned()]))]),
        declassifications: BTreeSet::new(),
    });
    let (wanted, scope) = (wanted(text), everything());
    Ok(store.propose(&Asking {
        wanted: &wanted,
        scope: &scope,
        authority: &authority,
        reveals: &[],
        proceeds,
    })?)
}

fn names(row: &FactWriteRow) -> &str {
    match row {
        FactWriteRow::Put { key, .. } | FactWriteRow::Delete { key, .. } => key,
    }
}

struct Shelf<E: SqlEngine> {
    store: HostStore<E>,
    model: Model,
    clock: u64,
}

impl Shelf<NativeEngine> {
    fn open(path: &Path, clock: u64) -> Outcome<Self> {
        Self::over(NativeEngine::open(path, options())?, clock)
    }
}

impl<E: SqlEngine> Shelf<E> {
    fn over(engine: E, clock: u64) -> Outcome<Self> {
        let model = model()?;
        let store = HostStore::from_engine(engine, model.clone())?;
        Ok(Self {
            store,
            model,
            clock,
        })
    }

    fn drawn_batch(&mut self, tc: &TestCase) -> Outcome<CommitBatch> {
        let mut rows = BTreeMap::new();
        for _ in 0..draw(tc, 1..5_usize) {
            let record = draw(tc, 0..RECORDS);
            let live = self.store.read().version(MAIN_WORLD, NOTE, &key(record))? > 0;
            let row = if live && draw(tc, 0..3_u8) == 0 {
                delete_row(kind(record), key(record))
            } else {
                note(record, &drawn_text(tc, 1), &drawn_text(tc, 4))
            };
            rows.insert(record, row);
        }
        self.clock = self.clock.saturating_add(1);
        let mut batch = writes_batch(SCOPE, self.clock, rows.into_values().collect());
        batch.idempotency_key = Some(format!("write-{}", self.clock));
        Ok(batch)
    }

    fn write(&mut self, tc: &TestCase) -> Outcome<BTreeSet<String>> {
        let batch = self.drawn_batch(tc)?;
        let written = self.store.commit(&batch)?;
        assert!(matches!(written, CommitOutcome::Committed(_)));
        Ok(batch.writes.iter().map(names).map(str::to_owned).collect())
    }

    fn stop_inside_a_write(&mut self, tc: &TestCase) -> Outcome<()> {
        let batch = self.drawn_batch(tc)?;
        let points = CommitPoint::ALL;
        let stop = *points
            .get(draw(tc, 0..points.len()))
            .ok_or("commit point")?;
        let stopped = self.store.commit_probed(&batch, &mut |at| {
            if at == stop {
                return Err(CellError::InjectedCrash(at));
            }
            Ok(())
        });
        assert!(matches!(stopped, Err(CellError::InjectedCrash(at)) if at == stop));
        self.answers_are_the_records(tc, &BTreeSet::new())?;
        let _retried = self.store.commit(&batch)?;
        Ok(())
    }

    fn finish(&self, now_ms: u64) -> Outcome<()> {
        for _ in 0..STEPS_TO_FINISH {
            if self.store.prove_next_records(now_ms)? == ProofStep::Rested {
                assert!(self.proposed("a")?.complete());
                return Ok(());
            }
        }
        Err("the search index did not finish".into())
    }

    fn proposed(&self, text: &str) -> Outcome<Candidates> {
        match proposal(&self.store, text, &|| true)? {
            Proposal::Ranked(candidates) => Ok(candidates),
            refused => Err(format!("search answers {refused:?}").into()),
        }
    }

    fn found(&self, text: &str) -> Outcome<(BTreeSet<String>, bool)> {
        let (wanted, scope, restricted) = (wanted(text), everything(), BTreeSet::new());
        let proposed = self.proposed(text)?;
        let mut found = BTreeSet::new();
        for candidate in proposed.ranked() {
            let ids = [candidate.id()];
            let reader = self.store.read();
            for record in reader.governed_objects(MAIN_WORLD, candidate.root(), &ids)? {
                let shown = Disclosed {
                    version: record.version,
                    values: &record.values,
                    restricted: &restricted,
                };
                let hit = confirm_candidate((&wanted, &scope), &self.model, 0, &record, &shown);
                found.extend(hit.map(|hit| hit.id().to_owned()));
            }
        }
        Ok((found, proposed.complete()))
    }

    fn holding(&self, text: &str) -> Outcome<BTreeSet<String>> {
        let asked = text.split(' ').collect::<Vec<_>>();
        let last = asked.len().saturating_sub(1);
        let records = self
            .store
            .read()
            .list_after(MAIN_WORLD, NOTE, None, 1_000)?;
        Ok(records
            .into_iter()
            .filter(|record| {
                let words = record
                    .values
                    .values()
                    .filter_map(RuntimeValue::as_str)
                    .flat_map(|value| value.split(' '))
                    .collect::<Vec<_>>();
                asked.iter().enumerate().all(|(at, part)| {
                    words
                        .iter()
                        .any(|word| word == part || (at == last && word.starts_with(part)))
                })
            })
            .map(|record| record.id)
            .collect())
    }

    fn answers_are_the_records(&self, tc: &TestCase, written: &BTreeSet<String>) -> Outcome<()> {
        let text = drawn_text(tc, 2);
        let (found, complete) = self.found(&text)?;
        let holding = self.holding(&text)?;
        assert!(found.is_subset(&holding), "{text}: {found:?} {holding:?}");
        for id in holding.intersection(written) {
            assert!(found.contains(id), "{text}: {id} was just written");
        }
        if complete {
            assert_eq!(found, holding, "{text}");
        }
        Ok(())
    }

    fn proposals(&self, texts: &[String]) -> Outcome<Vec<Candidates>> {
        texts.iter().map(|text| self.proposed(text)).collect()
    }
}

struct Flaky {
    inner: NativeEngine,
    left: Rc<Cell<Option<u32>>>,
}

impl Flaky {
    fn read(&self) -> Result<(), CellError> {
        match self.left.get() {
            Some(0) => Err(CellError::Engine("the read failed".to_owned())),
            Some(left) => {
                self.left.set(Some(left.saturating_sub(1)));
                Ok(())
            }
            None => Ok(()),
        }
    }
}

impl SqlEngine for Flaky {
    fn read_isolation(&self) -> ReadIsolation {
        self.inner.read_isolation()
    }
    fn read_snapshot<T>(&self, f: impl FnOnce() -> Result<T, CellError>) -> Result<T, CellError> {
        self.inner.read_snapshot(f)
    }
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.read()?;
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.read()?;
        self.inner.query(sql, params)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.read()?;
        self.inner.execute_batch(sql)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner.transaction(f)
    }
    fn platform_table_globs(&self) -> &'static [&'static str] {
        self.inner.platform_table_globs()
    }
    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        self.inner.read_cache_revision()
    }
    fn external_data_version(&self) -> Result<Option<u64>, CellError> {
        self.inner.external_data_version()
    }
    fn checkpoint_key(&self) -> Option<CheckpointKey> {
        self.inner.checkpoint_key()
    }
    fn admitted(&self) -> Result<(), CellError> {
        self.inner.admitted()
    }
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.inner.definition_writes(f)
    }
}

fn seeded(tc: &TestCase, path: &Path) -> Outcome<Shelf<NativeEngine>> {
    let mut shelf = Shelf::open(path, 1)?;
    shelf.store.bind("scope", SCOPE)?;
    for _ in 0..draw(tc, 1..4_usize) {
        let _written = shelf.write(tc)?;
    }
    Ok(shelf)
}

fn followed_index_is_the_rebuilt_index(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let mut shelf = seeded(tc, &path)?;
    for _ in 0..draw(tc, 1..4_usize) {
        for _ in 0..draw(tc, 1..10_usize) {
            match draw(tc, 0..6_u8) {
                0 => shelf.stop_inside_a_write(tc)?,
                1 | 2 => {
                    let _step = shelf.store.prove_next_records(shelf.clock)?;
                }
                _ => {
                    let _written = shelf.write(tc)?;
                }
            }
        }
        shelf.finish(shelf.clock)?;
        let texts = (0..6).map(|_| drawn_text(tc, 2)).collect::<Vec<_>>();
        let followed = shelf.proposals(&texts)?;
        let clock = shelf.clock;
        drop(shelf);
        shelf = Shelf::open(&path, clock)?;
        shelf.finish(clock)?;
        assert_eq!(followed, shelf.proposals(&texts)?, "{texts:?}");
    }
    Ok(())
}

fn every_commit_is_searchable_at_once(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut shelf = seeded(tc, &folder.path().join("cell.sqlite"))?;
    for _ in 0..draw(tc, 1..12_usize) {
        if draw(tc, 0..3_u8) == 0 {
            shelf.finish(shelf.clock)?;
        }
        let written = shelf.write(tc)?;
        shelf.answers_are_the_records(tc, &written)?;
        if draw(tc, 0..2_u8) == 0 {
            let _step = shelf.store.prove_next_records(shelf.clock)?;
            shelf.answers_are_the_records(tc, &written)?;
        }
    }
    shelf.finish(shelf.clock)?;
    shelf.answers_are_the_records(tc, &BTreeSet::new())
}

fn a_failing_index_leaves_every_commit_alone(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let [first, second] = ["first", "second"].map(|name| folder.path().join(name));
    let shelf = seeded(tc, &first)?;
    let clock = shelf.clock;
    drop(shelf);
    let _copied = std::fs::copy(&first, &second)?;
    let mut plain = Shelf::open(&first, clock)?;
    let left = Rc::new(Cell::new(None));
    let engine = Flaky {
        inner: NativeEngine::open(&second, options())?,
        left: Rc::clone(&left),
    };
    let mut failing = Shelf::over(engine, clock)?;
    for _ in 0..draw(tc, 1..8_usize) {
        for _ in 0..draw(tc, 0..6_u8) {
            left.set(Some(draw(tc, 0..24_u32)));
            let _tried = failing.store.prove_next_records(clock);
            left.set(None);
        }
        let batch = plain.drawn_batch(tc)?;
        let (expected, given) = (plain.store.commit(&batch)?, failing.store.commit(&batch)?);
        assert!(matches!(expected, CommitOutcome::Committed(_)));
        assert_eq!(expected, given);
    }
    failing.finish(LATER_MS)?;
    failing.answers_are_the_records(tc, &BTreeSet::new())
}

fn spelled(tc: &TestCase, word: &str) -> String {
    let mut text = String::from(if draw(tc, 0..2_u8) == 0 { "ال" } else { "" });
    for symbol in word.chars() {
        let same: &[char] = match symbol {
            'ا' => &['ا', 'أ', 'إ', 'آ', 'ٱ'],
            'ي' => &['ي', 'ى'],
            'ه' => &['ه', 'ة'],
            _ => &[],
        };
        text.push(
            same.get(draw(tc, 0..same.len().max(1)))
                .copied()
                .unwrap_or(symbol),
        );
        match draw(tc, 0..4_u8) {
            0 => text.push('\u{064e}'),
            1 => text.push('\u{0640}'),
            _ => {}
        }
    }
    text
}

fn one_edit_away(tc: &TestCase, word: &str) -> String {
    let mut letters = word.chars().collect::<Vec<_>>();
    let at = draw(tc, 1..letters.len().saturating_sub(1));
    match draw(tc, 0..4_u8) {
        0 => {
            let _dropped = letters.remove(at);
        }
        1 => letters.insert(at, 'z'),
        2 => letters.swap(at, at.saturating_sub(1)),
        _ => {
            if let Some(letter) = letters.get_mut(at) {
                *letter = 'z';
            }
        }
    }
    letters.into_iter().collect()
}

fn spellings_of_a_word_meet(tc: &TestCase) -> Outcome<()> {
    let arabic: String = draw(tc, "[بتسم][بتسمايه]{2,6}");
    assert_eq!(search_words(&spelled(tc, &arabic)), vec![arabic.clone()]);
    let folder = tempfile::tempdir()?;
    let mut shelf = seeded(tc, &folder.path().join("cell.sqlite"))?;
    let long: String = draw(tc, "[a-e]{6,9}");
    shelf.clock = shelf.clock.saturating_add(1);
    let rows = vec![note(1, &long, &spelled(tc, &arabic))];
    let _written = shelf
        .store
        .commit(&writes_batch(SCOPE, shelf.clock, rows))?;
    shelf.finish(shelf.clock)?;
    for text in [spelled(tc, &arabic), one_edit_away(tc, &long)] {
        assert!(shelf.found(&text)?.0.contains(&key(1)), "{text}");
    }
    Ok(())
}

fn too_many_waiting_records_start_the_index_again(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut shelf = seeded(tc, &folder.path().join("cell.sqlite"))?;
    shelf.finish(shelf.clock)?;
    let (every, size) = (draw(tc, 50..200_usize), draw(tc, 400..700_usize));
    let mut written = 0_usize;
    let mut rare = BTreeSet::new();
    while written <= WAITING_RECORDS {
        let next = written.saturating_add(size);
        let rows = (written..next).map(|record| {
            let title = if record.is_multiple_of(every) {
                "rare"
            } else {
                "plain"
            };
            note(record, title, "x")
        });
        let batch = writes_batch(SCOPE, shelf.clock.saturating_add(1), rows.collect());
        let outcome = shelf.store.commit(&batch)?;
        assert!(matches!(outcome, CommitOutcome::Committed(_)));
        shelf.clock = shelf.clock.saturating_add(1);
        rare.extend(
            (written..next)
                .filter(|record| record.is_multiple_of(every))
                .map(key),
        );
        if written == 0 {
            assert_eq!(shelf.found("rare")?, (rare.clone(), true));
        }
        written = next;
    }
    let (found, complete) = shelf.found("rare")?;
    assert!(!complete && found.is_subset(&rare));
    shelf.finish(shelf.clock)?;
    assert_eq!(shelf.found("rare")?, (rare, true));
    Ok(())
}

fn a_stopped_search_gives_no_part_of_an_answer(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut shelf = seeded(tc, &folder.path().join("cell.sqlite"))?;
    if draw(tc, 0..2_u8) == 0 {
        shelf.finish(shelf.clock)?;
        let _written = shelf.write(tc)?;
    }
    let text = drawn_text(tc, 3);
    let whole = Proposal::Ranked(shelf.proposed(&text)?);
    let checks = draw(tc, 0..6_u32);
    let left = Cell::new(checks);
    let stopped = Cell::new(false);
    let given = proposal(&shelf.store, &text, &|| {
        let next = left.get().checked_sub(1);
        left.set(next.unwrap_or_default());
        stopped.set(next.is_none());
        next.is_some()
    })?;
    assert!(checks > 0 || stopped.get());
    let expected = if stopped.get() {
        Proposal::Overran
    } else {
        whole
    };
    assert_eq!(given, expected, "{text}");
    Ok(())
}

fn a_fork_keeps_no_index(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let shelf = seeded(tc, &folder.path().join("cell.sqlite"))?;
    let fork = shelf.store.fork("branch", &shelf.store.verified_head()?)?;
    let text = drawn_text(tc, 2);
    assert_eq!(proposal(&fork, &text, &|| true)?, Proposal::NoIndex);
    shelf.finish(shelf.clock)?;
    shelf.answers_are_the_records(tc, &BTreeSet::new())
}

fn one_unreadable_record_leaves_the_others_searchable(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("cell.sqlite");
    let mut shelf = seeded(tc, &path)?;
    let records = shelf
        .store
        .read()
        .list_after(MAIN_WORLD, NOTE, None, 1_000)?;
    let Some(damaged) = records.get(draw(tc, 0..records.len().max(1))) else {
        return Ok(());
    };
    let property = ["title", "body"]
        .get(draw(tc, 0..2_usize))
        .ok_or("property")?;
    let kept = damaged
        .values
        .get(*property)
        .and_then(RuntimeValue::as_str)
        .ok_or("text")?;
    let texts = (0..6).map(|_| drawn_text(tc, 2)).collect::<Vec<_>>();
    let whole = texts
        .iter()
        .map(|text| shelf.holding(text))
        .collect::<Outcome<Vec<_>>>()?;
    let clock = shelf.clock;
    let change = format!("UPDATE \"o:{NOTE}\" SET \"p:{property}\" = ?1 WHERE \"_id\" = ?2");
    for (value, readable) in [
        (SqlValue::Blob(vec![0]), false),
        (SqlValue::from(kept), true),
    ] {
        drop(shelf);
        NativeEngine::open(&path, options())?
            .execute(&change, &[value, SqlValue::from(damaged.id.as_str())])?;
        shelf = Shelf::open(&path, clock)?;
        for _ in 0..STEPS_TO_FINISH {
            let _step = shelf.store.prove_next_records(clock);
        }
        for (text, whole) in texts.iter().zip(&whole) {
            let mut expected = whole.clone();
            if !readable {
                expected.remove(&damaged.id);
            }
            assert_eq!(shelf.found(text)?, (expected, readable), "{text}");
        }
    }
    Ok(())
}

fn hold(cases: u64, property: impl Fn(&TestCase) -> Outcome<()>) {
    assert_hegel(cases, |tc| {
        assert_eq!(property(&tc).map_err(|error| error.to_string()), Ok(()));
    });
}

#[test]
fn live_index_equals_rebuild() {
    hold(32, followed_index_is_the_rebuilt_index);
}

#[test]
fn commit_is_searchable_immediately() {
    hold(48, every_commit_is_searchable_at_once);
}

#[test]
fn index_failure_never_changes_commit() {
    hold(32, a_failing_index_leaves_every_commit_alone);
}

#[test]
fn an_overflowing_index_is_rebuilt() {
    hold(3, too_many_waiting_records_start_the_index_again);
}

#[test]
fn a_search_past_its_deadline_answers_nothing() {
    hold(48, a_stopped_search_gives_no_part_of_an_answer);
}

#[test]
fn a_fork_refuses_search() {
    hold(12, a_fork_keeps_no_index);
}

#[test]
fn an_unreadable_record_is_left_out() {
    hold(16, one_unreadable_record_leaves_the_others_searchable);
}

#[test]
fn a_word_is_found_however_it_is_spelled() {
    hold(48, spellings_of_a_word_meet);
}
