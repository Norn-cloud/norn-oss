#![allow(
    clippy::panic,
    missing_docs,
    reason = "a property run reports the failing case by panicking"
)]

use crate::codec::canonical_json_and_hash;
use crate::hegel_support::{TestCase, assert_hegel, draw};
use crate::kept_count::KeptGroups;
use crate::read::{CurrentRecord, HEADER_COLUMNS, HostReader};
use crate::record_proof::{Checked, Place, Receipted, take_turn};
use crate::saved_versions::{
    self, TABLE as FACT_VALUES, at_version, joined, older_hashes, older_records,
};
use crate::system::{DEFINITION_ACTIVE, DEFINITION_VERSION, MARKING_SNAPSHOT, VERSIONS};
use crate::test_door::{
    BatchBudgets, RECORD_READ_EVIDENCE_BYTES, with_batch_budgets_charged, with_failed_fill,
};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{
    AuthorityGrants, CallerAuthority, DisclosureRole, KeptTotal, TotalState,
};
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::store::snapshots::SnapshotSource;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CheckpointKey, CommitBatch, CommitOutcome, CommitPoint, FactWriteRow, HostStore,
    MAIN_WORLD, MarkingDeclassification, Model, ObjectRecord, Portion, ProofStep, StoreOptions,
};
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::ingress::V2_EXTENSION_SLOT;
use norn_ir::{
    ArtifactEnvelope, FactChange, InterfaceDef, MarkingIr, ObjectTypeDef, ObjectTypeName,
    RuntimeValue,
};
use norn_kernel::{FactExpectation, FactKey, FactVersion};
use norn_projections::sqlite_ddl::{ID_COLUMN, quote_identifier};
use serde_json::{Value as Json, json};

use super::builders::{delete_row, install_input, put_row, writes_batch};

#[path = "damaged_history.rs"]
mod damaged_history;
#[path = "older_layout.rs"]
mod older_layout;

pub(super) type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) const PAPER: &str = "desk.Paper";
pub(super) const MEMO: &str = "desk.Memo";
pub(super) const SOURCE: &str = "desk.Source";
const FILED: &str = "desk.Filed";
const TYPES: [&str; 3] = [PAPER, MEMO, SOURCE];
const MARKS: [&str; 2] = ["desk.first", "desk.second"];
const SCOPE: &str = "example/\u{e9}";
const ALIKE_SCOPE: &str = "example/e\u{301}";
const READER_SCOPES: [&str; 2] = [SCOPE, ALIKE_SCOPE];
const SHOWN: [[bool; 2]; 4] = [[false, false], [true, false], [false, true], [true, true]];
const SEEDED: usize = 300;
const RECORDS: usize = 320;
const STEPS_TO_FINISH: usize = 64;
const ADDED_FIELDS: usize = 20;
const TURNS_TO_FINISH: usize = 2_048;
const QUICK: Duration = Duration::from_millis(20);
const OVER_A_DAY_MS: u64 = 86_400_001;
const OVER_AN_HOUR_MS: u64 = 3_600_001;
const DAMAGE: [&str; 8] = [
    "INSERT OR IGNORE INTO _norn_marking_snapshot
            (world, object_type, id, version, is_current, nonempty_slots)
        SELECT world, object_type, id, version + 1000, 1, nonempty_slots
        FROM _norn_marking_snapshot WHERE is_current = 1 AND id = ?1",
    "DELETE FROM _norn_marking_snapshot WHERE is_current = 1 AND id = ?1",
    "UPDATE _norn_marking_snapshot SET nonempty_slots = nonempty_slots + 1
        WHERE is_current = 1 AND id = ?1",
    "UPDATE _norn_marking_snapshot SET version = version + 1 WHERE is_current = 1 AND id = ?1",
    "UPDATE _norn_marking_current SET version = version + 1 WHERE subject IN
        (SELECT subject FROM _norn_marking_subject WHERE id = ?1)",
    "DELETE FROM _norn_marking_current WHERE subject IN
        (SELECT subject FROM _norn_marking_subject WHERE id = ?1)",
    "UPDATE _norn_marking_current SET property = 'unknown' WHERE property = 'code' AND subject IN
        (SELECT subject FROM _norn_marking_subject WHERE id = ?1)",
    "DELETE FROM _norn_marking_current WHERE property = 'code' AND subject IN
        (SELECT subject FROM _norn_marking_subject WHERE id = ?1)",
];
const UNREADABLE: &str = "UPDATE _norn_marking_current SET markings = 'unreadable' WHERE subject IN
    (SELECT subject FROM _norn_marking_subject WHERE id = ?1)";

#[derive(Debug, Clone, Copy, Default)]
struct Edition {
    added: usize,
    marks_code: bool,
    marks_interface: bool,
    reviews_memo: bool,
}

#[derive(Debug, Clone, Copy)]
enum Change {
    AddField,
    MarkCode,
    MarkInterface,
    ReviewMemo,
}

const CHANGES: [Change; 4] = [
    Change::AddField,
    Change::MarkCode,
    Change::MarkInterface,
    Change::ReviewMemo,
];
const TOO_FINE: &str = "fine";

fn record_id(record: usize, accents: bool) -> String {
    let accent = if accents && record.is_multiple_of(3) {
        "\u{e9}"
    } else {
        ""
    };
    format!("r{record:04}{accent}")
}

fn measures(body: &str) -> Vec<(String, RuntimeValue)> {
    let size = body.bytes().map(i64::from).sum::<i64>();
    let signed = if size % 2 == 0 {
        size
    } else {
        size.saturating_neg()
    };
    let amount = format!(
        "{}{}.{:02}",
        if signed < 0 { "-" } else { "" },
        size / 7,
        size % 100
    ) + if body == TOO_FINE { "5" } else { "" };
    let team = ["north", "caf\u{e9}", "cafe\u{301}"]
        [usize::from(size % 3 == 0).saturating_add(usize::from(size % 5 == 0))];
    let all = [
        ("team", RuntimeValue::from(team)),
        ("hours", RuntimeValue::from(signed)),
        ("amount", RuntimeValue::from(amount.as_str())),
    ];
    all.into_iter()
        .zip([4, 5, 7])
        .filter(|(_, every)| size.checked_rem(*every) != Some(0))
        .map(|((name, value), _)| (name.to_owned(), value))
        .collect()
}

