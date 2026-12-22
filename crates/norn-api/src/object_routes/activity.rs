use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use norn_cell::{HostReader, MAIN_WORLD, ObjectRecord, ReceiptBody, engine::SqlEngine};
use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::lineage::{
    DAY_MS, MAX_PARTIAL_VERSIONS, Protection, calendar_day, protection, read_version,
    recorded_call, revealed_markings,
};
use super::{
    Cursor, ObjectAccess, Population, ReadCapability, continued, locked, mapped, not_found,
    permitted, row_readable,
};
use crate::authz::{ReadRequest, read_denied};
use crate::host::DevHost;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub(crate) const ACTIVITY_PATH: &str = "/v1/activity";
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 100;
const MAX_WORK: u32 = 20_000;
const BATCH: usize = 64;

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
    pub(crate) version: u64,
    pub(crate) commit: u64,
    pub(crate) at: u64,
    pub(crate) definitions_version: u64,
    pub(crate) kind: ChangeKind,
    pub(crate) attribution: Attribution,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) action_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) actor: Option<String>,
    pub(crate) fields: Vec<FieldChange>,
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

#[derive(Clone, Copy)]
struct Moment {
    version: u64,
    commit: u64,
    at: u64,
}

enum Standing {
    Full,
    Partial {
        withheld: BTreeSet<String>,
        days: BTreeMap<u64, BTreeSet<String>>,
    },
}

pub(crate) struct Known {
    current: ObjectRecord,
    standing: Standing,
    marked: BTreeSet<String>,
    moments: Vec<Moment>,
}

fn changed<'r>(
    current: &'r ObjectRecord,
    before: Option<&ObjectRecord>,
    after: &ObjectRecord,
    withheld: &BTreeSet<String>,
) -> Vec<&'r String> {
    current
        .values
        .keys()
        .filter(|name| {
            !withheld.contains(*name)
                && after.values.get(*name) != before.and_then(|row| row.values.get(*name))
        })
        .collect()
}

pub(crate) struct ChangeReader<'a, E: SqlEngine> {
    host: &'a DevHost<E>,
    access: &'a dyn ObjectAccess,
    actor: &'a str,
    audits: bool,
    revealed: Rc<BTreeSet<String>>,
    start: Option<(u64, Option<(u64, u64)>)>,
    types: BTreeMap<String, bool>,
    records: BTreeMap<(String, String), Option<Rc<Known>>>,
    work: u32,
}

