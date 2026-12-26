#![allow(
    clippy::panic,
    missing_docs,
    reason = "a property run reports the failing case by panicking"
)]

use crate::hegel_support::{TestCase, assert_hegel, draw};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{
    AuthorityGrants, CallerAuthority, DisclosureRole, KeptTotal, TotalState,
};
use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::search::{Asking, CandidateSource as _, LiveQuery, Meaning, Proposal, SearchScope};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CheckpointKey, CommitBatch, CommitOutcome, CommitPoint, FactWriteRow, HostStore,
    MAIN_WORLD, MarkingDeclassification, Model, ProofStep, StoreOptions,
};
use norn_ir::v2::ingress::V2_EXTENSION_SLOT;
use norn_ir::{ArtifactEnvelope, InterfaceDef, MarkingIr, ObjectTypeDef, RuntimeValue};
use norn_kernel::{FactExpectation, FactKey, FactVersion};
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
    };
    let documents = serde_json::from_value::<Vec<ArtifactEnvelope>>(json!(documents))?;
    let stated = StatedMarkings::of_artifacts(&documents)?;
    Ok(Model::from_snapshot(&snapshot, &stated)?)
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

    fn change_definitions(&mut self, change: Change) -> Outcome<()> {
        match change {
            Change::AddField => self.edition.added = self.edition.added.saturating_add(1),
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
            let now = self.clock;
            let _step = self.store()?.prove_next_records(now)?;
        }
        Ok(())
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

    fn readers(&mut self) -> Outcome<Vec<(CallerAuthority, Vec<String>)>> {
        let markings = MARKS
            .map(|id| serde_json::from_value::<MarkingIr>(marking(id)))
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let store = self.store()?;
        let mut readers = Vec::new();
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
                readers.push((authority, reveals.clone()));
            }
        }
        Ok(readers)
    }

    fn searches_only_permitted_records(&mut self) -> Outcome<()> {
        let readers = self.readers()?;
        let store = self.store()?;
        let mut scope = SearchScope::default();
        for object_type in TYPES {
            scope.allow(object_type, Vec::new(), &BTreeSet::new());
        }
        let every_type = TYPES.map(|name| Meaning::Type {
            object_type: name.to_owned(),
        });
        let wanted = LiveQuery {
            slots: vec![every_type.to_vec()],
        };
        let mut records = store.read().list_after(MAIN_WORLD, PAPER, None, 1_000)?;
        records.extend(store.read().list_after(MAIN_WORLD, SOURCE, None, 1_000)?);
        let rows = records.iter().collect::<Vec<_>>();
        for (authority, reveals) in &readers {
            let asking = Asking {
                wanted: &wanted,
                scope: &scope,
                authority,
                reveals,
                proceeds: &|| true,
            };
            let proposed = match store.propose(&asking)? {
                Proposal::Ranked(proposed) => proposed,
                refused => return Err(format!("search answers {refused:?}").into()),
            };
            let proposed_ids = proposed
                .ranked()
                .iter()
                .map(|candidate| candidate.id().to_owned())
                .collect::<BTreeSet<_>>();
            let permitted = store
                .classified_for_read(authority, reveals, &rows)?
                .into_iter()
                .filter(|row| row.markings.is_some())
                .map(|row| row.record.id.clone())
                .collect::<BTreeSet<_>>();
            assert!(proposed_ids.is_subset(&permitted), "{reveals:?}");
            if proposed.complete() {
                assert_eq!(proposed_ids, permitted, "{reveals:?}");
            }
        }
        Ok(())
    }

    fn same_as_full_count(&mut self) -> Outcome<usize> {
        let readers = self.readers()?;
        let store = self.store()?;
        let mut saved = Vec::new();
        for object_type in TYPES {
            let rows = store
                .read()
                .list_after(MAIN_WORLD, object_type, None, 1_000)?;
            saved.push((object_type, rows));
        }
        let mut counted = 0_usize;
        for (authority, reveals) in &readers {
            for (object_type, rows) in &saved {
                let rows = rows.iter().collect::<Vec<_>>();
                let mut classified = None;
                for hidden in [None, Some(MEMO), Some(PAPER)] {
                    let reads = |name: &str, _: &str| (hidden != Some(name), true);
                    let kept = store.kept_total(authority, reveals, object_type, reads)?;
                    let TotalState::Counted(kept) = kept else {
                        assert_eq!(kept, TotalState::Counting);
                        continue;
                    };
                    counted = counted.saturating_add(1);
                    if classified.is_none() {
                        classified = Some(store.classified_for_read(authority, reveals, &rows)?);
                    }
                    let mut full = KeptTotal { listed: 0, held: 0 };
                    for row in classified.iter().flatten() {
                        let (counts, values) = reads(&row.record.object_type, &row.record.scope);
                        if row.markings.is_none() {
                            continue;
                        }
                        if row.held && values {
                            full.held = full.held.saturating_add(1);
                        } else if !row.held && counts {
                            full.listed = full.listed.saturating_add(1);
                        }
                    }
                    assert_eq!(kept, full, "{object_type} {reveals:?} {hidden:?}");
                }
            }
        }
        Ok(counted)
    }
}

fn proposals_leave_out_hidden_records(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"))?;
    desk.searches_only_permitted_records()?;
    desk.finish_counting()?;
    for _ in 0..draw(tc, 4..12_usize) {
        match draw(tc, 0..8_u8) {
            0 => desk.reopen()?,
            1 => desk.change_definitions(Change::MarkCode)?,
            2 => desk.count_some(tc)?,
            3 => desk.finish_counting()?,
            4 => desk.release_code(tc)?,
            _ => desk.write(tc)?,
        }
        desk.searches_only_permitted_records()?;
    }
    desk.finish_counting()?;
    desk.searches_only_permitted_records()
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
    Ok(())
}

#[test]
fn search_proposes_only_records_a_reader_may_see() {
    assert_hegel(24, |tc| {
        proposals_leave_out_hidden_records(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}

#[test]
fn a_kept_total_is_the_full_count_for_every_reader_after_every_change() {
    assert_hegel(24, |tc| {
        kept_totals_equal_a_full_count(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}
