use std::collections::BTreeMap;

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, CallerAuthority, DisclosureRole};
use norn_cell::search::{AnswerLimits, Followed, SearchChanges};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CommitBatch, CommitOutcome, FactWriteRow, HostStore, MAIN_WORLD, Model};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::json;

use super::builders::{delete_row, put_row, writes_batch};
use super::markings::model_install_input;
use crate::hegel_support::{TestCase, assert_hegel, draw};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;
type Texts = BTreeMap<String, String>;
type Key = (String, String);
type Held = BTreeMap<Key, Texts>;

const SCOPE: &str = "org_demo/dev";
const KINDS: [&str; 4] = ["shelf.Note", "shelf.Memo", "shelf.Shut", "shelf.Tag"];
const RECORDS: usize = 20;
const MOST_ANSWERS: usize = 1_000;

fn model(tags_marked: bool) -> Outcome<Model> {
    let text = |id: &str| json!({"id": id, "type": {"kind": "text"}});
    let marked = |id: &str, on: bool| {
        let markings: &[&str] = if on { &["pii.contact"] } else { &[] };
        json!({"id": id, "type": {"kind": "text"}, "markings": markings})
    };
    let types: Vec<ObjectTypeDef> = serde_json::from_value(json!([
        {"name": "shelf.Note", "properties": [
            text("title"),
            marked("pay", true),
            {"id": "state", "type": {"kind": "enum", "values": [{"value": "open"}, {"value": "done"}]}}
        ]},
        {"name": "shelf.Memo", "extends": "shelf.Note", "properties": [text("body")]},
        {"name": "shelf.Shut", "properties": [text("title")], "markings": ["pii.contact"]},
        {"name": "shelf.Tag", "properties": [marked("title", tags_marked)]},
    ]))?;
    Ok(Model::from_definitions(&types, &[])?)
}

#[derive(Clone)]
enum Step {
    Write(Box<CommitBatch>),
    MarkTags,
}

struct World {
    store: HostStore,
    steps: Vec<(Step, Held)>,
    marked: bool,
}

impl World {
    fn new() -> Outcome<Self> {
        let first = model(false)?;
        let mut store = HostStore::open_in_memory(first.clone())?;
        store.bind("scope", SCOPE)?;
        let input = model_install_input("first", 1, &first, &[]);
        store.install_definitions(first, input, Some(0), SCOPE)?;
        Ok(Self {
            store,
            steps: Vec::new(),
            marked: false,
        })
    }

    fn held(&self) -> Held {
        self.steps
            .last()
            .map_or_else(Held::new, |(_, held)| held.clone())
    }

    fn time(&self) -> u64 {
        u64::try_from(self.steps.len()).map_or(u64::MAX, |made| made.saturating_add(2))
    }

    fn take(&mut self, step: Step, held: Held) -> Outcome<()> {
        match &step {
            Step::Write(batch) => {
                let saved = self.store.commit(batch)?;
                assert!(matches!(saved, CommitOutcome::Committed(_)));
            }
            Step::MarkTags => {
                let next = model(true)?;
                let input = model_install_input("marked", self.time(), &next, &[]);
                self.store
                    .install_definitions(next, input, Some(1), SCOPE)?;
                self.marked = true;
            }
        }
        self.steps.push((step, held));
        Ok(())
    }

    fn restored(&self, kept: usize) -> Outcome<Self> {
        let mut again = Self::new()?;
        for (step, held) in self.steps.iter().take(kept) {
            again.take(step.clone(), held.clone())?;
        }
        Ok(again)
    }
}

