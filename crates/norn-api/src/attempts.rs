use std::sync::Mutex;

pub use norn_cell::attempt_log::DEFAULT_KEEP_DAYS;
use norn_cell::attempt_log::{
    Attempt, AttemptEntry, AttemptFilter, AttemptLog, AttemptReason, AttemptTarget, PERSON_ROWS,
    TOP, WORKSPACE_ROWS,
};
use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[cfg(not(target_arch = "wasm32"))]
use crate::actions::v2::native::Attempted;
use crate::authz::read_denied;
use crate::host::DevHost;
use crate::object_routes::ObjectAccess;
use crate::object_routes::activity::{ChangeReader, after, bound, place, too_wide};
use crate::refusal::{Refusal, RefusalCategory};
use crate::scope::ScopeQuery;

pub(crate) const ATTEMPTS_PATH: &str = "/v1/activity/refused";
const REVEAL: &str = "norn.reveal";
const DEFINE: &str = "norn.definitions.apply";
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 100;
const MAX_ID: usize = 128;
const MAX_NAME: usize = 256;
const BATCH: usize = 128;
const MAX_LOOKED: usize = 20_000;

#[derive(Debug, Default, Clone, utoipa::IntoParams)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct RefusedParams {
    #[doc = " Only attempts by this person or service. Without the audit permission, only the caller."]
    #[param(nullable = false)]
    pub actor: Option<String>,
    #[doc = " Only entries at or after this time, in milliseconds since 1970 UTC."]
    #[param(value_type = Option<u64>, nullable = false)]
    pub from: Option<u64>,
    #[doc = " Only entries before this time, in milliseconds since 1970 UTC."]
    #[param(value_type = Option<u64>, nullable = false)]
    pub to: Option<u64>,
    #[doc = " Page size, 1 to 100; 50 when absent."]
    #[param(value_type = Option<u32>, minimum = 1, maximum = 100, nullable = false)]
    pub limit: Option<usize>,
    #[doc = " The `nextCursor` of the page before, with the same filters."]
    #[param(nullable = false)]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefusedKind {
    #[doc = " One refused attempt and its repeats within the hour."]
    Refused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefusedReason {
    #[doc = " The person may not do this."]
    NotAllowed,
    #[doc = " A rule was not met."]
    RuleNotMet,
    #[doc = " A limit was exceeded."]
    LimitExceeded,
    #[doc = " The request was not valid."]
    InvalidRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefusedEntry {
    kind: RefusedKind,
    actor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    action_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    object_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[doc = " The general reason. Absent when it could tell that another record is missing, hidden or already there."]
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<RefusedReason>,
    #[doc = " True when no reason can be given."]
    partial: bool,
    first: u64,
    last: u64,
    count: u64,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefusedPage {
    #[doc = " Attempts of the current hour, still counting. Only on the first page."]
    current: Vec<RefusedEntry>,
    entries: Vec<RefusedEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
    #[doc = " False when the kept entries did not form an unbroken chain at start, when"]
    #[doc = " an attempt could not be written since, or when the file can't be read. Only"]
    #[doc = " with the audit permission."]
    #[serde(skip_serializing_if = "Option::is_none")]
    intact: Option<bool>,
    keep_days: u32,
    #[doc = " Attempts by one person that are listed in one day; more are not."]
    person_day_limit: u64,
    #[doc = " Attempts in the workspace that are listed in one day; more are not."]
    workspace_day_limit: u64,
}

#[derive(Deserialize)]
struct Answered {
    category: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Answer {
    Action { refusal: Answered },
    Plain(Answered),
}

fn plain(text: &str, limit: usize) -> bool {
    !text.is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
}

fn bounded(object_type: String, id: String) -> AttemptTarget {
    if plain(&object_type, MAX_NAME) && plain(&id, MAX_ID) {
        AttemptTarget { object_type, id }
    } else {
        unnamed()
    }
}

const fn unnamed() -> AttemptTarget {
    AttemptTarget {
        object_type: String::new(),
        id: String::new(),
    }
}

pub(crate) struct Asked<'r> {
    pub(crate) method: &'r str,
    pub(crate) path: &'r str,
    pub(crate) body: &'r str,
}

fn declares<E: SqlEngine>(host: &DevHost<E>, object_type: &str) -> bool {
    host.cell()
        .is_ok_and(|cell| cell.owner().read().model().has_type(object_type))
}

fn named<E: SqlEngine>(
    host: &DevHost<E>,
    asked: &Asked<'_>,
) -> Option<(Option<String>, Option<AttemptTarget>)> {
    let Asked { method, path, body } = asked;
    if *method != "POST" {
        return None;
    }
    if *path == crate::cell_definitions::APPLY_PATH {
        return Some((Some(DEFINE.to_owned()), None));
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(tail) = path.strip_prefix(crate::actions::v2::ROUTE_PREFIX) {
        let (action, verb) = tail.split_once('/').unwrap_or((tail, ""));
        if !matches!(verb, "" | "apply-capacity" | "accept-review") {
            return None;
        }
        let named = plain(action, MAX_NAME).then(|| action.to_owned());
        return Some(
            match crate::actions::v2::native::attempted(host, action, verb, body)? {
                Attempted::Undeclared => (None, None),
                Attempted::Recordless => (named, None),
                Attempted::Unplaced => (named, Some(unnamed())),
                Attempted::On { object_type, id } => {
                    let target = if declares(host, &object_type) {
                        bounded(object_type, id)
                    } else {
                        unnamed()
                    };
                    (named, Some(target))
                }
            },
        );
    }
    let rest = path.strip_prefix("/v1/objects/")?;
    let (object_type, id) = rest.split_once('/')?;
    let id = id
        .strip_suffix("/reveal")
        .or_else(|| id.strip_suffix(":reveal"))?;
    let decode = |raw| crate::runtime::percent_decode_path(raw).ok();
    let object_type = decode(object_type).filter(|name| declares(host, name));
    let target = object_type
        .zip(decode(id))
        .map_or_else(unnamed, |(object_type, id)| bounded(object_type, id));
    Some((Some(REVEAL.to_owned()), Some(target)))
}

const fn reason(category: RefusalCategory) -> Option<AttemptReason> {
    match category {
        RefusalCategory::Permission => Some(AttemptReason::NotAllowed),
        RefusalCategory::Precondition => Some(AttemptReason::RuleNotMet),
        RefusalCategory::Limit => Some(AttemptReason::LimitExceeded),
        RefusalCategory::Invalid => Some(AttemptReason::InvalidRequest),
        RefusalCategory::Visibility | RefusalCategory::Conflict | RefusalCategory::Internal => None,
    }
}

const fn told(reason: AttemptReason) -> RefusedReason {
    match reason {
        AttemptReason::NotAllowed => RefusedReason::NotAllowed,
        AttemptReason::RuleNotMet => RefusedReason::RuleNotMet,
        AttemptReason::LimitExceeded => RefusedReason::LimitExceeded,
        AttemptReason::InvalidRequest => RefusedReason::InvalidRequest,
    }
}

pub(crate) fn refused<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    asked: &Asked<'_>,
    answer: &str,
) -> Option<Attempt> {
    if !plain(actor, MAX_NAME) {
        return None;
    }
    let (action_id, target) = named(host, asked)?;
    let Answered { category } = match serde_json::from_str(answer).ok()? {
        Answer::Action { refusal } | Answer::Plain(refusal) => refusal,
    };
    let category = RefusalCategory::from_wire_name(&category);
    (category != Some(RefusalCategory::Internal)).then(|| Attempt {
        actor: actor.to_owned(),
        action_id,
        target,
        reason: category.and_then(reason),
    })
}

pub struct Kept<'a, E: SqlEngine> {
    pub log: Option<&'a Mutex<AttemptLog<E>>>,
    pub keep_days: u32,
    pub lost: u64,
}

struct Shown<'a, E: SqlEngine> {
    changes: ChangeReader<'a, E>,
    looked: usize,
}

