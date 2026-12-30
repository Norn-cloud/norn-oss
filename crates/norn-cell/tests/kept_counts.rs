#![allow(
    clippy::panic,
    missing_docs,
    reason = "a property run reports the failing case by panicking"
)]

use crate::hegel_support::{TestCase, assert_hegel, draw};
use crate::read::{CurrentRecord, HEADER_COLUMNS, HostReader};
use crate::record_proof::{Receipted, older_hashes, older_records, take_turn, turn_length};
use crate::system::{
    DEFINITION_ACTIVE, DEFINITION_VERSION, FACT_VALUES, MARKING_SNAPSHOT, VERSIONS,
};
use crate::test_door::{BatchBudgets, RECORD_READ_EVIDENCE_BYTES, with_batch_budgets_charged};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{
    AuthorityGrants, CallerAuthority, DisclosureRole, KeptTotal, TotalState,
};
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CheckpointKey, CommitBatch, CommitOutcome, CommitPoint, FactWriteRow, HostStore,
    MAIN_WORLD, MarkingDeclassification, Model, ProofStep, StoreOptions,
};
use norn_ir::v2::ingress::V2_EXTENSION_SLOT;
use norn_ir::{ArtifactEnvelope, InterfaceDef, MarkingIr, ObjectTypeDef, RuntimeValue};
use norn_kernel::{FactExpectation, FactKey, FactVersion};
use norn_projections::sqlite_ddl::{ID_COLUMN, quote_identifier};
use serde_json::{Value as Json, json};

use super::builders::{delete_row, install_input, put_row, writes_batch};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const PAPER: &str = "desk.Paper";
const MEMO: &str = "desk.Memo";
const SOURCE: &str = "desk.Source";
const FILED: &str = "desk.Filed";
const TYPES: [&str; 3] = [PAPER, MEMO, SOURCE];
const MARKS: [&str; 2] = ["desk.first", "desk.second"];
const SCOPE: &str = "example/a";
const READER_SCOPES: [&str; 2] = [SCOPE, "example/b"];
const SHOWN: [[bool; 2]; 4] = [[false, false], [true, false], [false, true], [true, true]];
const SEEDED: usize = 300;
const RECORDS: usize = 320;
const STEPS_TO_FINISH: usize = 64;
const ADDED_FIELDS: usize = 20;
const OVER_A_DAY_MS: u64 = 86_400_001;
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
}

#[derive(Debug, Clone, Copy)]
enum Change {
    AddField,
    MarkCode,
    MarkInterface,
}

const CHANGES: [Change; 3] = [Change::AddField, Change::MarkCode, Change::MarkInterface];

fn marking(id: &str) -> Json {
    json!({"id": id, "label": id, "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}})
}

fn text(id: &str, markings: &[&str]) -> Json {
    json!({"id": id, "type": {"kind": "text"}, "markings": markings, "constraints": {"nullable": true}})
}

fn object_types(added: usize) -> Vec<Json> {
    let code = json!({"id": "code", "type": {"kind": "text"}});
    let mut paper = vec![code, text("body", &MARKS)];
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
    payloads
        .iter()
        .enumerate()
        .map(|(index, payload)| envelope(&format!("desk.part{index}.entity"), payload))
        .collect()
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
        roles: BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([SCOPE.to_owned()]))]),
        declassifications: BTreeSet::new(),
    });
    Ok((authority, reveals))
}

struct Desk {
    path: PathBuf,
    store: Option<HostStore>,
    edition: Edition,
    clock: u64,
    last: Option<CommitBatch>,
}

impl Desk {
    fn options() -> StoreOptions {
        StoreOptions {
            checkpoint_key: Some(CheckpointKey::from_bytes([7_u8; 32])),
            ..StoreOptions::default()
        }
    }

