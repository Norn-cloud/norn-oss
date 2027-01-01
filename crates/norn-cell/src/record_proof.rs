use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::Duration;

use norn_ir::RuntimeValue as Value;

use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::history::FactSnapshot;
use crate::read::{HostReader, ObjectRecord};
use crate::record_vouch::{Commitment, Vouched, WrittenRow};
use crate::system::{DEFINITION_ACTIVE, DEFINITION_VERSION, FACT_VALUES, VERSIONS};
use crate::{HostStore, MAIN_WORLD, Receipt};

const PROVEN_RECORDS: usize = 131_072;
const RELEASES: usize = 256;
const SHAPES: usize = 1_024;
const PROVE_RECORDS: usize = 16;
const PROVE_PORTION: usize = 64;
const PROVE_ROWS: usize = 256;
const PROVE_AGAIN_MS: u64 = 86_400_000;
const PROVE_REST_AGAIN_MS: u64 = 3_600_000;
const UNREAD_IN_A_ROW: u8 = 32;
const SHORT_WAIT: Duration = Duration::from_millis(50);
const COUNTING_TURN: Duration = Duration::from_millis(50);
const CHECKING_TURN: Duration = Duration::from_millis(15);
const SLOW_READS: Duration = Duration::from_millis(20);
const WAIT_SHARE: u32 = 5;
const TRIES: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofStep {
    More,
    Counted,
    Paced,
    Rested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Portion {
    Counting,
    Checking,
    Last(ProofStep),
}

fn turn_length(waited: Duration, longest: Duration) -> Duration {
    if waited <= SHORT_WAIT {
        return Duration::ZERO;
    }
    waited
        .checked_div(WAIT_SHARE)
        .unwrap_or_default()
        .min(longest)
}

pub fn take_turn<E>(
    waited: Duration,
    clock: impl Fn() -> Duration,
    mut portion: impl FnMut(&dyn Fn() -> Duration) -> Result<Portion, E>,
) -> Result<ProofStep, E> {
    let begun = clock();
    let spent = || clock().saturating_sub(begun);
    let mut before = Duration::ZERO;
    let mut longest = Duration::ZERO;
    loop {
        let done = portion(&spent)?;
        let now = spent();
        longest = longest.max(now.saturating_sub(before));
        before = now;
        let another = match done {
            Portion::Counting => now.saturating_add(longest) < turn_length(waited, COUNTING_TURN),
            Portion::Checking => now < turn_length(waited, CHECKING_TURN),
            Portion::Last(step) => return Ok(step),
        };
        if !another {
            return Ok(ProofStep::More);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Receipted {
    pub(crate) id: String,
    pub(crate) stored: Option<String>,
    pub(crate) commit: i64,
}

pub(crate) fn older_records() -> String {
    format!(
        r#"SELECT v.id, v.version, (
            SELECT f.commit_seq FROM "{FACT_VALUES}" AS f INDEXED BY "{FACT_VALUES}/key_frontier"
            WHERE f.world = v.world AND f.id = v.id AND f.root_type = v.root_type
                AND f.version = v.version ORDER BY f.commit_seq DESC LIMIT 1), (
            SELECT d.commit_seq FROM "{DEFINITION_ACTIVE}" AS a
            JOIN "{DEFINITION_VERSION}" AS d ON d.version = a.version WHERE a.id = 1)
        FROM "{VERSIONS}" AS v
        WHERE v.world = ?1 AND v.root_type = ?2 AND v.id > ?3 ORDER BY v.id LIMIT ?4"#
    )
}

pub(crate) fn older_hashes() -> String {
    format!(
        r#"SELECT f.id, f.hash FROM json_each(?3) AS q
        CROSS JOIN "{FACT_VALUES}" AS f ON f.world = ?1 AND f.root_type = ?2
            AND f.id = json_extract(q.value, '$[0]')
            AND f.version = json_extract(q.value, '$[1]')"#
    )
}

fn next_record() -> String {
    format!(
        r#"SELECT id FROM "{VERSIONS}"
        WHERE world = ?1 AND root_type = ?2 AND id > ?3 ORDER BY id LIMIT 1"#
    )
}

fn commitment(text: &str) -> Option<Commitment> {
    let bytes: [u8; 32] = hex::decode(text).ok()?.try_into().ok()?;
    let mut words = bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|word| u64::from_be_bytes(*word));
    Some(Commitment {
        words: (words.next()?, words.next()?, words.next()?, words.next()?),
    })
}

pub(crate) fn vouch(snapshot: &FactSnapshot, stored: &str, receipt: &Receipt) -> Option<Vouched> {
    let stored = WrittenRow {
        world: &snapshot.world,
        object_type: &snapshot.object_type,
        id: &snapshot.key,
        version: snapshot.version,
        commitment: commitment(stored)?,
    };
    receipt.body.written.iter().find_map(|row| {
        let receipted = WrittenRow {
            world: &receipt.body.world,
            object_type: &row.object_type,
            id: &row.key,
            version: row.version,
            commitment: commitment(row.snapshot_sha256.as_deref()?)?,
        };
        Vouched::by_receipt(stored, receipted)
    })
}

#[derive(Debug)]
struct Shape {
    columns: usize,
    added: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) root: String,
    pub(crate) after: String,
    pub(crate) stopped: u8,
    pub(crate) failed: u8,
    pub(crate) rows: usize,
    pub(crate) unread: u8,
}

impl Place {
    pub(crate) const fn new(root: String, after: String) -> Self {
        Self {
            root,
            after,
            stopped: 0,
            failed: 0,
            rows: PROVE_ROWS,
            unread: 0,
        }
    }

    fn moved(&self, after: String) -> Self {
        Self {
            rows: self.rows.saturating_mul(2).min(PROVE_ROWS),
            ..Self::new(self.root.clone(), after)
        }
    }

    fn past(&self, unread: String) -> Self {
        Self {
            rows: 1,
            unread: self.unread.saturating_add(1),
            ..Self::new(self.root.clone(), unread)
        }
    }

    fn after_failure(&self) -> Option<Self> {
        if self.rows > 1 {
            return Some(Self {
                rows: self.rows / 2,
                ..self.clone()
            });
        }
        let failed = self.failed.saturating_add(1);
        (failed < TRIES).then(|| Self {
            failed,
            ..self.clone()
        })
    }

    fn may_stop(&self) -> bool {
        self.stopped.saturating_add(1) < TRIES
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Checked {
    Stopped,
    All(Vec<i64>),
    Until { last: String, unproven: Vec<i64> },
}

#[derive(Debug, Default)]
enum Walk {
    #[default]
    Start,
    At(Place),
    Rested {
        until: u64,
    },
}

#[derive(Debug, Default)]
pub(crate) struct RecordProofs {
    external: Option<u64>,
    model_hash: String,
    releases: Vec<String>,
    shapes: BTreeMap<(String, u16), Shape>,
    proven: BTreeMap<u64, (Vouched, u16)>,
    walk: Walk,
    again: bool,
    left_out: bool,
    pause: u64,
}

impl RecordProofs {
    fn refresh(&mut self, external: Option<u64>, model_hash: &str) {
        if external.is_none() || self.external != external {
            *self = Self {
                external,
                ..Self::default()
            };
        }
        if self.model_hash != model_hash {
            model_hash.clone_into(&mut self.model_hash);
            self.shapes.clear();
            self.walk = Walk::Start;
            self.again = false;
            self.left_out = false;
            self.pause = 0;
        }
    }

    pub(crate) fn place(&self) -> Option<Place> {
        match &self.walk {
            Walk::At(place) => Some(place.clone()),
            Walk::Start | Walk::Rested { .. } => None,
        }
    }

    fn walk_on(&mut self, next: Option<Place>, now_ms: u64) {
        if let Some(place) = next {
            self.walk = Walk::At(place);
            return;
        }
        self.pause = if self.left_out {
            let longer = self.pause.saturating_mul(2);
            longer.clamp(PROVE_REST_AGAIN_MS, PROVE_AGAIN_MS)
        } else {
            0
        };
        let pause = std::num::NonZeroU64::new(self.pause).map_or(PROVE_AGAIN_MS, u64::from);
        let until = now_ms.saturating_add(pause);
        self.walk = Walk::Rested { until };
    }

    fn serves(&self, model_hash: &str) -> bool {
        self.external.is_some() && self.model_hash == model_hash
    }

    fn known(&self, object_type: &str, stored: Commitment) -> Option<(&Vouched, &str, &Shape)> {
        let (vouched, release) = self.proven.get(&stored.words.0)?;
        let shape = self.shapes.get(&(object_type.to_owned(), *release))?;
        Some((vouched, self.releases.get(usize::from(*release))?, shape))
    }

    fn remember(
        &mut self,
        (stored, vouched): (Commitment, Vouched),
        snapshot: FactSnapshot,
        shape: Shape,
    ) {
        let known = self
            .releases
            .iter()
            .position(|hash| *hash == snapshot.model_hash);
        let Ok(release) = u16::try_from(known.unwrap_or(self.releases.len())) else {
            return;
        };
        if known.is_none() {
            if self.releases.len() >= RELEASES {
                return;
            }
            self.releases.push(snapshot.model_hash);
        }
        let key = (snapshot.object_type, release);
        if self.proven.len() >= PROVEN_RECORDS
            || (self.shapes.len() >= SHAPES && !self.shapes.contains_key(&key))
        {
            return;
        }
        self.shapes.insert(key, shape);
        self.proven.insert(stored.words.0, (vouched, release));
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub(crate) fn refresh_record_proofs(&self) -> Result<(), CellError> {
        if let Some(proofs) = self.record_proofs {
            let external = self.conn.external_data_version()?;
            proofs
                .borrow_mut()
                .refresh(external, self.model.model_hash());
        }
        Ok(())
    }

    pub(crate) fn proven_record_matches(
        &self,
        world: &str,
        record: &ObjectRecord,
        stored: &str,
    ) -> Result<bool, CellError> {
        let (Some(proofs), Some(stored)) = (self.record_proofs, commitment(stored)) else {
            return Ok(false);
        };
        let proofs = proofs.borrow();
        if !proofs.serves(self.model.model_hash()) {
            return Ok(false);
        }
        let Some((vouched, model_hash, shape)) = proofs.known(&record.object_type, stored) else {
            return Ok(false);
        };
        if shape.columns != record.values.len()
            || !shape
                .added
                .iter()
                .all(|(name, value)| record.values.get(name) == Some(value))
        {
            return Ok(false);
        }
        let prior: BTreeMap<&String, &Value> = record
            .values
            .iter()
            .filter(|(name, _)| !shape.added.contains_key(*name))
            .collect();
        let live = self.snapshot_hash_under(world, record, model_hash, prior)?;
        let Some(live) = commitment(&live) else {
            return Ok(false);
        };
        Ok(Vouched::admits(vouched, stored, live))
    }

    pub(crate) fn remember_record(
        &self,
        stored: &str,
        vouched: Option<Vouched>,
        snapshot: FactSnapshot,
        added: BTreeMap<String, Value>,
        columns: usize,
    ) {
        if let (Some(proofs), Some(stored), Some(vouched)) =
            (self.record_proofs, commitment(stored), vouched)
        {
            let mut proofs = proofs.borrow_mut();
            if proofs.serves(self.model.model_hash()) {
                proofs.remember((stored, vouched), snapshot, Shape { columns, added });
            }
        }
    }

    fn next_root(&self, after: Option<&str>) -> Option<String> {
        self.model
            .object_types()
            .map(|object| object.name.as_str())
            .filter(|name| self.root_type(name).is_ok_and(|root| root == *name))
            .filter(|name| after.is_none_or(|after| *name > after))
            .min()
            .map(str::to_owned)
    }

    pub(crate) fn records_before_release(
        &self,
        place: &Place,
        spent: &dyn Fn() -> Duration,
    ) -> Result<(Vec<Receipted>, Option<String>), CellError> {
        let root = place.root.as_str();
        if crate::history_selection::storage_root(root, self.model.chain(root)?) != Some(root) {
            return Err(CellError::UnknownObjectType(root.to_owned()));
        }
        let search = older_records();
        let mut older: Vec<(String, i64, i64)> = Vec::new();
        let mut last = place.after.clone();
        let mut left = place.rows;
        let ended = loop {
            let portion = left.min(PROVE_PORTION);
            let limit =
                i64::try_from(portion).map_err(|_error| CellError::OutOfRange("proof portion"))?;
            let rows = self
                .conn
                .query(&search, params![MAIN_WORLD, root, last.as_str(), limit])?;
            let short = rows.len() < portion;
            for row in rows.into_iter().map(SqlRow) {
                last = row.get(0)?;
                let written: Option<i64> = row.get(2)?;
                let installed: Option<i64> = row.get(3)?;
                if let Some(commit) = written
                    && installed.is_some_and(|installed| commit < installed)
                {
                    older.push((last.clone(), row.get(1)?, commit));
                }
                if older.len() >= PROVE_RECORDS {
                    break;
                }
            }
            left = left.saturating_sub(portion);
            let full = older.len() >= PROVE_RECORDS;
            if short || full || left == 0 || spent() > SLOW_READS {
                break short && !full;
            }
        };
        Ok((self.with_hashes(root, older)?, (!ended).then_some(last)))
    }

    fn record_after(&self, place: &Place) -> Result<Option<String>, CellError> {
        let root = place.root.as_str();
        if crate::history_selection::storage_root(root, self.model.chain(root)?) != Some(root) {
            return Err(CellError::UnknownObjectType(root.to_owned()));
        }
        self.conn
            .query(
                &next_record(),
                params![MAIN_WORLD, root, place.after.as_str()],
            )?
            .into_iter()
            .next()
            .map(|row| SqlRow(row).get(0))
            .transpose()
    }

    pub(crate) fn with_hashes(
        &self,
        root: &str,
        older: Vec<(String, i64, i64)>,
    ) -> Result<Vec<Receipted>, CellError> {
        if crate::history_selection::storage_root(root, self.model.chain(root)?) != Some(root) {
            return Err(CellError::UnknownObjectType(root.to_owned()));
        }
        if older.is_empty() {
            return Ok(Vec::new());
        }
        let mut hashes = self
            .conn
            .query(
                &older_hashes(),
                params![MAIN_WORLD, root, crate::read::batch_binding(&older)?],
            )?
            .into_iter()
            .map(SqlRow)
            .map(|row| Ok((row.get(0)?, row.get(1)?)))
            .collect::<Result<BTreeMap<String, String>, CellError>>()?;
        Ok(older
            .into_iter()
            .map(|(id, _, commit)| Receipted {
                stored: hashes.remove(&id),
                id,
                commit,
            })
            .collect())
    }

    pub(crate) fn prove_afresh(
        &self,
        root: &str,
        rows: &[Receipted],
        may_stop: bool,
        spent: &dyn Fn() -> Duration,
    ) -> Result<Checked, CellError> {
        let stops = || may_stop && !rows.is_empty() && spent() > SLOW_READS;
        if stops() {
            return Ok(Checked::Stopped);
        }
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        let mut records: BTreeMap<String, ObjectRecord> = self
            .governed_objects(MAIN_WORLD, root, &ids)?
            .into_iter()
            .map(|record| (record.id.clone(), record))
            .collect();
        if stops() {
            return Ok(Checked::Stopped);
        }
        let mut unproven = Vec::new();
        let mut left = rows.iter();
        while let Some(row) = left.next() {
            let matches = match (row.stored.as_deref(), records.remove(&row.id)) {
                (None, _) => false,
                (Some(_), None) => self
                    .was_deleted_last(MAIN_WORLD, root, &row.id)
                    .unwrap_or(false),
                (Some(stored), Some(record)) => {
                    if let (Some(proofs), Some(stored)) = (self.record_proofs, commitment(stored)) {
                        proofs.borrow_mut().proven.remove(&stored.words.0);
                    }
                    self.current_record_matches(MAIN_WORLD, &record, stored)
                        .unwrap_or(false)
                }
            };
            if !matches {
                unproven.push(row.commit);
            }
            if !left.as_slice().is_empty() && spent() > SLOW_READS {
                return Ok(Checked::Until {
                    last: row.id.clone(),
                    unproven,
                });
            }
        }
        Ok(Checked::All(unproven))
    }

    fn next_place(&self, after: Option<&str>) -> Option<Place> {
        self.next_root(after)
            .map(|root| Place::new(root, String::new()))
    }
}

impl<E: SqlEngine> HostStore<E> {
    #[must_use]
    pub fn has_unproven_records(&self) -> bool {
        let proofs = self.record_proofs.borrow();
        self.has_uncounted_records()
            || self.has_unfilled_tallies()
            || !proofs.serves(self.model.model_hash())
            || (!proofs.again && !matches!(proofs.walk, Walk::Rested { .. }))
    }

    #[must_use]
    pub fn next_turn(&self) -> Option<Duration> {
        if self.has_uncounted_records()
            || self.has_unfilled_tallies()
            || self.has_unplanned_tallies()
        {
            Some(COUNTING_TURN)
        } else {
            self.has_unproven_records().then_some(CHECKING_TURN)
        }
    }

    fn unread(&self, root: &str, the_rest: bool) -> Result<(), CellError> {
        let which = if the_rest { "the rest" } else { "1 records" };
        self.enforce_invariant_failed_fmt(
            "CELL-RECORD-PROOF-1",
            format_args!("{which} of {root} cannot be read and stayed unchecked"),
        )
    }

    pub fn prove_next_records(
        &self,
        now_ms: u64,
        spent: &dyn Fn() -> Duration,
    ) -> Result<Portion, CellError> {
        if let Some(step) = self.count_next_records(now_ms)? {
            return Ok(match step {
                ProofStep::More => Portion::Counting,
                step @ (ProofStep::Counted | ProofStep::Paced | ProofStep::Rested) => {
                    Portion::Last(step)
                }
            });
        }
        if self.fill_next_tallies()? {
            return Ok(Portion::Counting);
        }
        let receipts = RefCell::default();
        let reader = self
            .served_reader()
            .with_transaction_verified_receipts(&receipts);
        reader.check_live()?;
        reader.refresh_record_proofs()?;
        let mut proofs = self.record_proofs.borrow_mut();
        if let Walk::Rested { until } = proofs.walk {
            if now_ms < until {
                return Ok(Portion::Last(ProofStep::Rested));
            }
            proofs.walk = Walk::Start;
            proofs.again = true;
            proofs.left_out = false;
        }
        let Some(place) = proofs.place().or_else(|| reader.next_place(None)) else {
            proofs.walk_on(None, now_ms);
            return Ok(Portion::Last(ProofStep::Rested));
        };
        drop(proofs);
        let checked = self.conn.read_snapshot(|| {
            let (rows, next) = reader.records_before_release(&place, spent)?;
            let checked = reader.prove_afresh(&place.root, &rows, place.may_stop(), spent)?;
            Ok((checked, next))
        });
        let root = &place.root;
        let following = || reader.next_place(Some(root));
        let mut left_out = false;
        let (unproven, next, early, failed) = match checked {
            Ok((Checked::Stopped, _)) => {
                let stopped = place.stopped.saturating_add(1);
                let again = Place {
                    stopped,
                    ..place.clone()
                };
                (Vec::new(), Some(again), true, None)
            }
            Ok((Checked::Until { last, unproven }, _)) => {
                (unproven, Some(place.moved(last)), true, None)
            }
            Ok((Checked::All(unproven), next)) => {
                let next = next.map(|id| place.moved(id));
                (unproven, next.or_else(following), false, None)
            }
            Err(error) => {
                if let Some(narrower) = place.after_failure() {
                    (Vec::new(), Some(narrower), false, Some(error))
                } else {
                    let passed = if place.unread.saturating_add(1) < UNREAD_IN_A_ROW {
                        reader.record_after(&place).transpose()
                    } else {
                        Some(Err(CellError::OutOfRange("unread records in a row")))
                    };
                    left_out = passed.is_some();
                    let error = match &passed {
                        Some(id) => self.unread(root, id.is_err()).err(),
                        None => Some(error),
                    };
                    let next = passed.and_then(Result::ok).map(|id| place.past(id));
                    (Vec::new(), next.or_else(following), false, error)
                }
            }
        };
        let mut proofs = self.record_proofs.borrow_mut();
        proofs.left_out |= left_out;
        proofs.walk_on(next, now_ms);
        let done = match (&proofs.walk, proofs.again, early) {
            (Walk::Rested { .. }, _, _) => Portion::Last(ProofStep::Rested),
            (_, true, _) => Portion::Last(ProofStep::Paced),
            (_, false, true) => Portion::Last(ProofStep::More),
            (_, false, false) => Portion::Checking,
        };
        drop(proofs);
        if let Some(error) = failed {
            return Err(error);
        }
        if let Some(first) = unproven.iter().min() {
            self.enforce_invariant_failed_fmt(
                "CELL-RECORD-PROOF-1",
                format_args!(
                    "{} records of {root} do not match their receipts, the first at commit {first}",
                    unproven.len()
                ),
            )?;
        }
        Ok(done)
    }
}