fn marking(id: &str) -> Json {
    json!({"id": id, "label": id, "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}})
}

fn text(id: &str, markings: &[&str]) -> Json {
    json!({"id": id, "type": {"kind": "text"}, "markings": markings, "constraints": {"nullable": true}})
}

fn object_types(added: usize) -> Vec<Json> {
    let code = json!({"id": "code", "type": {"kind": "text"}});
    let hours =
        json!({"id": "hours", "type": {"kind": "integer"}, "constraints": {"nullable": true}});
    let amount = json!({"id": "amount", "type": {"kind": "decimal", "scale": 2},
        "constraints": {"nullable": true}});
    let team = text("team", &[]);
    let mut paper = vec![code, text("body", &MARKS), team, hours, amount];
    paper.extend((0..added).map(|index| text(&format!("added{index}"), &[])));
    let [first, second] = MARKS;
    vec![
        json!({"name": PAPER, "implements": [FILED], "properties": paper,
            "identity": [{"name": "code", "properties": ["code"]}]}),
        json!({"name": MEMO, "extends": PAPER}),
        json!({"name": SOURCE, "properties": [text("first", &[first]), text("second", &[second])]}),
    ]
}

fn envelope(id: &str, payload: &Json) -> Json {
    json!({"irVersion": "0.1", "artifactId": id, "kind": "entity", "namespace": "desk", "name": id,
        "version": "1.0.0", "lifecycle": "active", "scope": {}, "dependencies": [],
        "provenance": {"source": "system"}, "payload": payload})
}

fn artifacts(edition: Edition) -> Vec<Json> {
    let [first, second] = MARKS.map(|id| vec![id]);
    let code = if edition.marks_code {
        first
    } else {
        Vec::new()
    };
    let whole = if edition.marks_interface {
        second
    } else {
        Vec::new()
    };
    let mut payloads = object_types(edition.added)
        .into_iter()
        .map(|object| json!({"entityVersion": "2.0", "objectType": object}))
        .collect::<Vec<_>>();
    if let Some(paper) = payloads.first_mut().and_then(Json::as_object_mut) {
        let form = json!({"name": PAPER, "implements": [FILED], "properties": {"code": {"markings": code}}});
        let extensions = json!({V2_EXTENSION_SLOT: {"object": form}});
        paper.insert("extensions".to_owned(), extensions);
    }
    payloads.push(json!({"entityVersion": "2.0", "interface": {"name": FILED, "markings": whole}}));
    payloads.push(json!({"entityVersion": "2.0", "markings": MARKS.map(marking)}));
    let mut documents = payloads
        .iter()
        .enumerate()
        .map(|(index, payload)| envelope(&format!("desk.part{index}.entity"), payload))
        .collect::<Vec<_>>();
    if edition.reviews_memo {
        let review = json!({"subjectType": MEMO, "graphProperty": "evidence",
            "keys": {"memo": "subject"}, "inputs": {}, "confirmations": {}});
        let extensions = json!({V2_EXTENSION_SLOT: {"action": {"review": review}}});
        let mut action = envelope("desk.review.action", &json!({"extensions": extensions}));
        if let Some(action) = action.as_object_mut() {
            action.insert("kind".to_owned(), json!("action"));
        }
        documents.push(action);
    }
    documents
}

fn model(edition: Edition) -> Outcome<Model> {
    let documents = artifacts(edition);
    let interfaces = documents
        .iter()
        .filter_map(|document| document.pointer("/payload/interface"))
        .map(|interface| serde_json::from_value::<InterfaceDef>(interface.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let snapshot = ModelDefinitionSnapshot {
        object_types: serde_json::from_value::<Vec<ObjectTypeDef>>(json!(object_types(
            edition.added
        )))?,
        property_types: Vec::new(),
        interfaces,
        binding_indexes: Vec::new(),
        law_artifacts: Vec::new(),
        setting_artifacts: Vec::new(),
        membership: None,
        derived_aggregates: Vec::new(),
        reversals: Vec::new(),
    };
    let documents = serde_json::from_value::<Vec<ArtifactEnvelope>>(json!(documents))?;
    let stated = StatedMarkings::of_artifacts(&documents)?;
    Ok(Model::from_snapshot(&snapshot, &stated)?)
}

fn reader(store: &HostStore, shown: [bool; 2]) -> Outcome<(CallerAuthority, Vec<String>)> {
    let mut clearance = ClassificationLabel::default();
    let mut reveals = Vec::new();
    for (id, _) in MARKS.into_iter().zip(shown).filter(|(_, shown)| *shown) {
        let marking = serde_json::from_value::<MarkingIr>(marking(id))?;
        clearance = clearance.join(&ClassificationLabel::from_marking(&marking));
        reveals.push(id.to_owned());
    }
    let authority = store.issue_caller_authority(AuthorityGrants {
        principal: "reader".to_owned(),
        clearance,
        reveals: reveals.clone(),
        roles: BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([SCOPE.to_owned()]))]),
        declassifications: BTreeSet::new(),
    });
    Ok((authority, reveals))
}

struct Desk {
    path: PathBuf,
    store: Option<HostStore>,
    beside: Option<(SnapshotSource, [HostStore; 2])>,
    both: bool,
    edition: Edition,
    clock: u64,
    last: Option<CommitBatch>,
    accents: bool,
    scope: &'static str,
}

impl Desk {
    fn options() -> StoreOptions {
        StoreOptions {
            checkpoint_key: Some(CheckpointKey::from_bytes([7_u8; 32])),
            ..StoreOptions::default()
        }
    }

    fn unbound(path: &Path, accents: bool) -> Outcome<Self> {
        let mut desk = Self {
            path: path.to_owned(),
            store: Some(HostStore::open(
                path,
                model(Edition::default())?,
                Self::options(),
            )?),
            beside: None,
            both: true,
            edition: Edition::default(),
            clock: 1,
            last: None,
            accents,
            scope: SCOPE,
        };
        desk.read_beside()?;
        Ok(desk)
    }

    fn open(path: &Path, accents: bool) -> Outcome<Self> {
        let mut desk = Self::unbound(path, accents)?;
        desk.install()?;
        let fields = ["first", "second"].map(|name| (name.to_owned(), RuntimeValue::from("x")));
        let source = put_row(SOURCE, "source".to_owned(), BTreeMap::from(fields));
        let seeds = (0..SEEDED)
            .map(|record| desk.record(record, "seed"))
            .collect();
        for rows in [vec![source], seeds] {
            let batch = desk.batch(rows);
            let _written = desk.store()?.commit(&batch)?;
        }
        Ok(desk)
    }

    fn store(&mut self) -> Outcome<&mut HostStore> {
        self.store
            .as_mut()
            .ok_or_else(|| "the store is closed".into())
    }

    fn read_beside(&mut self) -> Outcome<()> {
        let source = self
            .store()?
            .snapshots()
            .ok_or("no reads beside the saves")?;
        let readers = [source.connect()?, source.connect()?];
        self.beside = Some((source, readers));
        Ok(())
    }

    fn close(&mut self) {
        drop(self.beside.take());
        drop(self.store.take());
    }

    fn kind(record: usize) -> &'static str {
        if record.checked_rem(3) == Some(0) {
            MEMO
        } else {
            PAPER
        }
    }

    fn id(&self, record: usize) -> String {
        record_id(record, self.accents)
    }

    fn record(&self, record: usize, body: &str) -> FactWriteRow {
        let key = self.id(record);
        let written = if self.accents { "e\u{301}" } else { "" };
        let [code, text] = [key.as_str(), body].map(|text| format!("{text}{written}"));
        let fields = [("code", code), ("body", text)];
        let values =
            fields.map(|(name, value)| (name.to_owned(), RuntimeValue::from(value.as_str())));
        let values = values.into_iter().chain(measures(body)).collect();
        put_row(Self::kind(record), key, values)
    }

    fn batch(&mut self, writes: Vec<FactWriteRow>) -> CommitBatch {
        self.clock = self.clock.saturating_add(1);
        let mut batch = writes_batch(self.scope, self.clock, writes);
        batch.idempotency_key = Some(format!("write-{}", self.clock));
        batch
    }

    fn install(&mut self) -> Outcome<()> {
        let canonical =
            RuntimeValue::from_json(json!(artifacts(self.edition)))?.canonical_json()?;
        self.clock = self.clock.saturating_add(1);
        let input = install_input(
            String::from_utf8(canonical)?,
            format!("receipt-{}", self.clock),
            json!({}),
            self.clock,
        );
        let candidate = model(self.edition)?;
        let scope = self.scope;
        let store = self.store()?;
        let live = store.read().active_definitions_version()?;
        let _installed =
            store.install_definitions(candidate, input, Some(live.unwrap_or_default()), scope)?;
        Ok(())
    }

    fn reopen(&mut self) -> Outcome<()> {
        self.close();
        self.store = Some(HostStore::open(
            &self.path,
            model(self.edition)?,
            Self::options(),
        )?);
        self.read_beside()
    }

    fn was_deleted(&mut self, record: usize) -> Outcome<bool> {
        let key = self.id(record);
        let reader = self.store()?.read();
        Ok(reader.version(MAIN_WORLD, PAPER, &key)? > 0
            && reader.object(MAIN_WORLD, PAPER, &key)?.is_none())
    }

    fn drawn_write(&mut self, tc: &TestCase) -> Outcome<CommitBatch> {
        let mut rows = BTreeMap::new();
        for _ in 0..draw(tc, 1..5_usize) {
            let mut record = draw(tc, 0..RECORDS);
            while self.scope == ALIKE_SCOPE && self.was_deleted(record)? {
                record = record.saturating_add(1).checked_rem(RECORDS).ok_or("one")?;
            }
            let key = self.id(record);
            let live = self.store()?.read().version(MAIN_WORLD, PAPER, &key)? > 0;
            let row = if live && draw(tc, 0..3_u8) == 0 {
                delete_row(Self::kind(record), key)
            } else {
                self.record(record, &draw(tc, "[a-z]{1,4}"))
            };
            rows.insert(record, row);
        }
        let set = draw(tc, 0..RECORDS);
        let key = self.id(set);
        let live = self.store()?.read().version(MAIN_WORLD, PAPER, &key)? > 0;
        let sets =
            live && !rows.contains_key(&set) && !self.was_deleted(set)? && draw(tc, 0..2_u8) == 0;
        let mut batch = self.batch(rows.into_values().collect());
        if sets {
            batch.facts.push(FactChange::Set {
                object_type: ObjectTypeName(Self::kind(set).to_owned()),
                key,
                property: PropertyId("hours".to_owned()),
                value: RuntimeValue::from(draw(tc, 0..1_000_i64)),
            });
        }
        let read = (0..MARKS.len())
            .filter(|_| draw(tc, 0..3_u8) == 0)
            .filter_map(|mark| ["first", "second"].get(mark))
            .map(|property| (*property).to_owned())
            .collect::<Vec<_>>();
        if !read.is_empty() {
            let source = FactExpectation {
                key: FactKey::new(SOURCE, "source"),
                expected: FactVersion(1),
            };
            batch.marking_property_reads = vec![(source, read)];
        }
        Ok(batch)
    }

    fn write(&mut self, tc: &TestCase) -> Outcome<()> {
        let batch = self.drawn_write(tc)?;
        let written = self.store()?.commit(&batch)?;
        assert!(matches!(written, CommitOutcome::Committed(_)));
        self.last = Some(batch);
        Ok(())
    }

    fn repeat(&mut self) -> Outcome<()> {
        if let Some(batch) = self.last.clone() {
            let repeated = self.store()?.commit(&batch)?;
            assert!(matches!(repeated, CommitOutcome::Replayed(_)));
        }
        Ok(())
    }

    fn stop_inside_a_write(&mut self, tc: &TestCase) -> Outcome<()> {
        let batch = self.drawn_write(tc)?;
        let points = CommitPoint::ALL;
        let stop = *points
            .get(draw(tc, 0..points.len()))
            .ok_or("commit point")?;
        let stopped = self.store()?.commit_probed(&batch, &mut |at| {
            if at == stop {
                return Err(CellError::InjectedCrash(at));
            }
            Ok(())
        });
        assert!(matches!(stopped, Err(CellError::InjectedCrash(at)) if at == stop));
        if draw(tc, 0..2_u8) == 0 {
            self.reopen()?;
        }
        self.same_as_full_count()?;
        let retried = self.store()?.commit(&batch)?;
        assert_eq!(
            matches!(retried, CommitOutcome::Replayed(_)),
            stop == CommitPoint::Committed
        );
        self.last = Some(batch);
        Ok(())
    }

    fn damage_saved(&mut self, tc: &TestCase) -> Outcome<()> {
        let change = match draw(tc, 0..5_u8) {
            0 => "DELETE FROM _norn_meta WHERE key = 'count:type:desk.Paper'",
            2 => "UPDATE _norn_meta SET value = x'ff' WHERE key LIKE 'count:%'",
            3 => "UPDATE _norn_meta SET value = CAST(x'ff' AS TEXT) WHERE key LIKE 'count:%'",
            1 => "UPDATE _norn_meta SET value = replace(value, '1', '2') WHERE key LIKE 'count:%'",
            _ => "DELETE FROM _norn_meta WHERE key = 'count:head'",
        };
        self.close();
        NativeEngine::open(&self.path, Self::options())?.execute_batch(change)?;
        self.reopen()
    }

    fn damage_markings(&mut self, tc: &TestCase) -> Outcome<BTreeSet<usize>> {
        let other = NativeEngine::open(&self.path, Self::options())?;
        let mut damaged = BTreeSet::new();
        for _ in 0..draw(tc, 1..6_usize) {
            let change = DAMAGE
                .get(draw(tc, 0..DAMAGE.len()))
                .ok_or("marking damage")?;
            let record = draw(tc, 0..RECORDS);
            other.execute(change, &[SqlValue::from(self.id(record))])?;
            damaged.insert(record);
        }
        Ok(damaged)
    }

    fn forget_saved_counts(&self) -> Outcome<()> {
        NativeEngine::open(&self.path, Self::options())?
            .execute_batch("DELETE FROM _norn_meta WHERE key = 'count:head'")?;
        Ok(())
    }

    fn marked_records(&self, records: &BTreeSet<usize>) -> Outcome<Vec<CurrentRecord>> {
        let other = NativeEngine::open(&self.path, Self::options())?;
        let sql = format!(
            r#"SELECT v.version, {} FROM "{VERSIONS}" AS v
            LEFT JOIN "{MARKING_SNAPSHOT}" AS s ON s.world = v.world
                AND s.object_type = ?2 AND s.id = v.id AND s.is_current = 1
            {}
            WHERE v.world = ?1 AND v.root_type = ?3 AND v.id = ?4 AND v.version > 0"#,
            HEADER_COLUMNS.join(", "),
            joined(["v.world", "v.root_type", "v.id", "v.version"])
        );
        let mut found = Vec::new();
        for record in records {
            let id = self.id(*record);
            let object_type = Self::kind(*record).to_owned();
            let asked = [MAIN_WORLD, &object_type, PAPER, &id].map(SqlValue::from);
            let rows = other.query(&sql, &asked)?;
            let [row] = rows.as_slice() else {
                continue;
            };
            let Some((SqlValue::Integer(version), header)) = row.split_first() else {
                return Err("the record version".into());
            };
            found.push(CurrentRecord {
                version: *version,
                header: header.to_vec(),
                object_type,
                id,
            });
        }
        Ok(found)
    }

    fn change_definitions(&mut self, change: Change) -> Outcome<()> {
        match change {
            Change::AddField => {
                self.edition.added = self.edition.added.saturating_add(ADDED_FIELDS);
            }
            Change::MarkCode => self.edition.marks_code = true,
            Change::MarkInterface => self.edition.marks_interface = true,
            Change::ReviewMemo => self.edition.reviews_memo = true,
        }
        self.install()
    }

    fn release_code(&mut self, tc: &TestCase) -> Outcome<()> {
        let papers = self
            .store()?
            .read()
            .list_after(MAIN_WORLD, PAPER, None, 1_000)?;
        let Some(paper) = papers.get(draw(tc, 0..papers.len().max(1))) else {
            return Ok(());
        };
        let held = self
            .store()?
            .read()
            .effective_markings(MAIN_WORLD, &paper.object_type, &paper.id, None)?
            .and_then(|mut markings| markings.remove("code"))
            .unwrap_or_default();
        if held.is_empty() {
            return Ok(());
        }
        let release = MarkingDeclassification {
            object_type: paper.object_type.clone(),
            key: paper.id.clone(),
            property: "code".to_owned(),
            expected_version: paper.version,
            markings: held,
            actor: "officer".to_owned(),
            reason: "approved".to_owned(),
        };
        let mut batch = self.batch(Vec::new());
        batch.events = vec![release.ledger_event()?];
        batch.marking_declassifications = vec![release];
        let written = self.store()?.commit(&batch)?;
        assert!(matches!(written, CommitOutcome::Committed(_)));
        self.last = Some(batch);
        Ok(())
    }

    fn count_some(&mut self, tc: &TestCase) -> Outcome<()> {
        super::kept_tallies::drawn_fill(self.store()?, tc)?;
        for _ in 0..draw(tc, 1..4_usize) {
            let _step = self.drawn_turn(tc)??;
        }
        Ok(())
    }

    fn drawn_turn(&mut self, tc: &TestCase) -> Outcome<Result<ProofStep, CellError>> {
        let costs = match draw(tc, 0..3_u8) {
            0 => [(); 4].map(|()| draw(tc, 0..2_u64)),
            1 => [(); 4].map(|()| draw(tc, 0..8_u64)),
            _ => [(); 4].map(|()| draw(tc, 0..60_u64)),
        };
        self.turn(Duration::from_millis(draw(tc, 0..400_u64)), costs)
    }

    fn turn(&mut self, waited: Duration, costs: [u64; 4]) -> Outcome<Result<ProofStep, CellError>> {
        let now = self.clock;
        let store = self.store()?;
        let spent = Cell::new(Duration::ZERO);
        let costs = std::cell::RefCell::new(costs.iter().cycle());
        let clock = || {
            let cost = costs.borrow_mut().next().copied().unwrap_or_default();
            spent.replace(spent.get().saturating_add(Duration::from_millis(cost)))
        };
        Ok(take_turn(waited, clock, |spent| {
            store.prove_next_records(now, spent)
        }))
    }

    fn finish_counting(&mut self) -> Outcome<()> {
        super::kept_tallies::fill(self.store()?)?;
        let now = self.clock;
        let store = self.store()?;
        for _ in 0..STEPS_TO_FINISH {
            let done = store.prove_next_records(now, &|| Duration::ZERO)?;
            if done == Portion::Last(ProofStep::Rested) {
                return Ok(());
            }
        }
        Err("the count did not finish".into())
    }

    fn count_all(&mut self) -> Outcome<()> {
        let now = self.clock;
        let store = self.store()?;
        for _ in 0..STEPS_TO_FINISH {
            if !matches!(store.count_next_records(now)?, Some(ProofStep::More)) {
                return Ok(());
            }
        }
        Err("the count did not finish".into())
    }

    fn total(&mut self, object_type: &str) -> Outcome<TotalState> {
        self.total_for([false, false], object_type)
    }

    fn total_for(&mut self, shown: [bool; 2], object_type: &str) -> Outcome<TotalState> {
        let store = self.store()?;
        let (authority, reveals) = reader(store, shown)?;
        Ok(
            store.kept_total(&authority, &reveals, object_type, |_: &str, _: &str| {
                (true, true)
            })?,
        )
    }

    fn listed_without(&mut self, shown: [bool; 2], key: &str) -> Outcome<u64> {
        let store = self.store()?;
        let mut rows = store.read().list_after(MAIN_WORLD, PAPER, None, 1_000)?;
        rows.retain(|row| row.id != key);
        let (authority, reveals) = reader(store, shown)?;
        let listed = store
            .classified_for_read(&authority, &reveals, &rows.iter().collect::<Vec<_>>())?
            .iter()
            .filter(|row| row.markings.is_some() && !row.held)
            .count();
        Ok(u64::try_from(listed)?)
    }

    fn save_record(&mut self, record: usize, body: &str, read: &[&str]) -> Outcome<()> {
        let row = self.record(record, body);
        let mut batch = self.batch(vec![row]);
        if !read.is_empty() {
            let source = FactExpectation {
                key: FactKey::new(SOURCE, "source"),
                expected: FactVersion(1),
            };
            let read = read.iter().map(|property| (*property).to_owned()).collect();
            batch.marking_property_reads = vec![(source, read)];
        }
        let written = self.store()?.commit(&batch)?;
        assert!(matches!(written, CommitOutcome::Committed(_)));
        Ok(())
    }

    fn write_too_fine(&mut self, tc: &TestCase) -> Outcome<()> {
        let record = draw(tc, 0..RECORDS);
        let read: [&[&str]; 3] = [&[], &["first"], &["first", "second"]];
        let read = read.get(draw(tc, 0..read.len())).ok_or("read")?;
        self.save_record(record, TOO_FINE, read)?;
        let _counted = self.same_as_full_count()?;
        self.save_record(record, "seed", &[])
    }

    fn write_beside_an_older_snapshot(&mut self, tc: &TestCase) -> Outcome<()> {
        self.finish_counting()?;
        let (source, mut readers) = self.beside.take().ok_or("no reads beside the saves")?;
        let [older, newer] = &mut readers;
        let _definitions = source.begin(older, Duration::from_secs(600))?;
        let before = Self::saved_by(older)?;
        let asked_early = draw(tc, 0..2_u8) == 0;
        if asked_early {
            Self::tallied_as(older, &before, true)?;
        }
        self.write(tc)?;
        Self::tallied_as(older, &before, false)?;
        let _definitions = source.begin(newer, Duration::from_secs(600))?;
        let after = Self::saved_by(newer)?;
        Self::tallied_as(newer, &after, true)?;
        Self::tallied_as(older, &before, false)?;
        assert!(older.end_snapshot() && newer.end_snapshot());
        self.beside = Some((source, readers));
        Ok(())
    }

    fn saved_by(store: &HostStore) -> Outcome<Vec<(&'static str, Vec<ObjectRecord>)>> {
        TYPES
            .iter()
            .map(|object_type| {
                let rows = store
                    .read()
                    .list_after(MAIN_WORLD, object_type, None, 1_000)?;
                Ok((*object_type, rows))
            })
            .collect()
    }

    fn tallied_as(
        store: &HostStore,
        saved: &[(&'static str, Vec<ObjectRecord>)],
        kept: bool,
    ) -> Outcome<()> {
        let authority = store.issue_caller_authority(AuthorityGrants {
            principal: "reader".to_owned(),
            clearance: ClassificationLabel::default(),
            reveals: Vec::new(),
            roles: BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([SCOPE.to_owned()]))]),
            declassifications: BTreeSet::new(),
        });
        let nothing: &[String] = &[];
        let asked = (&authority, nothing);
        let shown = super::kept_tallies::kept_plans(store, asked)?;
        assert_eq!(shown.iter().any(|shown| *shown), kept);
        let _rows = super::kept_tallies::same_as_full_scan(store, asked, &[], saved)?;
        Ok(())
    }

    fn edit_from_outside(&mut self, tc: &TestCase) -> Outcome<()> {
        self.finish_counting()?;
        let (while_the_writer_reads, writer_first) = draw(tc, (0..2_u8, 0..2_u8));
        let while_the_writer_reads = while_the_writer_reads == 0;
        let store = self.store.as_ref().ok_or("the store is closed")?;
        let (source, [reader, _]) = self.beside.as_mut().ok_or("no reads beside the saves")?;
        let _definitions = source.begin(reader, Duration::from_secs(600))?;
        let before = Self::saved_by(reader)?;
        assert!(matches!(reader.kept_groups(PAPER)?, KeptGroups::Ready(_)));
        Self::tallied_as(reader, &before, true)?;
        assert!(reader.end_snapshot());
        let edit = || edited(&self.path);
        if while_the_writer_reads {
            store.conn.read_snapshot(|| {
                if writer_first == 0 {
                    let _started = store.read().head_commit_seq()?;
                }
                edit()?;
                let _definitions = source.begin(reader, Duration::from_secs(600))?;
                let named = store.conn.read_cache_revision()?;
                assert_eq!(
                    store.conn.read_cache_revision()?,
                    named,
                    "one read, two names"
                );
                let _wanted = store.wants_tally_plans()?;
                store.kept_groups(PAPER).map(drop)
            })?;
        } else {
            edit()?;
            if writer_first == 0 {
                Self::tallied_as(store, &before, false)?;
                assert!(matches!(store.kept_groups(PAPER)?, KeptGroups::Counting));
            }
            let _definitions = source.begin(reader, Duration::from_secs(600))?;
        }
        assert!(
            matches!(reader.kept_groups(PAPER)?, KeptGroups::Counting),
            "a total from before the edit is told after it"
        );
        Self::tallied_as(reader, &before, false)?;
        assert!(reader.end_snapshot());
        Ok(())
    }

    fn edit_unnoticed_by_the_reader(&mut self, tc: &TestCase) -> Outcome<()> {
        self.finish_counting()?;
        let (source, [mut open, other]) = self.beside.take().ok_or("no reads beside the saves")?;
        let _definitions = source.begin(&mut open, Duration::from_secs(600))?;
        assert!(matches!(open.kept_groups(PAPER)?, KeptGroups::Ready(_)));
        assert!(open.end_snapshot());
        edited(&self.path)?;
        let saved_too = draw(tc, 0..2_u8) == 0;
        if saved_too {
            self.write(tc)?;
        }
        assert!(matches!(
            self.store()?.kept_groups(PAPER)?,
            KeptGroups::Counting
        ));
        let mut fresh = source.connect()?;
        for reader in [&mut fresh, &mut open] {
            let _definitions = source.begin(reader, Duration::from_secs(600))?;
            assert!(
                matches!(reader.kept_groups(PAPER)?, KeptGroups::Counting),
                "a total from before the edit is told after the writer noticed it, saved too: {saved_too}"
            );
            let saved = Self::saved_by(reader)?;
            Self::tallied_as(reader, &saved, false)?;
            assert!(reader.end_snapshot());
        }
        self.beside = Some((source, [open, other]));
        Ok(())
    }

    fn same_as_full_count(&mut self) -> Outcome<usize> {
        let markings = MARKS
            .map(|id| serde_json::from_value::<MarkingIr>(marking(id)))
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let store = self.store.as_ref().ok_or("the store is closed")?;
        let (source, readers) = self.beside.as_mut().ok_or("no reads beside the saves")?;
        let asked = if self.both { readers.len() } else { 1 };
        let beside = readers.get_mut(..asked).ok_or("reader")?;
        let number = |store: &HostStore| -> Outcome<u64> {
            let (_, opened) = store.conn.read_cache_revision()?.ok_or("no number")?;
            Ok(opened)
        };
        let mut current = Vec::new();
        for _ in 0..2 {
            for reader in &mut *beside {
                let _definitions = source.begin(reader, Duration::from_secs(600))?;
            }
            let now = number(store)?;
            current = beside
                .iter()
                .map(|reader| Ok(number(reader)? == now))
                .collect::<Outcome<Vec<_>>>()?;
            if current.last() == Some(&true) {
                break;
            }
            assert!(beside.iter().all(HostStore::end_snapshot));
        }
        assert_eq!(current.last(), Some(&true), "no read has the newest number");
        let mut saved = Vec::new();
        for object_type in TYPES {
            let rows = store
                .read()
                .list_after(MAIN_WORLD, object_type, None, 1_000)?;
            saved.push((object_type, rows));
        }
        let mut counted = 0_usize;
        for shown in SHOWN {
            let cleared = markings
                .iter()
                .zip(shown)
                .filter(|(_, shown)| *shown)
                .map(|(marking, _)| marking)
                .collect::<Vec<_>>();
            let clearance = cleared
                .iter()
                .fold(ClassificationLabel::default(), |label, marking| {
                    label.join(&ClassificationLabel::from_marking(marking))
                });
            let reveals = cleared
                .iter()
                .map(|marking| marking.id.as_str().to_owned())
                .collect::<Vec<_>>();
            for scope in READER_SCOPES {
                let roles =
                    BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([scope.to_owned()]))]);
                let allowed = |store: &HostStore| {
                    store.issue_caller_authority(AuthorityGrants {
                        principal: "reader".to_owned(),
                        clearance: clearance.clone(),
                        reveals: reveals.clone(),
                        roles: roles.clone(),
                        declassifications: BTreeSet::new(),
                    })
                };
                let authority = allowed(store);
                let asking = beside
                    .iter()
                    .zip(&current)
                    .map(|(reader, current)| (reader, allowed(reader), *current))
                    .collect::<Vec<_>>();
                let mut read = if scope == SCOPE {
                    super::kept_tallies::same_as_full_scan(
                        store,
                        (&authority, &reveals),
                        &asking,
                        &saved,
                    )?
                } else {
                    BTreeMap::new()
                };
                for (object_type, rows) in &saved {
                    let rows = rows.iter().collect::<Vec<_>>();
                    let mut classified = read.remove(object_type);
                    for hidden in [None, Some(MEMO), Some(PAPER)] {
                        let reads = |name: &str, _: &str| (hidden != Some(name), true);
                        let kept = store.kept_total(&authority, &reveals, object_type, reads)?;
                        let mut told = vec![kept];
                        for (reader, authority, current) in &asking {
                            let total =
                                reader.kept_total(authority, &reveals, object_type, reads)?;
                            assert!(
                                total != TotalState::Counting
                                    || kept == TotalState::Counting
                                    || !current,
                                "beside the saves: {object_type} {scope}"
                            );
                            told.push(total);
                        }
                        if told.iter().all(|total| *total == TotalState::Counting) {
                            continue;
                        }
                        counted = counted.saturating_add(usize::from(kept != TotalState::Counting));
                        if classified.is_none() {
                            classified =
                                Some(store.classified_for_read(&authority, &reveals, &rows)?);
                        }
                        let mut full = KeptTotal {
                            listed: 0,
                            held: 0,
                            marked: false,
                        };
                        for row in classified.iter().flatten() {
                            let (counts, values) =
                                reads(&row.record.object_type, &row.record.scope);
                            let Some(markings) = &row.markings else {
                                continue;
                            };
                            if row.held && values {
                                full.held = full.held.saturating_add(1);
                            } else if !row.held && counts {
                                full.listed = full.listed.saturating_add(1);
                            } else {
                                continue;
                            }
                            full.marked |= !markings.deciding().is_empty();
                        }
                        let full = TotalState::Counted(full);
                        for total in told.iter().filter(|told| **told != TotalState::Counting) {
                            assert_eq!(
                                *total, full,
                                "{object_type} {scope} {reveals:?} {hidden:?}"
                            );
                        }
                    }
                }
            }
        }
        assert!(beside.iter().all(HostStore::end_snapshot));
        Ok(counted)
    }
}

