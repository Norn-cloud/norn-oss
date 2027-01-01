use std::collections::BTreeMap;

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, CallerAuthority, DisclosureRole};
use norn_cell::search::{AnswerLimits, Followed, SearchChanges};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CommitOutcome, FactWriteRow, HostStore, MAIN_WORLD, Model};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::json;

use super::builders::{delete_row, put_row, writes_batch};
use crate::hegel_support::{TestCase, assert_hegel, draw};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;
type Texts = BTreeMap<String, String>;
type Key = (String, String);

const SCOPE: &str = "example/a";
const KINDS: [&str; 4] = ["shelf.Note", "shelf.Memo", "shelf.Shut", "shelf.Tag"];
const RECORDS: usize = 20;
const MOST_ANSWERS: usize = 200;

fn store() -> Outcome<HostStore> {
    let text = |id: &str| json!({"id": id, "type": {"kind": "text"}});
    let types: Vec<ObjectTypeDef> = serde_json::from_value(json!([
        {"name": "shelf.Note", "properties": [
            text("title"),
            {"id": "pay", "type": {"kind": "text"}, "markings": ["shelf.private"]},
            {"id": "state", "type": {"kind": "enum", "values": [{"value": "open"}, {"value": "done"}]}}
        ]},
        {"name": "shelf.Memo", "extends": "shelf.Note", "properties": [text("body")]},
        {"name": "shelf.Shut", "properties": [text("title")], "markings": ["shelf.private"]},
        {"name": "shelf.Tag", "properties": [text("title")]},
    ]))?;
    let mut store = HostStore::open_in_memory(Model::from_definitions(&types, &[])?)?;
    store.bind("scope", SCOPE)?;
    Ok(store)
}

fn key(record: usize) -> String {
    format!("n{record:02}")
}

fn kind(record: usize) -> &'static str {
    KINDS
        .get(record % KINDS.len())
        .copied()
        .unwrap_or("shelf.Tag")
}

fn fields(tc: &TestCase, record: usize) -> Texts {
    let mut fields = BTreeMap::from([("title".to_owned(), draw(tc, "[abc]{1,6}"))]);
    if record % KINDS.len() < 2 {
        fields.insert("pay".to_owned(), draw(tc, "[xyz]{1,6}"));
        let state = if draw(tc, 0..2_u8) == 0 {
            "open"
        } else {
            "done"
        };
        fields.insert("state".to_owned(), state.to_owned());
    }
    if record % KINDS.len() == 1 {
        fields.insert("body".to_owned(), draw(tc, "[abc]{1,40}"));
    }
    fields
}

fn write(
    tc: &TestCase,
    store: &mut HostStore,
    held: &mut BTreeMap<Key, Texts>,
    at: u64,
) -> Outcome<()> {
    let mut rows: BTreeMap<usize, FactWriteRow> = BTreeMap::new();
    for _ in 0..draw(tc, 1..6_usize) {
        let record = draw(tc, 0..RECORDS);
        if rows.contains_key(&record) {
            continue;
        }
        let place = (kind(record).to_owned(), key(record));
        let row = if held.contains_key(&place) && draw(tc, 0..3_u8) == 0 {
            held.remove(&place);
            delete_row(kind(record), key(record))
        } else {
            let fields = fields(tc, record);
            let values = fields
                .iter()
                .map(|(name, value)| (name.clone(), RuntimeValue::from(value.as_str())))
                .collect();
            held.insert(place, fields);
            put_row(kind(record), key(record), values)
        };
        rows.insert(record, row);
    }
    let mut batch = writes_batch(SCOPE, at, rows.into_values().collect());
    batch.idempotency_key = Some(format!("write-{at}"));
    assert!(matches!(store.commit(&batch)?, CommitOutcome::Committed(_)));
    Ok(())
}

fn authority(store: &HostStore) -> CallerAuthority {
    store.issue_caller_authority(AuthorityGrants {
        principal: "search".to_owned(),
        clearance: ClassificationLabel::default(),
        roles: BTreeMap::from([(
            DisclosureRole::Read,
            std::iter::once(SCOPE.to_owned()).collect(),
        )]),
        declassifications: std::collections::BTreeSet::new(),
    })
}

#[derive(Default)]
struct Index {
    followed: Option<Followed>,
    documents: BTreeMap<Key, (u64, Texts, Texts)>,
}

