use super::{
    HostReader, MAIN_WORLD, ObjectAccess, ObjectRecord, ReadCapability, Refusal,
    RowVisibilityCache, ScopeQuery, SqlEngine, collection, locked, not_found, permitted,
    unless_failed, unread,
};
use crate::host::{DevHost, Reads};
use crate::privacy::MarkingCatalog;
use norn_ir::Keyed as _;
use norn_ir::RuntimeValue;
use norn_kernel::action_commit::v2_exec::SavedInputPolicy;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use utoipa::ToSchema;

const LIMIT: usize = 32;
pub(super) const WINDOW: u64 = 256;
pub(super) const DAY_MS: u64 = 86_400_000;

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObjectLineage {
    object_type: String,
    id: String,
    versions: Vec<FieldChanges>,
    truncated: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    partial: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    days: Option<Vec<DayChanges>>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct DayChanges {
    day: String,
    changed_properties: Vec<String>,
    withheld_properties: Vec<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct FieldChanges {
    pub(super) version: u64,
    pub(super) commit: u64,
    pub(super) logical_time: u64,
    pub(super) definitions_version: u64,
    pub(super) changed_properties: Vec<String>,
    reported_source: Option<ReportedSource>,
    reported_source_hidden: bool,
    #[serde(skip)]
    #[schema(ignore)]
    pub(super) earlier: BTreeMap<String, u64>,
}

struct FoundSource {
    source: ReportedSource,
    readable: BTreeSet<String>,
    shown: bool,
}

impl FoundSource {
    fn among(mut self, changed: &BTreeSet<String>) -> (Option<ReportedSource>, bool) {
        self.source
            .fields
            .retain(|field, _| changed.contains(field));
        if self.shown {
            (
                (!self.source.fields.is_empty()).then_some(self.source),
                false,
            )
        } else {
            let hidden = self
                .source
                .fields
                .keys()
                .any(|field| self.readable.contains(field));
            (None, hidden)
        }
    }
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReportedSource {
    #[schema(schema_with = crate::objects::source_record_schema)]
    source_record_ref: norn_ir::SourceRecordRef,
    source_version: String,
    #[schema(value_type = String)]
    mapping_version: norn_ir::MappingVersion,
    fields: BTreeMap<String, ReportedRule>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReportedRule {
    source_fields: Vec<String>,
    transform: String,
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:@-".contains(&c))
}

pub(super) fn written_calls(receipt: &norn_cell::Receipt) -> usize {
    receipt
        .body
        .written
        .iter()
        .filter(|write| write.object_type == norn_kernel::ACTION_CALL_TYPE)
        .count()
}

fn recorded_calls<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    row: &ObjectRecord,
    receipt: &norn_cell::Receipt,
) -> Result<Vec<ObjectRecord>, Refusal> {
    let ty = norn_kernel::ACTION_CALL_TYPE;
    let mut calls = Vec::new();
    for write in &receipt.body.written {
        if write.object_type != ty || write.version != 1 {
            continue;
        }
        let (call, proof) = reader
            .object_and_receipt_at_version(MAIN_WORLD, ty, &write.key, write.version)
            .map_err(unread)?;
        let Some(call) = call else {
            continue;
        };
        let proven = call.scope == row.scope
            && call.object_type == ty
            && call.id == write.key
            && call.version == write.version
            && proof.ok_or_else(not_found)?.hash == receipt.hash;
        if proven {
            calls.push(call);
        }
    }
    Ok(calls)
}

type CommitCalls = (String, String, Rc<[ObjectRecord]>);

pub(super) struct Settled<'a, E: SqlEngine> {
    rows: RefCell<RowVisibilityCache<'a, E>>,
    sources: RefCell<BTreeMap<String, bool>>,
    calls: RefCell<Option<CommitCalls>>,
}

impl<'a, E: SqlEngine> Settled<'a, E> {
    pub(super) fn new(host: &'a DevHost<E>, access: &'a dyn ObjectAccess, actor: &'a str) -> Self {
        Self {
            rows: RefCell::new(RowVisibilityCache::new(host, access, actor)),
            sources: RefCell::default(),
            calls: RefCell::default(),
        }
    }

    fn readable(&self, row: &ObjectRecord) -> bool {
        let mut rows = self.rows.borrow_mut();
        if rows.decide(row) != (true, true) {
            return false;
        }
        let asked = || {
            permitted(
                rows.host,
                rows.access,
                rows.actor,
                row,
                ReadCapability::Sources,
            )
        };
        if !matches!(rows.by_type.get(&row.object_type), Some(Some(_))) {
            return asked();
        }
        let mut sources = self.sources.borrow_mut();
        if let Some(known) = sources.get(&row.object_type) {
            return *known;
        }
        let allowed = asked();
        sources.insert(row.object_type.clone(), allowed);
        allowed
    }

    pub(super) fn calls(
        &self,
        reader: &HostReader<'_, E>,
        row: &ObjectRecord,
        receipt: &norn_cell::Receipt,
    ) -> Result<Rc<[ObjectRecord]>, Refusal> {
        let mut kept = self.calls.borrow_mut();
        if let Some((at, scope, calls)) = kept.as_ref()
            && *at == receipt.hash
            && *scope == row.scope
        {
            return Ok(Rc::clone(calls));
        }
        let calls: Rc<[ObjectRecord]> = Rc::from(recorded_calls(reader, row, receipt)?);
        *kept = Some((receipt.hash.clone(), row.scope.clone(), Rc::clone(&calls)));
        Ok(calls)
    }
}

fn reported_source<E: SqlEngine>(
    settled: &Settled<'_, E>,
    reader: &HostReader<'_, E>,
    row: &ObjectRecord,
    receipt: &norn_cell::Receipt,
    revealed: &BTreeSet<String>,
) -> Result<Option<FoundSource>, Refusal> {
    if written_calls(receipt) != 1 {
        return Ok(None);
    }
    let calls = settled.calls(reader, row, receipt)?;
    let Some(call) = calls.last() else {
        return Ok(None);
    };
    let Some(source) = parse_source(row, call) else {
        return Ok(None);
    };
    let fields = source.fields.keys().map(String::as_str);
    let found = reader
        .reported_markings(MAIN_WORLD, call, row, fields)
        .map_err(unread)?;
    let readable: BTreeSet<String> = found
        .listed
        .into_iter()
        .filter(|(_, labels)| labels.is_subset(revealed))
        .map(|(field, _)| field)
        .collect();
    let shown = readable.len() == source.fields.len() && found.filled.is_subset(revealed);
    Ok(Some(FoundSource {
        source,
        readable,
        shown,
    }))
}

fn parse_source(row: &ObjectRecord, call: &ObjectRecord) -> Option<ReportedSource> {
    let record = norn_kernel::ActionCallRecord::from_values(&call.values)?;
    if record.object.object_type.as_str() != row.object_type || record.object.key != row.id {
        return None;
    }
    let input = record.input.get("input")?.as_object()?;
    let raw = input.get("norn_source_mapping")?.as_str()?;
    if raw.len() > 4096 {
        return None;
    }
    let source: ReportedSource = serde_json::from_str(raw).ok()?;
    let reference = &source.source_record_ref;
    if !identifier(&reference.system)
        || !reference.record.split('/').all(identifier)
        || !identifier(&source.source_version)
        || !identifier(source.mapping_version.as_str())
        || source.fields.is_empty()
        || source.fields.values().any(|rule| {
            !identifier(&rule.transform)
                || rule.source_fields.is_empty()
                || !rule.source_fields.iter().all(|field| identifier(field))
        })
    {
        return None;
    }
    Some(source)
}

pub(super) fn revealed_markings<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    catalog: &MarkingCatalog,
) -> BTreeSet<String> {
    catalog
        .iter()
        .filter(|(id, marking)| {
            *id == marking.id.as_str() && *id != "norn.unknown-lineage" && host.reveals(actor, id)
        })
        .map(|(id, _)| id.clone())
        .collect()
}

pub(super) fn withheld_fields<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    row: &ObjectRecord,
    version: Option<u64>,
    revealed: &BTreeSet<String>,
) -> Result<Option<BTreeSet<String>>, Refusal> {
    let (ty, id) = (&row.object_type, &row.id);
    let Some((fields, occurrence)) = reader
        .field_and_occurrence_markings(MAIN_WORLD, ty, id, version)
        .map_err(unread)?
    else {
        return Ok(None);
    };
    let mut withheld: BTreeSet<String> = fields
        .iter()
        .filter(|(_, ids)| !ids.iter().all(|id| revealed.contains(id)))
        .map(|(field, _)| field.clone())
        .collect();
    withheld.extend(
        row.values
            .keys()
            .filter(|field| !fields.contains_key(*field))
            .cloned(),
    );
    let identity = reader.identity_properties(ty).map_err(unread)?;
    let hidden = !occurrence.is_subset(revealed)
        || !withheld.is_disjoint(&identity)
        || (ty == norn_kernel::ACTION_CALL_TYPE && !withheld.is_empty())
        || reader
            .observation_is_quarantined(MAIN_WORLD, row)
            .map_err(unread)?;
    Ok((!hidden).then_some(withheld))
}