fn edited(path: &Path) -> Result<(), CellError> {
    NativeEngine::open(path, Desk::options())?.execute_batch(
        "INSERT INTO _norn_meta (key, value) VALUES ('outside', 'x');
        DELETE FROM _norn_meta WHERE key = 'outside'",
    )
}

fn kept_totals_equal_a_full_count(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"), draw(tc, 0..2_u8) == 0)?;
    if draw(tc, 0..4_u8) != 0 {
        desk.finish_counting()?;
    }
    for _ in 0..draw(tc, 4..16_usize) {
        match draw(tc, 0..16_u8) {
            0 => desk.repeat()?,
            1 => desk.stop_inside_a_write(tc)?,
            2 => desk.reopen()?,
            3 => desk.damage_saved(tc)?,
            4 => {
                let change = CHANGES.get(draw(tc, 0..CHANGES.len())).ok_or("change")?;
                desk.change_definitions(*change)?;
            }
            5 => desk.count_some(tc)?,
            6 => desk.finish_counting()?,
            7 | 8 => desk.release_code(tc)?,
            9 => desk.write_too_fine(tc)?,
            10 => desk.write_beside_an_older_snapshot(tc)?,
            11 => desk.edit_unnoticed_by_the_reader(tc)?,
            14 | 15 => desk.edit_from_outside(tc)?,
            _ => desk.write(tc)?,
        }
        desk.both = draw(tc, 0..2_u8) == 0;
        let _counted = desk.same_as_full_count()?;
    }
    desk.finish_counting()?;
    if draw(tc, 0..2_u8) == 0 {
        desk.repeat()?;
        desk.write(tc)?;
        assert!(super::kept_tallies::is_filled(desk.store()?)?);
        let _counted = desk.same_as_full_count()?;
        desk.finish_counting()?;
    }
    assert_eq!(desk.store()?.next_turn(), None);
    edited(&desk.path)?;
    assert!(desk.store()?.wants_tally_plans()?);
    assert!(desk.store()?.next_turn().is_some());
    desk.finish_counting()?;
    desk.both = true;
    let questions = SHOWN
        .len()
        .saturating_mul(READER_SCOPES.len())
        .saturating_mul(3)
        .saturating_mul(TYPES.len());
    assert_eq!(desk.same_as_full_count()?, questions);
    desk.write(tc)?;
    desk.reopen()?;
    assert_eq!(desk.same_as_full_count()?, questions);
    for change in CHANGES {
        desk.change_definitions(change)?;
        let _counted = desk.same_as_full_count()?;
        desk.finish_counting()?;
        assert_eq!(desk.same_as_full_count()?, questions);
        desk.release_code(tc)?;
        assert_eq!(desk.same_as_full_count()?, questions);
    }
    let damaged = desk.damage_markings(tc)?;
    if draw(tc, 0..3_u8) == 0 {
        desk.clock = desk.clock.saturating_add(OVER_A_DAY_MS);
    } else {
        desk.forget_saved_counts()?;
        assert_eq!(desk.same_as_full_count()?, 0);
    }
    desk.finish_counting()?;
    assert_eq!(desk.same_as_full_count()?, questions);
    for record in damaged {
        for body in ["again", "seed"] {
            let _refused = desk.save_record(record, body, &[]).is_err();
            assert!(super::kept_tallies::is_filled(desk.store()?)?);
        }
    }
    let _counted = desk.same_as_full_count()?;
    Ok(())
}