impl Index {
    fn take(&mut self, changes: SearchChanges, limits: AnswerLimits) {
        assert!(changes.documents.len() <= limits.records.max(1));
        if changes.from_start {
            self.documents.clear();
        }
        for (place, document) in changes.documents.into_iter().enumerate() {
            assert_eq!(usize::try_from(document.doc_id), Ok(place));
            let fields = (
                document.version,
                document.text_fields,
                document.filter_fields,
            );
            self.documents
                .insert((document.object_type, document.object_id), fields);
        }
        for gone in changes.removed {
            let place = (gone.object_type, gone.object_id);
            let stale = |(version, ..): &(u64, Texts, Texts)| *version <= gone.version;
            if self.documents.get(&place).is_some_and(stale) {
                self.documents.remove(&place);
            }
        }
        self.followed = Some(changes.now);
    }

    fn ask(&mut self, store: &HostStore, limits: AnswerLimits) -> Outcome<bool> {
        let changes = store.search_changes(&authority(store), self.followed.as_ref(), limits)?;
        let complete = changes.complete;
        assert!(complete || self.followed.as_ref() != Some(&changes.now));
        self.take(changes, limits);
        Ok(complete)
    }

    fn catch_up(&mut self, store: &HostStore, limits: AnswerLimits) -> Outcome<()> {
        for _ in 0..MOST_ANSWERS {
            if self.ask(store, limits)? {
                return Ok(());
            }
        }
        Err("the index never catches up".into())
    }

    fn holds_exactly(&self, store: &HostStore, held: &BTreeMap<Key, Texts>) -> Outcome<()> {
        let mut wanted = BTreeMap::new();
        for (place, fields) in held {
            if place.0 == "shelf.Shut" {
                continue;
            }
            let version = store.read().version(MAIN_WORLD, &place.0, &place.1)?;
            let shown = |names: &[&str]| -> Texts {
                let named = fields
                    .iter()
                    .filter(|(name, _)| names.contains(&name.as_str()));
                named
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect()
            };
            let texts = shown(&["title", "body"]);
            let filters = shown(&["title", "body", "state"]);
            wanted.insert(place.clone(), (version, texts, filters));
        }
        assert_eq!(self.documents, wanted);
        Ok(())
    }
}

fn limits(tc: &TestCase) -> AnswerLimits {
    AnswerLimits {
        records: draw(tc, 1..40_usize),
        bytes: draw(tc, 1..4_000_usize),
    }
}

#[test]
fn a_followed_index_holds_every_unmarked_text_and_nothing_else() {
    assert_hegel(60, |tc| {
        let run = || -> Outcome<()> {
            let (mut store, mut held) = (store()?, BTreeMap::new());
            let (mut index, mut at) = (Index::default(), 0_u64);
            for _ in 0..draw(&tc, 1..12_usize) {
                for _ in 0..draw(&tc, 0..4_usize) {
                    at = at.saturating_add(1);
                    write(&tc, &mut store, &mut held, at)?;
                }
                if draw(&tc, 0..3_u8) == 0 {
                    index.catch_up(&store, limits(&tc))?;
                    index.holds_exactly(&store, &held)?;
                } else {
                    let _complete = index.ask(&store, limits(&tc))?;
                }
            }
            index.catch_up(&store, limits(&tc))?;
            index.holds_exactly(&store, &held)?;
            let mut fresh = Index::default();
            fresh.catch_up(&store, limits(&tc))?;
            assert_eq!(fresh.documents, index.documents);
            Ok(())
        };
        run().unwrap_or_else(|error| panic!("{error}"));
    });
}

#[test]
fn a_position_from_another_history_starts_again() {
    assert_hegel(30, |tc| {
        let run = || -> Outcome<()> {
            let mut index = Index::default();
            for _ in 0..2_u8 {
                let (mut store, mut held) = (store()?, BTreeMap::new());
                for at in 1..=draw(&tc, 1..6_u64) {
                    write(&tc, &mut store, &mut held, at)?;
                }
                index.catch_up(&store, limits(&tc))?;
                index.holds_exactly(&store, &held)?;
            }
            Ok(())
        };
        run().unwrap_or_else(|error| panic!("{error}"));
    });
}
