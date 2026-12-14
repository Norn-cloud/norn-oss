//! Canonical identity indexes shared by every reader of the proposed state.
use super::overlay_core::{
    EdgeDelta, EdgeMutation, EdgePresence, RowChange, RowSource, edge_delta, resolve,
};
use crate::cell_host::{
    CellCommit, CommitError, CommitVersions, FactKey, FactMutation, FactVersion, FactWrite,
    JsonObject, LinkKey, LinkMutation, LinkWrite, WrittenLinkVersion, WrittenVersion,
};
use crate::{CommitModel, CommitView};
use norn_ir::{ObjectTypeName, RuntimeValue};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Most rows whose values one commit keeps from its snapshot.
const MAX_KEPT_ROWS: usize = 4_096;
/// Most objects whose snapshot type and version one commit keeps.
const MAX_KEPT_KEYS: usize = 65_536;
/// Most links one commit keeps across the adjacencies it has read.
const MAX_KEPT_EDGES: usize = 65_536;
/// Most value bytes ([`retained_bytes`]) one commit keeps from its snapshot,
/// so a wide recheck over large rows reads through instead of holding them.
const MAX_KEPT_VALUE_BYTES: usize = 8 * 1024 * 1024;

/// A conservative charge for the heap one decoded row holds, or `None` once
/// it passes `limit` (sizing stops there). Strings and arrays are charged by
/// capacity; every nonempty map is charged a whole B-tree leaf (its root,
/// eleven slots however few it holds) and each entry its key and value three
/// times over, for the half-empty nodes and edges of larger maps.
fn retained_bytes(object: &JsonObject, limit: usize) -> Option<usize> {
    enum Frame<'v> {
        Fields(std::collections::btree_map::Iter<'v, String, RuntimeValue>),
        Items(std::slice::Iter<'v, RuntimeValue>),
    }
    const SLOT: usize = size_of::<String>().saturating_add(size_of::<RuntimeValue>());
    const ENTRY: usize = SLOT.saturating_mul(3);
    const NODE: usize = SLOT.saturating_mul(11).saturating_add(64);
    const ITEM: usize = size_of::<RuntimeValue>();
    let node = |fields: &JsonObject| if fields.is_empty() { 0 } else { NODE };
    let mut total = node(object);
    let mut frames = vec![Frame::Fields(object.iter())];
    while let Some(frame) = frames.last_mut() {
        let next = match frame {
            Frame::Fields(fields) => fields
                .next()
                .map(|(key, value)| (key.capacity().saturating_add(ENTRY), value)),
            Frame::Items(items) => items.next().map(|value| (0, value)),
        };
        let Some((charge, value)) = next else {
            frames.pop();
            continue;
        };
        total = total.saturating_add(charge);
        match value {
            RuntimeValue::String(text) => total = total.saturating_add(text.capacity()),
            RuntimeValue::Array(items) => {
                total = total.saturating_add(items.capacity().saturating_mul(ITEM));
                frames.push(Frame::Items(items.iter()));
            }
            RuntimeValue::Object(fields) => {
                total = total.saturating_add(node(fields));
                frames.push(Frame::Fields(fields.iter()));
            }
            RuntimeValue::Null | RuntimeValue::Bool(_) | RuntimeValue::Number(_) => {}
        }
        if total > limit {
            return None;
        }
    }
    Some(total)
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The adjacencies one commit has resolved, by canonical object, within
/// [`MAX_KEPT_EDGES`] links in all. One past the bound is resolved again.
#[derive(Default)]
struct Adjacency {
    sets: BTreeMap<FactKey, Arc<BTreeSet<LinkKey>>>,
    edges: usize,
}

impl Adjacency {
    fn keep(&mut self, object: &FactKey, links: &Arc<BTreeSet<LinkKey>>) {
        let Some(edges) = self.edges.checked_add(links.len().max(1)) else {
            return;
        };
        if edges <= MAX_KEPT_EDGES {
            self.edges = edges;
            self.sets.insert(object.clone(), Arc::clone(links));
        }
    }
}

/// What one commit has read of its snapshot, by canonical key. A
/// [`CommitView`] answers every read of one check from one snapshot, so a
/// read it has answered is not asked again: the proposed state and its
/// before-image ([`Projection::snapshot`]) share these. Only answers are
/// kept; a host failure is returned and the read is asked again. Bounded, so
/// a wide commit reads through rather than holding its whole neighbourhood.
#[derive(Default)]
struct SnapshotReads {
    concrete: BTreeMap<FactKey, Option<ObjectTypeName>>,
    versions: BTreeMap<FactKey, FactVersion>,
    values: BTreeMap<FactKey, Arc<JsonObject>>,
    value_bytes: usize,
    links: Adjacency,
}

impl SnapshotReads {
    /// The byte room left for kept values, or `None` when no row may be kept.
    fn value_room(&self) -> Option<usize> {
        (self.values.len() < MAX_KEPT_ROWS)
            .then_some(MAX_KEPT_VALUE_BYTES.saturating_sub(self.value_bytes))
    }

    /// Keeps `values` read for `key`, charged `bytes` (`None`: too large),
    /// within the row and byte bounds. A row another reader kept for `key`
    /// meanwhile wins: it is returned and nothing is charged twice.
    fn keep_values(
        &mut self,
        key: &FactKey,
        values: Arc<JsonObject>,
        bytes: Option<usize>,
    ) -> Arc<JsonObject> {
        if let Some(kept) = self.values.get(key) {
            return Arc::clone(kept);
        }
        if let Some(held) = bytes
            .and_then(|bytes| self.value_bytes.checked_add(bytes))
            .filter(|held| *held <= MAX_KEPT_VALUE_BYTES)
            && self.values.len() < MAX_KEPT_ROWS
        {
            self.value_bytes = held;
            self.values.insert(key.clone(), Arc::clone(&values));
        }
        values
    }
}

#[derive(PartialOrd, Ord, PartialEq, Eq)]
struct Canon(FactKey);

impl Canon {
    fn of(model: CommitModel<'_, '_>, key: &FactKey) -> Self {
        Self(model.canonical(key))
    }
}

pub(super) enum PostRow {
    Live {
        concrete: ObjectTypeName,
        version: FactVersion,
        values: Arc<JsonObject>,
    },
    Deleted {
        tombstone: FactVersion,
    },
    Absent,
}

pub(super) struct VersionPlan(CommitVersions);

impl VersionPlan {
    pub(super) fn checked<X>(
        writes: &[FactWrite],
        links: &[LinkWrite],
    ) -> Result<Self, CommitError<X>> {
        let written = writes
            .iter()
            .map(|w| {
                Ok(WrittenVersion {
                    key: w.key.clone(),
                    version: w.expected.checked_next().ok_or(CommitError::Overflow)?,
                })
            })
            .collect::<Result<_, CommitError<X>>>()?;
        let linked = links
            .iter()
            .map(|w| {
                Ok(WrittenLinkVersion {
                    key: w.key.clone(),
                    version: w.expected.checked_next().ok_or(CommitError::Overflow)?,
                })
            })
            .collect::<Result<_, CommitError<X>>>()?;
        Ok(Self(CommitVersions { written, linked }))
    }
}

struct PutRow<'c> {
    concrete: &'c ObjectTypeName,
    values: Arc<JsonObject>,
}

/// The admitted projection and the exact ordered successors used to construct it.
/// Observation preparation returns only the projected rows and edges.
pub(crate) struct PostState<'c, 'a, V: ?Sized> {
    projection: Projection<'c, 'a, V>,
    plan: VersionPlan,
}
impl<'c, 'a, V: CommitView + ?Sized> PostState<'c, 'a, V> {
    pub(super) fn seal<E, C, T>(
        commit: &'c CellCommit<E, C, T>,
        model: CommitModel<'c, 'a>,
        view: &'c V,
        plan: VersionPlan,
    ) -> Result<Self, CommitError<V::Error>> {
        let projection = Projection::project(&commit.writes, &commit.links, model, view, &plan)?;
        Ok(Self { projection, plan })
    }
    pub(super) fn into_versions(self) -> CommitVersions {
        self.plan.0
    }
}
impl<'c, 'a, V: ?Sized> std::ops::Deref for PostState<'c, 'a, V> {
    type Target = Projection<'c, 'a, V>;
    fn deref(&self) -> &Self::Target {
        &self.projection
    }
}
pub(crate) struct Projection<'c, 'a, V: ?Sized> {
    model: CommitModel<'c, 'a>,
    view: &'c V,
    rows: BTreeMap<Canon, RowChange>,
    puts: Vec<PutRow<'c>>,
    edges: BTreeMap<FactKey, Vec<(LinkKey, bool)>>,
    /// Snapshot reads, shared with this projection's before-image.
    reads: Arc<Mutex<SnapshotReads>>,
    /// The proposed adjacency of each object whose links this commit writes.
    proposed: Mutex<Adjacency>,
}

impl<'c, 'a, V: CommitView + ?Sized> Projection<'c, 'a, V> {
    fn project(
        writes: &'c [FactWrite],
        links: &'c [LinkWrite],
        model: CommitModel<'c, 'a>,
        view: &'c V,
        plan: &VersionPlan,
    ) -> Result<Self, CommitError<V::Error>> {
        let mut rows = BTreeMap::new();
        let mut puts = Vec::new();
        for (write, successor) in writes.iter().zip(&plan.0.written) {
            let version = successor.version.0;
            let change = match &write.mutation {
                FactMutation::Put { values } => {
                    let slot = puts.len();
                    let values = model
                        .catalog
                        .effective_object_values(&write.key.object_type, values)
                        .map_err(|error| CommitError::EffectiveValues {
                            key: write.key.clone(),
                            reason: error.to_string(),
                        })?;
                    puts.push(PutRow {
                        concrete: &write.key.object_type,
                        values: Arc::new(values),
                    });
                    RowChange::Put { slot, version }
                }
                FactMutation::Delete => RowChange::Delete { version },
            };
            rows.insert(Canon::of(model, &write.key), change);
        }
        let mut edges = BTreeMap::<_, Vec<_>>::new();
        for write in links {
            let key = model.canonical_link(&write.key);
            let add = matches!(write.mutation, LinkMutation::Add { .. });
            if key.source != key.target {
                edges
                    .entry(key.target.clone())
                    .or_default()
                    .push((key.clone(), add));
            }
            edges
                .entry(key.source.clone())
                .or_default()
                .push((key, add));
        }
        Ok(Self {
            model,
            view,
            rows,
            puts,
            edges,
            reads: Arc::default(),
            proposed: Mutex::default(),
        })
    }

    pub(crate) fn preview(
        writes: &'c [FactWrite],
        links: &'c [LinkWrite],
        model: CommitModel<'c, 'a>,
        view: &'c V,
    ) -> Result<Self, CommitError<V::Error>> {
        Self::project(
            writes,
            links,
            model,
            view,
            &VersionPlan::checked(writes, links)?,
        )
    }
    pub(crate) fn snapshot(&self) -> Self {
        Self {
            model: self.model,
            view: self.view,
            rows: BTreeMap::new(),
            puts: Vec::new(),
            edges: BTreeMap::new(),
            reads: Arc::clone(&self.reads),
            proposed: Mutex::default(),
        }
    }
    pub(crate) fn before(&self) -> &'c V {
        self.view
    }
    pub(crate) fn model(&self) -> CommitModel<'c, 'a> {
        self.model
    }
    /// Already-materialized effective values for a `Put` write in this commit,
    /// avoiding repeated `TypeCatalog::effective_object_values` calls.
    pub(crate) fn put_values(&self, key: &FactKey) -> Option<&JsonObject> {
        match self.rows.get(&Canon::of(self.model, key)) {
            Some(RowChange::Put { slot, .. }) => {
                self.puts.get(*slot).map(|row| row.values.as_ref())
            }
            Some(RowChange::Delete { .. }) | None => None,
        }
    }
    fn source(&self, key: &Canon) -> Result<RowSource<'_, PutRow<'c>>, CommitError<V::Error>> {
        resolve(&self.puts, self.rows.get(key).copied()).ok_or(CommitError::Overflow)
    }

    fn reads(&self) -> MutexGuard<'_, SnapshotReads> {
        self.reads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The live concrete type of canonical `key` in the snapshot.
    pub(super) fn concrete_before(
        &self,
        key: &FactKey,
    ) -> Result<Option<ObjectTypeName>, CommitError<V::Error>> {
        let kept = self.reads().concrete.get(key).cloned();
        if let Some(found) = kept {
            return Ok(found);
        }
        let found = self.view.concrete(key).map_err(CommitError::Host)?;
        let mut reads = self.reads();
        if reads.concrete.len() < MAX_KEPT_KEYS {
            reads.concrete.insert(key.clone(), found.clone());
        }
        Ok(found)
    }

    fn version_before(&self, key: &FactKey) -> Result<FactVersion, CommitError<V::Error>> {
        let kept = self.reads().versions.get(key).copied();
        if let Some(found) = kept {
            return Ok(found);
        }
        let found = self.view.version(key).map_err(CommitError::Host)?;
        let mut reads = self.reads();
        if reads.versions.len() < MAX_KEPT_KEYS {
            reads.versions.insert(key.clone(), found);
        }
        Ok(found)
    }

    fn values_before(
        &self,
        key: &FactKey,
    ) -> Result<Option<Arc<JsonObject>>, CommitError<V::Error>> {
        let kept = self.reads().values.get(key).cloned();
        if kept.is_some() {
            return Ok(kept);
        }
        let Some(values) = self.view.object_values(key).map_err(CommitError::Host)? else {
            return Ok(None);
        };
        let room = self.reads().value_room();
        let bytes = room.and_then(|room| retained_bytes(&values, room));
        Ok(Some(self.reads().keep_values(key, Arc::new(values), bytes)))
    }

    /// The snapshot's links with canonical `object` at either end, canonical.
    pub(super) fn incident_before(
        &self,
        object: &FactKey,
    ) -> Result<Arc<BTreeSet<LinkKey>>, CommitError<V::Error>> {
        let kept = self.reads().links.sets.get(object).cloned();
        if let Some(found) = kept {
            return Ok(found);
        }
        let live: BTreeSet<_> = self
            .view
            .links_of(object)
            .map_err(CommitError::Host)?
            .iter()
            .map(|k| self.model.canonical_link(k))
            .filter(|k| k.source == *object || k.target == *object)
            .collect();
        let live = Arc::new(live);
        self.reads().links.keep(object, &live);
        Ok(live)
    }

    pub(crate) fn concrete(
        &self,
        key: &FactKey,
    ) -> Result<Option<ObjectTypeName>, CommitError<V::Error>> {
        let key = Canon::of(self.model, key);
        match self.source(&key)? {
            RowSource::Put { row, .. } => Ok(Some(row.concrete.clone())),
            RowSource::Deleted { .. } => Ok(None),
            RowSource::Before => self.concrete_before(&key.0),
        }
    }

    pub(super) fn row(&self, key: &FactKey) -> Result<PostRow, CommitError<V::Error>> {
        Ok(self.row_matching(key, |_| true)?.unwrap_or(PostRow::Absent))
    }
    /// Filter on concrete lineage before asking the host for any values.
    pub(super) fn row_matching(
        &self,
        key: &FactKey,
        accept: impl FnOnce(&ObjectTypeName) -> bool,
    ) -> Result<Option<PostRow>, CommitError<V::Error>> {
        let key = Canon::of(self.model, key);
        match self.source(&key)? {
            RowSource::Put { row, version } => Ok(accept(row.concrete).then(|| PostRow::Live {
                concrete: row.concrete.clone(),
                version: FactVersion(version),
                values: Arc::clone(&row.values),
            })),
            RowSource::Deleted { tombstone } => Ok(Some(PostRow::Deleted {
                tombstone: FactVersion(tombstone),
            })),
            RowSource::Before => {
                let version = self.version_before(&key.0)?;
                let Some(concrete) = self.concrete_before(&key.0)? else {
                    return Ok(Some(if version == FactVersion::ABSENT {
                        PostRow::Absent
                    } else {
                        PostRow::Deleted { tombstone: version }
                    }));
                };
                if !accept(&concrete) {
                    return Ok(None);
                }
                let values = self
                    .values_before(&key.0)?
                    .ok_or_else(|| CommitError::Law {
                        key: key.0,
                        reason: crate::governing_laws::LawEvaluationError::Unsupported(
                            "LAW-LINK-1: a live row's values cannot be read".into(),
                        ),
                    })?;
                Ok(Some(PostRow::Live {
                    concrete,
                    version,
                    values,
                }))
            }
        }
    }
    pub(super) fn changes(&self, canonical: &FactKey) -> &[(LinkKey, bool)] {
        self.edges.get(canonical).map_or(&[], Vec::as_slice)
    }

    /// A complete bounded neighborhood for identity-path checking. Hosts must
    /// refuse incomplete enumeration before materializing unbounded identities.
    pub(super) fn bounded_incident(
        &self,
        object: &FactKey,
    ) -> Result<BTreeSet<LinkKey>, CommitError<V::Error>> {
        let object = self.model.canonical(object);
        let links = self
            .view
            .bounded_links_of(
                &object,
                super::pre::MAX_LINK_READ_TARGETS,
                super::pre::MAX_LINK_READ_BYTES,
            )
            .map_err(CommitError::Host)?
            .ok_or_else(|| CommitError::TraversalLimitExceeded {
                key: object.clone(),
                reason: "PATH-EQ-1 incident link proof is incomplete within the read budget".into(),
            })?;
        let mut links: BTreeSet<_> = links.iter().map(|k| self.model.canonical_link(k)).collect();
        for (key, add) in self.changes(&object) {
            if *add {
                links.insert(key.clone());
            } else {
                links.remove(key);
            }
        }
        Ok(links)
    }

    /// The proposed links with `object` at either end: its snapshot
    /// adjacency with this commit's link writes applied in order.
    pub(super) fn incident(
        &self,
        object: &FactKey,
    ) -> Result<Arc<BTreeSet<LinkKey>>, CommitError<V::Error>> {
        let object = Canon::of(self.model, object).0;
        let Some(changes) = self.edges.get(&object) else {
            return self.incident_before(&object);
        };
        let kept = locked(&self.proposed).sets.get(&object).cloned();
        if let Some(found) = kept {
            return Ok(found);
        }
        let before = self.incident_before(&object)?;
        let mut live = (*before).clone();
        for (key, add) in changes {
            match edge_delta(
                EdgePresence::from_live(live.contains(key)),
                EdgeMutation::from_add(*add),
            ) {
                EdgeDelta::Keep => {}
                EdgeDelta::Insert => {
                    live.insert(key.clone());
                }
                EdgeDelta::Remove => {
                    live.remove(key);
                }
            }
        }
        let live = Arc::new(live);
        locked(&self.proposed).keep(&object, &live);
        Ok(live)
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_KEPT_VALUE_BYTES, SnapshotReads, retained_bytes};
    use crate::cell_host::FactKey;
    use norn_ir::{RuntimeObject, RuntimeValue};
    use std::sync::Arc;
    fn row(note: usize) -> RuntimeObject {
        [
            ("note".to_owned(), RuntimeValue::String("x".repeat(note))),
            (
                "lines".to_owned(),
                RuntimeValue::Array(vec![RuntimeValue::Object(
                    [("memo".to_owned(), RuntimeValue::String("y".repeat(1024)))]
                        .into_iter()
                        .collect(),
                )]),
            ),
        ]
        .into_iter()
        .collect()
    }
    #[test]
    fn sparse_singleton_maps_are_charged_their_whole_leaf() {
        let row: RuntimeObject = (0..256)
            .map(|i| {
                let one: RuntimeObject =
                    [("v".to_owned(), RuntimeValue::Null)].into_iter().collect();
                (format!("o{i:03}"), RuntimeValue::Object(one))
            })
            .collect();
        let leaf = size_of::<String>()
            .saturating_add(size_of::<RuntimeValue>())
            .saturating_mul(11);
        let bytes = retained_bytes(&row, usize::MAX).unwrap_or(0);
        assert!(
            bytes >= leaf.saturating_mul(257),
            "every leaf is charged: {bytes}"
        );
        let mut reads = SnapshotReads::default();
        norn_testkit::finite::check_property(0..64, |i| {
            let room = reads.value_room().unwrap_or(0);
            let bytes = retained_bytes(&row, room);
            reads.keep_values(
                &FactKey::new("doc.Row", format!("s{i}")),
                Arc::new(row.clone()),
                bytes,
            );
        });
        let leaves = reads.values.len().saturating_mul(257);
        assert!(
            leaves.saturating_mul(leaf) <= MAX_KEPT_VALUE_BYTES,
            "kept leaves fit: {leaves}"
        );
    }
    #[test]
    fn kept_values_stay_within_the_byte_bound_and_a_kept_row_wins() {
        let mut reads = SnapshotReads::default();
        let key = |i: usize| FactKey::new("doc.Row", format!("r{i}"));
        let mut kept = 0_usize;
        norn_testkit::finite::check_property(0_usize..1_024, |i| {
            let width =
                1024_usize.saturating_mul(i.checked_rem(32).unwrap_or_default().saturating_add(1));
            let values = row(width);
            assert!(
                retained_bytes(&values, usize::MAX)
                    .is_some_and(|n| n >= width.saturating_add(1024))
            );
            assert!(retained_bytes(&values, 1024).is_none());
            let room = reads.value_room().unwrap_or(0);
            let bytes = retained_bytes(&values, room);
            reads.keep_values(&key(i), Arc::new(values), bytes);
            assert!(reads.value_bytes <= MAX_KEPT_VALUE_BYTES);
            kept = reads.values.len();
        });
        assert!(
            kept > 0 && kept < 1_024,
            "reads through past the bound: {kept}"
        );
        let before = reads.value_bytes;
        let fresh = FactKey::new("doc.Row", "huge");
        let huge = reads.keep_values(&fresh, Arc::new(row(1)), None);
        assert!(!reads.values.contains_key(&fresh));
        assert_eq!(huge.len(), 2);
        let first = reads.values.get(&key(0)).cloned();
        let again = reads.keep_values(&key(0), Arc::new(row(1)), Some(1));
        assert!(first.is_some_and(|first| Arc::ptr_eq(&first, &again)));
        assert_eq!(reads.value_bytes, before);
    }
}
