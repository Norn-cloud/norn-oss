mod answers;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::rc::Rc;

use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::{
    HistoricalEvidence, HostReader, KnowledgeCutoff, LinkedRow, MAIN_WORLD, ObjectRecord, Receipt,
    ReceiptBody, engine::SqlEngine,
};
use norn_ir::{ResourceLimitProfile, RuntimeValue};
use norn_kernel::{ActionCallRecord, LogicalTime};
use serde::Serialize;
use utoipa::ToSchema;

use super::lineage::{
    ClosedOutcomes, DAY_MS, FieldChanges, History, Pin, Settled, Trail, WINDOW, calendar_day,
    revealed_markings, withheld_fields, written_calls,
};
use super::{Cursor, ObjectAccess, Population, continued, locked, mapped, not_found};
use crate::authz::{ReadRequest, read_denied};
use crate::host::Reads;
use crate::object_query::cursor_invalid;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub(crate) use answers::Answers;

pub(crate) const ACTIVITY_PATH: &str = "/v1/activity";
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 100;
const MAX_WORK: u32 = 20_000;
const MAX_VERSIONS: u64 = 100_000;
const DEPTH: u64 = 4_096;
const MAX_KEPT: usize = 50_000;
const KEPT_GROWTH: usize = 64;
const BATCH: u8 = 64;

#[derive(Debug, Default, Clone, utoipa::IntoParams)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct ActivityParams {
    #[doc = " Only changes to objects of this type."]
    #[param(nullable = false)]
    pub object_type: Option<String>,
    #[doc = " Only changes to this object; needs `objectType`."]
    #[param(nullable = false)]
    pub id: Option<String>,
    #[doc = " Only changes this person or service made. Leaves out reduced records."]
    #[param(nullable = false)]
    pub actor: Option<String>,
    #[doc = " Only changes this action made. Leaves out reduced records."]
    #[param(nullable = false)]
    pub action_id: Option<String>,
    #[doc = " Only changes at or after this time, in milliseconds since 1970 UTC."]
    #[param(value_type = Option<u64>, nullable = false)]
    pub from: Option<String>,
    #[doc = " Only changes before this time, in milliseconds since 1970 UTC."]
    #[param(value_type = Option<u64>, nullable = false)]
    pub to: Option<String>,
    #[doc = " Page size, 1 to 100; 50 when absent."]
    #[param(value_type = Option<u32>, minimum = 1, maximum = 100, nullable = false)]
    pub limit: Option<String>,
    #[doc = " The `nextCursor` of the page before, with the same filters."]
    #[param(nullable = false)]
    pub cursor: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActivityPage {
    entries: Vec<ActivityEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
    #[doc = " The object named by `id` has older versions than were looked at."]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ActivityEntry {
    object_type: String,
    id: String,
    day: String,
    partial: bool,
    changed_properties: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    change: Option<RecordChange>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ChangeKind {
    Created,
    Changed,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Attribution {
    Recorded,
    None,
    Unclear,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecordChange {
    pub(crate) commit: u64,
    pub(crate) at: u64,
    pub(crate) definitions_version: u64,
    pub(crate) kind: ChangeKind,
    pub(crate) attribution: Attribution,
    pub(crate) actions: Vec<ChangeAction>,
    pub(crate) fields: Vec<FieldChange>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChangeAction {
    pub(crate) action_id: String,
    pub(crate) actor: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FieldChange {
    pub(crate) property: String,
    pub(crate) masked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<serde_json::Value>)]
    pub(crate) before: Option<RuntimeValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<serde_json::Value>)]
    pub(crate) after: Option<RuntimeValue>,
}

pub(crate) struct Known {
    current: ObjectRecord,
    protected: BTreeSet<String>,
    trail: Trail,
    ahead: Option<FieldChanges>,
    charged: u64,
}

impl Known {
    fn partial(&self) -> bool {
        !self.protected.is_empty()
    }
}

struct Versions<'r, 'c, E: SqlEngine> {
    reader: &'r HostReader<'c, E>,
    object_type: &'r str,
    id: &'r str,
    unmarked: BTreeMap<Option<u64>, BTreeSet<String>>,
    values: BTreeMap<u64, BTreeMap<String, RuntimeValue>>,
}

impl<'r, 'c, E: SqlEngine> Versions<'r, 'c, E> {
    const fn of(reader: &'r HostReader<'c, E>, row: &'r ObjectRecord) -> Self {
        Self {
            reader,
            object_type: row.object_type.as_str(),
            id: row.id.as_str(),
            unmarked: BTreeMap::new(),
            values: BTreeMap::new(),
        }
    }

    fn marked(&mut self, version: Option<u64>, name: &str) -> Result<bool, Refusal> {
        let unmarked = match self.unmarked.entry(version) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(open) => {
                let found = self
                    .reader
                    .field_and_occurrence_markings(MAIN_WORLD, self.object_type, self.id, version)
                    .map_err(|_error| not_found())?;
                open.insert(
                    found
                        .filter(|(_fields, occurrence)| occurrence.is_empty())
                        .into_iter()
                        .flat_map(|(fields, _occurrence)| fields)
                        .filter(|(_name, ids)| ids.is_empty())
                        .map(|(name, _ids)| name)
                        .collect(),
                )
            }
        };
        Ok(!unmarked.contains(name))
    }

    fn value(&mut self, version: u64, name: &str) -> Result<Option<RuntimeValue>, Refusal> {
        let values = match self.values.entry(version) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(open) => open.insert(
                self.reader
                    .object_at_version(MAIN_WORLD, self.object_type, self.id, version)
                    .map_err(|_error| not_found())?
                    .ok_or_else(not_found)?
                    .values,
            ),
        };
        Ok(values.remove(name))
    }
}