impl<E: SqlEngine> Shown<'_, E> {
    fn entry(&mut self, entry: &AttemptEntry) -> Result<Option<RefusedEntry>, Refusal> {
        self.looked = self.looked.saturating_add(1);
        if self.looked > MAX_LOOKED {
            return Err(too_wide());
        }
        let AttemptEntry::Refused {
            attempt,
            first,
            last,
            count,
        } = entry
        else {
            return Ok(None);
        };
        if let Some(target) = &attempt.target
            && !self.changes.sees(&target.object_type, &target.id)?
        {
            return Ok(None);
        }
        let (object_type, id) = attempt
            .target
            .clone()
            .map(|target| (target.object_type, target.id))
            .unzip();
        Ok(Some(RefusedEntry {
            kind: RefusedKind::Refused,
            actor: attempt.actor.clone(),
            action_id: attempt.action_id.clone(),
            object_type,
            id,
            reason: attempt.reason.map(told),
            partial: attempt.reason.is_none(),
            first: *first,
            last: *last,
            count: *count,
        }))
    }
}

#[utoipa::path(get, path = "/v1/activity/refused", operation_id = "get_refused_attempts",
    params(ScopeQuery, RefusedParams),
    responses(
        (status = 200, description = "Refused actions, reveals and definition changes, newest first: who tried, the action, the record, a general reason, when and how often. Inputs are never kept, and attempts at an action with a confidential outcome are not kept at all. `reason` is made only from the kind of refusal; the refusal's code, its message and the rule behind it are never kept. When a refusal could tell that another record is missing, hidden or already there, `reason` is absent and `partial` is true. A reason can depend on values of this or another record that the caller may not see: `rule_not_met` and `limit_exceeded` say that a rule or a limit was reached, and `not_allowed` can depend on the fields that the access rule reads. Repeats of one attempt within an hour, with the same reason or none, are one entry with a count. An attempt on a record that the caller cannot read now, or that does not exist, is left out without a count, and pages are filled after that; `nextCursor` is present only when another entry the caller may see follows. Each person has `personDayLimit` listed entries a day and each workspace `workspaceDayLimit`, counting attempts on every record; later attempts are only counted in the server's file, with the removals after `keepDays`. A caller with the declared audit permission gets everyone's attempts; every other caller gets only their own.", body = RefusedPage),
        (status = 400, description = "Invalid filter or page", body = Refusal),
        (status = 403, description = "Scope denied, or attempts by someone else were asked for without the audit permission", body = Refusal),
        (status = 404, description = "This host does not keep refused attempts (`attempts.not_kept`)", body = Refusal),
        (status = 409, description = "Snapshot moved", body = Refusal),
        (status = 413, description = "More attempts were kept in this time than one read can check (`activity.range_too_wide`)", body = Refusal),
        (status = 500, description = "Host failure", body = Refusal)
    )
)]
pub fn get_refused_attempts<E: SqlEngine>(
    host: &DevHost<E>,
    kept: Option<Kept<'_, E>>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    (params, now): (&RefusedParams, u64),
    access: &dyn ObjectAccess,
) -> Result<RefusedPage, Refusal> {
    let actor = actor
        .filter(|actor| !actor.trim().is_empty())
        .ok_or_else(read_denied)?;
    let audits = host.audits(actor);
    let person = if audits {
        params.actor.as_deref()
    } else if params.actor.as_deref().is_none_or(|asked| asked == actor) {
        Some(actor)
    } else {
        return Err(read_denied());
    };
    let _epoch = host.definition_read()?;
    host.scope()
        .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
        .map_err(|_refusal| read_denied())?;
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(Refusal::invalid("limit must be 1 to 100"));
    }
    let Kept {
        log,
        keep_days,
        lost,
    } = kept.ok_or_else(|| {
        Refusal::new(
            http::StatusCode::NOT_FOUND,
            "attempts.not_kept",
            "this host does not keep refused attempts",
            "refused attempts are kept by `norn serve` with a data directory",
        )
    })?;
    if params.from.max(params.to).is_some_and(|time| time > TOP) {
        return Err(Refusal::invalid("from and to must be times in range"));
    }
    let Some(log) = log else {
        if !audits {
            return Err(Refusal::host("refused attempts can't be read"));
        }
        return Ok(RefusedPage {
            current: Vec::new(),
            entries: Vec::new(),
            next_cursor: None,
            intact: Some(false),
            keep_days,
            person_day_limit: PERSON_ROWS,
            workspace_day_limit: WORKSPACE_ROWS,
        });
    };
    let asked = (person, params.from, params.to);
    let bound = bound(host, actor, &asked);
    let mut shown = Shown {
        changes: ChangeReader::open(host, actor, access)?,
        looked: 0,
    };
    let mut filter = AttemptFilter {
        actor: person,
        from: params.from,
        to: params.to,
        before: None,
    };
    let mut current = Vec::new();
    let mut batch = None;
    let mut ended = false;
    if let Some(last) = place(params.cursor.as_deref(), &bound)? {
        filter.before = log
            .lock()
            .map_err(Refusal::host)?
            .place(&last)
            .map_err(Refusal::host)?;
        ended = filter.before.is_none();
    } else if params.to.is_none_or(|to| to > now) {
        let counting = {
            let log = log.lock().map_err(Refusal::host)?;
            batch = Some(log.page(&filter, BATCH, now).map_err(Refusal::host)?);
            log.open_now(filter.actor, usize::MAX)
                .map_err(Refusal::host)?
        };
        for entry in counting {
            if let Some(entry) = shown.entry(&entry)?
                && params.from.is_none_or(|from| entry.last >= from)
            {
                current.push(entry);
            }
        }
    }
    let mut found = Vec::new();
    while !ended && found.len() <= limit {
        let next = match batch.take() {
            Some(batch) => batch,
            None => log
                .lock()
                .map_err(Refusal::host)?
                .page(&filter, BATCH, now)
                .map_err(Refusal::host)?,
        };
        ended = next.len() < BATCH;
        for kept in next {
            filter.before = Some(kept.seq);
            if let Some(entry) = shown.entry(&kept.entry)? {
                found.push((kept.mark, entry));
            }
            if found.len() > limit {
                break;
            }
        }
    }
    let more = found.len() > limit;
    found.truncate(limit);
    let next_cursor = found
        .last()
        .filter(|_last| more)
        .map(|(mark, _entry)| after(mark.clone(), bound));
    let log = log.lock().map_err(Refusal::host)?;
    Ok(RefusedPage {
        current,
        entries: found.into_iter().map(|(_mark, entry)| entry).collect(),
        next_cursor,
        intact: audits.then(|| log.intact() && lost == 0),
        keep_days,
        person_day_limit: PERSON_ROWS,
        workspace_day_limit: WORKSPACE_ROWS,
    })
}
