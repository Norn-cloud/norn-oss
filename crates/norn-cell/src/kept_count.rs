use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;

use crate::codec::canonical_json;
use crate::count_groups::{
    Counted, CountedAt, ShownAt, count_after_write, counted_after_commit, counted_now,
    permitted_total, shown_now,
};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::marking_evidence::{EvidenceKey, Snapshot};
use crate::open_checkpoint::{CheckpointKey, decode_hex_bytes};
use crate::read::{
    CurrentRecord, HEADER_COLUMNS, HostReader, active_definition_version, marking_header,
};
use crate::store::{CommitBatch, FactWriteRow};
use crate::system::{MARKING_SNAPSHOT, META, VERSIONS};
use crate::write::Writer;
use crate::{HostStore, MAIN_WORLD, ProofStep};
use norn_ir::Keyed as _;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, SCOPE_COLUMN, TYPE_COLUMN, VERSION_COLUMN, WORLD_COLUMN, quote_identifier,
};

const COUNT_WINDOW: usize = 256;
const COUNT_SLOTS: usize = COUNT_WINDOW.saturating_mul(16);
const GROUPS_PER_TYPE: usize = 1_024;
const SAVED_GROUPS: usize = 64;
const SAVED_PER_COMMIT: usize = 32;
const COUNT_AGAIN_MS: u64 = 86_400_000;
const FORMAT: &str = "norn.kept.counts/5";
const HEAD: &str = "count:head";
const TYPE_PREFIX: &str = "count:type:";
const EMPTY: &str = "count:empty";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RecordGroup {
    pub(crate) object_type: String,
    pub(crate) scope: String,
    pub(crate) markings: BTreeSet<String>,
}

type Groups = BTreeMap<RecordGroup, u64>;
type RecordGroups = Vec<(String, Option<RecordGroup>)>;
type Seals = BTreeMap<String, String>;
type SavedCounts = (BTreeMap<String, Root>, Seals);
type GroupedTypes = BTreeMap<String, Option<GroupedType>>;
type SavedRoot = (String, Option<u64>, Vec<(RecordGroup, u64)>);

struct GroupedType {
    identity: BTreeSet<String>,
    declares_markings: bool,
}

struct Marked {
    position: usize,
    object_type: String,
    scope: String,
    version: i64,
    header: Vec<SqlValue>,
}

enum Placed {
    Known(Option<RecordGroup>),
    Marked(Marked),
}

#[derive(Debug, Clone, Default)]
struct Walk {
    groups: Groups,
    after: Option<String>,
}

impl Walk {
    fn passed(&self, id: &str) -> bool {
        self.after.as_deref().is_some_and(|after| id <= after)
    }
}

#[derive(Debug, Clone, Default)]
struct Root {
    ready: Option<Arc<Groups>>,
    walk: Option<Walk>,
    checked: Option<u64>,
    given_up: bool,
}