    fn open(path: &Path) -> Outcome<Self> {
        let mut desk = Self {
            path: path.to_owned(),
            store: Some(HostStore::open(
                path,
                model(Edition::default())?,
                Self::options(),
            )?),
            edition: Edition::default(),
            clock: 1,
            last: None,
        };
        desk.install()?;
        let fields = ["first", "second"].map(|name| (name.to_owned(), RuntimeValue::from("x")));
        let source = put_row(SOURCE, "source".to_owned(), BTreeMap::from(fields));
        let seeds = (0..SEEDED).map(|record| Self::record(record, "seed"));
        for rows in [vec![source], seeds.collect()] {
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

    fn kind(record: usize) -> &'static str {
        if record.checked_rem(3) == Some(0) {
            MEMO
        } else {
            PAPER
        }
    }

    fn record(record: usize, body: &str) -> FactWriteRow {
        let key = format!("r{record:04}");
        let fields = [("code", key.as_str()), ("body", body)];
        let values = fields.map(|(name, value)| (name.to_owned(), RuntimeValue::from(value)));
        put_row(Self::kind(record), key.clone(), BTreeMap::from(values))
    }

    fn batch(&mut self, writes: Vec<FactWriteRow>) -> CommitBatch {
        self.clock = self.clock.saturating_add(1);
        let mut batch = writes_batch(SCOPE, self.clock, writes);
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
        let store = self.store()?;
        let live = store.read().active_definitions_version()?;
        let _installed =
            store.install_definitions(candidate, input, Some(live.unwrap_or_default()), SCOPE)?;
        Ok(())
    }

    fn reopen(&mut self) -> Outcome<()> {
        drop(self.store.take());
        self.store = Some(HostStore::open(
            &self.path,
            model(self.edition)?,
            Self::options(),
        )?);
        Ok(())
    }

    fn drawn_write(&mut self, tc: &TestCase) -> Outcome<CommitBatch> {
        let mut rows = BTreeMap::new();
        for _ in 0..draw(tc, 1..5_usize) {
            let record = draw(tc, 0..RECORDS);
            let key = format!("r{record:04}");
            let live = self.store()?.read().version(MAIN_WORLD, PAPER, &key)? > 0;
            let row = if live && draw(tc, 0..3_u8) == 0 {
                delete_row(Self::kind(record), key)
            } else {
                Self::record(record, &draw(tc, "[a-z]{1,4}"))
            };
            rows.insert(record, row);
        }
        let mut batch = self.batch(rows.into_values().collect());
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
        let change = match draw(tc, 0..3_u8) {
            0 => "DELETE FROM _norn_meta WHERE key = 'count:type:desk.Paper'",
            1 => "UPDATE _norn_meta SET value = replace(value, '1', '2') WHERE key LIKE 'count:%'",
            _ => "DELETE FROM _norn_meta WHERE key = 'count:head'",
        };
        drop(self.store.take());
        NativeEngine::open(&self.path, Self::options())?.execute_batch(change)?;
        self.reopen()
    }

    fn damage_markings(&mut self, tc: &TestCase) -> Outcome<()> {
        let other = NativeEngine::open(&self.path, Self::options())?;
        for _ in 0..draw(tc, 1..6_usize) {
            let change = DAMAGE
                .get(draw(tc, 0..DAMAGE.len()))
                .ok_or("marking damage")?;
            let key = format!("r{:04}", draw(tc, 0..RECORDS));
            other.execute(change, &[SqlValue::from(key)])?;
        }
        Ok(())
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
            LEFT JOIN "{FACT_VALUES}" AS fv ON fv.world = v.world
                AND fv.root_type = v.root_type AND fv.id = v.id AND fv.version = v.version
            WHERE v.world = ?1 AND v.root_type = ?3 AND v.id = ?4 AND v.version > 0"#,
            HEADER_COLUMNS.join(", ")
        );
        let mut found = Vec::new();
        for record in records {
            let id = format!("r{record:04}");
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
        for _ in 0..draw(tc, 1..4_usize) {
            let _step = self.drawn_turn(tc)??;
        }
        Ok(())
    }

    fn drawn_turn(&mut self, tc: &TestCase) -> Outcome<Result<ProofStep, CellError>> {
        let waited = Duration::from_millis(draw(tc, 0..400_u64));
        let each = Duration::from_millis(draw(tc, 5..60_u64));
        let now = self.clock;
        let store = self.store()?;
        let mut spent = Duration::ZERO;
        let clock = || {
            let at = spent;
            spent = spent.saturating_add(each);
            at
        };
        Ok(take_turn(waited, clock, || store.prove_next_records(now)))
    }

    fn finish_counting(&mut self) -> Outcome<()> {
        let now = self.clock;
        let store = self.store()?;
        for _ in 0..STEPS_TO_FINISH {
            if store.prove_next_records(now)? == ProofStep::Rested {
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
        let mut batch = self.batch(vec![Self::record(record, body)]);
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

    fn same_as_full_count(&mut self) -> Outcome<usize> {
        let markings = MARKS
            .map(|id| serde_json::from_value::<MarkingIr>(marking(id)))
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let store = self.store()?;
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
                let authority = store.issue_caller_authority(AuthorityGrants {
                    principal: "reader".to_owned(),
                    clearance: clearance.clone(),
                    roles,
                    declassifications: BTreeSet::new(),
                });
                for (object_type, rows) in &saved {
                    let rows = rows.iter().collect::<Vec<_>>();
                    let mut classified = None;
                    for hidden in [None, Some(MEMO), Some(PAPER)] {
                        let reads = |name: &str, _: &str| (hidden != Some(name), true);
                        let kept = store.kept_total(&authority, &reveals, object_type, reads)?;
                        let TotalState::Counted(kept) = kept else {
                            assert_eq!(kept, TotalState::Counting);
                            continue;
                        };
                        counted = counted.saturating_add(1);
                        if classified.is_none() {
                            classified =
                                Some(store.classified_for_read(&authority, &reveals, &rows)?);
                        }
                        let mut full = KeptTotal { listed: 0, held: 0 };
                        for row in classified.iter().flatten() {
                            let (counts, values) =
                                reads(&row.record.object_type, &row.record.scope);
                            if row.markings.is_none() {
                                continue;
                            }
                            if row.held && values {
                                full.held = full.held.saturating_add(1);
                            } else if !row.held && counts {
                                full.listed = full.listed.saturating_add(1);
                            }
                        }
                        assert_eq!(kept, full, "{object_type} {scope} {reveals:?} {hidden:?}");
                    }
                }
            }
        }
        Ok(counted)
    }
}

fn kept_totals_equal_a_full_count(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"))?;
    if draw(tc, 0..4_u8) != 0 {
        desk.finish_counting()?;
    }
    for _ in 0..draw(tc, 4..16_usize) {
        match draw(tc, 0..14_u8) {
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
            _ => desk.write(tc)?,
        }
        let _counted = desk.same_as_full_count()?;
    }
    desk.finish_counting()?;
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
    desk.damage_markings(tc)?;
    if draw(tc, 0..3_u8) == 0 {
        desk.clock = desk.clock.saturating_add(OVER_A_DAY_MS);
    } else {
        desk.forget_saved_counts()?;
        assert_eq!(desk.same_as_full_count()?, 0);
    }
    desk.finish_counting()?;
    assert_eq!(desk.same_as_full_count()?, questions);
    Ok(())
}

fn markings_read_together_equal_markings_read_alone(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"))?;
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
            other.execute(damage, &[SqlValue::from(format!("r{record:04}"))])?;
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

fn an_unreadable_marking_ends_the_count_of_its_own_type(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"))?;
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
    let key = format!("r{unreadable:04}");
    let mut before = Vec::new();
    for object_type in TYPES {
        let total = desk.total(object_type)?;
        assert!(matches!(total, TotalState::Counted(_)));
        before.push(total);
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
    if saved.is_some() {
        for (object_type, total) in TYPES.into_iter().zip(before) {
            assert_eq!(desk.total(object_type)?, total);
        }
    }
    if draw(tc, 0..2_u8) == 0 {
        desk.clock = desk.clock.saturating_add(OVER_A_DAY_MS);
    } else {
        desk.forget_saved_counts()?;
        for object_type in TYPES {
            assert_eq!(desk.total(object_type)?, TotalState::Counting);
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
        if !desk.edition.marks_code && !desk.edition.marks_interface {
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

fn every_older_record_is_checked_once(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"))?;
    let change = CHANGES.get(draw(tc, 0..CHANGES.len())).ok_or("change")?;
    desk.change_definitions(*change)?;
    let (from, until, every) = if draw(tc, 0..2_u8) == 0 {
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
        let rows = renewed.iter().map(|record| Desk::record(*record, "new"));
        let batch = desk.batch(rows.collect());
        let _written = desk.store()?.commit(&batch)?;
    }
    let altered = (0..draw(tc, 1..40_usize))
        .map(|_| draw(tc, 0..RECORDS))
        .chain([SEEDED.saturating_sub(1)])
        .collect::<BTreeSet<_>>();
    let model = model(desk.edition)?;
    let papers = model.schema().object_table(PAPER).ok_or("the papers")?;
    let body = papers
        .columns
        .iter()
        .find(|column| column.property.as_str() == "body")
        .and_then(|column| column.column.as_deref())
        .ok_or("the body")?;
    let alter = format!(
        "UPDATE {} SET {} = 'altered' WHERE {} = ?1",
        quote_identifier(&papers.table),
        quote_identifier(body),
        quote_identifier(ID_COLUMN)
    );
    let other = NativeEngine::open(&desk.path, Desk::options())?;
    for record in &altered {
        other.execute(&alter, &[SqlValue::from(format!("r{record:04}"))])?;
    }
    let older = |record: &&usize| **record < SEEDED && !renewed.contains(*record);
    let mut reported = 0_usize;
    let mut rested = false;
    for _ in 0..STEPS_TO_FINISH {
        match desk.drawn_turn(tc)? {
            Ok(ProofStep::Rested) => {
                rested = true;
                break;
            }
            Ok(_) => {}
            Err(CellError::InvariantViolation {
                id: "CELL-RECORD-PROOF-1",
                detail,
            }) => {
                let count = detail.split(' ').next().ok_or("reported records")?;
                reported = reported.saturating_add(count.parse()?);
            }
            Err(error) => return Err(error.into()),
        }
    }
    assert!(rested, "the check did not finish");
    assert_eq!(reported, altered.iter().filter(older).count());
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
        r#"SELECT v.id, fv.hash, fv.commit_seq FROM "{VERSIONS}" AS v
        JOIN "{FACT_VALUES}" AS fv ON fv.world = v.world AND fv.root_type = v.root_type
            AND fv.id = v.id AND fv.version = v.version
        WHERE v.world = ?1 AND v.root_type = ?2 AND fv.commit_seq < (
            SELECT d.commit_seq FROM "{DEFINITION_ACTIVE}" AS a
            JOIN "{DEFINITION_VERSION}" AS d ON d.version = a.version WHERE a.id = 1)
        ORDER BY v.id"#
    );
    Ok(other.query(&sql, &[MAIN_WORLD, root].map(SqlValue::from))?)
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
    let index = format!("COVERING INDEX {FACT_VALUES}/key_frontier (world=? AND id=?)");
    assert_eq!(
        plan(other, &older_records(), &search)?,
        [format!("SEARCH f USING {index}")]
    );
    let index = format!(
        "INDEX sqlite_autoindex_{FACT_VALUES}_1 (world=? AND root_type=? AND id=? AND version=?)"
    );
    let asked = SqlValue::from(r#"[["r0001",1,1],["r0002",1,1]]"#);
    assert_eq!(
        plan(other, &older_hashes(), &[world, root, asked])?,
        [format!("SEARCH f USING {index}")]
    );
    Ok(())
}

fn a_record_without_a_hash_stays_in_the_answer(
    other: &NativeEngine,
    reader: &HostReader<'_>,
    root: &str,
    start: usize,
) -> Outcome<()> {
    let sql = format!(
        r#"SELECT id, hash, version, commit_seq FROM "{FACT_VALUES}"
        WHERE world = ?1 AND root_type = ?2 ORDER BY id < ?3, id, version LIMIT 1"#
    );
    let start = format!("r{start:04}");
    let rows = other.query(&sql, &[MAIN_WORLD, root, &start].map(SqlValue::from))?;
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
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"))?;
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
                    put_row(SOURCE, format!("r{record:04}"), BTreeMap::from(fields))
                })
                .collect(),
            _ => records
                .map(|record| Desk::record(record, "again"))
                .collect(),
        };
        let batch = desk.batch(rows);
        let _written = desk.store()?.commit(&batch)?;
    }
    if draw(tc, 0..2_u8) == 0 {
        let change = CHANGES.get(draw(tc, 0..CHANGES.len())).ok_or("change")?;
        desk.change_definitions(*change)?;
    }
    let other = NativeEngine::open(&desk.path, Desk::options())?;
    let remove = format!(
        r#"DELETE FROM "{FACT_VALUES}" WHERE id = ?1 AND version = (
            SELECT MAX(version) FROM "{VERSIONS}" WHERE id = ?1)"#
    );
    let shift = format!(
        r#"UPDATE "{FACT_VALUES}" SET commit_seq = ?3 + (
            SELECT d.commit_seq FROM "{DEFINITION_ACTIVE}" AS a
            JOIN "{DEFINITION_VERSION}" AS d ON d.version = a.version WHERE a.id = 1)
        WHERE id = ?1 AND version = ?2"#
    );
    for _ in 0..draw(tc, 0..40_usize) {
        let key = SqlValue::from(format!("r{:04}", draw(tc, 0..RECORDS)));
        if draw(tc, 0..4_u8) == 0 {
            other.execute(&remove, &[key])?;
        } else {
            let version = SqlValue::Integer(draw(tc, 1..4_i64));
            let distance = SqlValue::Integer(draw(tc, -1..2_i64));
            other.execute(&shift, &[key, version, distance])?;
        }
    }
    let reader = desk.store()?.read();
    for root in [PAPER, SOURCE] {
        each_fact_is_found_by_its_own_key(&other, root)?;
        a_record_without_a_hash_stays_in_the_answer(&other, &reader, root, draw(tc, 0..RECORDS))?;
        let expected = every_older_record(&other, root)?;
        let mut found = Vec::new();
        let mut after = Some(String::new());
        for _ in 0..STEPS_TO_FINISH {
            let Some(from) = after.take() else {
                break;
            };
            let (rows, next) = reader.records_before_release(root, &from)?;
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
            id: format!("r{:04}", draw(tc, 0..RECORDS)),
            stored: None,
            commit,
        };
        assert_eq!(reader.prove_afresh(root, &[without_hash])?, [commit]);
    }
    Ok(())
}

#[test]
fn a_record_check_finds_every_record_a_full_query_finds() {
    assert_hegel(24, |tc| {
        older_records_are_those_of_a_full_query(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

fn a_turn_keeps_to_its_time(tc: &TestCase) {
    const ANSWERS: [Result<ProofStep, &str>; 4] = [
        Ok(ProofStep::Counted),
        Ok(ProofStep::Paced),
        Ok(ProofStep::Rested),
        Err("does not match"),
    ];
    let waited = Duration::from_millis(draw(tc, 0..400_u64));
    let start = Duration::from_millis(draw(tc, 0..1_000_u64));
    let last = draw(tc, 0..60_usize);
    let answer = ANSWERS
        .get(draw(tc, 0..ANSWERS.len()))
        .copied()
        .unwrap_or(Ok(ProofStep::Rested));
    let costs = (0..=last)
        .map(|_| Duration::from_millis(draw(tc, 0..12_u64)))
        .collect::<Vec<_>>();
    let spent = std::cell::Cell::new(start);
    let mut made = 0_usize;
    let given = take_turn(
        waited,
        || spent.get(),
        || {
            assert!(made <= last, "a portion after the last answer");
            let cost = costs.get(made).copied().unwrap_or_default();
            spent.set(spent.get().saturating_add(cost));
            made = made.saturating_add(1);
            if made > last {
                answer
            } else {
                Ok(ProofStep::More)
            }
        },
    );
    let ended = made > last;
    assert_eq!(given, if ended { answer } else { Ok(ProofStep::More) });
    let fifth = Duration::from_micros(200)
        .saturating_mul(u32::try_from(waited.as_millis()).unwrap_or(u32::MAX));
    let allowed = fifth.min(Duration::from_millis(50));
    let short = waited <= Duration::from_millis(50);
    assert_eq!(
        turn_length(waited),
        if short { Duration::ZERO } else { allowed }
    );
    let would_end = |portions: usize| {
        let done = costs.iter().take(portions);
        let longest = done.clone().max().copied().unwrap_or_default();
        done.sum::<Duration>().saturating_add(longest)
    };
    assert!(made > 0);
    assert!(!short || made == 1);
    assert!((1..made).all(|portions| would_end(portions) < allowed));
    assert!(ended || short || would_end(made) >= allowed);
}

#[test]
fn a_turn_does_more_portions_only_after_a_long_wait() {
    assert_hegel(200, |tc| a_turn_keeps_to_its_time(&tc));
}
