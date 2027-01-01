use crate::hegel_support::{TestCase, VecOf, assert_hegel, draw};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use norn_cell::cell_identity::CellId;
use norn_cell::export::ExportRecord;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CommitBatch, CommitOutcome, EffectRow, HostStore, JournalMode, LedgerHead, Model,
    OutboxCommand, Receipt, StoreOptions, TimerEntry,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::{Value as Json, json};

use super::builders::{add_link, delete_row, install_input, put_row, writes_links_batch};
use super::common::crash_image;

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const NOTE: &str = "desk.Note";
const SCOPE: &str = "example/e\u{301}";
const FIRST: &str = "first";
const LOG_HEADER: usize = 32;
const PAGE_HEADER: usize = 24;

#[derive(Debug, Clone, Copy)]
enum Kind {
    Notes { records: usize, body: usize },
    Rewrite,
    Delete,
    Install,
}

#[derive(Debug, Clone)]
enum Save {
    Batch(Box<CommitBatch>),
    Install { fields: usize, at: u64 },
}

#[derive(Debug, Clone, PartialEq)]
struct State {
    dump: BTreeMap<String, Vec<String>>,
    head: LedgerHead,
    receipts: Vec<Receipt>,
    exports: Vec<Option<ExportRecord>>,
}

fn object_type(fields: usize) -> Json {
    let text =
        |id: String| json!({"id": id, "type": {"kind": "text"}, "constraints": {"nullable": true}});
    let properties = std::iter::once("body".to_owned())
        .chain((0..fields).map(|index| format!("added{index}")))
        .map(text)
        .collect::<Vec<_>>();
    json!({"name": NOTE, "properties": properties, "links": [
        {"id": "about", "target": NOTE, "cardinality": {"to": "many", "from": "many"}}
    ]})
}

fn model(fields: usize) -> Outcome<Model> {
    let types = serde_json::from_value::<Vec<ObjectTypeDef>>(json!([object_type(fields)]))?;
    Ok(Model::from_definitions(&types, &[])?)
}

fn canonical_set(fields: usize) -> Outcome<String> {
    let set = json!([{"irVersion": "0.1", "artifactId": "desk.note.entity", "kind": "entity",
        "namespace": "desk", "name": "Note", "version": "1.0.0", "lifecycle": "active",
        "scope": {}, "dependencies": [], "provenance": {"source": "system"},
        "payload": {"entityVersion": "2.0", "objectType": object_type(fields)}}]);
    Ok(String::from_utf8(
        RuntimeValue::from_json(set)?.canonical_json()?,
    )?)
}

fn note(key: &str, body: &str) -> norn_cell::FactWriteRow {
    let values = [("body".to_owned(), RuntimeValue::from(body))];
    put_row(NOTE, key, BTreeMap::from(values))
}

fn effects(at: u64) -> Outcome<Vec<EffectRow>> {
    let told = |kind: &str| RuntimeValue::from_json(json!({"kind": kind, "at": at}));
    Ok(vec![
        EffectRow::Enqueue {
            command: OutboxCommand {
                enqueue_position: None,
                command_id: format!("tell-{at}"),
                generation: 0,
                idempotency_key: format!("tell-{at}"),
                deadline: Some(at.saturating_add(1_000)),
                command: told("tell")?,
            },
        },
        EffectRow::Schedule {
            timer: TimerEntry {
                timer_id: format!("look-{at}"),
                due: at.saturating_add(2_000),
                timer: told("look")?,
            },
        },
    ])
}

fn saves(kinds: &[Kind]) -> Outcome<Vec<Save>> {
    let (mut saves, mut fields, mut unlinked) = (Vec::new(), 0_usize, Vec::<String>::new());
    for (at, kind) in (1_u64..).zip(kinds) {
        let (writes, links) = match *kind {
            Kind::Install => {
                saves.push(Save::Install { fields, at });
                fields = fields.saturating_add(1);
                continue;
            }
            Kind::Notes { records, body } => {
                let keys = (0..records).map(|record| format!("n{at}-{record}"));
                let keys = keys.collect::<Vec<_>>();
                let body = "b".repeat(body);
                let mut writes = keys.iter().map(|key| note(key, &body)).collect::<Vec<_>>();
                let linked = format!("linked-{at}");
                writes.push(note(&linked, "x"));
                unlinked.extend(keys);
                (writes, vec![add_link(NOTE, "about", linked, FIRST)])
            }
            Kind::Rewrite => (vec![note(FIRST, &format!("again at {at}"))], Vec::new()),
            Kind::Delete => match unlinked.pop() {
                Some(key) => (vec![delete_row(NOTE, key)], Vec::new()),
                None => (vec![note(FIRST, &format!("instead at {at}"))], Vec::new()),
            },
        };
        let mut batch = writes_links_batch(SCOPE, at, writes, links);
        batch.idempotency_key = Some(format!("save-{at}"));
        batch.events = vec![RuntimeValue::from_json(json!({"type": "saved", "at": at}))?];
        batch.effects = effects(at)?;
        saves.push(Save::Batch(Box::new(batch)));
    }
    Ok(saves)
}

