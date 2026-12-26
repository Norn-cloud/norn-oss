use std::cell::RefCell;
use std::collections::BTreeMap;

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
const PROVE_RECORDS: usize = 32;
const PROVE_WINDOW: i64 = 1_024;
const PROVE_AGAIN_MS: u64 = 86_400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofStep {
    More,
    Counted,
    Paced,
    Rested,
}

struct Receipted {
    id: String,
    stored: String,
    commit: i64,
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

#[derive(Debug, Default)]
enum Walk {
    #[default]
    Start,
    After {
        root: String,
        id: String,
    },
    Rested {
        since: u64,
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
        }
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

    fn records_before_release(
        &self,
        root: &str,
        after: &str,
    ) -> Result<(Vec<Receipted>, Option<String>), CellError> {
        if crate::history_selection::storage_root(root, self.model.chain(root)?) != Some(root) {
            return Err(CellError::UnknownObjectType(root.to_owned()));
        }
        let rows = self.conn.query(
            &format!(
                r#"SELECT v.id, fv.hash, fv.commit_seq, fv.commit_seq < (
                    SELECT d.commit_seq FROM "{DEFINITION_ACTIVE}" AS a
                    JOIN "{DEFINITION_VERSION}" AS d ON d.version = a.version WHERE a.id = 1)
                FROM "{VERSIONS}" AS v LEFT JOIN "{FACT_VALUES}" AS fv
                    ON fv.world = v.world AND fv.root_type = v.root_type
                    AND fv.id = v.id AND fv.version = v.version
                WHERE v.world = ?1 AND v.root_type = ?2 AND v.id > ?3 ORDER BY v.id LIMIT ?4"#
            ),
            params![MAIN_WORLD, root, after, PROVE_WINDOW],
        )?;
        let mut last = None;
        let mut found = Vec::new();
        let full = i64::try_from(rows.len()).is_ok_and(|rows| rows == PROVE_WINDOW);
        for row in rows.into_iter().map(SqlRow) {
            let id: String = row.get(0)?;
            last = Some(id.clone());
            if row.get::<Option<i64>>(3)? == Some(1) {
                found.push(Receipted {
                    id,
                    stored: row.get(1)?,
                    commit: row.get(2)?,
                });
            }
            if found.len() == PROVE_RECORDS {
                return Ok((found, last));
            }
        }
        Ok((found, last.filter(|_| full)))
    }

    fn prove_afresh(&self, root: &str, rows: &[Receipted]) -> Result<Vec<i64>, CellError> {
        let by_id: BTreeMap<&str, &Receipted> =
            rows.iter().map(|row| (row.id.as_str(), row)).collect();
        let ids: Vec<&str> = by_id.keys().copied().collect();
        let mut unproven = Vec::new();
        for record in self.governed_objects(MAIN_WORLD, root, &ids)? {
            let Some(row) = by_id.get(record.id.as_str()) else {
                continue;
            };
            if let (Some(proofs), Some(stored)) = (self.record_proofs, commitment(&row.stored)) {
                proofs.borrow_mut().proven.remove(&stored.words.0);
            }
            if !self
                .current_record_matches(MAIN_WORLD, &record, &row.stored)
                .unwrap_or(false)
            {
                unproven.push(row.commit);
            }
        }
        Ok(unproven)
    }
}

impl<E: SqlEngine> HostStore<E> {
    #[must_use]
    pub fn has_unproven_records(&self) -> bool {
        let proofs = self.record_proofs.borrow();
        self.has_uncounted_records()
            || self.has_unindexed_records()
            || !proofs.serves(self.model.model_hash())
            || (!proofs.again && !matches!(proofs.walk, Walk::Rested { .. }))
    }

    pub fn prove_next_records(&self, now_ms: u64) -> Result<ProofStep, CellError> {
        if let Some(step) = self.count_next_records(now_ms)? {
            return Ok(step);
        }
        if let Some(step) = self.index_next_records(now_ms)? {
            return Ok(step);
        }
        let receipts = RefCell::default();
        let reader = self
            .served_reader()
            .with_transaction_verified_receipts(&receipts);
        reader.check_live()?;
        reader.refresh_record_proofs()?;
        let mut proofs = self.record_proofs.borrow_mut();
        if let Walk::Rested { since } = proofs.walk {
            if now_ms < since.saturating_add(PROVE_AGAIN_MS) {
                return Ok(ProofStep::Rested);
            }
            proofs.walk = Walk::Start;
            proofs.again = true;
        }
        let position = match &proofs.walk {
            Walk::After { root, id } => Some((root.clone(), id.clone())),
            Walk::Start | Walk::Rested { .. } => {
                reader.next_root(None).map(|root| (root, String::new()))
            }
        };
        let Some((root, after)) = position else {
            proofs.walk = Walk::Rested { since: now_ms };
            return Ok(ProofStep::Rested);
        };
        drop(proofs);
        let proved = self.conn.read_snapshot(|| {
            let (rows, next) = reader.records_before_release(&root, &after)?;
            Ok((reader.prove_afresh(&root, &rows)?, next))
        });
        let (unproven, next, failed) = match proved {
            Ok((unproven, next)) => (unproven, next, None),
            Err(error) => (Vec::new(), None, Some(error)),
        };
        let mut proofs = self.record_proofs.borrow_mut();
        proofs.walk = next
            .map(|id| (root.clone(), id))
            .or_else(|| {
                reader
                    .next_root(Some(&root))
                    .map(|root| (root, String::new()))
            })
            .map_or(Walk::Rested { since: now_ms }, |(root, id)| Walk::After {
                root,
                id,
            });
        let step = match (&proofs.walk, proofs.again) {
            (Walk::Rested { .. }, _) => ProofStep::Rested,
            (_, true) => ProofStep::Paced,
            (_, false) => ProofStep::More,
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
        Ok(step)
    }
}