fn absent<T>(found: Result<Option<T>, Refusal>) -> Result<Option<T>, Refusal> {
    match found {
        Err(refusal) if refusal.status == http::StatusCode::NOT_FOUND.as_u16() => Ok(None),
        found => found,
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Revision {
    object_type: String,
    id: String,
    version: u64,
}

struct Commit<'a> {
    body: &'a ReceiptBody,
    written: BTreeMap<(&'a str, &'a str), u64>,
}

impl<'a> Commit<'a> {
    fn of(body: &'a ReceiptBody) -> Self {
        let mut written = BTreeMap::new();
        for row in &body.written {
            let version = written
                .entry((row.object_type.as_str(), row.key.as_str()))
                .or_insert(row.version);
            *version = row.version.max(*version);
        }
        Self { body, written }
    }
}

fn revision<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    commit: &Commit<'_>,
    (object_type, id): (&str, &str),
) -> Option<Revision> {
    let named = reader
        .object(MAIN_WORLD, object_type, id)
        .ok()?
        .map_or_else(|| object_type.to_owned(), |row| row.object_type);
    let written = commit
        .written
        .get(&(named.as_str(), id))
        .map(|version| (named.clone(), *version));
    let (object_type, version) = written.or_else(|| {
        let limits = ResourceLimitProfile::norn_limits_v1();
        let mut budget = DecodeBudget::new(&ReactiveLimits::from_profile(&limits));
        let cutoff = KnowledgeCutoff {
            frontier: commit.body.commit_seq,
            recorded_at: LogicalTime::from_millis(commit.body.logical_time),
        };
        let known = reader
            .fact_evidence_known_at_with_budget(MAIN_WORLD, &named, id, cutoff, &mut budget)
            .ok()?;
        match known {
            HistoricalEvidence::Found(fact) => {
                let found = fact.snapshot();
                Some((found.object_type.clone(), found.version))
            }
            HistoricalEvidence::Missing | HistoricalEvidence::Exhausted => None,
        }
    })?;
    Some(Revision {
        object_type,
        id: id.to_owned(),
        version,
    })
}

fn weight(body: &ReceiptBody) -> u64 {
    let rows = body
        .written
        .iter()
        .filter(|row| !row.object_type.starts_with("norn."))
        .count();
    let count = |found: usize| u64::try_from(found).unwrap_or(u64::MAX);
    count(rows)
        .saturating_mul(2)
        .saturating_add(count(body.linked.len()).saturating_mul(5))
}

fn link_open<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    link: &LinkedRow,
    revealed: &BTreeSet<String>,
) -> Option<()> {
    let (source, target) = (link.source.as_str(), link.target.as_str());
    let (kind, name) = (link.object_type.as_str(), link.link.as_str());
    if reader.stores_link_markings(MAIN_WORLD, kind, name).ok()? {
        reader.link(MAIN_WORLD, kind, name, source, target).ok()??;
        let latest = reader
            .link_version(MAIN_WORLD, kind, name, source, &link.target_type, target)
            .ok()?;
        let marks = reader
            .link_markings(MAIN_WORLD, kind, name, source, target)
            .ok()?;
        if latest != link.version || !marks.is_subset(revealed) {
            return None;
        }
    }
    Some(())
}

type NamedCalls = (String, String, Rc<[(ActionCallRecord, bool)]>);

pub(crate) struct ChangeReader<'a, 'r, E: SqlEngine> {
    host: &'a Reads<'r, E>,
    access: &'a dyn ObjectAccess,
    actor: &'a str,
    audits: bool,
    revealed: Rc<BTreeSet<String>>,
    settled: Rc<Settled<'a, E>>,
    start: Pin,
    types: BTreeMap<String, bool>,
    records: BTreeMap<(String, String), Option<Known>>,
    seen: BTreeMap<(String, String), bool>,
    revisions: BTreeMap<Revision, bool>,
    left: BTreeMap<(u64, String, String), Option<Revision>>,
    weighed: BTreeSet<u64>,
    commits: BTreeMap<u64, bool>,
    work: u32,
    versions: u64,
    truncated: bool,
    closed: ClosedOutcomes,
    named: Option<NamedCalls>,
    answers: Option<&'a mut Answers>,
}

impl<'a, 'r, E: SqlEngine> ChangeReader<'a, 'r, E> {
    pub(crate) fn open(
        host: &'a Reads<'r, E>,
        actor: &'a str,
        access: &'a dyn ObjectAccess,
    ) -> Result<Self, Refusal> {
        let mut start = None;
        let revealed = locked(host, access, &mut start, |reader| {
            Ok(revealed_markings(
                host,
                actor,
                &host.marking_catalog(reader)?,
            ))
        })?;
        Ok(Self {
            host,
            access,
            actor,
            audits: host.audits(actor),
            revealed: Rc::new(revealed),
            settled: Rc::new(Settled::new(host, access, actor)),
            start,
            types: BTreeMap::new(),
            records: BTreeMap::new(),
            seen: BTreeMap::new(),
            revisions: BTreeMap::new(),
            left: BTreeMap::new(),
            weighed: BTreeSet::new(),
            commits: BTreeMap::new(),
            work: MAX_WORK,
            versions: MAX_VERSIONS,
            truncated: false,
            closed: ClosedOutcomes::default(),
            named: None,
            answers: None,
        })
    }

    fn spend(&mut self, work: usize) -> Result<(), Refusal> {
        self.work = u32::try_from(work)
            .ok()
            .and_then(|work| self.work.checked_sub(work))
            .ok_or_else(too_wide)?;
        Ok(())
    }

    fn look(&mut self, versions: u64) -> Result<(), Refusal> {
        self.versions = self.versions.checked_sub(versions).ok_or_else(too_wide)?;
        Ok(())
    }