#[derive(Debug, Default)]
pub(crate) struct KeptCounts {
    external: Option<u64>,
    opened: Option<u64>,
    rules: String,
    at: Option<CountedAt>,
    roots: BTreeMap<String, Root>,
    saved: Seals,
    finished: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SavedHead {
    commit: u64,
    definitions: Option<u64>,
    storage: u32,
    rules: String,
    types: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Sealed {
    payload: String,
    tag: String,
}

pub(crate) struct Before {
    records: BTreeMap<String, RecordGroups>,
    at: CountedAt,
}

pub(crate) struct After {
    roots: BTreeMap<String, Root>,
    saved: Seals,
    at: CountedAt,
}

pub(crate) type ShownCounts = Arc<Mutex<Option<Arc<KeptCounts>>>>;

pub(crate) enum KeptGroups {
    Ready(Vec<(RecordGroup, u64)>),
    Counting,
    NotKept,
}

enum Which<'a> {
    After(Option<&'a str>, usize),
    These(&'a BTreeSet<String>),
}

pub(crate) fn counted_type(name: &str) -> bool {
    !name.starts_with("norn.")
}

fn seal(key: CheckpointKey, payload: String) -> Result<(String, String), CellError> {
    let tag = hex::encode(key.mac(format!("{FORMAT}\0{payload}").as_bytes()));
    let sealed = canonical_json(&Sealed {
        payload,
        tag: tag.clone(),
    })?;
    Ok((sealed, tag))
}

fn unseal(key: CheckpointKey, text: &str) -> Option<(String, String)> {
    let sealed: Sealed = serde_json::from_str(text).ok()?;
    let expected = key.mac(format!("{FORMAT}\0{}", sealed.payload).as_bytes());
    let found = decode_hex_bytes(&sealed.tag)?;
    bool::from(expected.ct_eq(found.as_slice())).then_some((sealed.payload, sealed.tag))
}

fn sealed_types(saved: &Seals) -> String {
    let mut text = String::new();
    for (name, tag) in saved {
        for part in [name, tag] {
            text.push_str(part);
            text.push('\0');
        }
    }
    crate::lake_store::sha256_hex(text.as_bytes())
}

fn moved(groups: &mut Groups, before: Option<&RecordGroup>, after: Option<&RecordGroup>) -> bool {
    if before == after {
        return true;
    }
    for group in [before, after].into_iter().flatten() {
        let count = groups.get(group).copied().unwrap_or_default();
        let Some(next) = count_after_write(count, before == Some(group), after == Some(group))
        else {
            return false;
        };
        if next == 0 {
            groups.remove(group);
        } else {
            groups.insert(group.clone(), next);
        }
    }
    true
}

impl RecordGroup {
    fn kept_as_given(&self) -> bool {
        self.markings
            .iter()
            .chain([&self.object_type, &self.scope])
            .all(|text| text.is_ascii() || norn_ir::canonical::nfc(text) == *text)
    }
}

impl Root {
    fn saveable(&self) -> Option<&Groups> {
        self.ready
            .as_deref()
            .filter(|groups| (1..=SAVED_GROUPS).contains(&groups.len()))
            .filter(|groups| groups.keys().all(RecordGroup::kept_as_given))
    }

    fn covers(&self, id: &str) -> bool {
        self.ready.is_some() || self.walk.as_ref().is_some_and(|walk| walk.passed(id))
    }

    fn write(&mut self, id: &str, before: Option<&RecordGroup>, after: Option<&RecordGroup>) {
        if let Some(walk) = &mut self.walk
            && walk.passed(id)
            && !moved(&mut walk.groups, before, after)
        {
            self.walk = None;
        }
        if let Some(ready) = &mut self.ready
            && !moved(Arc::make_mut(ready), before, after)
        {
            self.ready = None;
        }
        self.limit();
    }

    fn limit(&mut self) {
        let over = |groups: &Groups| groups.len() > GROUPS_PER_TYPE;
        if self.ready.as_deref().is_some_and(over)
            || self.walk.as_ref().is_some_and(|walk| over(&walk.groups))
        {
            *self = Self {
                given_up: true,
                ..Self::default()
            };
        }
    }
}

impl KeptCounts {
    fn told_at(&self, opened: Option<u64>, rules: &str, now: CountedAt) -> bool {
        let label = |counted, opened| ShownAt { counted, opened };
        let (Some(shown), Some(was), Some(opened)) = (self.at, self.opened, opened) else {
            return false;
        };
        self.rules == rules && shown_now(label(shown, was), label(now, opened))
    }

    fn untouched(&self, external: Option<u64>, rules: &str, now: CountedAt) -> bool {
        external.is_some()
            && self.external == external
            && self.rules == rules
            && self.at.is_some_and(|kept| counted_now(kept, now))
    }

    fn uncounted(&self, name: &str) -> bool {
        self.roots
            .get(name)
            .is_none_or(|root| !root.given_up && root.ready.is_none())
    }

    fn next_root(&self, roots: &BTreeSet<String>, now_ms: u64) -> Option<String> {
        let due = |name: &&String| {
            self.roots.get(*name).is_some_and(|root| {
                !root.given_up
                    && (root.walk.is_some()
                        || root
                            .checked
                            .is_none_or(|at| now_ms >= at.saturating_add(COUNT_AGAIN_MS)))
            })
        };
        roots
            .iter()
            .find(|name| self.uncounted(name))
            .or_else(|| roots.iter().find(due))
            .cloned()
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn counted_roots(&self) -> BTreeSet<String> {
        self.model
            .object_types()
            .map(|object| object.name.as_str())
            .filter(|name| counted_type(name))
            .filter(|name| self.root_type(name).is_ok_and(|root| root == *name))
            .map(str::to_owned)
            .collect()
    }

    fn count_window(&self, root: &str) -> usize {
        let model = self.model;
        let widest = model
            .object_types()
            .map(|object| object.name.as_str())
            .filter(|name| {
                model.chain(name).is_ok_and(|chain| {
                    crate::history_selection::storage_root(name, chain) == Some(root)
                })
            })
            .filter_map(|name| model.query_contract(name).ok())
            .map(|contract| contract.properties.len())
            .max()
            .unwrap_or_default();
        COUNT_SLOTS
            .checked_div(widest.saturating_add(1))
            .unwrap_or(COUNT_WINDOW)
            .clamp(1, COUNT_WINDOW)
    }

    fn record_groups(&self, root: &str, which: &Which<'_>) -> Result<RecordGroups, CellError> {
        if crate::history_selection::storage_root(root, self.model.chain(root)?) != Some(root) {
            return Err(CellError::UnknownObjectType(root.to_owned()));
        }
        let table = quote_identifier(&self.model.table(root)?.table);
        let [world, id, kind, scope, version] = [
            WORLD_COLUMN,
            ID_COLUMN,
            TYPE_COLUMN,
            SCOPE_COLUMN,
            VERSION_COLUMN,
        ]
        .map(|column| format!("o.{}", quote_identifier(column)));
        let (picked, chosen, limit) = match which {
            Which::After(after, window) => (
                after.map_or_else(|| "?3 = ''".to_owned(), |_| format!("{id} > ?3")),
                after.unwrap_or_default().to_owned(),
                *window,
            ),
            Which::These(ids) => (
                format!("{id} IN (SELECT value FROM json_each(?3))"),
                crate::read::batch_binding(ids)?,
                ids.len(),
            ),
        };
        let limit = i64::try_from(limit).map_err(|_error| CellError::OutOfRange("count window"))?;
        let rows = self.conn.query(
            &format!(
                r#"SELECT p.id, p.object_type, p.scope, p.version, v.version, {}
                FROM (
                    SELECT {id} AS id, {kind} AS object_type, {scope} AS scope, {version} AS version
                    FROM {table} AS o WHERE {world} = ?1 AND {picked} ORDER BY {id} LIMIT ?4) AS p
                LEFT JOIN "{VERSIONS}" AS v ON v.world = ?1 AND v.root_type = ?2 AND v.id = p.id
                LEFT JOIN "{MARKING_SNAPSHOT}" AS s ON s.world = ?1
                    AND s.object_type = p.object_type AND s.id = p.id AND s.is_current = 1
                {}
                ORDER BY p.id"#,
                HEADER_COLUMNS.join(", "),
                crate::saved_versions::joined(["?1", "?2", "p.id", "v.version"])
            ),
            params![MAIN_WORLD, root, chosen, limit],
        )?;
        let mut types = GroupedTypes::new();
        let mut found = RecordGroups::with_capacity(rows.len());
        let mut marked: Vec<Marked> = Vec::new();
        for row in rows.into_iter().map(SqlRow) {
            let id: String = row.get(0)?;
            let position = found.len();
            if let Some((last, group)) = found.last_mut()
                && *last == id
            {
                *group = None;
                let _repeated = marked.pop_if(|entry| entry.position.saturating_add(1) == position);
                continue;
            }
            let group = match self.placed_record(&id, &row, position, &mut types)? {
                Placed::Known(group) => group,
                Placed::Marked(entry) => {
                    marked.push(entry);
                    None
                }
            };
            found.push((id, group));
        }
        self.group_marked(marked, &types, &mut found)?;
        Ok(found)
    }

    fn group_marked(
        &self,
        marked: Vec<Marked>,
        types: &GroupedTypes,
        found: &mut [(String, Option<RecordGroup>)],
    ) -> Result<(), CellError> {
        let mut asked = Vec::with_capacity(marked.len());
        let mut places = Vec::with_capacity(marked.len());
        for entry in marked {
            let (id, _) = found
                .get(entry.position)
                .ok_or(CellError::OutOfRange("marked record"))?;
            asked.push(CurrentRecord {
                object_type: entry.object_type.clone(),
                id: id.clone(),
                version: entry.version,
                header: entry.header,
            });
            places.push((entry.position, entry.object_type, entry.scope));
        }
        let read = self.joined_current_markings(&asked)?;
        for ((position, object_type, scope), markings) in places.into_iter().zip(read) {
            let Some((stored, mut occurrence)) = markings else {
                continue;
            };
            let Some(Some(known)) = types.get(&object_type) else {
                continue;
            };
            let labels = known
                .identity
                .iter()
                .map(|property| stored.of(property))
                .collect::<Option<Vec<_>>>();
            let Some(labels) = labels else {
                continue;
            };
            occurrence.extend(labels.into_iter().flatten().cloned());
            let (_, group) = found
                .get_mut(position)
                .ok_or(CellError::OutOfRange("marked record"))?;
            *group = Some(RecordGroup {
                object_type,
                scope,
                markings: occurrence,
            });
        }
        Ok(())
    }

    fn placed_record(
        &self,
        id: &str,
        row: &SqlRow,
        position: usize,
        types: &mut GroupedTypes,
    ) -> Result<Placed, CellError> {
        let object_type: String = row.get(1)?;
        let scope: String = row.get(2)?;
        let version: i64 = row.get(3)?;
        if version <= 0 || row.get::<Option<i64>>(4)? != Some(version) {
            return Ok(Placed::Known(None));
        }
        let known = match types.entry(object_type.clone()) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(unknown) => {
                let identity = self.identity_properties(&object_type)?;
                let declared = self.model.definition_markings(&object_type)?;
                let known = identity
                    .iter()
                    .all(|property| declared.contains_key(property));
                unknown.insert(known.then(|| GroupedType {
                    identity,
                    declares_markings: declared.values().any(|labels| !labels.is_empty()),
                }))
            }
        };
        let Some(known) = known else {
            return Ok(Placed::Known(None));
        };
        let requested = EvidenceKey {
            world: MAIN_WORLD,
            object_type: &object_type,
            id,
            version,
        };
        let header = row.0.get(5..);
        let unmarked = header
            .filter(|_| !known.declares_markings)
            .and_then(marking_header)
            .filter(|(_, _, slots)| *slots == 0)
            .is_some_and(|(fact, marked, slots)| {
                Snapshot::bind_snapshot(requested, fact, marked, slots).is_some()
            });
        if unmarked {
            return Ok(Placed::Known(Some(RecordGroup {
                object_type,
                scope,
                markings: BTreeSet::new(),
            })));
        }
        let header = header.unwrap_or_default().to_vec();
        Ok(Placed::Marked(Marked {
            position,
            object_type,
            scope,
            version,
            header,
        }))
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn counting_rules(&self) -> Result<String, CellError> {
        let definitions = HostReader::new(&self.conn, &self.model).active_definitions_identity()?;
        canonical_json(&(self.model.model_hash(), definitions))
    }

    pub(crate) fn counted_at(&self, commit: u64) -> Result<CountedAt, CellError> {
        Ok(CountedAt {
            commit,
            definitions: active_definition_version(&self.conn)?,
            storage: crate::engine_release::LAYOUT_VERSION,
        })
    }

    fn refresh_kept_counts(&self, commit: u64) -> Result<CountedAt, CellError> {
        let (external, opened) = self.conn.outside_writes()?.unzip();
        let rules = self.counting_rules()?;
        let now = self.counted_at(commit)?;
        let (untouched, finished, renamed) = {
            let mut kept = self.kept_counts.borrow_mut();
            let untouched = kept.untouched(external, &rules, now);
            let renamed = untouched && kept.opened != opened;
            kept.opened = opened;
            (untouched, kept.finished, renamed)
        };
        if renamed {
            self.show_counts();
        }
        if !(untouched && finished) {
            let shown = self
                .shown_counts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
                .filter(|shown| shown.told_at(opened, &rules, now));
            let (roots, saved) = match shown {
                Some(shown) => (shown.roots.clone(), Seals::new()),
                None if untouched => return Ok(now),
                None if self.conn.edited_outside() => SavedCounts::default(),
                None => self.saved_counts(now, &rules).unwrap_or_default(),
            };
            let mut fresh = KeptCounts {
                external,
                opened,
                rules,
                at: Some(now),
                roots,
                saved,
                finished: false,
            };
            fresh.finished = !self
                .served_reader()
                .counted_roots()
                .iter()
                .any(|name| fresh.uncounted(name));
            self.kept_counts.replace(fresh);
        }
        Ok(now)
    }

    fn saved_counts(&self, now: CountedAt, rules: &str) -> Option<SavedCounts> {
        let key = self.conn.checkpoint_key()?;
        let rows = self.conn.query(
            &format!(
                "SELECT \"key\", \"value\" FROM \"{META}\" WHERE \"key\" >= 'count:' AND \"key\" < 'count;'"
            ),
            params![],
        );
        let mut rows = rows
            .ok()?
            .into_iter()
            .map(SqlRow)
            .map(|row| Some((row.get(0).ok()?, row.get(1).ok()?)))
            .all_keyed::<String, String>()?;
        let head = rows
            .remove(HEAD)
            .and_then(|text| unseal(key, &text))
            .and_then(|(payload, _)| serde_json::from_str::<SavedHead>(&payload).ok())?;
        let kept = CountedAt {
            commit: head.commit,
            definitions: head.definitions,
            storage: head.storage,
        };
        if !crate::count_groups::counted_now(kept, now) || head.rules != rules {
            return None;
        }
        let mut roots = BTreeMap::new();
        let mut saved = Seals::new();
        if let Some(text) = rows.remove(EMPTY) {
            let (payload, tag) = unseal(key, &text)?;
            let names = serde_json::from_str::<Vec<String>>(&payload).ok()?;
            for name in names {
                let state = Root {
                    ready: Some(Arc::default()),
                    ..Root::default()
                };
                roots.insert(name, state);
            }
            saved.insert(EMPTY.to_owned(), tag);
        }
        for (slot, text) in rows {
            let (payload, tag) = unseal(key, &text)?;
            let (root, checked, groups) = serde_json::from_str::<SavedRoot>(&payload).ok()?;
            if slot.strip_prefix(TYPE_PREFIX) != Some(root.as_str()) {
                return None;
            }
            let state = Root {
                ready: Some(Arc::new(groups.into_iter().collect())),
                checked,
                ..Root::default()
            };
            saved.insert(root.clone(), tag);
            roots.insert(root, state);
        }
        (head.types == sealed_types(&saved)).then_some((roots, saved))
    }

    pub(crate) fn groups_before_write(
        &self,
        reader: &HostReader<'_, E>,
        batch: &CommitBatch,
        commit: u64,
    ) -> Option<Before> {
        let nothing_kept =
            self.conn.checkpoint_key().is_none() && self.kept_counts.borrow().roots.is_empty();
        if self.fork.is_some() || nothing_kept {
            return None;
        }
        self.groups_of_targets(reader, batch, commit)
            .map_err(|error| self.report_ungrouped(&error))
            .ok()
    }

    pub(crate) fn groups_after_write(
        &self,
        reader: &HostReader<'_, E>,
        before: Before,
    ) -> Option<After> {
        self.moved_groups(reader, before)
            .map_err(|error| self.report_ungrouped(&error))
            .ok()
    }

    fn groups_of_targets(
        &self,
        reader: &HostReader<'_, E>,
        batch: &CommitBatch,
        commit: u64,
    ) -> Result<Before, CellError> {
        let at = self.refresh_kept_counts(commit)?;
        let mut touched = BTreeMap::<String, BTreeSet<String>>::new();
        if batch.world == MAIN_WORLD {
            let kept = self.kept_counts.borrow();
            for (object_type, id) in written_records::<E>(batch) {
                let root = reader.root_type(object_type)?;
                if kept.roots.get(root).is_some_and(|state| state.covers(id)) {
                    touched
                        .entry(root.to_owned())
                        .or_default()
                        .insert(id.to_owned());
                }
            }
        }
        let mut records = BTreeMap::new();
        for (root, ids) in touched {
            let mut found: BTreeMap<String, Option<RecordGroup>> = reader
                .record_groups(&root, &Which::These(&ids))?
                .into_iter()
                .collect();
            let all = ids
                .into_iter()
                .map(|id| {
                    let group = found.remove(&id).flatten();
                    (id, group)
                })
                .collect();
            records.insert(root, all);
        }
        Ok(Before { records, at })
    }

    fn moved_groups(&self, reader: &HostReader<'_, E>, before: Before) -> Result<After, CellError> {
        let at = counted_after_commit(before.at).ok_or(CellError::OutOfRange("commit_seq"))?;
        let mut roots = BTreeMap::new();
        for (root, records) in before.records {
            let Some(mut state) = self.kept_counts.borrow().roots.get(&root).cloned() else {
                continue;
            };
            let ids = records.iter().map(|(id, _)| id.clone()).collect();
            let mut now: BTreeMap<String, Option<RecordGroup>> = reader
                .record_groups(&root, &Which::These(&ids))?
                .into_iter()
                .collect();
            for (id, group) in &records {
                let next = now.remove(id).flatten();
                state.write(id, group.as_ref(), next.as_ref());
            }
            roots.insert(root, state);
        }
        let saved = self.save_counts(&roots, before.at)?;
        Ok(After { roots, saved, at })
    }

    fn save_counts(
        &self,
        written: &BTreeMap<String, Root>,
        before: CountedAt,
    ) -> Result<Seals, CellError> {
        let kept = self.kept_counts.borrow();
        let mut saved = kept.saved.clone();
        let Some(key) = self.conn.checkpoint_key() else {
            return Ok(saved);
        };
        let unsaved = kept
            .roots
            .iter()
            .filter(|(name, _)| !kept.saved.contains_key(*name) && !written.contains_key(*name))
            .filter(|(_, root)| root.saveable().is_some())
            .take(SAVED_PER_COMMIT);
        let put = format!("INSERT OR REPLACE INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)");
        let drop_one = format!("DELETE FROM \"{META}\" WHERE \"key\" = ?1");
        let mut changes: Vec<(&str, Vec<SqlValue>)> = Vec::new();
        for (name, root) in written.iter().chain(unsaved) {
            let slot = format!("{TYPE_PREFIX}{name}");
            let payload = root
                .saveable()
                .map(|groups| {
                    canonical_json(&(name, root.checked, groups.iter().collect::<Vec<_>>()))
                })
                .transpose()?;
            if let Some(payload) = payload {
                let (sealed, tag) = seal(key, payload)?;
                saved.insert(name.clone(), tag);
                changes.push((&put, vec![slot.into(), sealed.into()]));
            } else if saved.remove(name).is_some() {
                changes.push((&drop_one, vec![slot.into()]));
            }
        }
        let empty = kept
            .roots
            .iter()
            .map(|(name, root)| (name, written.get(name).unwrap_or(root)))
            .filter(|(_, root)| root.ready.as_deref().is_some_and(Groups::is_empty))
            .map(|(name, _)| name)
            .collect::<Vec<_>>();
        if !empty.is_empty() || saved.contains_key(EMPTY) {
            let (sealed, tag) = seal(key, canonical_json(&empty)?)?;
            if saved.get(EMPTY) != Some(&tag) {
                saved.insert(EMPTY.to_owned(), tag);
                changes.push((&put, vec![EMPTY.into(), sealed.into()]));
            }
        }
        if saved.is_empty() && kept.saved.is_empty() {
            return Ok(saved);
        }
        let drop_all =
            format!("DELETE FROM \"{META}\" WHERE \"key\" >= 'count:' AND \"key\" < 'count;'");
        if kept.saved.is_empty() {
            changes.insert(0, (&drop_all, Vec::new()));
        }
        let Some(at) = crate::count_groups::counted_after_commit(before) else {
            return Err(CellError::OutOfRange("commit_seq"));
        };
        let head = canonical_json(&SavedHead {
            commit: at.commit,
            definitions: at.definitions,
            storage: at.storage,
            rules: self.counting_rules()?,
            types: sealed_types(&saved),
        })?;
        changes.push((&put, vec![HEAD.into(), seal(key, head)?.0.into()]));
        for (sql, values) in changes {
            self.conn.execute(sql, &values)?;
        }
        Ok(saved)
    }

    fn report_ungrouped(&self, error: &CellError) {
        let _reported = self.enforce_invariant_failed_fmt(
            "CELL-KEPT-COUNT-2",
            format_args!("kept counts could not follow the records and start again: {error}"),
        );
    }

    pub(crate) fn keep_counts(&self, after: Option<After>) {
        let mut kept = self.kept_counts.borrow_mut();
        let Some(after) = after else {
            *kept = KeptCounts::default();
            drop(kept);
            self.show_counts();
            return;
        };
        kept.finished &= after
            .roots
            .values()
            .all(|root| root.given_up || root.ready.is_some());
        kept.roots.extend(after.roots);
        kept.saved = after.saved;
        kept.at = Some(after.at);
        drop(kept);
        self.show_counts();
    }

    pub(crate) fn show_counts(&self) {
        if Arc::strong_count(&self.shown_counts) < 2 {
            return;
        }
        let kept = self.kept_counts.borrow();
        let shown = kept.finished.then(|| {
            let roots = kept.roots.iter().map(|(name, root)| {
                let shown = Root {
                    walk: None,
                    ..root.clone()
                };
                (name.clone(), shown)
            });
            Arc::new(KeptCounts {
                external: None,
                opened: kept.opened,
                rules: kept.rules.clone(),
                at: kept.at,
                roots: roots.collect(),
                saved: Seals::new(),
                finished: true,
            })
        });
        *self
            .shown_counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = shown;
    }

    pub(crate) fn has_uncounted_records(&self) -> bool {
        if self.fork.is_some() {
            return false;
        }
        let kept = self.kept_counts.borrow();
        !(kept.finished && self.counting_rules().is_ok_and(|rules| kept.rules == rules))
    }

    fn put_back(&self, name: String, state: Root) {
        let mut kept = self.kept_counts.borrow_mut();
        if state.given_up {
            kept.saved.clear();
        }
        kept.roots.insert(name, state);
    }

    pub(crate) fn count_next_records(&self, now_ms: u64) -> Result<Option<ProofStep>, CellError> {
        let reader = self.served_reader();
        reader.check_live()?;
        if self.fork.is_some() || self.conn.external_data_version()?.is_none() {
            return Ok(None);
        }
        self.conn.read_snapshot(|| {
            let _now = self.refresh_kept_counts(reader.head_commit_seq()?)?;
            let roots = reader.counted_roots();
            let Some(name) = self.kept_counts.borrow().next_root(&roots, now_ms) else {
                let mut kept = self.kept_counts.borrow_mut();
                let counted = !std::mem::replace(&mut kept.finished, true);
                drop(kept);
                if counted {
                    self.show_counts();
                }
                return Ok(counted.then_some(ProofStep::Counted));
            };
            let mut state = self
                .kept_counts
                .borrow_mut()
                .roots
                .remove(&name)
                .unwrap_or_default();
            let mut walk = state.walk.take().unwrap_or_default();
            let window = reader.count_window(&name);
            let found =
                match reader.record_groups(&name, &Which::After(walk.after.as_deref(), window)) {
                    Ok(found) => found,
                    Err(error) => {
                        self.report_ungrouped(&error);
                        let given_up = Root {
                            given_up: true,
                            ..Root::default()
                        };
                        self.put_back(name, given_up);
                        return Ok(Some(ProofStep::More));
                    }
                };
            let ended = found.len() < window;
            for (id, group) in found {
                if !moved(&mut walk.groups, None, group.as_ref()) {
                    return Err(CellError::OutOfRange("record count"));
                }
                walk.after = Some(id);
            }
            if ended {
                let drifted = state
                    .ready
                    .as_deref()
                    .is_some_and(|ready| *ready != walk.groups);
                state.ready = Some(Arc::new(walk.groups));
                state.checked = Some(now_ms);
                if drifted {
                    self.kept_counts.borrow_mut().saved.clear();
                    let _reported = self.enforce_invariant_failed_fmt(
                        "CELL-KEPT-COUNT-1",
                        format_args!(
                            "the kept count of {name} differed from a full count and was replaced"
                        ),
                    );
                }
            } else {
                state.walk = Some(walk);
            }
            state.limit();
            self.put_back(name, state);
            if ended {
                self.show_counts();
            }
            Ok(Some(ProofStep::More))
        })
    }

    pub(crate) fn kept_groups(&self, object_type: &str) -> Result<KeptGroups, CellError> {
        let reader = self.served_reader();
        reader.check_live()?;
        if self.fork.is_some()
            || !counted_type(object_type)
            || self.conn.external_data_version()?.is_none()
        {
            return Ok(KeptGroups::NotKept);
        }
        let Ok(root) = reader.root_type(object_type) else {
            return Ok(KeptGroups::NotKept);
        };
        let _now = self.refresh_kept_counts(reader.head_commit_seq()?)?;
        let kept = self.kept_counts.borrow();
        let state = kept.roots.get(root);
        if kept.finished && state.is_some_and(|state| state.given_up) {
            return Ok(KeptGroups::NotKept);
        }
        let ready = state
            .filter(|_| kept.finished)
            .and_then(|state| state.ready.as_ref());
        Ok(ready.map_or(KeptGroups::Counting, |groups| {
            KeptGroups::Ready(
                groups
                    .iter()
                    .filter(|(group, _)| self.model.is_a(&group.object_type, object_type))
                    .map(|(group, count)| (group.clone(), *count))
                    .collect(),
            )
        }))
    }
}

pub(crate) fn written_records<'b, E: SqlEngine + 'b>(
    batch: &'b CommitBatch,
) -> impl Iterator<Item = (&'b str, &'b str)> {
    batch
        .writes
        .iter()
        .map(FactWriteRow::target)
        .chain(batch.facts.iter().map(Writer::<E>::fact_target))
        .chain(
            batch
                .marking_declassifications
                .iter()
                .map(|change| (change.object_type.as_str(), change.key.as_str())),
        )
}

pub(crate) fn permitted_records(groups: impl Iterator<Item = (u64, bool)>) -> Option<u64> {
    let counted = groups
        .map(|(records, permitted)| Counted { records, permitted })
        .collect::<Vec<_>>();
    permitted_total(&counted)
}