fn totals_in_scopes_written_alike(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::unbound(&folder.path().join("cell.sqlite"), false)?;
    let unbound = draw(tc, 3..9_usize);
    for round in 0..unbound.saturating_add(draw(tc, 2..5_usize)) {
        if round <= unbound {
            desk.scope = *[SCOPE, SCOPE, ALIKE_SCOPE]
                .get(round)
                .or_else(|| READER_SCOPES.get(draw(tc, 0..READER_SCOPES.len())))
                .ok_or("scope")?;
        }
        if round == unbound {
            desk.install()?;
        }
        let odd = usize::from(desk.scope == ALIKE_SCOPE);
        let records = (0..draw(tc, 1..5_usize))
            .map(|_| draw(tc, 0..20_usize).saturating_mul(2).saturating_add(odd))
            .collect::<BTreeSet<_>>();
        let rows = records
            .into_iter()
            .map(|record| desk.record(record, &draw(tc, "[a-z]{1,4}")))
            .collect();
        let batch = desk.batch(rows);
        let _written = desk.store()?.commit(&batch)?;
        let _counted = desk.same_as_full_count()?;
        if round == 0 || draw(tc, 0..3_u8) != 0 {
            desk.count_all()?;
            let _counted = desk.same_as_full_count()?;
        }
        if round == 2 || draw(tc, 0..2_u8) == 0 {
            desk.reopen()?;
            let _counted = desk.same_as_full_count()?;
        }
    }
    desk.count_all()?;
    assert!(desk.same_as_full_count()? > 0);
    Ok(())
}

