//! Reuse a normalized-key proof only while every input table is unchanged.
//! Cached keys still spend their original share of the cell-wide scan budget.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use norn_checker::{EffectiveKey, EffectiveObjectType};
use norn_projections::ObjectTable;

use super::{MAX_BYTES, MAX_ROWS, check_key, validate};
use crate::identity::subtype::KeyRows;
use crate::{CellError, StoreReader, engine::SqlEngine};

#[derive(Debug, Default)]
pub(crate) struct IdentityCache(Mutex<Option<(Arc<()>, Arc<IdentityProof>)>>);

impl IdentityCache {
    fn get(&self, cell: &Arc<()>, epoch: u64) -> Option<Arc<IdentityProof>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|(owner, proof)| Arc::ptr_eq(owner, cell) && proof.epoch == epoch)
            .map(|(_, proof)| Arc::clone(proof))
    }

    pub(crate) fn remember(&self, cell: &Arc<()>, proof: IdentityProof) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((Arc::clone(cell), Arc::new(proof)));
    }
}

#[derive(Debug)]
pub(crate) struct IdentityProof {
    epoch: u64,
    revisions: Vec<u64>,
    costs: Vec<ScanCost>,
}

#[derive(Clone, Copy, Debug)]
struct ScanCost {
    rows: usize,
    bytes: usize,
}

impl ScanCost {
    fn deduct(self, rows: &mut usize, bytes: &mut usize) -> Result<(), CellError> {
        *rows = rows
            .checked_sub(self.rows)
            .ok_or(CellError::OutOfRange("normalized identity scan rows"))?;
        *bytes = bytes
            .checked_sub(self.bytes)
            .ok_or(CellError::OutOfRange("normalized identity scan bytes"))?;
        Ok(())
    }
}

struct KeySource<'a> {
    object: &'a EffectiveObjectType,
    key: &'a EffectiveKey,
    owner: &'a ObjectTable,
    inherited: bool,
    tables: std::ops::Range<usize>,
}

fn is_subtype_key(names: &BTreeSet<&norn_ir::KeyName>, key: &EffectiveKey) -> bool {
    names.contains(&key.name)
}

pub(crate) fn validate_for_commit<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    cell: &Arc<()>,
) -> Result<Option<IdentityProof>, CellError> {
    let model = reader.model();
    let mut keys = Vec::new();
    let mut tables = Vec::new();
    for object in model.identity_objects() {
        let mut applicable = super::keys(object).peekable();
        if applicable.peek().is_none() {
            continue;
        }
        let owner = model.table(object.name.as_str())?;
        let subtype_keys: BTreeSet<_> = owner.subtype_keys.iter().map(|table| &table.key).collect();
        let base_table = tables.len();
        tables.push(owner.table.as_str());
        let base_table = base_table..tables.len();
        let mut lineage_tables = None;
        for key in applicable {
            if keys.len() >= MAX_ROWS {
                return validate(reader).map(|()| None);
            }
            let inherited = is_subtype_key(&subtype_keys, key);
            let tables = if !inherited {
                base_table.clone()
            } else if let Some(lineage) = &lineage_tables {
                std::ops::Range::clone(lineage)
            } else {
                let start = tables.len();
                tables.extend(
                    model
                        .tables(object.name.as_str())?
                        .into_iter()
                        .map(|table| table.table.as_str()),
                );
                let lineage = start..tables.len();
                lineage_tables = Some(lineage.clone());
                lineage
            };
            keys.push(KeySource {
                object,
                key,
                owner,
                inherited,
                tables,
            });
        }
    }
    if keys.is_empty() {
        return Ok(None);
    }
    let Some((epoch, revisions)) = reader.conn.table_write_revisions(&tables)? else {
        validate(reader)?;
        return Ok(None);
    };
    if revisions.len() != tables.len() {
        validate(reader)?;
        return Ok(None);
    }
    let previous = model.identity_cache().get(cell, epoch);
    let mut costs = Vec::with_capacity(keys.len());
    let mut rows = MAX_ROWS;
    let mut bytes = MAX_BYTES;
    for (index, key) in keys.into_iter().enumerate() {
        let cached = previous.as_ref().and_then(|proof| {
            (revisions.get(key.tables.clone()) == proof.revisions.get(key.tables))
                .then(|| proof.costs.get(index).copied())
                .flatten()
        });
        let cost = if let Some(cost) = cached {
            cost.deduct(&mut rows, &mut bytes)?;
            cost
        } else {
            let source = KeyRows::new(model, key.owner, key.inherited)?;
            let (before_rows, before_bytes) = (rows, bytes);
            check_key(
                reader.conn,
                &source,
                key.object,
                key.key,
                &mut rows,
                &mut bytes,
            )?;
            ScanCost {
                rows: before_rows.saturating_sub(rows),
                bytes: before_bytes.saturating_sub(bytes),
            }
        };
        costs.push(cost);
    }
    Ok(Some(IdentityProof {
        epoch,
        revisions,
        costs,
    }))
}