    fn read<T>(
        &mut self,
        read: impl FnOnce(&HostReader<'_, E>) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        locked(self.host, self.access, &mut self.start, read)
    }

    fn admits(&mut self, object_type: &str) -> bool {
        if let Some(admitted) = self.types.get(object_type) {
            return *admitted;
        }
        let admitted = !object_type.starts_with("norn.")
            && mapped(
                self.host.scope(),
                self.access,
                self.actor,
                Population,
                object_type,
                None,
            )
            .is_ok_and(|request| {
                self.host.read_permitted(&ReadRequest {
                    capability: Population,
                    access: &request,
                })
            });
        self.types.insert(object_type.to_owned(), admitted);
        admitted
    }

    fn history<'h>(&'h self, current: &'h ObjectRecord) -> History<'h, 'a, 'r, E> {
        History {
            host: self.host,
            access: self.access,
            settled: &self.settled,
            current,
            revealed: &self.revealed,
            audits: self.audits,
            closed: &self.closed,
        }
    }

    fn known(
        &mut self,
        object_type: &str,
        id: &str,
        newest: Option<u64>,
        depth: u64,
    ) -> Result<Option<Known>, Refusal> {
        let key = (object_type.to_owned(), id.to_owned());
        if let Some(known) = self.records.remove(&key) {
            return Ok(known);
        }
        absent(self.examine(object_type, id, newest, depth))
    }

    fn sees(&mut self, object_type: &str, id: &str) -> Result<bool, Refusal> {
        let key = (object_type.to_owned(), id.to_owned());
        if let Some(seen) = self.seen.get(&key) {
            return Ok(*seen);
        }
        let mut found = absent(self.visible(object_type, id, false))?;
        if found.is_none() {
            found = absent(self.visible(object_type, id, true))?;
        }
        let seen = found.is_some_and(|(_record, protected)| self.audits || protected.is_empty());
        self.seen.insert(key, seen);
        Ok(seen)
    }

    pub(crate) fn reads(&mut self, object_type: &str, id: &str) -> Result<bool, Refusal> {
        self.start = None;
        Ok(absent(self.visible(object_type, id, false))?.is_some())
    }

    fn saw(&mut self, revision: Revision) -> Result<bool, Refusal> {
        if let Some(saw) = self.revisions.get(&revision) {
            return Ok(*saw);
        }
        let saw = self.sees(&revision.object_type, &revision.id)? && self.saw_values(&revision)?;
        self.revisions.insert(revision, saw);
        Ok(saw)
    }

    fn saw_values(&mut self, revision: &Revision) -> Result<bool, Refusal> {
        let (audits, revealed) = (self.audits, Rc::clone(&self.revealed));
        let found = absent(self.read(|reader| {
            let at = |version| {
                reader
                    .object_at_version(MAIN_WORLD, &revision.object_type, &revision.id, version)
                    .map_err(|_error| not_found())
            };
            let row = match at(revision.version)? {
                Some(row) => row,
                None => at(revision.version.saturating_sub(1))?.ok_or_else(not_found)?,
            };
            let hidden = withheld_fields(reader, &row, Some(row.version), &revealed)?;
            Ok(hidden
                .is_some_and(|hidden| audits || hidden.is_empty())
                .then_some(row))
        }))?;
        Ok(found.is_some_and(|row| self.history(&row).readable(&row)))
    }

    fn weigh(&mut self, body: &ReceiptBody) -> Result<(), Refusal> {
        if self.weighed.insert(body.commit_seq) {
            self.look(weight(body))?;
        }
        Ok(())
    }

    fn left(
        &mut self,
        commit: &Commit<'_>,
        (object_type, id): (&str, &str),
    ) -> Result<Option<Revision>, Refusal> {
        let key = (
            commit.body.commit_seq,
            object_type.to_owned(),
            id.to_owned(),
        );
        if let Some(found) = self.left.get(&key) {
            return Ok(found.clone());
        }
        let found = self.read(|reader| Ok(revision(reader, commit, (object_type, id))))?;
        self.left.insert(key, found.clone());
        Ok(found)
    }

    fn saw_every(&mut self, commit: &Commit<'_>) -> Result<bool, Refusal> {
        let seq = commit.body.commit_seq;
        if let Some(every) = self.commits.get(&seq) {
            return Ok(*every);
        }
        let every = self.saw_rows(commit.body)? && self.saw_links(commit)?;
        self.commits.insert(seq, every);
        Ok(every)
    }

    fn saw_rows(&mut self, body: &ReceiptBody) -> Result<bool, Refusal> {
        for row in &body.written {
            if row.object_type.starts_with("norn.") {
                continue;
            }
            let revision = Revision {
                object_type: row.object_type.clone(),
                id: row.key.clone(),
                version: row.version,
            };
            if !self.saw(revision)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn saw_links(&mut self, commit: &Commit<'_>) -> Result<bool, Refusal> {
        let revealed = Rc::clone(&self.revealed);
        for link in &commit.body.linked {
            if self
                .read(|reader| Ok(link_open(reader, link, &revealed)))?
                .is_none()
            {
                return Ok(false);
            }
            for end in [
                (link.object_type.as_str(), link.source.as_str()),
                (link.target_type.as_str(), link.target.as_str()),
            ] {
                let Some(revision) = self.left(commit, end)? else {
                    return Ok(false);
                };
                if !self.saw(revision)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn names(
        &mut self,
        (call, open): &(ActionCallRecord, bool),
        commit: &Commit<'_>,
    ) -> Result<bool, Refusal> {
        if call.actor == self.actor {
            return Ok(true);
        }
        if !(*open || self.audits && commit.body.linked.is_empty()) {
            return Ok(false);
        }
        let named = (call.object.object_type.as_str(), call.object.key.as_str());
        Ok(match self.left(commit, named)? {
            Some(about) => self.saw(about)? && self.saw_every(commit)?,
            None => false,
        })
    }

    fn keep(&mut self, object_type: &str, id: &str, known: Option<Known>) {
        self.records
            .insert((object_type.to_owned(), id.to_owned()), known);
    }

    fn visible(
        &mut self,
        object_type: &str,
        id: &str,
        deleted: bool,
    ) -> Result<Option<(ObjectRecord, BTreeSet<String>)>, Refusal> {
        if !self.admits(object_type) {
            return Ok(None);
        }
        let revealed = Rc::clone(&self.revealed);
        let found = self.read(|reader| {
            let current = reader
                .object(MAIN_WORLD, object_type, id)
                .map_err(|_error| not_found())?;
            let (row, version) = match (current, deleted) {
                (Some(row), false) => (row, None),
                (None, true) => {
                    let last = reader
                        .version(MAIN_WORLD, object_type, id)
                        .map_err(|_error| not_found())?
                        .saturating_sub(1);
                    let Some(row) = reader
                        .object_at_version(MAIN_WORLD, object_type, id, last)
                        .map_err(|_error| not_found())?
                    else {
                        return Ok(None);
                    };
                    (row, Some(last))
                }
                (Some(_), true) | (None, false) => return Ok(None),
            };
            if row.version == 0
                || row.object_type != object_type
                || !reader
                    .run_question_source_types(MAIN_WORLD, object_type, id)
                    .map_err(|_error| not_found())?
                    .is_empty()
            {
                return Ok(None);
            }
            Ok(withheld_fields(reader, &row, version, &revealed)?.map(|hidden| (row, hidden)))
        })?;
        Ok(found.filter(|(current, _protected)| self.history(current).readable(current)))
    }

    fn examine(
        &mut self,
        object_type: &str,
        id: &str,
        newest: Option<u64>,
        depth: u64,
    ) -> Result<Option<Known>, Refusal> {
        let Some((current, protected)) = self.visible(object_type, id, false)? else {
            return Ok(None);
        };
        let history = self.history(&current);
        let newest = newest.unwrap_or(current.version).min(current.version);
        let trail = Trail::new(&history, &protected, newest, depth);
        self.look(current.version.min(WINDOW))?;
        self.truncated |= trail.truncated();
        Ok(Some(Known {
            current,
            protected,
            trail,
            ahead: None,
            charged: newest.saturating_add(1),
        }))
    }

    fn next(
        &mut self,
        known: &mut Known,
        until: u64,
        wanted: impl FnOnce(&FieldChanges) -> bool,
    ) -> Result<Option<FieldChanges>, Refusal> {
        if known.ahead.is_none() {
            let mut start = self.start;
            let next = known
                .trail
                .next(&self.history(&known.current), &mut start, until);
            self.start = start;
            known.ahead = next?;
        }
        Ok(known.ahead.take_if(|changes| wanted(changes)))
    }

    fn receipts(&mut self, after: u64, before: u64) -> Result<Vec<Receipt>, Refusal> {
        let mut page = self.read(|cell| {
            cell.receipts_after(after, usize::from(BATCH))
                .map_err(Refusal::host)
        })?;
        page.retain(|receipt| receipt.body.commit_seq < before);
        Ok(page)
    }

    fn charge(&mut self, known: &mut Known, oldest: u64) -> Result<(), Refusal> {
        self.look(known.charged.saturating_sub(oldest))?;
        known.charged = known.charged.min(oldest);
        Ok(())
    }

    fn surely_reduced(
        &mut self,
        filters: &Filters<'_>,
        page: &[Receipt],
    ) -> Result<BTreeSet<Key>, Refusal> {
        let mut sure = BTreeSet::new();
        if self.audits {
            return Ok(sure);
        }
        let mut written = BTreeMap::<&str, BTreeSet<&str>>::new();
        for (object_type, id, _version) in page
            .iter()
            .flat_map(|receipt| filters.written(&receipt.body))
        {
            written.entry(object_type).or_default().insert(id);
        }
        written.retain(|object_type, _ids| self.admits(object_type));
        if let Some(answers) = self.answers.as_deref_mut() {
            for (object_type, ids) in &mut written {
                ids.retain(|id| {
                    let answer = answers.get(object_type, id);
                    if answer == Some(true) {
                        sure.insert(((*object_type).to_owned(), (*id).to_owned()));
                    }
                    answer.is_none()
                });
            }
            written.retain(|_object_type, ids| !ids.is_empty());
        }
        let revealed = Rc::clone(&self.revealed);
        let found = self.read(|cell| {
            let mut found = Vec::new();
            for (object_type, ids) in &written {
                let sure = cell.surely_withheld(MAIN_WORLD, object_type, ids, &revealed);
                found.push(sure.map_err(Refusal::host)?);
            }
            Ok(found)
        })?;
        for ((object_type, ids), found) in written.into_iter().zip(found) {
            if let Some(answers) = self.answers.as_deref_mut() {
                for id in ids {
                    answers.keep(object_type, id, found.contains(id));
                }
            }
            sure.extend(found.into_iter().map(|id| (object_type.to_owned(), id)));
        }
        Ok(sure)
    }

    fn itemised(&self, known: &Known) -> bool {
        self.audits || !known.partial()
    }

    fn change(&mut self, known: &Known, seen: &FieldChanges) -> Result<RecordChange, Refusal> {
        self.spend(1)?;
        let (current, key) = (&known.current, &known.current.id);
        let object_type = current.object_type.as_str();
        let settled = Rc::clone(&self.settled);
        let revealed = Rc::clone(&self.revealed);
        let named = self.named.take();
        let mut answered = true;
        let (written, calls, receipt, row) = self.read(|reader| {
            let (row, receipt) = reader
                .object_and_receipt_at_version(MAIN_WORLD, object_type, key, seen.version)
                .map_err(|_error| not_found())?;
            let receipt = receipt.ok_or_else(not_found)?;
            let kept =
                named.filter(|(at, scope, _calls)| *at == receipt.hash && *scope == current.scope);
            if let Some((_at, _scope, calls)) = kept {
                return Ok((written_calls(&receipt), calls, receipt, row));
            }
            let calls = settled
                .calls(reader, current, &receipt)?
                .iter()
                .filter_map(|row| Some((row, ActionCallRecord::from_values(&row.values)?)))
                .map(|(row, call)| {
                    let (ty, id, version) = (&row.object_type, &row.id, Some(row.version));
                    let marks = reader.fact_occurrence_markings(MAIN_WORLD, ty, id, version);
                    answered &= marks.is_ok();
                    let marks = marks.ok().flatten();
                    (call, marks.is_some_and(|marks| marks.is_subset(&revealed)))
                })
                .collect::<Rc<[_]>>();
            Ok((written_calls(&receipt), calls, receipt, row))
        })?;
        let Receipt { body, hash } = &*receipt;
        self.named = answered.then(|| (hash.clone(), current.scope.clone(), Rc::clone(&calls)));
        self.spend(written.saturating_sub(1))?;
        if written > 0 {
            self.weigh(body)?;
        }
        let commit = Commit::of(body);
        let mut actions = Vec::new();
        for call in &*calls {
            if self.names(call, &commit)? {
                let (call, _open) = call;
                actions.push(ChangeAction {
                    action_id: call.action_id.clone(),
                    actor: call.actor.clone(),
                });
            }
        }
        let attribution = if !actions.is_empty() {
            Attribution::Recorded
        } else if written > 0 {
            Attribution::Unclear
        } else {
            Attribution::None
        };
        self.read(|reader| {
            let mut versions = Versions::of(reader, current);
            versions
                .values
                .extend(row.map(|row| (seen.version, row.values)));
            let field = |name: &String| {
                let earlier = seen.earlier.get(name).copied();
                let masked = versions.marked(None, name)?
                    || versions.marked(Some(seen.version), name)?
                    || earlier.map_or(Ok(false), |earlier| versions.marked(Some(earlier), name))?;
                let mut value = |version: Option<u64>| match version.filter(|_version| !masked) {
                    Some(version) => versions.value(version, name),
                    None => Ok(None),
                };
                Ok(FieldChange {
                    property: name.clone(),
                    masked,
                    before: value(earlier)?,
                    after: value(Some(seen.version))?,
                })
            };
            let fields = seen
                .changed_properties
                .iter()
                .map(field)
                .collect::<Result<_, Refusal>>()?;
            Ok(RecordChange {
                commit: seen.commit,
                at: seen.logical_time,
                definitions_version: seen.definitions_version,
                kind: if seen.version == 1 {
                    ChangeKind::Created
                } else {
                    ChangeKind::Changed
                },
                attribution,
                actions,
                fields,
            })
        })
    }

    fn version_in(
        &mut self,
        object_type: &str,
        id: &str,
        commit: u64,
    ) -> Result<Option<u64>, Refusal> {
        self.read(|reader| {
            let receipt = reader.receipt_at(commit).map_err(Refusal::host)?;
            Ok(receipt.and_then(|receipt| {
                receipt
                    .body
                    .written
                    .iter()
                    .filter(|row| {
                        row.fork_world.is_none() && row.object_type == object_type && row.key == id
                    })
                    .map(|row| row.version)
                    .max()
            }))
        })
    }

    fn head(&mut self) -> Result<u64, Refusal> {
        self.read(|reader| reader.head_commit_seq().map_err(Refusal::host))
    }

    fn first_commit_from(&mut self, time: u64) -> Result<u64, Refusal> {
        let head = self.head()?;
        let (mut low, mut high) = (0_u64, head.saturating_add(1));
        while low < high {
            let middle = low.midpoint(high);
            let next = self.read(|reader| {
                reader
                    .receipts_after(middle, 1)
                    .map(|page| page.first().map(|receipt| receipt.body.logical_time))
                    .map_err(Refusal::host)
            })?;
            if next.is_none_or(|at| at >= time) {
                high = middle;
            } else {
                low = middle.saturating_add(1);
            }
        }
        Ok(low.saturating_add(1))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Position {
    day: u64,
    commit: Option<u64>,
    object_type: String,
    id: String,
    nth: u32,
}

impl Position {
    fn reduced(day: u64, object_type: &str, id: &str) -> Self {
        Self {
            day,
            commit: None,
            object_type: object_type.to_owned(),
            id: id.to_owned(),
            nth: 0,
        }
    }

    fn text(&self) -> String {
        let commit = self
            .commit
            .map_or_else(|| "-".to_owned(), |commit| commit.to_string());
        format!(
            "{}/{commit}/{}/{}/{}",
            self.day, self.nth, self.object_type, self.id
        )
    }

    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.splitn(5, '/');
        let day = parts.next()?.parse().ok()?;
        let commit = match parts.next()? {
            "-" => None,
            commit => Some(commit.parse().ok()?),
        };
        let nth = parts.next()?.parse().ok()?;
        Some(Self {
            day,
            commit,
            nth,
            object_type: parts.next()?.to_owned(),
            id: parts.next()?.to_owned(),
        })
    }

    fn cursor(&self, [q, s, a]: [String; 3]) -> String {
        let cursor = Cursor {
            v: 3,
            q,
            s,
            a,
            r: String::new(),
            p: self.text(),
        };
        cursor.encode()
    }

    fn follows(&self, last: &Self) -> bool {
        self.commit == last.commit && self.object_type == last.object_type && self.id == last.id
    }

    fn precedes(&self, other: &Self) -> bool {
        let order = other
            .day
            .cmp(&self.day)
            .then_with(|| match (self.commit, other.commit) {
                (Some(mine), Some(theirs)) => theirs.cmp(&mine),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| self.object_type.cmp(&other.object_type))
            .then_with(|| self.id.cmp(&other.id))
            .then_with(|| self.nth.cmp(&other.nth));
        order.is_lt()
    }
}

#[derive(Debug)]
struct Filters<'q> {
    object_type: Option<&'q str>,
    id: Option<&'q str>,
    actor: Option<&'q str>,
    action_id: Option<&'q str>,
    from: u64,
    to: Option<u64>,
}

impl<'q> Filters<'q> {
    fn parse(params: &'q ActivityParams) -> Result<Self, Refusal> {
        if params.id.is_some() && params.object_type.is_none() {
            return Err(Refusal::invalid("id needs objectType"));
        }
        Ok(Self {
            object_type: params.object_type.as_deref(),
            id: params.id.as_deref(),
            actor: params.actor.as_deref(),
            action_id: params.action_id.as_deref(),
            from: number("from", params.from.as_deref())?.unwrap_or_default(),
            to: number("to", params.to.as_deref())?,
        })
    }

    fn within(&self, at: u64) -> bool {
        at >= self.from && self.to.is_none_or(|to| at < to)
    }

    fn scanned(&self) -> (u64, Option<u64>) {
        (
            self.from.div_euclid(DAY_MS).saturating_mul(DAY_MS),
            self.to.map(|to| to.div_ceil(DAY_MS).saturating_mul(DAY_MS)),
        )
    }

    fn whole_day(&self, day: u64) -> bool {
        let opens = day.saturating_mul(DAY_MS);
        opens >= self.from && self.to.is_none_or(|to| opens.saturating_add(DAY_MS) <= to)
    }

    fn written<'b>(&self, body: &'b ReceiptBody) -> impl Iterator<Item = (&'b str, &'b str, u64)> {
        let main = body.world == MAIN_WORLD;
        body.written
            .iter()
            .filter(move |row| {
                main && row.fork_world.is_none()
                    && !row.object_type.starts_with("norn.")
                    && self
                        .object_type
                        .is_none_or(|wanted| wanted == row.object_type)
            })
            .map(|row| (row.object_type.as_str(), row.key.as_str(), row.version))
    }

    fn reduced(&self) -> bool {
        self.actor.is_none() && self.action_id.is_none()
    }

    fn accepts(&self, change: &RecordChange) -> bool {
        (self.actor.is_none() && self.action_id.is_none())
            || change.actions.iter().any(|taken| {
                self.actor.is_none_or(|actor| taken.actor == actor)
                    && self.action_id.is_none_or(|id| taken.action_id == id)
            })
    }
}

type Key = (String, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    oldest: u64,
    newest: u64,
}

struct FirstKeys {
    most: usize,
    kept: BTreeMap<Key, Span>,
    more: bool,
}

impl FirstKeys {
    const fn new(most: usize) -> Self {
        Self {
            most,
            kept: BTreeMap::new(),
            more: false,
        }
    }

    fn holds(&self, key: &Key) -> bool {
        self.kept.contains_key(key)
    }

    fn add(&mut self, key: Key, version: u64) {
        if let Some(span) = self.kept.get_mut(&key) {
            span.oldest = version.min(span.oldest);
            span.newest = version.max(span.newest);
            return;
        }
        if self.kept.len() >= self.most {
            self.more = true;
            if self
                .kept
                .last_key_value()
                .is_none_or(|(last, _)| *last < key)
            {
                return;
            }
            self.kept.pop_last();
        }
        let span = Span {
            oldest: version,
            newest: version,
        };
        self.kept.insert(key, span);
    }

    fn take(&mut self) -> (BTreeMap<Key, Span>, Option<Key>) {
        let kept = std::mem::take(&mut self.kept);
        let more = std::mem::take(&mut self.more);
        if more {
            self.most = self.most.saturating_mul(KEPT_GROWTH).min(MAX_KEPT);
        }
        let last = kept.last_key_value().map(|(key, _)| key.clone());
        (kept, last.filter(|_last| more))
    }
}

struct Day {
    sure: BTreeSet<Key>,
    keys: FirstKeys,
    first: u64,
    last: u64,
}

struct Feed<'q> {
    filters: &'q Filters<'q>,
    after: Option<Position>,
    last: Option<Position>,
    limit: usize,
    entries: Vec<(Position, ActivityEntry)>,
}

impl Feed<'_> {
    fn full(&self) -> bool {
        self.entries.len() > self.limit
    }

    fn wants(&self, position: &Position) -> bool {
        !self.full()
            && self
                .after
                .as_ref()
                .is_none_or(|after| after.precedes(position))
    }

    fn itemise<E: SqlEngine>(
        &mut self,
        reader: &mut ChangeReader<'_, '_, E>,
        known: &Known,
        seen: &FieldChanges,
    ) -> Result<(), Refusal> {
        let mut position = Position {
            day: seen.logical_time.div_euclid(DAY_MS),
            commit: Some(seen.commit),
            object_type: known.current.object_type.clone(),
            id: known.current.id.clone(),
            nth: 0,
        };
        if let Some(last) = self.last.take_if(|last| position.follows(last)) {
            position.nth = last.nth.saturating_add(1);
        }
        self.last = Some(position.clone());
        if !self.filters.within(seen.logical_time) || !self.wants(&position) {
            return Ok(());
        }
        let change = reader.change(known, seen)?;
        if self.filters.accepts(&change) {
            let entry = ActivityEntry {
                object_type: position.object_type.clone(),
                id: position.id.clone(),
                day: calendar_day(position.day)?,
                partial: known.partial(),
                changed_properties: seen.changed_properties.clone(),
                change: Some(change),
            };
            self.entries.push((position, entry));
        }
        Ok(())
    }

    fn lists(&self, position: &Position) -> bool {
        self.filters.reduced() && self.filters.whole_day(position.day) && self.wants(position)
    }

    fn reduce(&mut self, known: &Known, day: u64, names: BTreeSet<String>) -> Result<(), Refusal> {
        let position = Position::reduced(day, &known.current.object_type, &known.current.id);
        if !names.is_empty() && self.lists(&position) {
            let entry = ActivityEntry {
                object_type: position.object_type.clone(),
                id: position.id.clone(),
                day: calendar_day(day)?,
                partial: true,
                changed_properties: names.into_iter().collect(),
                change: None,
            };
            self.entries.push((position, entry));
        }
        Ok(())
    }

    fn day<E: SqlEngine>(
        &mut self,
        reader: &mut ChangeReader<'_, '_, E>,
        known: &mut Known,
        day: u64,
        until: u64,
    ) -> Result<(), Refusal> {
        let opens = day.saturating_mul(DAY_MS);
        let mut names = BTreeSet::new();
        while let Some(seen) = reader.next(known, until, |seen| seen.logical_time >= opens)? {
            if seen.logical_time.div_euclid(DAY_MS) == day {
                names.extend(seen.changed_properties);
            }
        }
        self.reduce(known, day, names)
    }

    fn one<E: SqlEngine>(
        &mut self,
        reader: &mut ChangeReader<'_, '_, E>,
        known: &mut Known,
    ) -> Result<(), Refusal> {
        let (from, _to) = self.filters.scanned();
        while !self.full() {
            if reader.itemised(known) {
                let Some(seen) = reader.next(known, 0, |seen| seen.logical_time >= from)? else {
                    break;
                };
                self.itemise(reader, known, &seen)?;
            } else {
                let mut day = None;
                reader.next(known, 0, |seen| {
                    day = Some(seen.logical_time.div_euclid(DAY_MS));
                    false
                })?;
                let Some(day) = day.filter(|day| day.saturating_mul(DAY_MS) >= from) else {
                    break;
                };
                self.day(reader, known, day, 0)?;
            }
        }
        Ok(())
    }

    fn close_day<E: SqlEngine>(
        &mut self,
        reader: &mut ChangeReader<'_, '_, E>,
        day: u64,
        open: &mut Day,
    ) -> Result<(), Refusal> {
        loop {
            let (keys, more) = open.keys.take();
            for ((object_type, id), span) in keys {
                if !self.lists(&Position::reduced(day, &object_type, &id)) {
                    continue;
                }
                let known = reader.known(&object_type, &id, Some(span.newest), u64::MAX)?;
                let kept = match known {
                    Some(mut known) if !reader.itemised(&known) => {
                        reader.charge(&mut known, span.oldest)?;
                        let closed = self.day(reader, &mut known, day, span.oldest);
                        absent(closed.map(Some))?.map(|()| known)
                    }
                    known => known,
                };
                reader.keep(&object_type, &id, kept);
            }
            let Some(last) = more.filter(|_last| !self.full()) else {
                return Ok(());
            };
            self.gather(reader, day, open, &last)?;
        }
    }

    fn gather<E: SqlEngine>(
        &self,
        reader: &mut ChangeReader<'_, '_, E>,
        day: u64,
        open: &mut Day,
        last: &Key,
    ) -> Result<(), Refusal> {
        let mut after = open.first.saturating_sub(1);
        while after < open.last {
            let page = reader.receipts(after, open.last.saturating_add(1))?;
            for receipt in &page {
                if receipt.body.logical_time.div_euclid(DAY_MS) != day {
                    continue;
                }
                for (object_type, id, version) in self.filters.written(&receipt.body) {
                    let key = (object_type.to_owned(), id.to_owned());
                    if key > *last && reader.admits(object_type) {
                        open.keys.add(key, version);
                    }
                }
            }
            after = after.saturating_add(u64::from(BATCH));
        }
        Ok(())
    }

    fn written<E: SqlEngine>(
        &mut self,
        reader: &mut ChangeReader<'_, '_, E>,
        known: &mut Known,
        (version, commit): (u64, u64),
    ) -> Result<(), Refusal> {
        while let Some(seen) = reader.next(known, version, |seen| seen.version >= version)? {
            if seen.version == version && seen.commit == commit {
                self.itemise(reader, known, &seen)?;
            }
        }
        Ok(())
    }

    fn receipt<E: SqlEngine>(
        &mut self,
        reader: &mut ChangeReader<'_, '_, E>,
        body: &ReceiptBody,
        open: &mut Day,
    ) -> Result<(), Refusal> {
        let day = body.logical_time.div_euclid(DAY_MS);
        let written: BTreeSet<(&str, &str, Reverse<u64>)> = self
            .filters
            .written(body)
            .map(|(object_type, id, version)| (object_type, id, Reverse(version)))
            .collect();
        for (object_type, id, Reverse(version)) in written {
            let key = (object_type.to_owned(), id.to_owned());
            let listed = self.lists(&Position::reduced(day, object_type, id));
            if open.sure.contains(&key) || open.keys.holds(&key) {
                if listed {
                    open.keys.add(key, version);
                }
                continue;
            }
            let mut known = reader.known(object_type, id, Some(version), u64::MAX)?;
            if let Some(found) = &mut known {
                reader.charge(found, version)?;
                if reader.itemised(found) {
                    let at = (version, body.commit_seq);
                    if absent(self.written(reader, found, at).map(Some))?.is_none() {
                        known = None;
                    }
                } else if listed {
                    open.keys.add(key, version);
                }
            }
            reader.keep(object_type, id, known);
        }
        Ok(())
    }

    fn all<E: SqlEngine>(&mut self, reader: &mut ChangeReader<'_, '_, E>) -> Result<(), Refusal> {
        let resumed = self
            .after
            .as_ref()
            .map(|after| after.day.saturating_add(1).saturating_mul(DAY_MS));
        let (from, to) = self.filters.scanned();
        let end = resumed.into_iter().chain(to).min();
        let mut before = match end {
            Some(end) => reader.first_commit_from(end)?,
            None => reader.head()?.saturating_add(1),
        };
        let mut open = None;
        let mut gathered = Day {
            sure: BTreeSet::new(),
            keys: FirstKeys::new(self.limit.saturating_add(1)),
            first: 0,
            last: 0,
        };
        while !self.full() && before > 1 {
            let start = before.saturating_sub(1).saturating_sub(u64::from(BATCH));
            let page = reader.receipts(start, before)?;
            before = start.saturating_add(1);
            reader.spend(page.len())?;
            gathered.sure = reader.surely_reduced(self.filters, &page)?;
            for receipt in page.into_iter().rev() {
                let body = receipt.body;
                let day = body.logical_time.div_euclid(DAY_MS);
                let previous = open.replace(day);
                if previous != Some(day) {
                    if let Some(previous) = previous {
                        self.close_day(reader, previous, &mut gathered)?;
                    }
                    gathered.last = body.commit_seq;
                }
                gathered.first = body.commit_seq;
                if body.logical_time < from || self.full() {
                    return Ok(());
                }
                self.receipt(reader, &body, &mut gathered)?;
            }
        }
        if let Some(day) = open {
            self.close_day(reader, day, &mut gathered)?;
        }
        Ok(())
    }
}

fn too_wide() -> Refusal {
    Refusal::new(
        http::StatusCode::PAYLOAD_TOO_LARGE,
        "activity.range_too_wide",
        "this request covers more changes than can be checked at once",
        "choose one record, one type or a shorter time range, or a smaller limit; a single commit that wrote more than about 50,000 records cannot be listed",
    )
}

fn number<T: std::str::FromStr>(name: &str, text: Option<&str>) -> Result<Option<T>, Refusal> {
    text.map(|text| {
        text.parse()
            .map_err(|_error| Refusal::invalid(format!("{name} is not a whole number in range")))
    })
    .transpose()
}

#[utoipa::path(get, path = "/v1/activity", operation_id = "get_activity",
    params(ScopeQuery, ActivityParams),
    responses(
        (status = 200, description = "Recorded changes to objects the caller can read, with their sources, latest day first. An entry for a fully readable object carries `change`: who made it, the action, the time, and each current property before and after. A property that is marked now, or was at either of the two versions compared, is named with `masked` true and without values, even when the caller may reveal it; its value is read through the reveal endpoint, which records the disclosure. A value is compared with the last earlier value the caller may see. A version that the caller may not see, or that changed only withheld values, is left out without notice. An entry is named by its `objectType`, `id` and `commit`; when one commit changed an object more than once, its entries follow each other, latest first. `actions` names each action recorded with the change and who took it, in the order they were written. `attribution` is `recorded` when at least one is named, `none` when no action was recorded with the change, and `unclear` when none of those recorded can be named. On an entry with `change`, the caller's own action is always named. Another one is named only if the caller may see everything its own record is marked with, and can fully read the object it was about, every object written in the same commit and both ends of every link changed in it, each as it is now and as that commit left it; a deleted object counts as it was last, and where the workspace holds a marked link of the same kind, a link that was removed, also by that commit, or written again since counts as one the caller cannot read. With the audit permission, protected values do not stand in the way of a name, nor do the markings of the action's record unless the commit changed a link, but the objects themselves must still be open to the caller at both times. An action that is not named is left out without notice, also when it is the only one, and never matches `actor` or `actionId`. `kind` is `created` for the first version. When a current property is protected from the caller, the object is reduced: `partial` is true, `change` is absent, and there is one entry per UTC day on which a visible property changed. Reduced entries follow the others of their day, are left out when `actor` or `actionId` is given, and appear only for whole days inside `from` and `to`. A caller with the audit permission also gets `change` on reduced objects and on versions they could not otherwise see, without the protected values; `fields` may then be empty. Deleted objects are not listed. A value is compared only with the 256 versions before it, whatever they hold; when the caller may see no earlier value there, the change is listed without that property, or left out like one that changed only withheld values. With `id`, only the latest 4,096 versions are looked at, and `truncated` is true when the object has older ones. A list without `id` checks whole UTC days, so whether it is refused as too wide depends on the days asked for and not on the times within them; the count is of commits in the workspace, including those the caller may not see, so a refusal shows that these days were busy but nothing about an object; of the versions of the objects opened for the page: those written on these days and at most 256 more each; and of every object and link written in each commit looked at that has a recorded action, counted in full whatever the caller can read of them. A single commit that wrote more than about 50,000 objects, or fewer when it also changed links, can be refused whatever the filters and `limit`.", body = ActivityPage),
        (status = 400, description = "Invalid filter or cursor", body = Refusal),
        (status = 403, description = "Scope or authority denied", body = Refusal),
        (status = 404, description = "The requested object is unavailable", body = Refusal),
        (status = 409, description = "Snapshot moved", body = Refusal),
        (status = 413, description = "The request covers more changes than one read can check (`activity.range_too_wide`)", body = Refusal),
        (status = 503, description = "The request was refused; repeat it. `object.reads_busy`: too many reads are waiting. `object.read_expired`: the read took too long, and nothing is returned in part.", body = Refusal)
    )
)]
pub fn get_activity<E: SqlEngine>(
    host: &Reads<'_, E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    params: &ActivityParams,
    access: &dyn ObjectAccess,
) -> Result<ActivityPage, Refusal> {
    let mut answers = Answers::default();
    let answers = Some(&mut answers);
    activity_within(host, scope, actor, params, access, MAX_VERSIONS, answers)
}

pub(crate) fn activity_within<E: SqlEngine>(
    host: &Reads<'_, E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    params: &ActivityParams,
    access: &dyn ObjectAccess,
    versions: u64,
    answers: Option<&mut Answers>,
) -> Result<ActivityPage, Refusal> {
    let actor = actor
        .filter(|actor| !actor.trim().is_empty())
        .ok_or_else(read_denied)?;
    host.definition_read()?;
    host.scope()
        .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
        .map_err(|_refusal| read_denied())?;
    let limit = number("limit", params.limit.as_deref())?.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(Refusal::invalid("limit must be 1 to 100"));
    }
    let filters = Filters::parse(params)?;
    let bound = [
        format!("{filters:?}"),
        Cursor::scope_digest(&host.scope().key()),
        Cursor::actor_digest(actor),
    ];
    let [asked, cell, reader_digest] = &bound;
    let after = continued(params.cursor.as_deref(), [asked, cell, reader_digest])?
        .map(|cursor| Position::parse(&cursor.p).ok_or_else(cursor_invalid))
        .transpose()?;
    let mut reader = ChangeReader::open(host, actor, access)?;
    reader.versions = versions;
    reader.answers = answers;
    let mut feed = Feed {
        filters: &filters,
        after,
        last: None,
        limit,
        entries: Vec::new(),
    };
    if let Some(object_type) = filters.object_type {
        if !reader.admits(object_type) {
            return Err(read_denied());
        }
        if !reader.read(|cell| Ok(cell.model().has_type(object_type)))? {
            return Err(not_found());
        }
    }
    match (filters.object_type, filters.id) {
        (Some(object_type), Some(id)) => {
            let resumed = feed.after.as_ref().and_then(|after| after.commit);
            let newest = match resumed {
                Some(commit) => reader.version_in(object_type, id, commit)?,
                None => None,
            };
            let mut known = reader
                .known(object_type, id, newest, DEPTH)?
                .ok_or_else(not_found)?;
            if let Some(commit) = resumed {
                let mut listed = false;
                if reader.itemised(&known) {
                    reader.next(&mut known, 0, |seen| {
                        listed = seen.commit == commit;
                        false
                    })?;
                }
                if !listed {
                    return Err(cursor_invalid());
                }
            }
            feed.one(&mut reader, &mut known)?;
        }
        _ => feed.all(&mut reader)?,
    }
    reader.read(|_cell| Ok(()))?;
    let more = feed.full();
    feed.entries.truncate(limit);
    let next_cursor = feed
        .entries
        .last()
        .filter(|_last| more)
        .map(|(position, _entry)| position.cursor(bound));
    Ok(ActivityPage {
        entries: feed.entries.into_iter().map(|(_at, entry)| entry).collect(),
        next_cursor,
        truncated: reader.truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::{DAY_MS, Filters, FirstKeys, Key, Position, Span};
    use std::collections::BTreeMap;

    #[cfg(not(target_arch = "wasm32"))]
    #[hegel::test(crate::hegel_cases(200))]
    fn every_round_takes_the_next_keys_with_their_newest_and_oldest_version(tc: hegel::TestCase) {
        let writes: Vec<(Key, u64)> = (0..tc.draw(crate::ints::<usize>(0, 40)))
            .map(|_| {
                let id = tc.draw(crate::ints::<u8>(0, 12)).to_string();
                (("floor.Note".to_owned(), id), tc.draw(crate::ints(1, 9)))
            })
            .collect();
        let mut spans = BTreeMap::new();
        for (key, version) in &writes {
            let span = spans.entry(key.clone()).or_insert(Span {
                oldest: *version,
                newest: *version,
            });
            span.oldest = span.oldest.min(*version);
            span.newest = span.newest.max(*version);
        }
        let most = tc.draw(crate::ints::<usize>(1, 14));
        let mut keys = FirstKeys::new(most);
        let (mut taken, mut last) = (Vec::new(), None);
        loop {
            for (key, version) in &writes {
                if last.as_ref().is_none_or(|last| key > last) {
                    keys.add(key.clone(), *version);
                }
            }
            let most = keys.most;
            let (round, more) = keys.take();
            assert!(round.len() <= most);
            taken.extend(round);
            if more.is_none() {
                break;
            }
            last = more;
        }
        assert_eq!(taken, spans.into_iter().collect::<Vec<_>>());
    }

    #[test]
    fn the_scan_covers_whole_days_whatever_the_times_within_them() {
        let scanned = |from, to| {
            Filters {
                object_type: None,
                id: None,
                actor: None,
                action_id: None,
                from,
                to,
            }
            .scanned()
        };
        let whole = (2 * DAY_MS, Some(4 * DAY_MS));
        for from in [2 * DAY_MS, 2 * DAY_MS + 1, 3 * DAY_MS - 1] {
            for to in [3 * DAY_MS + 1, 4 * DAY_MS - 1, 4 * DAY_MS] {
                assert_eq!(scanned(from, Some(to)), whole);
            }
        }
        assert_eq!(scanned(0, None), (0, None));
        assert!(scanned(u64::MAX, Some(u64::MAX)).0 > u64::MAX - DAY_MS);
    }

    #[test]
    fn two_changes_in_one_commit_have_different_positions() {
        let at = |nth| Position {
            day: 3,
            commit: Some(9),
            object_type: "store.Item".into(),
            id: "a".into(),
            nth,
        };
        assert!(at(0).precedes(&at(1)));
        assert!(!at(1).precedes(&at(0)));
        assert!(!at(1).precedes(&at(1)));
    }

    #[test]
    fn a_position_reads_back_from_its_text() {
        for (commit, id) in [(Some(9), "a/b/ -"), (None, "a"), (Some(0), "")] {
            let position = Position {
                day: 3,
                commit,
                object_type: "store.Item".into(),
                id: id.into(),
                nth: 2,
            };
            assert_eq!(Position::parse(&position.text()), Some(position));
        }
        for text in [
            "",
            "3/9/2/store.Item",
            "x/9/2/store.Item/a",
            "3//2/store.Item/a",
        ] {
            assert_eq!(Position::parse(text), None, "{text}");
        }
    }
}