#[test]
fn a_kept_total_is_the_full_count_in_scopes_written_alike() {
    assert_hegel(24, |tc| {
        totals_in_scopes_written_alike(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

fn markings_read_together_equal_markings_read_alone(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"), draw(tc, 0..2_u8) == 0)?;
    for _ in 0..draw(tc, 1..8_usize) {
        match draw(tc, 0..5_u8) {
            0 => {
                let change = CHANGES.get(draw(tc, 0..CHANGES.len())).ok_or("change")?;
                desk.change_definitions(*change)?;
            }
            1 => desk.release_code(tc)?,
            _ => desk.write(tc)?,
        }
    }
    let records = if draw(tc, 0..4_u8) == 0 {
        (0..RECORDS).collect::<BTreeSet<_>>()
    } else {
        (0..draw(tc, 1..40_usize))
            .map(|_| draw(tc, 0..RECORDS))
            .collect()
    };
    let other = NativeEngine::open(&desk.path, Desk::options())?;
    for record in &records {
        let damage = match draw(tc, 0..16_usize) {
            0 => Some(&UNREADABLE),
            drawn => DAMAGE.get(drawn.saturating_sub(1)),
        };
        if let Some(damage) = damage {
            other.execute(damage, &[SqlValue::from(desk.id(*record))])?;
        }
    }
    let mut asked = desk.marked_records(&records)?;
    if draw(tc, 0..2_u8) == 0 {
        asked.reverse();
    }
    let budgets = [None, Some(0), Some(draw(tc, 100..12_000_usize))];
    let reader = desk.store()?.read();
    let mut alone = Vec::with_capacity(asked.len());
    for record in &asked {
        let point = reader.joined_markings(MAIN_WORLD, &record.object_type, &record.id, None);
        let batch = reader.joined_current_markings(std::slice::from_ref(record));
        let point = point.ok();
        assert_eq!(batch.ok(), point.clone().map(|read| vec![read]));
        alone.push(point);
    }
    let together = |asked: &[CurrentRecord], alone: &[Option<_>]| {
        let expected = alone.iter().cloned().collect::<Option<Vec<_>>>();
        for evidence_bytes in budgets {
            let budget = BatchBudgets {
                evidence_bytes,
                ..BatchBudgets::default()
            };
            let (read, _, statements) =
                with_batch_budgets_charged(budget, || reader.joined_current_markings(asked));
            assert_eq!(read.ok(), expected, "{evidence_bytes:?}");
            let limit = evidence_bytes.unwrap_or(RECORD_READ_EVIDENCE_BYTES);
            assert!(statements.max_bytes <= limit, "{statements:?} {limit}");
        }
    };
    together(&asked, &alone);
    let mut readable = alone.iter().map(Option::is_some);
    asked.retain(|_| readable.next() == Some(true));
    alone.retain(Option::is_some);
    together(&asked, &alone);
    Ok(())
}

#[test]
fn markings_read_for_many_records_are_those_read_for_each_one() {
    assert_hegel(24, |tc| {
        markings_read_together_equal_markings_read_alone(&tc)
            .unwrap_or_else(|error| panic!("{error}"));
    });
}

#[test]
fn a_kept_total_is_the_full_count_for_every_reader_after_every_change() {
    assert_hegel(24, |tc| {
        kept_totals_equal_a_full_count(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

fn a_failed_fill_starts_from_nothing(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"), false)?;
    super::kept_tallies::fill_some(desk.store()?, draw(tc, 0..4_usize))?;
    for _ in 0..draw(tc, 1..3_usize) {
        let store = desk.store()?;
        assert!(with_failed_fill(|| store.fill_next_tallies())?);
    }
    let fresh = draw(tc, SEEDED.saturating_add(1)..RECORDS);
    desk.save_record(fresh, "seed", &[])?;
    let _counted = desk.same_as_full_count()?;
    super::kept_tallies::fill_some(desk.store()?, draw(tc, 0..4_usize))?;
    for _ in 0..draw(tc, 1..4_usize) {
        let end = draw(tc, 1..5_usize).saturating_mul(50);
        let record = end.saturating_sub(draw(tc, 0..2_usize));
        desk.save_record(record, &draw(tc, "[a-z]{1,4}"), &[])?;
    }
    desk.write(tc)?;
    let _counted = desk.same_as_full_count()?;
    super::kept_tallies::fill(desk.store()?)?;
    let _counted = desk.same_as_full_count()?;
    desk.reopen()?;
    super::kept_tallies::fill_some(desk.store()?, 0)?;
    desk.save_record(fresh.saturating_sub(1), "seed", &[])?;
    super::kept_tallies::fill(desk.store()?)?;
    let _counted = desk.same_as_full_count()?;
    Ok(())
}

#[test]
fn a_kept_sum_starts_from_nothing_after_a_failed_fill() {
    assert_hegel(12, |tc| {
        a_failed_fill_starts_from_nothing(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

fn an_unreadable_marking_ends_the_count_of_its_own_type(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"), false)?;
    if draw(tc, 0..2_u8) == 0 {
        let change = CHANGES.get(draw(tc, 0..CHANGES.len())).ok_or("change")?;
        desk.change_definitions(*change)?;
    }
    desk.count_all()?;
    let saved = (draw(tc, 0..2_u8) == 0).then(|| draw(tc, 0..SEEDED));
    if let Some(record) = saved {
        desk.save_record(record, "again", &[])?;
    }
    let unreadable = draw(tc, 0..SEEDED);
    let key = desk.id(unreadable);
    for object_type in TYPES {
        assert!(matches!(desk.total(object_type)?, TotalState::Counted(_)));
    }
    let source = desk.total(SOURCE)?;
    let mut extra = Vec::new();
    for shown in SHOWN {
        let TotalState::Counted(kept) = desk.total_for(shown, PAPER)? else {
            return Err("no kept total".into());
        };
        extra.push(
            kept.listed
                .saturating_sub(desk.listed_without(shown, &key)?),
        );
    }
    NativeEngine::open(&desk.path, Desk::options())?
        .execute(UNREADABLE, &[SqlValue::from(key.clone())])?;
    for object_type in TYPES {
        assert_eq!(desk.total(object_type)?, TotalState::Counting);
    }
    if draw(tc, 0..2_u8) == 0 {
        desk.clock = desk.clock.saturating_add(OVER_A_DAY_MS);
    } else {
        desk.forget_saved_counts()?;
        loop {
            for object_type in TYPES {
                assert_eq!(desk.total(object_type)?, TotalState::Counting);
            }
            let now = desk.clock;
            let step = desk.store()?.count_next_records(now)?;
            if step != Some(ProofStep::More) {
                assert_eq!(step, Some(ProofStep::Counted));
                break;
            }
        }
    }
    desk.count_all()?;
    assert_eq!(desk.total(PAPER)?, TotalState::NotKept);
    assert_eq!(desk.total(MEMO)?, TotalState::NotKept);
    assert_eq!(desk.total(SOURCE)?, source);
    if draw(tc, 0..2_u8) == 0 {
        desk.save_record(draw(tc, SEEDED..RECORDS), "seed", &[])?;
    } else {
        let other = draw(tc, 0..SEEDED.saturating_sub(1));
        let other = other.saturating_add(usize::from(other >= unreadable));
        let read: [&[&str]; 3] = [&["first"], &["second"], &["first", "second"]];
        let read = read.get(draw(tc, 0..read.len())).ok_or("read")?;
        let body = if saved == Some(other) {
            "again"
        } else {
            "seed"
        };
        let [unmarked, ..] = SHOWN;
        let listed = desk.listed_without(unmarked, &key)?;
        desk.save_record(other, body, read)?;
        let edition = desk.edition;
        if !edition.marks_code && !edition.marks_interface && !edition.reviews_memo {
            let left = desk.listed_without(unmarked, &key)?;
            assert_eq!(left.checked_add(1), Some(listed));
        }
    }
    desk.reopen()?;
    for (shown, extra) in SHOWN.into_iter().zip(extra) {
        if let TotalState::Counted(kept) = desk.total_for(shown, PAPER)? {
            let full = desk.listed_without(shown, &key)?.saturating_add(extra);
            assert_eq!(kept.listed, full, "{shown:?}");
        }
    }
    desk.count_all()?;
    assert_eq!(desk.total(PAPER)?, TotalState::NotKept);
    assert_eq!(desk.total(MEMO)?, TotalState::NotKept);
    assert_eq!(desk.total(SOURCE)?, source);
    Ok(())
}

#[test]
fn a_type_with_an_unreadable_marking_has_no_kept_total() {
    assert_hegel(24, |tc| {
        an_unreadable_marking_ends_the_count_of_its_own_type(&tc)
            .unwrap_or_else(|error| panic!("{error}"));
    });
}

fn renew(desk: &mut Desk, tc: &TestCase, few_left: bool) -> Outcome<BTreeSet<usize>> {
    let (from, until, every) = if few_left {
        (draw(tc, 0..8_usize), draw(tc, 288..296_usize), 1)
    } else {
        (
            draw(tc, 0..SEEDED),
            draw(tc, 0..RECORDS),
            draw(tc, 1..4_usize),
        )
    };
    let renewed = (from.min(until)..until)
        .step_by(every)
        .collect::<BTreeSet<_>>();
    if !renewed.is_empty() {
        let rows = renewed
            .iter()
            .map(|record| desk.record(*record, "new"))
            .collect();
        let batch = desk.batch(rows);
        let _written = desk.store()?.commit(&batch)?;
    }
    Ok(renewed)
}

fn paper_body(desk: &Desk) -> Outcome<[String; 3]> {
    let model = model(desk.edition)?;
    let papers = model.schema().object_table(PAPER).ok_or("the papers")?;
    let body = papers
        .columns
        .iter()
        .find(|column| column.property.as_str() == "body")
        .and_then(|column| column.column.as_deref())
        .ok_or("the body")?;
    Ok([papers.table.as_str(), body, ID_COLUMN].map(quote_identifier))
}

fn alter(desk: &Desk, tc: &TestCase) -> Outcome<BTreeSet<usize>> {
    let altered = (0..draw(tc, 1..40_usize))
        .map(|_| draw(tc, 0..RECORDS))
        .chain([SEEDED.saturating_sub(1)])
        .collect::<BTreeSet<_>>();
    let [papers, body, id] = paper_body(desk)?;
    let alter = format!("UPDATE {papers} SET {body} = 'altered' WHERE {id} = ?1");
    let other = NativeEngine::open(&desk.path, Desk::options())?;
    for record in &altered {
        other.execute(&alter, &[SqlValue::from(desk.id(*record))])?;
    }
    Ok(altered)
}

fn reported(error: CellError) -> Outcome<usize> {
    let CellError::InvariantViolation {
        id: "CELL-RECORD-PROOF-1",
        detail,
    } = error
    else {
        return Err(error.into());
    };
    let (records, rest) = detail.split_once(" records of ").ok_or("a count")?;
    assert!(
        rest.contains(" do not match their receipts, the first at commit "),
        "{detail}"
    );
    Ok(records.parse()?)
}

fn last_snapshot(desk: &mut Desk, record: usize) -> Outcome<Json> {
    let (root, id) = (Desk::kind(record).to_owned(), desk.id(record));
    let reader = desk.store()?.read();
    let version = i64::try_from(reader.version(MAIN_WORLD, &root, &id)?)?;
    let saved = reader
        .conn
        .query_optional(
            &at_version(),
            &[
                MAIN_WORLD.into(),
                reader.root_type(&root)?.into(),
                id.as_str().into(),
                version.into(),
            ],
            |row| reader.saved_version(row),
        )?
        .ok_or("a snapshot")?;
    Ok(serde_json::to_value(&*saved.snapshot)?)
}

fn whole(snapshot: &Json) -> SqlValue {
    SqlValue::from(json!({ "whole": snapshot }).to_string())
}

fn without_values(mut snapshot: Json) -> Outcome<(SqlValue, String)> {
    *snapshot.get_mut("values").ok_or("values")? = Json::Null;
    let (_, hash) = canonical_json_and_hash(&snapshot)?;
    Ok((whole(&snapshot), hash))
}

fn lost_rows_are_reported(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"), draw(tc, 0..2_u8) == 0)?;
    let some = |most: usize| {
        (0..draw(tc, 0..most))
            .map(|_| draw(tc, 0..SEEDED))
            .collect::<BTreeSet<_>>()
    };
    let deleted = some(20);
    let lost = some(20);
    let lost = lost.difference(&deleted).collect::<Vec<_>>();
    if !deleted.is_empty() {
        let rows = deleted
            .iter()
            .map(|record| delete_row(Desk::kind(*record), desk.id(*record)))
            .collect();
        let batch = desk.batch(rows);
        let _written = desk.store()?.commit(&batch)?;
    }
    desk.change_definitions(Change::AddField)?;
    let [papers, _, id] = paper_body(&desk)?;
    let other = NativeEngine::open(&desk.path, Desk::options())?;
    other.execute_batch("PRAGMA foreign_keys = OFF")?;
    let as_deleted = format!(
        r#"UPDATE "{FACT_VALUES}" SET place = NULL, rest = ?2 WHERE subject IN (SELECT subject FROM "{VERSIONS}" WHERE id = ?1)"#
    );
    let rewrite = format!(
        r#"UPDATE "{FACT_VALUES}" SET place = NULL, rest = ?2, hash = unhex(?3) WHERE subject IN (SELECT subject FROM "{VERSIONS}" WHERE id = ?1)"#
    );
    for record in &lost {
        let key = SqlValue::from(desk.id(**record));
        other.execute(
            &format!("DELETE FROM {papers} WHERE {id} = ?1"),
            std::slice::from_ref(&key),
        )?;
        match (draw(tc, 0..3_u8), deleted.first()) {
            (0, Some(deleted)) => {
                let snapshot = last_snapshot(&mut desk, *deleted)?;
                other.execute(&as_deleted, &[key, whole(&snapshot)])?;
            }
            (1, _) => {
                let (rest, hash) = without_values(last_snapshot(&mut desk, **record)?)?;
                other.execute(&rewrite, &[key, rest, hash.into()])?;
            }
            _ => {}
        }
    }
    for record in deleted.iter().filter(|_| draw(tc, 0..2_u8) == 0) {
        let id = desk.id(*record);
        let older = id.replace('\u{e9}', "e\u{301}");
        other.execute(
            &format!(r#"UPDATE "{VERSIONS}" SET id = ?2 WHERE id = ?1"#),
            &[id.as_str().into(), older.as_str().into()],
        )?;
    }
    let now = desk.clock;
    let store = desk.store()?;
    let mut found = 0_usize;
    for _ in 0..TURNS_TO_FINISH {
        match store.prove_next_records(now, &|| Duration::ZERO) {
            Ok(Portion::Last(ProofStep::Rested)) => break,
            Ok(_) => {}
            Err(error) => found = found.saturating_add(reported(error)?),
        }
    }
    assert!(!store.has_unproven_records());
    assert_eq!(found, lost.len(), "{lost:?} {deleted:?}");
    Ok(())
}

#[test]
fn a_record_whose_row_is_lost_is_reported_and_a_deleted_one_is_not() {
    assert_hegel(24, |tc| {
        lost_rows_are_reported(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

fn every_older_record_is_checked_once(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"), draw(tc, 0..2_u8) == 0)?;
    let change = CHANGES.get(draw(tc, 0..CHANGES.len())).ok_or("change")?;
    desk.change_definitions(*change)?;
    let few_left = draw(tc, 0..2_u8) == 0;
    let always_slow = few_left && draw(tc, 0..2_u8) == 0;
    let renewed = renew(&mut desk, tc, few_left)?;
    let mut altered = alter(&desk, tc)?;
    altered.retain(|record| *record < SEEDED || renewed.contains(record));
    let mut waiting = altered
        .difference(&renewed)
        .copied()
        .collect::<BTreeSet<_>>();
    let mut changes = draw(tc, 0..6_usize);
    let mut rested = false;
    for _ in 0..TURNS_TO_FINISH {
        let step = if always_slow {
            desk.turn(Duration::from_millis(400), [draw(tc, 21..60_u64); 4])?
        } else {
            desk.drawn_turn(tc)?
        };
        match step {
            Ok(ProofStep::Rested) => {
                rested = true;
                break;
            }
            Ok(_) => {}
            Err(error) => {
                for _ in 0..reported(error)? {
                    assert!(waiting.pop_first().is_some(), "a record reported twice");
                }
            }
        }
        if changes == 0 || draw(tc, 0..4_u8) > 0 {
            continue;
        }
        changes = changes.saturating_sub(1);
        if always_slow || draw(tc, 0..4_u8) > 0 {
            let next = waiting.first().copied().unwrap_or_default();
            let record = next.saturating_add(draw(tc, 0..20_usize)).min(RECORDS);
            desk.save_record(record, "later", &[])?;
            altered.remove(&record);
            waiting.remove(&record);
        } else {
            desk.change_definitions(Change::AddField)?;
            waiting.clone_from(&altered);
        }
    }
    assert!(rested, "the check did not finish");
    assert!(waiting.is_empty(), "not reported: {waiting:?}");
    Ok(())
}

#[test]
fn every_record_from_before_an_install_is_checked_against_its_receipt() {
    assert_hegel(24, |tc| {
        every_older_record_is_checked_once(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

fn every_older_record(other: &NativeEngine, root: &str) -> Outcome<Vec<Vec<SqlValue>>> {
    let sql = format!(
        r#"SELECT v.id, lower(hex(fv.hash)), fv.commit_seq FROM "{VERSIONS}" AS v
        JOIN "{FACT_VALUES}" AS fv ON fv.subject = v.subject AND fv.version = v.version
        WHERE v.world = ?1 AND v.root_type = ?2 AND fv.commit_seq < (
            SELECT d.commit_seq FROM "{DEFINITION_ACTIVE}" AS a
            JOIN "{DEFINITION_VERSION}" AS d ON d.version = a.version WHERE a.id = 1)
        ORDER BY v.id"#
    );
    Ok(other.query(&sql, &[MAIN_WORLD, root].map(SqlValue::from))?)
}

fn every_record(other: &NativeEngine, root: &str) -> Outcome<Vec<String>> {
    let sql =
        format!(r#"SELECT id FROM "{VERSIONS}" WHERE world = ?1 AND root_type = ?2 ORDER BY id"#);
    Ok(other
        .query(&sql, &[MAIN_WORLD, root].map(SqlValue::from))?
        .into_iter()
        .filter_map(|mut row| match row.pop() {
            Some(SqlValue::Text(id)) => Some(id),
            _ => None,
        })
        .collect())
}

fn searched_until(
    records: &[String],
    older: &BTreeSet<&str>,
    after: &str,
    script: &Script,
) -> Option<String> {
    let mut left = records.iter().filter(|id| id.as_str() > after);
    let mut found = 0_usize;
    for search in 0..4 {
        let mut last = None;
        for _ in 0..64 {
            let id = left.next()?;
            found = found.saturating_add(usize::from(older.contains(id.as_str())));
            last = Some(id.clone());
            if found == 16 {
                return last;
            }
        }
        if search == 3 || script.at(search) > QUICK {
            return last;
        }
    }
    None
}

fn plan(other: &NativeEngine, sql: &str, asked: &[SqlValue]) -> Outcome<Vec<String>> {
    Ok(other
        .query(&format!("EXPLAIN QUERY PLAN {sql}"), asked)?
        .into_iter()
        .filter_map(|mut row| match row.pop() {
            Some(SqlValue::Text(step)) => Some(step),
            _ => None,
        })
        .filter(|step| step.contains("TEMP") || step.split(' ').nth(1) == Some("f"))
        .collect())
}

fn each_fact_is_found_by_its_own_key(other: &NativeEngine, root: &str) -> Outcome<()> {
    let [world, root, start] = [MAIN_WORLD, root, ""].map(SqlValue::from);
    let search = [world.clone(), root.clone(), start, SqlValue::Integer(64)];
    let index = format!("INDEX {FACT_VALUES}/version (subject=? AND version=?)");
    assert_eq!(
        plan(other, &older_records(), &search)?,
        [format!("SEARCH f USING {index}")]
    );
    let asked = SqlValue::from(r#"[["r0001",1,1],["r0002",1,1]]"#);
    assert_eq!(
        plan(other, &older_hashes(), &[world, root, asked])?,
        [format!("SEARCH f USING {index}")]
    );
    Ok(())
}

fn no_question_reads_every_saved_version(other: &NativeEngine) -> Outcome<()> {
    let questions = [
        at_version(),
        saved_versions::at_version_in_any_root(),
        saved_versions::of_commit(),
        saved_versions::of_commit_in_any_root(),
        saved_versions::charged_through(),
        saved_versions::charged_through_in_any_root(),
        saved_versions::marking_state(),
        saved_versions::commitments(),
        saved_versions::any_of_type(),
        saved_versions::worlds(),
        saved_versions::after(),
        saved_versions::changed_since(8),
        saved_versions::any_rewritten_since(),
    ];
    for sql in questions {
        let asked = (1..=9)
            .take_while(|number| sql.contains(&format!("?{number}")))
            .map(|_number| SqlValue::Null)
            .collect::<Vec<_>>();
        for row in other.query(&format!("EXPLAIN QUERY PLAN {sql}"), &asked)? {
            let Some(SqlValue::Text(step)) = row.last() else {
                return Err("a step".into());
            };
            let reads_all = step.starts_with("SCAN") && !step.starts_with("SCAN held");
            assert!(!reads_all, "{step}: {sql}");
        }
    }
    let page = saved_versions::after();
    let asked = [MAIN_WORLD, PAPER].map(SqlValue::from);
    let asked = asked.into_iter().chain([1, 1, 1, 8].map(SqlValue::Integer));
    let steps = other.query(
        &format!("EXPLAIN QUERY PLAN {page}"),
        &asked.collect::<Vec<_>>(),
    )?;
    let index =
        format!("SEARCH r USING INDEX {FACT_VALUES}/root (root=? AND (commit_seq,subject)>(?,?))");
    let found = steps
        .iter()
        .any(|row| row.last() == Some(&SqlValue::from(index.as_str())));
    assert!(found, "{steps:?}");
    Ok(())
}

fn a_record_without_a_hash_stays_in_the_answer(
    other: &NativeEngine,
    reader: &HostReader<'_>,
    root: &str,
    start: &str,
) -> Outcome<()> {
    let sql = format!(
        r#"SELECT v.id, lower(hex(r.hash)), r.version, r.commit_seq FROM "{FACT_VALUES}" AS r
        JOIN "{VERSIONS}" AS v ON v.subject = r.subject
        WHERE v.world = ?1 AND v.root_type = ?2 ORDER BY v.id < ?3, v.id, r.version LIMIT 1"#
    );
    let rows = other.query(&sql, &[MAIN_WORLD, root, start].map(SqlValue::from))?;
    let Some(
        [
            SqlValue::Text(id),
            SqlValue::Text(hash),
            SqlValue::Integer(version),
            SqlValue::Integer(commit),
        ],
    ) = rows.first().map(Vec::as_slice)
    else {
        return Err("no stored fact".into());
    };
    let missing = if id == "r0000" { "r0001" } else { "r0000" };
    let asked = vec![
        (missing.to_owned(), 1_000, 7),
        (id.clone(), *version, *commit),
    ];
    let expected = [
        Receipted {
            id: missing.to_owned(),
            stored: None,
            commit: 7,
        },
        Receipted {
            id: id.clone(),
            stored: Some(hash.clone()),
            commit: *commit,
        },
    ];
    assert_eq!(reader.with_hashes(root, asked)?, expected);
    Ok(())
}

fn older_records_are_those_of_a_full_query(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"), draw(tc, 0..2_u8) == 0)?;
    for _ in 0..draw(tc, 1..6_usize) {
        let records = (draw(tc, 0..RECORDS)..RECORDS).step_by(draw(tc, 1..5_usize));
        let rows = match draw(tc, 0..4_u8) {
            0 => {
                let change = CHANGES.get(draw(tc, 0..CHANGES.len())).ok_or("change")?;
                desk.change_definitions(*change)?;
                continue;
            }
            1 => records
                .map(|record| {
                    let fields = ["first", "second"]
                        .map(|name| (name.to_owned(), RuntimeValue::from("again")));
                    put_row(SOURCE, desk.id(record), BTreeMap::from(fields))
                })
                .collect(),
            _ => records.map(|record| desk.record(record, "again")).collect(),
        };
        let batch = desk.batch(rows);
        let _written = desk.store()?.commit(&batch)?;
    }
    if draw(tc, 0..2_u8) == 0 {
        let change = CHANGES.get(draw(tc, 0..CHANGES.len())).ok_or("change")?;
        desk.change_definitions(*change)?;
        if draw(tc, 0..3_u8) > 0 {
            let _renewed = renew(&mut desk, tc, true)?;
        }
    }
    let other = NativeEngine::open(&desk.path, Desk::options())?;
    let remove = format!(
        r#"DELETE FROM "{FACT_VALUES}" WHERE subject IN (SELECT subject FROM "{VERSIONS}" WHERE id = ?1) AND version = (
            SELECT MAX(version) FROM "{VERSIONS}" WHERE id = ?1)"#
    );
    let shift = format!(
        r#"UPDATE "{FACT_VALUES}" SET commit_seq = ?3 + (
            SELECT d.commit_seq FROM "{DEFINITION_ACTIVE}" AS a
            JOIN "{DEFINITION_VERSION}" AS d ON d.version = a.version WHERE a.id = 1)
        WHERE subject IN (SELECT subject FROM "{VERSIONS}" WHERE id = ?1) AND version = ?2"#
    );
    for _ in 0..draw(tc, 0..40_usize) {
        let key = SqlValue::from(desk.id(draw(tc, 0..RECORDS)));
        if draw(tc, 0..4_u8) == 0 {
            other.execute(&remove, &[key])?;
        } else {
            let version = SqlValue::Integer(draw(tc, 1..4_i64));
            let distance = SqlValue::Integer(draw(tc, -1..2_i64));
            other.execute(&shift, &[key, version, distance])?;
        }
    }
    no_question_reads_every_saved_version(&other)?;
    let accents = desk.accents;
    let reader = desk.store()?.read();
    for root in [PAPER, SOURCE] {
        each_fact_is_found_by_its_own_key(&other, root)?;
        let start = record_id(draw(tc, 0..RECORDS), accents);
        a_record_without_a_hash_stays_in_the_answer(&other, &reader, root, &start)?;
        let expected = every_older_record(&other, root)?;
        let records = every_record(&other, root)?;
        let older = expected.iter().filter_map(|row| match row.first() {
            Some(SqlValue::Text(id)) => Some(id.as_str()),
            _ => None,
        });
        let older = older.collect::<BTreeSet<_>>();
        let slow = *[0, 4, 16].get(draw(tc, 0..3_usize)).ok_or("slow")?;
        let mut found = Vec::new();
        let mut after = Some(String::new());
        for _ in 0..STEPS_TO_FINISH {
            let Some(from) = after.take() else {
                break;
            };
            let script = Script::drawn(tc, slow);
            let place = Place::new(root.to_owned(), from.clone());
            let (rows, next) = reader.records_before_release(&place, &|| script.next())?;
            assert_eq!(next, searched_until(&records, &older, &from, &script));
            found.extend(rows.into_iter().map(|row| {
                vec![
                    SqlValue::Text(row.id),
                    SqlValue::from(row.stored),
                    SqlValue::Integer(row.commit),
                ]
            }));
            after = next;
        }
        assert_eq!(after, None, "the search did not finish");
        assert_eq!(found, expected);
        let commit = draw(tc, 1..1_000_i64);
        let without_hash = Receipted {
            id: record_id(draw(tc, 0..RECORDS), accents),
            stored: None,
            commit,
        };
        assert_eq!(
            reader.prove_afresh(root, &[without_hash], true, &|| QUICK)?,
            Checked::All(vec![commit])
        );
    }
    Ok(())
}

#[test]
fn a_record_check_finds_every_record_a_full_query_finds() {
    assert_hegel(24, |tc| {
        older_records_are_those_of_a_full_query(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

const LETTERS: [(&str, bool); 6] = [
    ("a", true),
    ("\u{e9}", true),
    ("e\u{301}", false),
    ("\u{c5}", true),
    ("\u{212b}", false),
    ("A\u{30a}", false),
];

fn drawn_text(tc: &TestCase) -> Outcome<(String, bool)> {
    let letters = (0..draw(tc, 1..5_usize))
        .map(|_| LETTERS.get(draw(tc, 0..LETTERS.len())).ok_or("a letter"))
        .collect::<Result<Vec<_>, _>>()?;
    let text = letters.iter().map(|(letter, _)| *letter);
    let text = text.collect::<Vec<_>>().join("-");
    Ok((text, letters.iter().all(|(_, accepted)| *accepted)))
}

fn new_ids_are_kept_as_given_or_refused(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"), false)?;
    let mut kept = BTreeSet::new();
    for _ in 0..draw(tc, 1..12_usize) {
        let (id, accepted) = drawn_text(tc)?;
        let row = if draw(tc, 0..4_u8) == 0 {
            kept.remove(&id);
            delete_row(PAPER, id.clone())
        } else {
            if accepted {
                kept.insert(id.clone());
            }
            let code = RuntimeValue::from(id.as_str());
            put_row(
                PAPER,
                id.clone(),
                BTreeMap::from([("code".to_owned(), code)]),
            )
        };
        let other = desk.record(draw(tc, 0..RECORDS), "beside");
        let batch = desk.batch(vec![other, row]);
        let store = desk.store()?;
        let before = store.read().head_commit_seq()?;
        match store.commit(&batch) {
            Ok(_) => assert!(accepted, "{id:?}"),
            Err(CellError::RecordIdForm { .. }) => {
                assert!(!accepted, "{id:?}");
                assert_eq!(store.read().head_commit_seq()?, before);
            }
            Err(error) => return Err(error.into()),
        }
    }
    let rows = desk
        .store()?
        .read()
        .list_after(MAIN_WORLD, PAPER, None, 1_000)?;
    let stored = rows.into_iter().map(|row| row.id);
    let stored = stored.filter(|id| !id.starts_with('r'));
    assert_eq!(stored.collect::<BTreeSet<_>>(), kept);
    Ok(())
}

#[test]
fn a_new_record_keeps_its_id_as_given_or_is_refused() {
    assert_hegel(24, |tc| {
        new_ids_are_kept_as_given_or_refused(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

fn keys_are_kept_as_given_or_refused(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"), false)?;
    let mut kept = Vec::new();
    for round in 0..draw(tc, 1..12_usize) {
        let (text, accepted) = drawn_text(tc)?;
        let key = format!("given-{round}-{text}");
        let row = desk.record(draw(tc, 0..RECORDS), &format!("round {round}"));
        let mut batch = desk.batch(vec![row]);
        batch.idempotency_key = Some(key.clone());
        let store = desk.store()?;
        let before = store.read().head_commit_seq()?;
        match store.commit(&batch) {
            Ok(_) => {
                assert!(accepted, "{key:?}");
                kept.push(key);
            }
            Err(CellError::ReceiptForm) => {
                assert!(!accepted, "{key:?}");
                assert_eq!(store.read().head_commit_seq()?, before);
            }
            Err(error) => return Err(error.into()),
        }
    }
    let receipts = desk.store()?.read().receipts()?;
    let keys = receipts.into_iter().filter_map(|r| r.body.idempotency_key);
    let keys = keys.filter(|key| key.starts_with("given-"));
    assert_eq!(keys.collect::<Vec<_>>(), kept);
    Ok(())
}

#[test]
fn a_save_keeps_its_key_as_given_or_is_refused() {
    assert_hegel(24, |tc| {
        keys_are_kept_as_given_or_refused(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

struct Script {
    times: Vec<Duration>,
    read: Cell<usize>,
}

impl Script {
    fn drawn(tc: &TestCase, slow: u8) -> Self {
        let mut at = draw(tc, 0..15_u64);
        let times = (0..24)
            .map(|_| {
                if draw(tc, 0..16_u8) < slow {
                    at = at.saturating_add(draw(tc, 1..60_u64));
                }
                Duration::from_millis(at)
            })
            .collect();
        Self {
            times,
            read: Cell::new(0),
        }
    }

    fn at(&self, reading: usize) -> Duration {
        self.times.get(reading).copied().unwrap_or_default()
    }

    fn next(&self) -> Duration {
        let reading = self.read.get();
        self.read.set(reading.saturating_add(1));
        self.at(reading)
    }

    fn expected(
        &self,
        rows: &[Receipted],
        wrong: &BTreeSet<&str>,
        may_stop: bool,
        mut readings: usize,
    ) -> Checked {
        if may_stop && !rows.is_empty() {
            for _ in 0..2 {
                if self.at(readings) > QUICK {
                    return Checked::Stopped;
                }
                readings = readings.saturating_add(1);
            }
        }
        let unproven = |rows: &[Receipted]| {
            rows.iter()
                .filter(|row| row.stored.is_none() || wrong.contains(row.id.as_str()))
                .map(|row| row.commit)
                .collect()
        };
        for compared in 1..rows.len() {
            let (done, _) = rows.split_at(compared);
            if self.at(readings) > QUICK
                && let Some(last) = done.last()
            {
                return Checked::Until {
                    last: last.id.clone(),
                    unproven: unproven(done),
                };
            }
            readings = readings.saturating_add(1);
        }
        Checked::All(unproven(rows))
    }
}

fn checks_a_part_of_the_rows(
    tc: &TestCase,
    store: &HostStore,
    rows: &[Receipted],
    wrong: &BTreeSet<&str>,
) -> Outcome<()> {
    let rows = rows.iter().map(|row| Receipted {
        id: row.id.clone(),
        stored: row.stored.clone().filter(|_| draw(tc, 0..4_u8) > 0),
        commit: row.commit,
    });
    let rows = rows.collect::<Vec<_>>();
    let may_stop = draw(tc, 0..2_u8) == 0;
    let script = Script::drawn(tc, 4);
    let given = store
        .read()
        .prove_afresh(PAPER, &rows, may_stop, &|| script.next())?;
    assert_eq!(given, script.expected(&rows, wrong, may_stop, 0));
    Ok(())
}

fn one_portion(
    store: &HostStore,
    script: &Script,
    (now, again): (u64, bool),
    (place, wrong): (&Place, &BTreeSet<&str>),
) -> Outcome<bool> {
    let (rows, next) = store
        .read()
        .records_before_release(place, &|| script.next())?;
    let searched = script.read.replace(0);
    let given = store.prove_next_records(now, &|| script.next());
    let after = store.record_proofs.borrow().place();
    let at = |after: String, stopped| {
        Some(Place {
            stopped,
            ..Place::new(place.root.clone(), after)
        })
    };
    let more = if again {
        ProofStep::Paced
    } else {
        ProofStep::More
    };
    let mut step = Portion::Last(more);
    let unproven = match script.expected(&rows, wrong, place.stopped < 2, searched) {
        Checked::Stopped => {
            let stopped = place.stopped.saturating_add(1);
            assert_eq!(after, at(place.after.clone(), stopped));
            Vec::new()
        }
        Checked::Until { last, unproven } => {
            assert_eq!(after, at(last, 0));
            unproven
        }
        Checked::All(unproven) => {
            if let Some(next) = next {
                assert_eq!(after, at(next, 0));
            } else if let Some(after) = &after {
                assert!(after.root > place.root);
                assert_eq!((after.after.as_str(), after.stopped), ("", 0));
            }
            if after.is_none() {
                step = Portion::Last(ProofStep::Rested);
            } else if !again {
                step = Portion::Checking;
            }
            unproven
        }
    };
    match given {
        Ok(given) => assert_eq!((given, unproven.len()), (step, 0)),
        Err(error) => assert_eq!(reported(error)?, unproven.len()),
    }
    Ok(after.is_none())
}

fn a_portion_stops_or_moves_on(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"), draw(tc, 0..2_u8) == 0)?;
    desk.change_definitions(Change::AddField)?;
    let slow = *[1, 4, 16].get(draw(tc, 0..3_usize)).ok_or("slow")?;
    let few_left = slow == 16 || draw(tc, 0..2_u8) == 0;
    let renewed = renew(&mut desk, tc, few_left)?;
    let mut altered = alter(&desk, tc)?;
    altered.retain(|record| *record < SEEDED || renewed.contains(record));
    let accents = desk.accents;
    let mut again = false;
    let mut changes = draw(tc, 0..4_usize);
    for _ in 0..TURNS_TO_FINISH {
        let now = desk.clock;
        let store = desk.store()?;
        if store.count_next_records(now)?.is_some() {
            continue;
        }
        store.read().refresh_record_proofs()?;
        let place = store.record_proofs.borrow().place();
        let place = place.unwrap_or_else(|| Place::new(PAPER.to_owned(), String::new()));
        let names = altered.iter().map(|record| record_id(*record, accents));
        let names = names.collect::<BTreeSet<_>>();
        let wrong = names.iter().map(String::as_str).collect();
        if place.root == PAPER {
            let (rows, _) = store
                .read()
                .records_before_release(&place, &|| Duration::ZERO)?;
            checks_a_part_of_the_rows(tc, store, &rows, &wrong)?;
        }
        let script = Script::drawn(tc, slow);
        if one_portion(store, &script, (now, again), (&place, &wrong))? {
            if again {
                return Ok(());
            }
            again = true;
            desk.clock = desk.clock.saturating_add(OVER_A_DAY_MS);
        } else if !again && changes > 0 && draw(tc, 0..6_u8) == 0 {
            changes = changes.saturating_sub(1);
            if slow < 16 && draw(tc, 0..2_u8) == 0 {
                desk.change_definitions(Change::AddField)?;
            } else {
                let record = draw(tc, 0..RECORDS);
                desk.save_record(record, "later", &[])?;
                altered.remove(&record);
            }
        }
    }
    Err("the check did not finish".into())
}

#[test]
fn a_portion_stops_after_slow_reads_and_moves_on_exactly_as_far_as_it_checked() {
    assert_hegel(24, |tc| {
        a_portion_stops_or_moves_on(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

const DAMAGE_KINDS: u8 = 5;
const FIRST_WRONG_HASH: u8 = 2;

struct Damage {
    set: String,
    id: SqlValue,
    was: SqlValue,
}

impl Damage {
    fn done(desk: &mut Desk, record: usize, kind: u8) -> Outcome<Self> {
        let facts = |column: &str| {
            let [table, column, key] = [FACT_VALUES, column, "subject"].map(quote_identifier);
            [
                table,
                column,
                format!(r#"(SELECT id FROM "{VERSIONS}" WHERE subject = "{FACT_VALUES}".{key})"#),
            ]
        };
        let unreadable = SqlValue::Blob(vec![255]);
        let ([table, column, key], given) = match kind {
            0 => (paper_body(desk)?, unreadable),
            1 => (facts("commit_seq"), unreadable),
            FIRST_WRONG_HASH => (facts("hash"), unreadable),
            3 => (facts("hash"), SqlValue::from("f".repeat(64))),
            _ => (facts("hash"), SqlValue::Blob(vec![255; 32])),
        };
        let id = SqlValue::from(desk.id(record));
        let store = desk.store()?;
        let was = store
            .conn
            .query(
                &format!("SELECT {column} FROM {table} WHERE {key} = ?1"),
                std::slice::from_ref(&id),
            )?
            .pop()
            .and_then(|mut row| row.pop())
            .ok_or("a stored value")?;
        let set = format!("UPDATE {table} SET {column} = ?2 WHERE {key} = ?1");
        store.conn.execute(&set, &[id.clone(), given])?;
        Ok(Self { set, id, was })
    }

    fn undone(self, desk: &mut Desk) -> Outcome<()> {
        let store = desk.store()?;
        store.conn.execute(&self.set, &[self.id, self.was])?;
        Ok(())
    }
}

type Read = Result<(Checked, Option<String>), CellError>;

#[derive(Default)]
struct Unchecked {
    waiting: BTreeSet<usize>,
    damaged: BTreeMap<usize, Damage>,
    passed: Vec<Damage>,
    lost: Option<usize>,
    left_out: bool,
}

impl Unchecked {
    fn drawn(
        desk: &mut Desk,
        tc: &TestCase,
        older: &[usize],
        altered: &BTreeSet<usize>,
    ) -> Outcome<Self> {
        let mut left = Self {
            waiting: altered.clone(),
            ..Self::default()
        };
        if draw(tc, 0..4_u8) == 0 {
            let kind = draw(tc, 0..DAMAGE_KINDS);
            left.waiting.clear();
            for record in older {
                left.damage(desk, *record, kind)?;
            }
            return Ok(left);
        }
        let mut at = 0_usize;
        let mut chosen = BTreeSet::new();
        for _ in 0..draw(tc, 0..12_usize) {
            at = if draw(tc, 0..2_u8) == 0 {
                at.saturating_add(1)
            } else {
                draw(tc, 0..older.len())
            };
            if let Some(record) = older.get(at)
                && chosen.insert(*record)
            {
                left.damage(desk, *record, draw(tc, 0..DAMAGE_KINDS))?;
            }
        }
        Ok(left)
    }

    fn damage(&mut self, desk: &mut Desk, record: usize, kind: u8) -> Outcome<()> {
        let damage = Damage::done(desk, record, kind)?;
        if kind >= FIRST_WRONG_HASH {
            self.waiting.insert(record);
            self.passed.push(damage);
        } else {
            self.waiting.remove(&record);
            self.damaged.insert(record, damage);
        }
        Ok(())
    }

    fn lose(&mut self, desk: &mut Desk, record: usize) -> Outcome<()> {
        if self.damaged.contains_key(&record) {
            return Ok(());
        }
        let lose = format!(
            r#"UPDATE "{VERSIONS}" SET id = CAST(?2 AS TEXT) WHERE world = ?3 AND root_type = ?4 AND id = ?1"#
        );
        let asked = [
            SqlValue::from(desk.id(record)),
            SqlValue::Blob([desk.id(record).as_bytes(), &[255]].concat()),
            SqlValue::from(MAIN_WORLD),
            SqlValue::from(PAPER),
        ];
        desk.store()?.conn.execute(&lose, &asked)?;
        self.waiting.remove(&record);
        self.lost = Some(record);
        Ok(())
    }

    fn goes_to(&self, place: &Place, read: Read) -> Option<Place> {
        let on = |after| Place {
            rows: place.rows.saturating_mul(2).min(256),
            ..Place::new(place.root.clone(), after)
        };
        let failed = place.failed.saturating_add(1);
        let unread = place.unread.saturating_add(1);
        match read {
            Ok((Checked::Stopped, _)) => Some(Place {
                stopped: place.stopped.saturating_add(1),
                ..place.clone()
            }),
            Ok((Checked::Until { last, .. }, _)) => Some(on(last)),
            Ok((Checked::All(_), next)) => next.map(on),
            Err(_) if place.rows > 1 => Some(Place {
                rows: place.rows / 2,
                ..place.clone()
            }),
            Err(_) if failed < 3 => Some(Place {
                failed,
                ..place.clone()
            }),
            Err(_) if unread == 32 => None,
            Err(_) => {
                let first = self.damaged.keys().next();
                let first = first.filter(|first| self.lost.is_none_or(|lost| **first < lost));
                first.map(|record| Place {
                    rows: 1,
                    unread,
                    ..Place::new(place.root.clone(), record_id(*record, false))
                })
            }
        }
    }

    fn told(&mut self, place: &Place, after: Option<&Place>, error: CellError) -> Outcome<()> {
        let CellError::InvariantViolation {
            id: "CELL-RECORD-PROOF-1",
            detail,
        } = &error
        else {
            assert!(place.rows > 1 || place.failed < 2, "{error}");
            return Ok(());
        };
        if !detail.contains("cannot be read") {
            let after = after.filter(|after| after.root == place.root);
            for _ in 0..reported(error)? {
                let record = self.waiting.pop_first().ok_or("a record told twice")?;
                let id = record_id(record, false);
                assert!(id > place.after && after.is_none_or(|after| id <= after.after));
            }
            return Ok(());
        }
        assert!(!detail.contains("r0"), "{detail}");
        self.left_out = true;
        assert_eq!((place.rows, place.failed), (1, 2));
        if detail.starts_with("1 ") {
            let (_, damage) = self.damaged.pop_first().ok_or("a readable record")?;
            self.passed.push(damage);
        } else {
            let lost = self.lost.take();
            let ahead = [self.waiting.first(), self.damaged.keys().next()];
            let ahead = ahead.into_iter().flatten().min();
            let reached = lost.is_some_and(|lost| ahead.is_none_or(|ahead| *ahead > lost));
            assert!(reached || place.unread == 31, "too early for the rest");
            self.waiting.clear();
            self.passed
                .extend(std::mem::take(&mut self.damaged).into_values());
        }
        Ok(())
    }

    fn lies_ahead_of(&self, after: Option<&Place>) -> bool {
        let first = [
            self.waiting.first(),
            self.damaged.keys().next(),
            self.lost.as_ref(),
        ];
        let first = first.into_iter().flatten().min();
        let after = after.filter(|after| after.root == PAPER);
        after.map_or_else(
            || first.is_none(),
            |after| first.is_none_or(|first| record_id(*first, false) > after.after),
        )
    }

    fn one_turn(&mut self, tc: &TestCase, desk: &mut Desk, slow: u8) -> Outcome<bool> {
        let now = desk.clock;
        let store = desk.store()?;
        let reader = store.read();
        reader.refresh_record_proofs()?;
        let place = store.record_proofs.borrow().place();
        let place = place.unwrap_or_else(|| Place::new(PAPER.to_owned(), String::new()));
        let script = Script::drawn(tc, slow);
        let read = reader
            .records_before_release(&place, &|| script.next())
            .and_then(|(rows, next)| {
                let may_stop = place.stopped < 2;
                let checked =
                    reader.prove_afresh(&place.root, &rows, may_stop, &|| script.next())?;
                Ok((checked, next))
            });
        script.read.set(0);
        let given = store.prove_next_records(now, &|| script.next());
        let after = store.record_proofs.borrow().place();
        assert!(given.is_err() || read.is_ok(), "a failed read went unsaid");
        let next_type =
            || (place.root == PAPER).then(|| Place::new(SOURCE.to_owned(), String::new()));
        assert_eq!(after, self.goes_to(&place, read).or_else(next_type));
        if let Err(error) = given {
            self.told(&place, after.as_ref(), error)?;
        }
        assert!(self.lies_ahead_of(after.as_ref()), "a record left out");
        Ok(after.is_none())
    }

    fn one_round(
        &mut self,
        tc: &TestCase,
        desk: &mut Desk,
        altered: &BTreeSet<usize>,
    ) -> Outcome<()> {
        let slow = *[0, 4, 16].get(draw(tc, 0..3_usize)).ok_or("slow")?;
        let mut repairs = draw(tc, 0..6_usize);
        for _ in 0..TURNS_TO_FINISH {
            if self.one_turn(tc, desk, slow)? {
                return Ok(());
            }
            if repairs > 0 && draw(tc, 0..8_u8) == 0 {
                repairs = repairs.saturating_sub(1);
                if let Some((record, damage)) = self.damaged.pop_first() {
                    damage.undone(desk)?;
                    self.waiting.extend(altered.get(&record));
                }
            }
        }
        Err("the check did not finish".into())
    }
}

fn rests_after(desk: &mut Desk, pause: u64) -> Outcome<bool> {
    let later = desk.clock.saturating_add(pause);
    let store = desk.store()?;
    for _ in 0..STEPS_TO_FINISH {
        if store.count_next_records(later)?.is_none() {
            break;
        }
    }
    let step = store.prove_next_records(later, &|| Duration::ZERO);
    Ok(matches!(step, Ok(Portion::Last(ProofStep::Rested))))
}

fn a_failed_read_costs_no_other_record_its_check(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"), false)?;
    desk.change_definitions(Change::AddField)?;
    let few_left = draw(tc, 0..2_u8) == 0;
    let renewed = renew(&mut desk, tc, few_left)?;
    let older = (0..SEEDED).filter(|record| !renewed.contains(record));
    let older = older.collect::<Vec<_>>();
    if older.is_empty() {
        return Ok(());
    }
    let mut altered = alter(&desk, tc)?;
    altered.retain(|record| older.contains(record));
    desk.count_all()?;
    let mut left = Unchecked::drawn(&mut desk, tc, &older, &altered)?;
    if draw(tc, 0..3_u8) == 0 {
        let record = *older.get(draw(tc, 0..older.len())).ok_or("a record")?;
        left.lose(&mut desk, record)?;
        if left.lost.is_some() {
            altered.remove(&record);
        }
    }
    let lost = left.lost;
    left.one_round(tc, &mut desk, &altered)?;
    assert!(rests_after(&mut desk, OVER_AN_HOUR_MS.saturating_sub(2))?);
    if !left.left_out {
        assert!(rests_after(&mut desk, OVER_A_DAY_MS.saturating_sub(2))?);
        return Ok(());
    }
    for damage in std::mem::take(&mut left.passed) {
        damage.undone(&mut desk)?;
    }
    desk.clock = desk.clock.saturating_add(OVER_AN_HOUR_MS);
    left = Unchecked {
        waiting: altered.clone(),
        lost,
        ..Unchecked::default()
    };
    left.one_round(tc, &mut desk, &altered)?;
    let pause = if lost.is_some() {
        OVER_AN_HOUR_MS.saturating_mul(2)
    } else {
        OVER_A_DAY_MS
    };
    assert!(rests_after(&mut desk, pause.saturating_sub(3))?);
    assert!(!rests_after(&mut desk, pause)?);
    Ok(())
}

#[test]
fn a_record_that_cannot_be_read_is_reported_and_every_other_one_is_checked() {
    assert_hegel(24, |tc| {
        a_failed_read_costs_no_other_record_its_check(&tc)
            .unwrap_or_else(|error| panic!("{error}"));
    });
}

fn a_turn_keeps_to_its_time(tc: &TestCase) {
    const ANSWERS: [Result<ProofStep, &str>; 5] = [
        Ok(ProofStep::More),
        Ok(ProofStep::Counted),
        Ok(ProofStep::Paced),
        Ok(ProofStep::Rested),
        Err("does not match"),
    ];
    let waited = Duration::from_millis(draw(tc, 0..400_u64));
    let start = Duration::from_millis(draw(tc, 0..1_000_u64));
    let (portion, longest_turn) = if draw(tc, 0..2_u8) == 0 {
        (Portion::Counting, Duration::from_millis(50))
    } else {
        (Portion::Checking, Duration::from_millis(15))
    };
    let last = if draw(tc, 0..2_u8) == 0 {
        draw(tc, 0..9_usize)
    } else {
        draw(tc, 0..60_usize)
    };
    let answer = ANSWERS
        .get(draw(tc, 0..ANSWERS.len()))
        .copied()
        .unwrap_or(Ok(ProofStep::Rested));
    let costs = (0..=last)
        .map(|_| Duration::from_millis(draw(tc, 0..12_u64)))
        .collect::<Vec<_>>();
    let now = Cell::new(start);
    let mut made = 0_usize;
    let given = take_turn(
        waited,
        || now.get(),
        |spent| {
            assert!(made <= last, "a portion after the last answer");
            assert_eq!(spent(), now.get().saturating_sub(start));
            let cost = costs.get(made).copied().unwrap_or_default();
            now.set(now.get().saturating_add(cost));
            assert_eq!(spent(), now.get().saturating_sub(start));
            made = made.saturating_add(1);
            if made > last {
                answer.map(Portion::Last)
            } else {
                Ok(portion)
            }
        },
    );
    let ended = made > last;
    assert_eq!(given, if ended { answer } else { Ok(ProofStep::More) });
    let fifth = Duration::from_micros(200)
        .saturating_mul(u32::try_from(waited.as_millis()).unwrap_or(u32::MAX));
    let short = waited <= Duration::from_millis(50);
    let fits = |portions: usize| {
        let done = costs.iter().take(portions);
        let longest = done.clone().max().copied().unwrap_or_default();
        let spent = done.sum::<Duration>();
        let until = match portion {
            Portion::Counting => spent.saturating_add(longest),
            Portion::Checking | Portion::Last(_) => spent,
        };
        !short && until < fifth.min(longest_turn)
    };
    assert!(made > 0);
    assert!((1..made).all(fits));
    assert!(ended || !fits(made));
}

#[test]
fn a_turn_does_more_portions_only_after_a_long_wait() {
    assert_hegel(200, |tc| a_turn_keeps_to_its_time(&tc));
}

#[cfg(kernel_trace)]
#[path = "../../../verification/kernel-v2/drivers/tallies.rs"]
mod tallies_trace;