pub(super) fn calendar_day(day: u64) -> Result<String, Refusal> {
    let (year, month, date) = i64::try_from(day)
        .ok()
        .and_then(norn_ir::calendar::civil_from_days)
        .ok_or_else(not_found)?;
    Ok(format!("{year:04}-{month:02}-{date:02}"))
}

#[derive(Default)]
pub(super) struct ClosedOutcomes(RefCell<BTreeMap<u64, Option<Arc<SavedInputPolicy>>>>);

impl ClosedOutcomes {
    fn holds<E: SqlEngine>(
        &self,
        reader: &HostReader<'_, E>,
        receipt: &norn_cell::Receipt,
    ) -> Result<bool, Refusal> {
        let calls: Vec<_> = receipt
            .body
            .written
            .iter()
            .filter(|write| write.object_type == norn_kernel::ACTION_CALL_TYPE)
            .collect();
        if calls.is_empty() {
            return Ok(false);
        }
        let version = receipt.body.definitions_version;
        let known = self.0.borrow().get(&version).cloned();
        let policy = if let Some(policy) = known {
            policy
        } else {
            let policy = reader.saved_input_policy(version).map_err(unread)?;
            self.0.borrow_mut().insert(version, policy.clone());
            policy
        };
        for call in calls {
            let closed = match &policy {
                Some(policy) => call
                    .key
                    .split_once('/')
                    .is_none_or(|(action, _key)| policy.closes_outcome(action)),
                None => unless_failed(crate::actions::confidential::keeps_markings(
                    reader,
                    &call.key,
                    call.version,
                ))?
                .unwrap_or(true),
            };
            if closed {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

struct Seen {
    values: BTreeMap<String, RuntimeValue>,
    changes: FieldChanges,
    source: Option<FoundSource>,
    hidden: BTreeSet<String>,
    closed: bool,
}

struct Entry {
    changes: FieldChanges,
    source: Option<FoundSource>,
    changed: BTreeMap<String, Option<u64>>,
    veiled: bool,
    closed: bool,
}

struct Walk {
    names: Vec<String>,
    partial: bool,
    every: bool,
    held: BTreeMap<String, (u64, Option<RuntimeValue>)>,
    open: VecDeque<Entry>,
}

impl Walk {
    fn new(
        current: &BTreeMap<String, RuntimeValue>,
        protected: &BTreeSet<String>,
        every: bool,
    ) -> Self {
        Self {
            names: current
                .keys()
                .filter(|name| !protected.contains(*name))
                .cloned()
                .collect(),
            partial: !protected.is_empty(),
            every,
            held: BTreeMap::new(),
            open: VecDeque::new(),
        }
    }

    fn older(&mut self, version: u64, seen: Option<Seen>) -> Vec<FieldChanges> {
        let veiled = seen.as_ref().is_none_or(|seen| !seen.hidden.is_empty());
        if veiled && let Some(newer) = self.open.back_mut() {
            newer.veiled = true;
        }
        if let Some(seen) = seen {
            for name in &self.names {
                if seen.hidden.contains(name) {
                    continue;
                }
                let value = seen.values.get(name).cloned();
                let newer = self.held.insert(name.clone(), (version, value.clone()));
                if let Some((at, newer)) = newer
                    && newer != value
                {
                    mark(&mut self.open, at, name, Some(version));
                }
            }
            self.open.push_back(Entry {
                changes: seen.changes,
                source: seen.source,
                changed: BTreeMap::new(),
                veiled,
                closed: seen.closed,
            });
        }
        self.held
            .retain(|_name, (at, _)| at.saturating_sub(version) < WINDOW);
        let unsettled = self.held.values().map(|(at, _)| *at).max();
        self.settle(unsettled.unwrap_or(version))
    }

    fn finish(&mut self, base: u64) -> Vec<FieldChanges> {
        self.open.retain(|entry| entry.changes.version > base);
        for (name, (at, value)) in std::mem::take(&mut self.held) {
            if base == 0 && value.is_some() {
                mark(&mut self.open, at, &name, None);
            }
        }
        self.settle(0)
    }

    fn settle(&mut self, unsettled: u64) -> Vec<FieldChanges> {
        let settled = self
            .open
            .iter()
            .take_while(|entry| entry.changes.version > unsettled)
            .count();
        let (partial, every) = (self.partial, self.every);
        self.open
            .drain(..settled)
            .filter_map(|entry| entry.settle(partial, every))
            .collect()
    }
}

fn mark(open: &mut VecDeque<Entry>, version: u64, name: &str, earlier: Option<u64>) {
    let found = open
        .iter_mut()
        .rev()
        .find(|entry| entry.changes.version == version);
    if let Some(entry) = found {
        entry.changed.insert(name.to_owned(), earlier);
    }
}

impl Entry {
    fn settle(self, partial: bool, every: bool) -> Option<FieldChanges> {
        let Self {
            mut changes,
            source,
            mut changed,
            veiled,
            closed,
        } = self;
        if closed {
            changed.clear();
        }
        if !every && changed.is_empty() && (veiled || partial) {
            return None;
        }
        let names: BTreeSet<String> = changed.keys().cloned().collect();
        (changes.reported_source, changes.reported_source_hidden) =
            source.map_or((None, false), |found| found.among(&names));
        changes.changed_properties = names.into_iter().collect();
        changes.earlier = changed
            .into_iter()
            .filter_map(|(name, version)| Some((name, version?)))
            .keyed();
        Some(changes)
    }
}

pub(super) struct Trail {
    walk: Walk,
    sources: bool,
    base: u64,
    next: u64,
    ready: VecDeque<FieldChanges>,
}

impl Trail {
    pub(super) fn new<E: SqlEngine>(
        history: &History<'_, '_, '_, E>,
        protected: &BTreeSet<String>,
        newest: u64,
        depth: u64,
    ) -> Self {
        let walk = Walk::new(&history.current.values, protected, history.audits);
        let blind = walk.partial && walk.names.is_empty() && !walk.every;
        let base = if blind {
            0
        } else {
            history.current.version.saturating_sub(depth)
        };
        Self {
            sources: !walk.partial && !walk.every,
            next: if blind || newest <= base { 0 } else { newest },
            base,
            ready: VecDeque::new(),
            walk,
        }
    }

    pub(super) const fn truncated(&self) -> bool {
        self.base > 0
    }

    pub(super) fn next<E: SqlEngine>(
        &mut self,
        history: &History<'_, '_, '_, E>,
        start: &mut Pin,
        until: u64,
    ) -> Result<Option<FieldChanges>, Refusal> {
        while self.ready.is_empty() && self.next > 0 && self.next.saturating_add(WINDOW) >= until {
            let sources = self.sources && self.next > self.base;
            let seen = history.seen(start, self.next, sources)?;
            self.ready.extend(self.walk.older(self.next, seen));
            self.next = if self.next <= self.base.max(1) {
                self.ready.extend(self.walk.finish(self.base));
                0
            } else {
                self.next.saturating_sub(1)
            };
        }
        Ok(self.ready.pop_front())
    }
}

pub(super) type Pin = Option<super::Version>;

pub(super) struct History<'a, 's, 'r, E: SqlEngine> {
    pub(super) host: &'a Reads<'r, E>,
    pub(super) access: &'a dyn ObjectAccess,
    pub(super) settled: &'a Settled<'s, E>,
    pub(super) current: &'a ObjectRecord,
    pub(super) revealed: &'a BTreeSet<String>,
    pub(super) audits: bool,
    pub(super) closed: &'a ClosedOutcomes,
}

impl<E: SqlEngine> History<'_, '_, '_, E> {
    pub(super) fn readable(&self, row: &ObjectRecord) -> bool {
        self.settled.readable(row)
    }

    fn seen(&self, start: &mut Pin, version: u64, sources: bool) -> Result<Option<Seen>, Refusal> {
        let current = self.current;
        let (object_type, id) = (current.object_type.as_str(), current.id.as_str());
        let seen = locked(self.host, self.access, start, |reader| {
            let (row, receipt) = reader
                .object_and_receipt_at_version(MAIN_WORLD, object_type, id, version)
                .map_err(unread)?;
            if version == current.version && row.as_ref() != Some(current) {
                return Err(not_found());
            }
            let Some(row) = row else {
                return Ok(None);
            };
            if row.object_type != object_type || row.id != id || row.version != version {
                return Err(not_found());
            }
            let hidden = withheld_fields(reader, &row, Some(version), self.revealed)?;
            if hidden.is_none() && !self.audits {
                return Ok(None);
            }
            let receipt = receipt.ok_or_else(not_found)?;
            let closed = self.closed.holds(reader, &receipt)?;
            let source = if sources {
                reported_source(self.settled, reader, &row, &receipt, self.revealed)?
            } else {
                None
            };
            let changes = FieldChanges {
                version: row.version,
                commit: receipt.body.commit_seq,
                logical_time: receipt.body.logical_time,
                definitions_version: receipt.body.definitions_version,
                changed_properties: Vec::new(),
                reported_source: None,
                reported_source_hidden: false,
                earlier: BTreeMap::new(),
            };
            Ok(Some((row, changes, source, hidden, closed)))
        })?;
        Ok(seen.and_then(|(row, changes, source, hidden, closed)| {
            match hidden.filter(|_hidden| self.readable(&row)) {
                Some(hidden) => Some(Seen {
                    values: row.values,
                    changes,
                    source,
                    hidden,
                    closed,
                }),
                None => self.audits.then(|| Seen {
                    values: BTreeMap::new(),
                    changes,
                    source: None,
                    hidden: current.values.keys().cloned().collect(),
                    closed,
                }),
            }
        }))
    }

    fn walk(
        &self,
        start: &mut Pin,
        protected: &BTreeSet<String>,
    ) -> Result<(Vec<FieldChanges>, bool), Refusal> {
        let mut trail = Trail::new(self, protected, self.current.version, WINDOW);
        let mut found = Vec::new();
        while let Some(changes) = trail.next(self, start, 0)? {
            found.push(changes);
        }
        Ok((found, trail.truncated()))
    }

    fn versions(&self, start: &mut Pin) -> Result<(Vec<FieldChanges>, bool), Refusal> {
        let (mut versions, older) = self.walk(start, &BTreeSet::new())?;
        let truncated = older || versions.len() > LIMIT;
        versions.truncate(LIMIT);
        Ok((versions, truncated))
    }

    fn days(
        &self,
        start: &mut Pin,
        protected: &BTreeSet<String>,
    ) -> Result<(Vec<DayChanges>, bool), Refusal> {
        let (found, mut truncated) = self.walk(start, protected)?;
        let mut days = BTreeMap::<u64, BTreeSet<String>>::new();
        for changes in found {
            let day = changes.logical_time.div_euclid(DAY_MS);
            if days.len() == LIMIT && !days.contains_key(&day) {
                truncated = true;
                break;
            }
            days.entry(day)
                .or_default()
                .extend(changes.changed_properties);
        }
        let days = days
            .into_iter()
            .rev()
            .map(|(day, changed)| {
                Ok(DayChanges {
                    day: calendar_day(day)?,
                    changed_properties: changed.into_iter().collect(),
                    withheld_properties: protected.iter().cloned().collect(),
                })
            })
            .collect::<Result<_, Refusal>>()?;
        Ok((days, truncated))
    }
}

#[utoipa::path(get, path = "/v1/objects/{type}/{id}/lineage", operation_id = "get_object_lineage",
    params(ScopeQuery, ("type" = String, Path), ("id" = String, Path)),
    responses(
        (status = 200, description = "Changes to the current properties the caller may see, newest first. The answer covers the latest 256 versions of the record. `versions` lists up to 32 of them, and `truncated` is true when more were found or the record has older versions. A value is compared with the last earlier value the caller may see, and a change without one in the covered versions is not listed. A version that the caller may not see, or that changed only withheld values, is left out without notice. Reported sources are declarations from the same committed action, not independent source verification. `reportedSource` is shown when the caller may see every property it lists and every property the inputs of that action filled, on any record. Otherwise it is null, and `reportedSourceHidden` is true when the caller may see at least one of the listed properties that changed. A source can also contain a value that the action saved in no property. Treat a source as visible to everyone who may read the record. Historical values are omitted. When the caller may not see every current property, `partial` is true, `versions` is empty and `days` lists the latest 32 UTC days on which a visible property changed. `withheldProperties` names the current protected properties and is the same for every day; it does not say whether one changed. `partial` and `days` are absent otherwise.", body = ObjectLineage),
        (status = 400, description = "Invalid request", body = Refusal),
        (status = 403, description = "Scope or authority denied", body = Refusal),
        (status = 404, description = "Object or its evidence unavailable", body = Refusal),
        (status = 409, description = "Snapshot moved", body = Refusal),
        (status = 503, description = "The request was refused; repeat it. `object.reads_busy`: too many reads are waiting. `object.read_expired`: the read took too long, and nothing is returned in part.", body = Refusal)
    )
)]
pub fn get_object_lineage<E: SqlEngine>(
    host: &Reads<'_, E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    id: &str,
    access: &dyn ObjectAccess,
) -> Result<ObjectLineage, Refusal> {
    let actor = collection(host, scope, actor, object_type, access)?;
    let mut start = None;
    let (current, revealed, protected) = locked(host, access, &mut start, |reader| {
        if !reader.model().has_type(object_type) {
            return Err(not_found());
        }
        let row = reader
            .object(MAIN_WORLD, object_type, id)
            .map_err(unread)?
            .ok_or_else(not_found)?;
        if row.version == 0
            || row.object_type != object_type
            || !reader
                .run_question_source_types(MAIN_WORLD, object_type, id)
                .map_err(unread)?
                .is_empty()
        {
            return Err(not_found());
        }
        let revealed = revealed_markings(host, &actor, &host.marking_catalog(reader)?);
        let protected = withheld_fields(reader, &row, None, &revealed)?.ok_or_else(not_found)?;
        Ok((row, revealed, protected))
    })?;
    let settled = Settled::new(host, access, &actor);
    let closed = ClosedOutcomes::default();
    let history = History {
        host,
        access,
        settled: &settled,
        current: &current,
        revealed: &revealed,
        audits: false,
        closed: &closed,
    };
    if !history.readable(&current) {
        return Err(not_found());
    }
    let document = |versions, days, partial, truncated| ObjectLineage {
        object_type: object_type.into(),
        id: id.into(),
        versions,
        truncated,
        partial,
        days,
    };
    if protected.is_empty() {
        let (versions, truncated) = history.versions(&mut start)?;
        return Ok(document(versions, None, false, truncated));
    }
    let (days, truncated) = history.days(&mut start, &protected)?;
    Ok(document(Vec::new(), Some(days), true, truncated))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{FieldChanges, LIMIT, Seen, WINDOW, Walk};
    use hegel::generators as gs;
    use norn_ir::RuntimeValue;
    use std::collections::{BTreeMap, BTreeSet};

    const NAMES: [&str; 2] = ["left", "right"];

    type Field = (i64, bool);
    type Version = (bool, [Field; 2]);

    fn shown(
        history: &[Version],
        protected: &BTreeSet<String>,
        base: u64,
        every: bool,
    ) -> Vec<(u64, Vec<String>)> {
        shown_beside(history, protected, (base, every), None)
    }

    fn shown_beside(
        history: &[Version],
        protected: &BTreeSet<String>,
        (base, every): (u64, bool),
        closed: Option<u64>,
    ) -> Vec<(u64, Vec<String>)> {
        let current: BTreeMap<String, RuntimeValue> = NAMES
            .map(|name| (name.to_owned(), RuntimeValue::Null))
            .into();
        let mut walk = Walk::new(&current, protected, every);
        let mut found = Vec::new();
        let numbered: Vec<_> = (1_u64..)
            .zip(history)
            .filter(|(version, _)| *version >= base)
            .collect();
        for (version, (opaque, fields)) in numbered.into_iter().rev() {
            let named = NAMES.iter().zip(fields);
            let seen = Seen {
                values: named
                    .clone()
                    .map(|(name, (value, _))| ((*name).to_owned(), (*value).into()))
                    .collect(),
                changes: FieldChanges {
                    version,
                    commit: version,
                    logical_time: version,
                    definitions_version: 1,
                    changed_properties: Vec::new(),
                    reported_source: None,
                    reported_source_hidden: false,
                    earlier: BTreeMap::new(),
                },
                source: None,
                hidden: named
                    .filter(|(_, (_, hidden))| *opaque || *hidden)
                    .map(|(name, _)| (*name).to_owned())
                    .collect(),
                closed: closed == Some(version),
            };
            found.extend(walk.older(version, (every || !opaque).then_some(seen)));
        }
        found.extend(walk.finish(base));
        found
            .into_iter()
            .map(|change| (change.version, change.changed_properties))
            .collect()
    }

    fn expected(
        history: &[Version],
        protected: &BTreeSet<String>,
        base: u64,
    ) -> Vec<(u64, Vec<String>)> {
        let mut held = BTreeMap::new();
        let mut found = Vec::new();
        let hides =
            |(opaque, fields): &Version| *opaque || fields.iter().any(|(_, hidden)| *hidden);
        let mut before = false;
        let numbered = (1_u64..).zip(history);
        for (version, entry) in numbered.filter(|(version, _)| *version >= base) {
            let (opaque, fields) = entry;
            let mut changed = Vec::new();
            for (name, (value, hidden)) in NAMES.iter().zip(fields) {
                if *opaque || *hidden || protected.contains(*name) {
                    continue;
                }
                let earlier = held.insert(*name, *value);
                if earlier != Some(*value) && (base == 0 || earlier.is_some()) {
                    changed.push((*name).to_owned());
                }
            }
            let quiet = before || hides(entry) || !protected.is_empty();
            if version > base && (!changed.is_empty() || !quiet) {
                found.push((version, changed));
            }
            before = hides(entry);
        }
        found.reverse();
        found
    }

    #[test]
    fn a_change_is_compared_only_with_the_256_versions_before_it() {
        let window = usize::try_from(WINDOW).unwrap();
        for (unseen, compared) in [(window - 1, true), (window, false)] {
            let mut history: Vec<Version> = vec![(false, [(0, false), (0, false)])];
            history.extend(std::iter::repeat_n(
                (true, [(1, false), (0, false)]),
                unseen,
            ));
            history.push((false, [(1, false), (0, false)]));
            let newest = u64::try_from(history.len()).unwrap();
            let found = shown(&history, &BTreeSet::new(), 0, false);
            let listed = found.iter().any(|(version, _)| *version == newest);
            assert_eq!(listed, compared);
            assert_eq!(found.last().unwrap().0, 1);
        }
    }

    #[hegel::test(crate::hegel_cases(256))]
    fn a_closed_result_is_listed_the_same_whatever_it_was(tc: hegel::TestCase) {
        let value = || gs::integers::<i64>().min_value(0).max_value(2);
        let version = norn_testkit::hegel::tuples!(value(), value());
        let drawn: Vec<(i64, i64)> = tc.draw(gs::vecs(version).min_size(2).max_size(LIMIT));
        let last = u64::try_from(drawn.len()).unwrap_or(2);
        let closed = tc.draw(gs::integers::<u64>().min_value(2).max_value(last));
        let base = tc.draw(gs::integers::<u64>().max_value(last.saturating_sub(1)));
        let raised = |by: i64| -> Vec<Version> {
            (1_u64..)
                .zip(&drawn)
                .map(|(version, (left, right))| {
                    let added = if version >= closed { by } else { 0 };
                    let left = left.saturating_add(added);
                    (false, [(left, false), (*right, false)])
                })
                .collect()
        };
        for protected in [BTreeSet::new(), BTreeSet::from(["right".to_owned()])] {
            for every in [false, true] {
                let told = |by| shown_beside(&raised(by), &protected, (base, every), Some(closed));
                let found = told(0);
                assert_eq!(found, told(7), "{drawn:?}");
                let mut others = shown(&raised(0), &protected, base, every);
                others.retain(|(version, _)| *version != closed);
                let (own, listed): (Vec<_>, Vec<_>) = found
                    .into_iter()
                    .partition(|(version, _)| *version == closed);
                assert_eq!(listed, others, "{drawn:?}");
                assert!(own.iter().all(|(_, names)| names.is_empty()), "{drawn:?}");
            }
        }
    }

    #[hegel::test(crate::hegel_cases(256))]
    fn a_history_is_a_function_of_the_visible_values(tc: hegel::TestCase) {
        let field = || {
            norn_testkit::hegel::tuples!(
                gs::integers::<i64>().min_value(0).max_value(2),
                gs::booleans()
            )
        };
        let version = norn_testkit::hegel::tuples!(gs::booleans(), field(), field());
        let drawn: Vec<(bool, Field, Field)> = tc.draw(gs::vecs(version).max_size(LIMIT));
        let history: Vec<Version> = drawn
            .into_iter()
            .map(|(opaque, left, right)| (opaque, [left, right]))
            .collect();
        let last = u64::try_from(history.len()).unwrap_or(0).saturating_sub(1);
        let base = tc.draw(gs::integers::<u64>().max_value(last));
        for protected in [BTreeSet::new(), BTreeSet::from(["right".to_owned()])] {
            let found = shown(&history, &protected, base, false);
            assert_eq!(found, expected(&history, &protected, base), "{history:?}");
            let named = |mut changes: Vec<(u64, Vec<String>)>| {
                changes.retain(|(_, names)| !names.is_empty());
                changes
            };
            let audited = shown(&history, &protected, base, true);
            assert!(found.iter().all(|change| audited.contains(change)));
            assert_eq!(named(found.clone()), named(audited), "{history:?}");
            let revalued: Vec<Version> = history
                .iter()
                .map(|(opaque, fields)| {
                    let mut fields = *fields;
                    for (name, (value, hidden)) in NAMES.iter().zip(&mut fields) {
                        if *opaque || *hidden || protected.contains(*name) {
                            *value = value.saturating_add(7);
                        }
                    }
                    (*opaque, fields)
                })
                .collect();
            assert_eq!(
                found,
                shown(&revalued, &protected, base, false),
                "{history:?}"
            );
        }
    }
}