fn drawn_saves(tc: &TestCase) -> Outcome<Vec<Save>> {
    let mut kinds = vec![Kind::Install, Kind::Rewrite];
    for (kind, size) in draw(tc, VecOf((0..5_u8, 0..3_usize), 1..6_usize)) {
        kinds.push(match kind {
            0 => Kind::Install,
            1 => Kind::Rewrite,
            2 => Kind::Delete,
            3 => Kind::Notes {
                records: size.saturating_add(1),
                body: 1,
            },
            _ => Kind::Notes {
                records: size.saturating_add(63),
                body: 300,
            },
        });
    }
    saves(&kinds)
}

fn opened(path: &Path, journal_mode: JournalMode, saved: &[Save]) -> Outcome<HostStore> {
    let fields = saved.iter().rev().find_map(|save| match save {
        Save::Install { fields, .. } => Some(*fields),
        Save::Batch(_) => None,
    });
    let options = StoreOptions {
        journal_mode,
        cache_pages: Some(8),
        ..StoreOptions::default()
    };
    let id = CellId::try_from("00000000000000000000000000000001".to_owned())?;
    let model = model(fields.unwrap_or(0))?;
    Ok(if path.exists() {
        let store = HostStore::open(path, model, options)?;
        store.require_cell_id(&id)?;
        store
    } else {
        HostStore::open_bound(path, model, options, &id)?
    })
}

fn save(store: &mut HostStore, save: &Save) -> Outcome<Option<CommitOutcome>> {
    Ok(match save {
        Save::Batch(batch) => Some(store.commit(batch)?),
        Save::Install { fields, at } => {
            let live = store.read().active_definitions_version()?;
            let input = install_input(
                canonical_set(*fields)?,
                format!("{at:064x}"),
                json!({}),
                *at,
            );
            let expected = Some(live.unwrap_or_default());
            let _installed = store.install_definitions(model(*fields)?, input, expected, SCOPE)?;
            None
        }
    })
}

fn state(store: &HostStore) -> Outcome<State> {
    let reader = store.read();
    let head = reader.verify_ledger()?;
    assert_eq!(store.verified_head()?, head);
    let whole: String = store
        .conn
        .conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    assert_eq!(whole, "ok");
    Ok(State {
        dump: reader.dump()?,
        receipts: reader.receipts()?,
        exports: (1..=head.commits)
            .map(|commit| store.export_record(commit))
            .collect::<Result<_, _>>()?,
        head,
    })
}

struct Whole {
    saves: Vec<Save>,
    states: Vec<State>,
    ends: Vec<usize>,
    image: PathBuf,
}

fn log_of(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}-wal", path.display()))
}

fn saved_whole(folder: &Path, saves: Vec<Save>) -> Outcome<Whole> {
    let (path, image) = (folder.join("whole.sqlite"), folder.join("image.sqlite"));
    let mut store = opened(&path, JournalMode::Wal, &[])?;
    let db = &store.conn.conn;
    db.execute_batch("PRAGMA wal_autocheckpoint = 0")?;
    let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    assert_eq!(busy, 0);
    let (mut states, mut ends) = (vec![state(&store)?], Vec::new());
    for next in &saves {
        let _outcome = save(&mut store, next)?;
        states.push(state(&store)?);
        ends.push(usize::try_from(std::fs::metadata(log_of(&path))?.len())?);
    }
    assert!(ends.is_sorted_by(|one, next| one < next), "{ends:?}");
    crash_image(&path, &image);
    Ok(Whole {
        saves,
        states,
        ends,
        image,
    })
}