fn key(record: usize) -> String {
    if record.is_multiple_of(3) {
        format!("\"n{record:02}\"")
    } else {
        format!("n{record:02}")
    }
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

fn write(tc: &TestCase, world: &mut World, history: usize) -> Outcome<()> {
    let mut held = world.held();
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
    let at = world.time();
    let mut batch = writes_batch(SCOPE, at, rows.into_values().collect());
    batch.idempotency_key = Some(format!("write-{history}-{at}"));
    world.take(Step::Write(Box::new(batch)), held)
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
    removed: BTreeMap<Key, u64>,
}

impl Index {
    fn take(&mut self, changes: SearchChanges, limits: AnswerLimits) {
        let rows = changes
            .documents
            .len()
            .saturating_add(changes.removed.len());
        assert!(rows <= limits.records.max(1));
        let encoded = serde_json::to_string(&changes).map_or(usize::MAX, |text| text.len());
        let position = serde_json::to_string(&changes.now).map_or(0, |text| text.len());
        let most = limits.bytes.saturating_add(position).saturating_add(100);
        assert!(rows <= 1 || encoded <= most);
        if changes.from_start {
            self.documents.clear();
            self.removed.clear();
        }
        for (place, document) in changes.documents.into_iter().enumerate() {
            assert_eq!(usize::try_from(document.doc_id), Ok(place));
            let fields = (
                document.version,
                document.text_fields,
                document.filter_fields,
            );
            let place = (document.object_type, document.object_id);
            let newer = |(version, ..): &(u64, Texts, Texts)| *version > fields.0;
            if !self.documents.get(&place).is_some_and(newer) {
                self.documents.insert(place, fields);
            }
        }
        for gone in changes.removed {
            let last = self
                .removed
                .entry((gone.object_type, gone.object_id))
                .or_default();
            *last = gone.version.max(*last);
        }
        self.followed = Some(changes.now);
    }

    fn found(&self) -> BTreeMap<Key, (u64, Texts, Texts)> {
        let removed = |place: &Key| self.removed.get(place).copied().unwrap_or(0);
        self.documents
            .iter()
            .filter(|(place, (version, ..))| *version > removed(place))
            .map(|(place, document)| (place.clone(), document.clone()))
            .collect()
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

    fn holds_exactly(&self, world: &World) -> Outcome<()> {
        let mut wanted = BTreeMap::new();
        for (place, fields) in &world.held() {
            if place.0 == "shelf.Shut" || (world.marked && place.0 == "shelf.Tag") {
                continue;
            }
            let version = world.store.read().version(MAIN_WORLD, &place.0, &place.1)?;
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
        assert_eq!(self.found(), wanted);
        Ok(())
    }
}

fn limits(tc: &TestCase) -> AnswerLimits {
    AnswerLimits {
        receipts: draw(tc, 1..8_usize),
        records: draw(tc, 1..40_usize),
        bytes: draw(tc, 1..4_000_usize),
    }
}

#[test]
fn a_followed_index_holds_every_unmarked_text_and_nothing_else() {
    assert_hegel(80, |tc| {
        let run = || -> Outcome<()> {
            let (mut world, mut index) = (World::new()?, Index::default());
            for history in 0..draw(&tc, 2..16_usize) {
                match draw(&tc, 0..8_u8) {
                    0 if !world.marked => {
                        let held = world.held();
                        world.take(Step::MarkTags, held)?;
                    }
                    1 | 2 => {
                        let most = world.steps.len();
                        let lost = draw(&tc, 0..4_usize);
                        world = world.restored(most.saturating_sub(lost))?;
                        write(&tc, &mut world, history)?;
                    }
                    _ => {
                        for _ in 0..draw(&tc, 0..4_usize) {
                            write(&tc, &mut world, history)?;
                        }
                    }
                }
                if draw(&tc, 0..3_u8) == 0 {
                    index.catch_up(&world.store, limits(&tc))?;
                    index.holds_exactly(&world)?;
                } else {
                    let _complete = index.ask(&world.store, limits(&tc))?;
                }
            }
            index.catch_up(&world.store, limits(&tc))?;
            index.holds_exactly(&world)?;
            let mut fresh = Index::default();
            fresh.catch_up(&world.store, limits(&tc))?;
            assert_eq!(fresh.found(), index.found());
            Ok(())
        };
        run().unwrap_or_else(|error| panic!("{error}"));
    });
}
