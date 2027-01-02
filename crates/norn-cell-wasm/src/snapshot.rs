use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use norn_ir::v2::claims::ClaimRef;
use norn_ir::{ObjectTypeName, RuntimeObject};
use norn_kernel::{
    ACTION_CALL_TYPE, CellCommit, CellHost, CommitError, CommitReceipt, DueTimer, FactKey,
    FactState, FactVersion, LinkKey, LinkState, Observed, Performed,
};
use serde::{Deserialize, Serialize};

use crate::decide::Principal;

const UNKNOWN_LINEAGE: &str = "norn.unknown-lineage";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Row {
    pub object_type: ObjectTypeName,
    pub key: String,
    pub version: u64,
    pub values: Option<RuntimeObject>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub markings: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    pub principal: Principal,
    #[serde(default)]
    pub rows: Vec<Row>,
    #[serde(default)]
    pub consumed: BTreeSet<ClaimRef>,
    pub now_ms: u64,
    #[serde(default)]
    pub scope_key: String,
    #[serde(default)]
    pub version: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unpredictable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Delta {
    pub scope_key: String,
    pub base_version: u64,
    pub version: u64,
    #[serde(default)]
    pub rows: Vec<Row>,
    #[serde(default)]
    pub consumed: Vec<ClaimRef>,
    #[serde(default)]
    pub now_ms: Option<u64>,
}

impl Snapshot {
    pub fn capture<H: CellHost + ?Sized>(
        host: &H,
        principal: Principal,
        keys: &[FactKey],
        consumed: BTreeSet<ClaimRef>,
        now_ms: u64,
    ) -> Result<Self, H::Error> {
        Self::capture_with(
            host,
            principal,
            keys,
            consumed,
            now_ms,
            |key, version, properties| {
                let Some(occurrence) = host.fact_property_markings(key, version, Some(&[]))? else {
                    return Ok(None);
                };
                let mut markings = BTreeMap::from([(String::new(), occurrence.clone())]);
                if properties.is_empty() {
                    return Ok(Some(markings));
                }
                if let Some(all) = host.fact_property_markings(key, version, Some(properties))?
                    && all == occurrence
                {
                    for &property in properties {
                        markings.insert(property.to_owned(), occurrence.clone());
                    }
                    return Ok(Some(markings));
                }
                for &property in properties {
                    let one = [property];
                    if let Some(found) =
                        host.fact_property_markings(key, version, Some(one.as_slice()))?
                    {
                        markings.insert(property.to_owned(), found);
                    }
                }
                Ok(Some(markings))
            },
        )
    }

    pub fn capture_with<H: CellHost + ?Sized>(
        host: &H,
        principal: Principal,
        keys: &[FactKey],
        consumed: BTreeSet<ClaimRef>,
        now_ms: u64,
        mut load_markings: impl FnMut(
            &FactKey,
            FactVersion,
            &[&str],
        )
            -> Result<Option<BTreeMap<String, BTreeSet<String>>>, H::Error>,
    ) -> Result<Self, H::Error> {
        let mut rows = Vec::with_capacity(keys.len());
        let mut unpredictable = false;
        let clearance: BTreeSet<String> = principal.clearance.iter().map(|m| m.0.clone()).collect();
        for key in keys {
            let state = host.load(key)?;
            if !state.exists() {
                continue;
            }
            let prop_names: Vec<&str> = state
                .values
                .iter()
                .flat_map(BTreeMap::keys)
                .map(String::as_str)
                .collect();
            let Some(mut markings) = load_markings(key, state.version, &prop_names)? else {
                continue;
            };
            markings.retain(|name, _| name.is_empty() || prop_names.contains(&name.as_str()));
            if !markings.get("").is_some_and(|occurrence| {
                !occurrence.contains(UNKNOWN_LINEAGE) && occurrence.is_subset(&clearance)
            }) {
                continue;
            }
            let missing_lineage: Vec<&str> = prop_names
                .iter()
                .copied()
                .filter(|name| !markings.contains_key(*name))
                .collect();
            if key.object_type.as_str() == ACTION_CALL_TYPE {
                unpredictable |= !missing_lineage.is_empty();
            } else if !missing_lineage.is_empty() {
                let mut unknown = markings.get("").cloned().unwrap_or_default();
                unknown.insert(UNKNOWN_LINEAGE.to_owned());
                for name in missing_lineage {
                    markings.insert(name.to_owned(), unknown.clone());
                }
            }
            let values = state
                .values
                .map(|values| cleared(values, &markings, &clearance));
            rows.push(Row {
                object_type: key.object_type.clone(),
                key: key.key.clone(),
                version: state.version.0,
                values,
                markings,
            });
        }
        Ok(Self {
            principal,
            rows,
            consumed,
            now_ms,
            scope_key: String::new(),
            version: 0,
            unpredictable,
        })
    }

    #[must_use]
    pub fn pinned(self, scope_key: impl Into<String>, version: u64) -> Self {
        Self {
            scope_key: scope_key.into(),
            version,
            ..self
        }
    }

    pub fn apply(&mut self, delta: Delta) -> Result<(), DeltaRefused> {
        validate_delta(&self.scope_key, self.version, &delta)?;
        self.version = delta.version;
        let monotonic_now = delta.now_ms.map(|ts| self.now_ms.max(ts));
        self.merge(delta.rows, delta.consumed, monotonic_now);
        Ok(())
    }

    pub(crate) fn merge(&mut self, rows: Vec<Row>, consumed: Vec<ClaimRef>, now_ms: Option<u64>) {
        if !rows.is_empty() {
            let mut index: BTreeMap<FactKey, usize> = self
                .rows
                .iter()
                .enumerate()
                .map(|(pos, row)| (row.fact_key(), pos))
                .collect();
            for row in rows {
                let key = row.fact_key();
                if let Some(&pos) = index.get(&key) {
                    if let Some(slot) = self.rows.get_mut(pos) {
                        *slot = row;
                    }
                } else {
                    let pos = self.rows.len();
                    self.rows.push(row);
                    index.insert(key, pos);
                }
            }
        }
        self.consumed.extend(consumed);
        if let Some(now_ms) = now_ms {
            self.now_ms = now_ms;
        }
    }

    #[must_use]
    pub fn host(&self) -> SnapshotHost {
        let rows: BTreeMap<FactKey, Row> = self
            .rows
            .iter()
            .map(|row| (row.fact_key(), row.clone()))
            .collect();
        SnapshotHost {
            base: Arc::new(rows),
            overlay: BTreeMap::new(),
        }
    }
}

impl Row {
    pub(crate) fn fact_key(&self) -> FactKey {
        FactKey {
            object_type: self.object_type.clone(),
            key: self.key.clone(),
        }
    }

    fn has_cleared_field(&self) -> bool {
        self.values.as_ref().is_some_and(|values| {
            self.markings
                .keys()
                .any(|property| !property.is_empty() && !values.contains_key(property))
        })
    }
}

pub(crate) fn validate_delta(
    scope_key: &str,
    version: u64,
    delta: &Delta,
) -> Result<(), DeltaRefused> {
    if scope_key.is_empty() || delta.scope_key != scope_key {
        return Err(DeltaRefused::Scope {
            expected: scope_key.to_owned(),
            got: delta.scope_key.clone(),
        });
    }
    if delta.base_version != version {
        return Err(DeltaRefused::OutOfOrder {
            expected: version,
            got: delta.base_version,
        });
    }
    if delta.version <= delta.base_version {
        return Err(DeltaRefused::NotAdvancing {
            base: delta.base_version,
            version: delta.version,
        });
    }
    Ok(())
}

fn cleared(
    values: RuntimeObject,
    markings: &BTreeMap<String, BTreeSet<String>>,
    clearance: &BTreeSet<String>,
) -> RuntimeObject {
    values
        .into_iter()
        .filter(|(property, _)| {
            markings.get(property).is_some_and(|marked| {
                !marked.contains(UNKNOWN_LINEAGE) && marked.is_subset(clearance)
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeltaRefused {
    Scope { expected: String, got: String },
    OutOfOrder { expected: u64, got: u64 },
    NotAdvancing { base: u64, version: u64 },
}

impl DeltaRefused {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Scope { .. } => "delta.scope_mismatch",
            Self::OutOfOrder { .. } => "delta.out_of_order",
            Self::NotAdvancing { .. } => "delta.not_advancing",
        }
    }
}

impl fmt::Display for DeltaRefused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = self.code();
        match self {
            Self::Scope { expected, got } => {
                write!(
                    formatter,
                    "{code}: the cell pins scope {expected:?}, got {got:?}"
                )
            }
            Self::OutOfOrder { expected, got } => {
                write!(
                    formatter,
                    "{code}: the cell is at version {expected}, got base {got}"
                )
            }
            Self::NotAdvancing { base, version } => {
                write!(
                    formatter,
                    "{code}: version {version} does not follow base {base}"
                )
            }
        }
    }
}

impl std::error::Error for DeltaRefused {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOnly;

impl fmt::Display for ReadOnly {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the local cell reads a pinned snapshot and never commits")
    }
}

impl std::error::Error for ReadOnly {}

#[derive(Debug, Clone, Default)]
pub struct SnapshotHost {
    base: Arc<BTreeMap<FactKey, Row>>,
    overlay: BTreeMap<FactKey, Row>,
}

impl SnapshotHost {
    pub(crate) fn from_rows(rows: Vec<Row>) -> Self {
        Self {
            base: Arc::new(rows.into_iter().map(|row| (row.fact_key(), row)).collect()),
            overlay: BTreeMap::new(),
        }
    }

    pub(crate) fn get(&self, key: &FactKey) -> Option<&Row> {
        self.overlay.get(key).or_else(|| self.base.get(key))
    }

    #[must_use]
    pub fn withholds(&self, key: &FactKey) -> bool {
        self.get(key).is_some_and(Row::has_cleared_field)
    }

    pub(crate) fn for_each_of_type(
        &self,
        object_type: &ObjectTypeName,
        mut visit: impl FnMut(&Row) -> bool,
    ) {
        let start = FactKey {
            object_type: object_type.clone(),
            key: String::new(),
        };
        if self.overlay.is_empty() {
            for (key, row) in self.base.range(start..) {
                if &key.object_type != object_type || !visit(row) {
                    break;
                }
            }
            return;
        }
        let mut base_iter = self
            .base
            .range(start.clone()..)
            .take_while(|(key, _)| &key.object_type == object_type)
            .peekable();
        let mut over_iter = self
            .overlay
            .range(start..)
            .take_while(|(key, _)| &key.object_type == object_type)
            .peekable();
        loop {
            let next_row = match (base_iter.peek(), over_iter.peek()) {
                (Some((bk, _)), Some((ok, _))) => match bk.cmp(ok) {
                    std::cmp::Ordering::Less => base_iter.next().map(|(_, r)| r),
                    std::cmp::Ordering::Equal => {
                        let _shadowed = base_iter.next();
                        over_iter.next().map(|(_, r)| r)
                    }
                    std::cmp::Ordering::Greater => over_iter.next().map(|(_, r)| r),
                },
                (Some(_), None) => base_iter.next().map(|(_, r)| r),
                (None, Some(_)) => over_iter.next().map(|(_, r)| r),
                (None, None) => None,
            };
            let Some(row) = next_row else {
                break;
            };
            if !visit(row) {
                break;
            }
        }
    }

    pub(crate) fn entry_mut_cow(
        &mut self,
        key: FactKey,
        allow_existing: impl FnOnce(&Row) -> bool,
        make_vacant: impl FnOnce() -> Row,
    ) -> Option<&mut Row> {
        if self.overlay.contains_key(&key) {
            let existing = self.overlay.get(&key)?;
            if !allow_existing(existing) {
                return None;
            }
            return self.overlay.get_mut(&key);
        }
        if let Some(base_row) = self.base.get(&key) {
            if !allow_existing(base_row) {
                return None;
            }
            let cloned = base_row.clone();
            return Some(self.overlay.entry(key).or_insert(cloned));
        }
        Some(self.overlay.entry(key).or_insert_with(make_vacant))
    }

    pub(crate) fn upsert(&mut self, row: Row) {
        let key = row.fact_key();
        if self.overlay.is_empty()
            && let Some(base) = Arc::get_mut(&mut self.base)
        {
            base.insert(key, row);
        } else {
            self.overlay.insert(key, row);
        }
    }
}

impl CellHost for SnapshotHost {
    type Event = ();
    type Command = ();
    type Input = ();
    type Error = ReadOnly;

    fn load(&self, key: &FactKey) -> Result<FactState, ReadOnly> {
        Ok(self
            .get(key)
            .map_or_else(FactState::default, |row| FactState {
                version: FactVersion(row.version),
                values: row.values.clone(),
            }))
    }

    fn fact_property_markings(
        &self,
        key: &FactKey,
        version: FactVersion,
        properties: Option<&[&str]>,
    ) -> Result<Option<BTreeSet<String>>, ReadOnly> {
        let Some(row) = self
            .get(key)
            .filter(|row| FactVersion(row.version) == version)
        else {
            return Ok(None);
        };
        let Some(mut found) = row.markings.get("").cloned() else {
            return Ok(None);
        };
        match properties {
            Some(props) => {
                for property in props {
                    match row.markings.get(*property) {
                        Some(markings) => found.extend(markings.iter().cloned()),
                        None => return Ok(None),
                    }
                }
            }
            None => {
                for markings in row.markings.values() {
                    found.extend(markings.iter().cloned());
                }
            }
        }
        Ok(Some(found))
    }

    fn supports_v2_commit(&self) -> bool {
        true
    }

    fn load_link(&self, _key: &LinkKey) -> Result<LinkState, ReadOnly> {
        Err(ReadOnly)
    }

    fn commit(
        &mut self,
        _commit: CellCommit<(), (), ()>,
    ) -> Result<CommitReceipt, CommitError<ReadOnly>> {
        Err(CommitError::Host(ReadOnly))
    }

    fn perform(&mut self) -> Result<Option<Performed<()>>, ReadOnly> {
        Ok(None)
    }

    fn observe(&mut self) -> Result<Option<Observed<()>>, ReadOnly> {
        Ok(None)
    }

    fn clock(&mut self) -> Result<Option<DueTimer<()>>, ReadOnly> {
        Ok(None)
    }

    fn publish(&mut self, _receipt: &CommitReceipt) -> Result<(), ReadOnly> {
        Err(ReadOnly)
    }
}