impl<'a, E: SqlEngine> ChangeReader<'a, E> {
    pub(crate) fn open(
        host: &'a DevHost<E>,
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
            start,
            types: BTreeMap::new(),
            records: BTreeMap::new(),
            work: MAX_WORK,
        })
    }

    fn spend(&mut self, work: usize) -> Result<(), Refusal> {
        self.work = u32::try_from(work)
            .ok()
            .and_then(|work| self.work.checked_sub(work))
            .ok_or_else(too_wide)?;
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

    fn readable(&self, row: &ObjectRecord) -> bool {
        row_readable(self.host, self.access, self.actor, row)
            && permitted(
                self.host,
                self.access,
                self.actor,
                row,
                ReadCapability::Sources,
            )
    }

    pub(crate) fn known(
        &mut self,
        object_type: &str,
        id: &str,
    ) -> Result<Option<Rc<Known>>, Refusal> {
        let key = (object_type.to_owned(), id.to_owned());
        if let Some(known) = self.records.get(&key) {
            return Ok(known.clone());
        }
        let known = match self.examine(object_type, id) {
            Ok(known) => known.map(Rc::new),
            Err(refusal) if refusal.status == http::StatusCode::NOT_FOUND.as_u16() => None,
            Err(refusal) => return Err(refusal),
        };
        self.records.insert(key, known.clone());
        Ok(known)
    }

    fn examine(&mut self, object_type: &str, id: &str) -> Result<Option<Known>, Refusal> {
        if !self.admits(object_type) {
            return Ok(None);
        }
        let revealed = Rc::clone(&self.revealed);
        let found = self.read(|reader| {
            let Some(row) = reader
                .object(MAIN_WORLD, object_type, id)
                .map_err(|_error| not_found())?
            else {
                return Ok(None);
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
            Ok(protection(reader, &row, None, &revealed)?.map(|found| (row, found)))
        })?;
        match found {
            Some((current, found)) => self.replay(current, found, &revealed),
            None => Ok(None),
        }
    }

    fn replay(
        &mut self,
        current: ObjectRecord,
        found: Protection,
        revealed: &BTreeSet<String>,
    ) -> Result<Option<Known>, Refusal> {
        let Protection {
            mut withheld,
            mut marked,
        } = found;
        let oldest = current.version.saturating_sub(MAX_PARTIAL_VERSIONS);
        if !self.readable(&current) || (oldest > 0 && !withheld.is_empty()) {
            return Ok(None);
        }
        let mut moments = Vec::new();
        let mut touched = Vec::new();
        let mut before = None::<ObjectRecord>;
        for version in oldest.max(1)..=current.version {
            self.spend(1)?;
            let (row, receipt, found) =
                self.read(|reader| read_version(reader, &current, version, revealed))?;
            if !self.readable(&row) {
                return Ok(None);
            }
            withheld.extend(found.withheld);
            marked.extend(found.marked);
            if version > oldest {
                let names: BTreeSet<String> =
                    changed(&current, before.as_ref(), &row, &BTreeSet::new())
                        .into_iter()
                        .cloned()
                        .collect();
                touched.push((receipt.body.logical_time.div_euclid(DAY_MS), names));
                moments.push(Moment {
                    version,
                    commit: receipt.body.commit_seq,
                    at: receipt.body.logical_time,
                });
            }
            before = Some(row);
        }
        let standing = if withheld.is_empty() {
            Standing::Full
        } else if oldest > 0 {
            return Ok(None);
        } else {
            let mut days = BTreeMap::<u64, BTreeSet<String>>::new();
            for (day, names) in touched {
                let mut visible = names.difference(&withheld).cloned().peekable();
                if visible.peek().is_some() {
                    days.entry(day).or_default().extend(visible);
                }
            }
            Standing::Partial { withheld, days }
        };
        Ok(Some(Known {
            current,
            standing,
            marked,
            moments,
        }))
    }

    fn itemised(&self, known: &Known) -> bool {
        self.audits || matches!(known.standing, Standing::Full)
    }

    pub(crate) fn change(
        &mut self,
        known: &Known,
        version: u64,
    ) -> Result<Option<RecordChange>, Refusal> {
        if !self.itemised(known) || !known.moments.iter().any(|m| m.version == version) {
            return Ok(None);
        }
        self.spend(2)?;
        let none = BTreeSet::new();
        let withheld = match &known.standing {
            Standing::Full => &none,
            Standing::Partial { withheld, .. } => withheld,
        };
        let (current, key) = (&known.current, &known.current.id);
        let object_type = current.object_type.as_str();
        self.read(|reader| {
            let at = |version| {
                reader
                    .object_at_version(MAIN_WORLD, object_type, key, version)
                    .map_err(|_error| not_found())
            };
            let after = at(version)?.ok_or_else(not_found)?;
            let before = match version.saturating_sub(1) {
                0 => None,
                earlier => Some(at(earlier)?.ok_or_else(not_found)?),
            };
            let receipt = reader
                .receipt_for_fact_version(MAIN_WORLD, object_type, key, version)
                .map_err(|_error| not_found())?;
            let call = recorded_call(reader, current, &receipt)?
                .and_then(|call| norn_kernel::ActionCallRecord::from_values(&call.values));
            let fields = changed(current, before.as_ref(), &after, withheld)
                .into_iter()
                .map(|name| {
                    let masked = known.marked.contains(name);
                    let value = |row: Option<&ObjectRecord>| {
                        row.filter(|_row| !masked)
                            .and_then(|row| row.values.get(name))
                            .cloned()
                    };
                    FieldChange {
                        property: name.clone(),
                        masked,
                        before: value(before.as_ref()),
                        after: value(Some(&after)),
                    }
                })
                .collect();
            let attribution = if call.is_some() {
                Attribution::Recorded
            } else if receipt
                .body
                .written
                .iter()
                .any(|row| row.object_type == norn_kernel::ACTION_CALL_TYPE)
            {
                Attribution::Unclear
            } else {
                Attribution::None
            };
            let (action_id, actor) = call.map(|call| (call.action_id, call.actor)).unzip();
            Ok(Some(RecordChange {
                version,
                commit: receipt.body.commit_seq,
                at: receipt.body.logical_time,
                definitions_version: receipt.body.definitions_version,
                kind: if version == 1 {
                    ChangeKind::Created
                } else {
                    ChangeKind::Changed
                },
                attribution,
                action_id,
                actor,
                fields,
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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Position {
    day: u64,
    commit: Option<u64>,
    object_type: String,
    id: String,
    version: Option<u64>,
}

impl Position {
    fn cursor(&self, [q, s, a]: [String; 3]) -> Result<String, Refusal> {
        let p = serde_json::to_string(self).map_err(Refusal::host)?;
        let cursor = Cursor {
            v: 2,
            q,
            s,
            a,
            c: 0,
            r: None,
            p,
        };
        Ok(cursor.encode())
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
            .then_with(|| other.version.cmp(&self.version));
        order.is_lt()
    }
}

#[derive(Serialize)]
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

    fn reduced(&self) -> bool {
        self.actor.is_none() && self.action_id.is_none()
    }

    fn accepts(&self, change: &RecordChange) -> bool {
        self.actor
            .is_none_or(|actor| change.actor.as_deref() == Some(actor))
            && self
                .action_id
                .is_none_or(|action| change.action_id.as_deref() == Some(action))
    }
}

struct Feed<'q> {
    filters: &'q Filters<'q>,
    after: Option<Position>,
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
        reader: &mut ChangeReader<'_, E>,
        known: &Known,
        moment: Moment,
    ) -> Result<(), Refusal> {
        let position = Position {
            day: moment.at.div_euclid(DAY_MS),
            commit: Some(moment.commit),
            object_type: known.current.object_type.clone(),
            id: known.current.id.clone(),
            version: Some(moment.version),
        };
        if !self.filters.within(moment.at) || !self.wants(&position) {
            return Ok(());
        }
        let Some(change) = reader.change(known, moment.version)? else {
            return Ok(());
        };
        if self.filters.accepts(&change) {
            let entry = ActivityEntry {
                object_type: position.object_type.clone(),
                id: position.id.clone(),
                day: calendar_day(position.day)?,
                partial: matches!(known.standing, Standing::Partial { .. }),
                changed_properties: change
                    .fields
                    .iter()
                    .map(|field| field.property.clone())
                    .collect(),
                change: Some(change),
            };
            self.entries.push((position, entry));
        }
        Ok(())
    }

    fn reduce(&mut self, known: &Known, day: u64) -> Result<(), Refusal> {
        let Standing::Partial { days, .. } = &known.standing else {
            return Ok(());
        };
        let Some(names) = days.get(&day) else {
            return Ok(());
        };
        let position = Position {
            day,
            commit: None,
            object_type: known.current.object_type.clone(),
            id: known.current.id.clone(),
            version: None,
        };
        if self.filters.reduced() && self.filters.whole_day(day) && self.wants(&position) {
            let entry = ActivityEntry {
                object_type: position.object_type.clone(),
                id: position.id.clone(),
                day: calendar_day(day)?,
                partial: true,
                changed_properties: names.iter().cloned().collect(),
                change: None,
            };
            self.entries.push((position, entry));
        }
        Ok(())
    }

    fn one<E: SqlEngine>(
        &mut self,
        reader: &mut ChangeReader<'_, E>,
        known: &Known,
    ) -> Result<(), Refusal> {
        if reader.itemised(known) {
            for moment in known.moments.iter().rev() {
                self.itemise(reader, known, *moment)?;
            }
        } else if let Standing::Partial { days, .. } = &known.standing {
            for day in days.keys().rev() {
                self.reduce(known, *day)?;
            }
        }
        Ok(())
    }

    fn close_day(
        &mut self,
        day: u64,
        reduced: &mut BTreeMap<(String, String), Rc<Known>>,
    ) -> Result<(), Refusal> {
        for known in std::mem::take(reduced).into_values() {
            self.reduce(&known, day)?;
        }
        Ok(())
    }

    fn commit<E: SqlEngine>(
        &mut self,
        reader: &mut ChangeReader<'_, E>,
        body: &ReceiptBody,
        reduced: &mut BTreeMap<(String, String), Rc<Known>>,
    ) -> Result<(), Refusal> {
        if body.world != MAIN_WORLD {
            return Ok(());
        }
        let written: BTreeSet<(&str, &str, Reverse<u64>)> = body
            .written
            .iter()
            .filter(|row| {
                row.fork_world.is_none()
                    && !row.object_type.starts_with("norn.")
                    && self
                        .filters
                        .object_type
                        .is_none_or(|wanted| wanted == row.object_type)
            })
            .map(|row| {
                (
                    row.object_type.as_str(),
                    row.key.as_str(),
                    Reverse(row.version),
                )
            })
            .collect();
        for (object_type, id, Reverse(version)) in written {
            let Some(known) = reader.known(object_type, id)? else {
                continue;
            };
            if !reader.itemised(&known) {
                reduced.insert((object_type.to_owned(), id.to_owned()), known);
            } else if let Some(moment) = known
                .moments
                .iter()
                .find(|moment| moment.version == version && moment.commit == body.commit_seq)
            {
                self.itemise(reader, &known, *moment)?;
            }
        }
        Ok(())
    }

    fn all<E: SqlEngine>(&mut self, reader: &mut ChangeReader<'_, E>) -> Result<(), Refusal> {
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
        let mut reduced = BTreeMap::new();
        let mut open = None;
        while !self.full() {
            let page =
                reader.read(|cell| cell.receipts_before(before, BATCH).map_err(Refusal::host))?;
            reader.spend(page.len())?;
            let last = page.len() < BATCH;
            for receipt in page {
                let body = receipt.body;
                before = body.commit_seq;
                let day = body.logical_time.div_euclid(DAY_MS);
                if let Some(previous) = open.replace(day)
                    && previous != day
                {
                    self.close_day(previous, &mut reduced)?;
                }
                if body.logical_time < from || self.full() {
                    return Ok(());
                }
                self.commit(reader, &body, &mut reduced)?;
            }
            if last {
                break;
            }
        }
        if let Some(day) = open {
            self.close_day(day, &mut reduced)?;
        }
        Ok(())
    }
}

fn too_wide() -> Refusal {
    Refusal::new(
        http::StatusCode::PAYLOAD_TOO_LARGE,
        "activity.range_too_wide",
        "this request covers more changes than can be checked at once",
        "choose one record, one type or a shorter time range",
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
        (status = 200, description = "Recorded changes to objects the caller can read, with their sources, latest day first. An entry for a fully readable object carries `change`: who made it, the action, the time, and each current property before and after. A property that ever carried a marking is named with `masked` true and without values, even when the caller may reveal it; its value is read through the reveal endpoint, which records the disclosure. `actor` and `actionId` are present when `attribution` is `recorded`; `none` means no action was recorded with the change, and `unclear` means more than one was, or that its record could not be proven. They are never left out for access reasons. `kind` is `created` for the first version. When any property was ever protected from the caller, the object is reduced: `partial` is true, `change` is absent, and there is one entry per UTC day on which a visible property changed. Reduced entries follow the others of their day, are left out when `actor` or `actionId` is given, and appear only for whole days inside `from` and `to`. A caller with the audit permission also gets `change` on reduced objects, without the protected properties. Deleted objects, and reduced objects with more than 1024 versions, are not listed. A list without `id` checks whole UTC days, so whether it is refused as too wide depends on the days asked for and not on the times within them; the count includes changes the caller cannot see.", body = ActivityPage),
        (status = 400, description = "Invalid filter or cursor", body = Refusal),
        (status = 403, description = "Scope or authority denied", body = Refusal),
        (status = 404, description = "The requested object is unavailable", body = Refusal),
        (status = 409, description = "Snapshot moved", body = Refusal),
        (status = 413, description = "The request covers more changes than one read can check (`activity.range_too_wide`)", body = Refusal)
    )
)]
pub fn get_activity<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    params: &ActivityParams,
    access: &dyn ObjectAccess,
) -> Result<ActivityPage, Refusal> {
    let actor = actor
        .filter(|actor| !actor.trim().is_empty())
        .ok_or_else(read_denied)?;
    let _epoch = host.definition_read()?;
    host.scope()
        .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
        .map_err(|_refusal| read_denied())?;
    let limit = number("limit", params.limit.as_deref())?.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(Refusal::invalid("limit must be 1 to 100"));
    }
    let filters = Filters::parse(params)?;
    let bound = [
        serde_json::to_string(&filters).map_err(Refusal::host)?,
        Cursor::scope_digest(&host.scope().key()),
        Cursor::actor_digest(actor),
    ];
    let [asked, cell, reader_digest] = &bound;
    let after = continued(params.cursor.as_deref(), [asked, cell, reader_digest])?
        .map(|cursor| {
            serde_json::from_str::<Position>(&cursor.p)
                .map_err(|_error| crate::object_query::cursor_invalid())
        })
        .transpose()?;
    let mut reader = ChangeReader::open(host, actor, access)?;
    let mut feed = Feed {
        filters: &filters,
        after,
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
            let known = reader.known(object_type, id)?.ok_or_else(not_found)?;
            feed.one(&mut reader, &known)?;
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
        .map(|(position, _entry)| position.cursor(bound))
        .transpose()?;
    Ok(ActivityPage {
        entries: feed.entries.into_iter().map(|(_at, entry)| entry).collect(),
        next_cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::{DAY_MS, Filters, Position};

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
    fn two_versions_written_by_one_commit_have_different_positions() {
        let at = |version| Position {
            day: 3,
            commit: Some(9),
            object_type: "store.Item".into(),
            id: "a".into(),
            version: Some(version),
        };
        assert!(at(5).precedes(&at(4)));
        assert!(!at(4).precedes(&at(5)));
        assert!(!at(4).precedes(&at(4)));
    }
}