fn nothing_later_was_kept(path: &Path, commits: u64) -> Outcome<()> {
    let copy = path.with_extension("looked-at");
    crash_image(path, &copy);
    let db = rusqlite::Connection::open(&copy)?;
    for table in ["_norn_ledger", "_norn_saved_row", "_norn_commit_log"] {
        let newest: i64 = db.query_row(
            &format!(r#"SELECT COALESCE(MAX("commit_seq"), 0) FROM "{table}""#),
            [],
            |row| row.get(0),
        )?;
        assert!(
            u64::try_from(newest)? <= commits,
            "a part of a stopped save was kept in {table}"
        );
    }
    Ok(())
}

fn goes_on(whole: &Whole, path: &Path, mode: JournalMode, kept: usize) -> Outcome<()> {
    let (before, _) = whole.saves.split_at(kept);
    let expected = whole.states.get(kept).ok_or("a state")?;
    nothing_later_was_kept(path, expected.head.commits)?;
    let mut store = opened(path, mode, before)?;
    assert_eq!(&state(&store)?, expected, "{kept}");
    for held in [kept, whole.saves.len()] {
        for (place, next) in whole.saves.iter().enumerate() {
            let saved = place < held;
            if saved && matches!(next, Save::Install { .. }) {
                continue;
            }
            let outcome = save(&mut store, next)?;
            let now = place.saturating_add(1).max(held);
            let expected = whole.states.get(now).ok_or("a state")?;
            if let Some(outcome) = outcome {
                let replayed = matches!(outcome, CommitOutcome::Replayed(_));
                assert_eq!(replayed, saved, "{kept} {place}");
                assert_eq!(Some(outcome.receipt()), expected.receipts.get(place));
            }
            assert_eq!(&store.read().dump()?, &expected.dump, "{kept} {place}");
        }
    }
    drop(store);
    let store = opened(path, mode, &whole.saves)?;
    assert_eq!(Some(&state(&store)?), whole.states.last());
    Ok(())
}

fn drawn_cut(tc: &TestCase, whole: &Whole, log: usize, page: usize) -> Outcome<usize> {
    let end = *whole
        .ends
        .get(draw(tc, 0..whole.ends.len()))
        .ok_or("a save")?;
    let frame = PAGE_HEADER.saturating_add(page);
    Ok(match draw(tc, 0..4_u8) {
        0 => end,
        1 => end.saturating_sub(1),
        2 => {
            let frames = log.saturating_sub(LOG_HEADER).checked_div(frame);
            let frames = draw(tc, 0..=frames.ok_or("a page size")?);
            LOG_HEADER.saturating_add(frames.saturating_mul(frame))
        }
        _ => draw(tc, 0..=log),
    })
}

fn a_cut_or_damaged_log_keeps_whole_saves(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let whole = saved_whole(folder.path(), drawn_saves(tc)?)?;
    let log = std::fs::read(log_of(&whole.image))?;
    let page = usize::try_from(u32::from_be_bytes(
        log.get(8..12).ok_or("a log header")?.try_into()?,
    ))?;
    for cut in 0..3_u8 {
        let mut readable = drawn_cut(tc, &whole, log.len(), page)?;
        let mut kept_log = log.get(..readable).ok_or("a cut")?.to_vec();
        if readable > 0 && draw(tc, 0..3_u8) == 0 {
            let place = draw(tc, 0..readable);
            let byte = kept_log.get_mut(place).ok_or("a byte")?;
            *byte ^= *[1, 16, 128].get(draw(tc, 0..3_usize)).ok_or("a bit")?;
            readable = place;
        }
        let path = folder.path().join(format!("cut-{cut}.sqlite"));
        std::fs::copy(&whole.image, &path)?;
        std::fs::write(log_of(&path), &kept_log)?;
        let kept = whole.ends.iter().filter(|end| **end <= readable).count();
        goes_on(&whole, &path, JournalMode::Wal, kept)?;
    }
    Ok(())
}

fn stopped_at_row(
    path: &Path,
    image: &Path,
    (mode, saves): (JournalMode, &[Save]),
    stop: u64,
) -> Outcome<u64> {
    let (last, before) = saves.split_last().ok_or("a save")?;
    let mut store = opened(path, mode, &[])?;
    for next in before {
        let _outcome = save(&mut store, next)?;
    }
    let rows = Arc::new(AtomicU64::new(0));
    let (seen, from, to) = (Arc::clone(&rows), path.to_owned(), image.to_owned());
    store.conn.conn.update_hook(Some(
        move |_action: rusqlite::hooks::Action, _db: &str, _table: &str, _row: i64| {
            if seen.fetch_add(1, Ordering::Relaxed) == stop {
                crash_image(&from, &to);
            }
        },
    ))?;
    let _outcome = save(&mut store, last)?;
    Ok(rows.load(Ordering::Relaxed))
}

fn a_save_stopped_at_any_row_leaves_nothing(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let whole = saved_whole(folder.path(), drawn_saves(tc)?)?;
    let mode = *[JournalMode::Wal, JournalMode::Delete]
        .get(draw(tc, 0..2_usize))
        .ok_or("a mode")?;
    let at = |name: &str| folder.path().join(name);
    let (unused, job) = (at("unused.sqlite"), (mode, whole.saves.as_slice()));
    let rows = stopped_at_row(&at("counted.sqlite"), &unused, job, u64::MAX)?;
    assert!(rows > 0 && !unused.exists());
    let image = at("stopped.sqlite");
    let stop = match draw(tc, 0..2_u8) {
        0 => draw(tc, 0..rows),
        _ => rows.saturating_sub(draw(tc, 1..=rows.min(4))),
    };
    let again = stopped_at_row(&at("again.sqlite"), &image, job, stop)?;
    assert_eq!(again, rows);
    goes_on(&whole, &image, mode, whole.saves.len().saturating_sub(1))
}

#[test]
fn a_cut_or_damaged_log_keeps_exactly_the_whole_saves_before_that_place() {
    assert_hegel(24, |tc| {
        let told = a_cut_or_damaged_log_keeps_whole_saves(&tc);
        assert_eq!(told.map_err(|error| error.to_string()), Ok(()));
    });
}

#[test]
fn a_save_stopped_at_any_row_leaves_nothing_and_can_be_repeated() {
    assert_hegel(24, |tc| {
        let told = a_save_stopped_at_any_row_leaves_nothing(&tc);
        assert_eq!(told.map_err(|error| error.to_string()), Ok(()));
    });
}
