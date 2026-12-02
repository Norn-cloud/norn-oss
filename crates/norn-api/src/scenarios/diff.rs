use std::collections::BTreeSet;
use std::sync::Arc;

use http::StatusCode;
use norn_cell::MAIN_WORLD;
use norn_cell::compute::{ForkQuestionResult, QueryResult};
use norn_cell::engine::SqlEngine;
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use super::remote::{RemoteSeen, RemoteWorlds, remote_answer, remote_seen};
use super::{LIVE, Scenario, admitted, scenario};
use crate::host::DevHost;
use crate::object_routes::{ObjectAccess, get_queried_object};
use crate::objects::NornQueriedRecord;
use crate::question_routes::{AdHocQuestions, get_world_answer, get_world_fork_answer};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub const MAX_DIFF_COMMITS: usize = 4096;

pub const MAX_DIFF_RECORDS: usize = 500;

pub const MAX_DIFF_QUESTIONS: usize = 8;

pub const MAX_DIFF_RECEIPT_BYTES: u64 = 16 * 1024 * 1024;

pub const MAX_DIFF_CANDIDATE_BYTES: usize = 1024 * 1024;

pub const MAX_DIFF_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

const RECEIPT_PAGE: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[doc = " How a record differs between the baseline and the scenario, as the caller may read each."]
pub enum ScenarioChange {
    #[doc = " The caller reads it only in the scenario."]
    Added,
    #[doc = " The caller reads it only in the baseline."]
    Removed,
    #[doc = " The caller reads it in both, and it differs."]
    Changed,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = " One record that differs, each side exactly as `GET /v1/objects/{type}/{id}` answers the caller there."]
pub struct NornScenarioRecordChange {
    #[doc = " The record's type."]
    pub object_type: String,
    #[doc = " The record's id."]
    pub object_id: String,
    #[doc = " How it differs."]
    pub change: ScenarioChange,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    #[doc = " The record in the baseline, when the caller reads it there."]
    pub baseline: Option<NornQueriedRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    #[doc = " The record in the scenario, when the caller reads it there."]
    pub candidate: Option<NornQueriedRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = " One admitted question compared across the baseline and the scenario."]
pub struct NornScenarioMetric {
    #[doc = " The question."]
    pub question: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<std::collections::BTreeMap<String, serde_json::Value>>)]
    #[doc = " Exact per-bucket deltas with both worlds' frontier pins, from the two disclosed answers."]
    pub comparison: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    #[doc = " Why the question could not be compared: the refusal either answer gave."]
    pub refusal: Option<Refusal>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = " A scenario against live or another scenario: the records that differ and the asked metrics' deltas, under the caller's read rights on each side."]
pub struct NornScenarioDiff {
    #[doc = " The scenario."]
    pub scenario: String,
    #[doc = " `live`, or the baseline scenario's id."]
    pub against: String,
    #[doc = " Records that differ, by type then id."]
    pub records: Vec<NornScenarioRecordChange>,
    #[doc = " Whether more commits or records differ than one diff reports."]
    pub truncated: bool,
    #[doc = " One entry per asked question."]
    pub metrics: Vec<NornScenarioMetric>,
}

enum Side<E: SqlEngine> {
    Live,
    Fork(Arc<Scenario<E>>),
}

enum Reach<'a, E: SqlEngine> {
    Local(&'a DevHost<E>),
    Remote(&'a dyn RemoteWorlds, &'a str),
}

struct Caller<'a> {
    scope: &'a ScopeQuery,
    actor: &'a str,
    authorization: Option<&'a str>,
    access: &'a dyn ObjectAccess,
}

fn reach_of<'a, E: SqlEngine>(
    host: &'a DevHost<E>,
    world: &'a Scenario<E>,
) -> Result<Reach<'a, E>, Refusal> {
    if let Some(local) = world.host() {
        return Ok(Reach::Local(local));
    }
    match (world.remote(), host.remote_worlds()) {
        (Some(handle), Some(remote)) => Ok(Reach::Remote(remote, handle)),
        (Some(_), None) | (None, _) => Err(Refusal::host("the scenario's world is unreachable")),
    }
}

fn seen_in<E: SqlEngine>(
    reach: &Reach<'_, E>,
    caller: &Caller<'_>,
    key: (&str, &str),
) -> Result<Seen, Refusal> {
    match reach {
        Reach::Local(host) => seen(host, caller.scope, caller.actor, key, caller.access),
        Reach::Remote(remote, handle) => Ok(
            match remote_seen(*remote, handle, (caller.scope, caller.authorization), key)? {
                RemoteSeen::Denied => Seen::Denied,
                RemoteSeen::Read(record) => Seen::Read(record),
            },
        ),
    }
}

fn fork_answer<E: SqlEngine>(
    reach: &Reach<'_, E>,
    caller: &Caller<'_>,
    question: &str,
    runtime: &dyn AdHocQuestions<E>,
) -> Result<ForkQuestionResult, Refusal> {
    match reach {
        Reach::Local(host) => {
            let world = runtime.in_world(host)?;
            let in_world = world.as_deref().unwrap_or(runtime);
            Ok(
                get_world_fork_answer(host, caller.scope, Some(caller.actor), question, in_world)?
                    .as_inner()
                    .clone(),
            )
        }
        Reach::Remote(remote, handle) => remote_answer(
            *remote,
            handle,
            (caller.scope, caller.authorization),
            question,
        ),
    }
}

enum Seen {
    Absent,
    Denied,
    Read(Box<NornQueriedRecord>),
}

struct Candidates {
    keys: BTreeSet<(String, String)>,
    bytes: usize,
    budget: DecodeBudget,
}

impl Candidates {
    fn new() -> Self {
        Self {
            keys: BTreeSet::new(),
            bytes: 0,
            budget: DecodeBudget::new(&ReactiveLimits {
                max_records: 0,
                max_canonical_bytes: 0,
                max_fanout_per_commit: 0,
                max_scan: 0,
                max_candidate_bytes_per_commit: MAX_DIFF_RECEIPT_BYTES,
            }),
        }
    }

    fn admit(&mut self, key: (String, String)) -> bool {
        if self.keys.contains(&key) {
            return true;
        }
        let size = key.0.len().saturating_add(key.1.len());
        if self.bytes.saturating_add(size) > MAX_DIFF_CANDIDATE_BYTES {
            return false;
        }
        self.keys.insert(key);
        self.bytes = self.bytes.saturating_add(size);
        true
    }

    fn gather<E: SqlEngine>(
        &mut self,
        reach: &Reach<'_, E>,
        world: Option<&Scenario<E>>,
        since: u64,
    ) -> Result<bool, Refusal> {
        Ok(match (reach, world) {
            (Reach::Local(local), _world) => self.touched(local, since)?,
            (Reach::Remote(..), Some(world)) => {
                !world.touched()?.into_iter().all(|key| self.admit(key))
            }
            (Reach::Remote(..), None) => false,
        })
    }

    fn touched<E: SqlEngine>(&mut self, host: &DevHost<E>, since: u64) -> Result<bool, Refusal> {
        let cell = host.cell()?;
        let reader = cell.store().read();
        let mut after = since;
        let mut scanned = 0usize;
        loop {
            let Some(page) = reader
                .receipts_after_with_budget(after, RECEIPT_PAGE, &mut self.budget)
                .map_err(Refusal::host)?
            else {
                return Ok(true);
            };
            let Some(last) = page.last() else {
                return Ok(false);
            };
            after = last.body.commit_seq;
            for row in page.iter().flat_map(|receipt| &receipt.body.written) {
                if !self.admit((row.object_type.clone(), row.key.clone())) {
                    return Ok(true);
                }
            }
            scanned = scanned.saturating_add(page.len());
            if scanned >= MAX_DIFF_COMMITS {
                return Ok(true);
            }
            if page.len() < RECEIPT_PAGE {
                return Ok(false);
            }
        }
    }
}

fn as_seen(record: &NornQueriedRecord) -> Seen {
    if record.withheld {
        Seen::Denied
    } else {
        Seen::Read(Box::new(record.clone()))
    }
}

fn seen<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: &str,
    (object_type, id): (&str, &str),
    access: &dyn ObjectAccess,
) -> Result<Seen, Refusal> {
    let exists = {
        let cell = host.cell()?;
        let reader = cell.store().read();
        reader.model().has_type(object_type)
            && reader
                .object(MAIN_WORLD, object_type, id)
                .map_err(Refusal::host)?
                .is_some()
    };
    if !exists {
        return Ok(Seen::Absent);
    }
    match get_queried_object(host, scope, Some(actor), object_type, id, access) {
        Ok(record) => Ok(as_seen(record.as_inner())),
        Err(refusal)
            if refusal.status == StatusCode::NOT_FOUND.as_u16()
                || refusal.status == StatusCode::FORBIDDEN.as_u16() =>
        {
            Ok(Seen::Denied)
        }
        Err(refusal) => Err(refusal),
    }
}

type Classified = (
    ScenarioChange,
    Option<NornQueriedRecord>,
    Option<NornQueriedRecord>,
);

fn classify(before: Seen, after: Seen) -> Option<Classified> {
    match (before, after) {
        (Seen::Read(a), Seen::Read(b)) if a == b => None,
        (Seen::Read(a), Seen::Read(b)) => Some((ScenarioChange::Changed, Some(*a), Some(*b))),
        (Seen::Absent, Seen::Read(b)) => Some((ScenarioChange::Added, None, Some(*b))),
        (Seen::Read(a), Seen::Absent) => Some((ScenarioChange::Removed, Some(*a), None)),
        (Seen::Absent | Seen::Denied, Seen::Absent | Seen::Denied)
        | (Seen::Denied, Seen::Read(_))
        | (Seen::Read(_), Seen::Denied) => None,
    }
}

fn disclosed_in_both(baseline: &QueryResult, candidate: &QueryResult) -> BTreeSet<String> {
    baseline
        .rows
        .iter()
        .filter(|(key, row)| {
            !row.suppressed
                && candidate
                    .rows
                    .get(*key)
                    .is_some_and(|other| !other.suppressed)
        })
        .map(|(key, _row)| key.clone())
        .collect()
}

fn compared<E: SqlEngine>(
    (host, baseline, candidate): (&DevHost<E>, &Side<E>, &Reach<'_, E>),
    caller: &Caller<'_>,
    question: &str,
    runtime: &dyn AdHocQuestions<E>,
) -> Result<Value, Refusal> {
    let fork = fork_answer(candidate, caller, question, runtime)?;
    let (comparison, both) = match baseline {
        Side::Live => {
            let live = get_world_answer(host, caller.scope, Some(caller.actor), question, runtime)?;
            let current = live.live().ok_or_else(|| {
                Refusal::invalid("a scenario compares only current answers, not as-of answers")
            })?;
            (
                norn_cell::compute::compare_main_and_fork(current, &fork),
                disclosed_in_both(current, &fork.result),
            )
        }
        Side::Fork(other) => {
            let base = fork_answer(&reach_of(host, other)?, caller, question, runtime)?;
            (
                norn_cell::compute::compare_forks(&base, &fork),
                disclosed_in_both(&base.result, &fork.result),
            )
        }
    };
    let mut comparison = comparison.map_err(Refusal::from_compute)?;
    comparison.deltas.retain(|key, _delta| both.contains(key));
    serde_json::to_value(&comparison).map_err(Refusal::host)
}

fn metric<E: SqlEngine>(
    worlds: (&DevHost<E>, &Side<E>, &Reach<'_, E>),
    caller: &Caller<'_>,
    question: &str,
    runtime: Option<&dyn AdHocQuestions<E>>,
) -> NornScenarioMetric {
    let outcome = runtime
        .ok_or_else(question_absent)
        .and_then(|runtime| compared(worlds, caller, question, runtime));
    let (comparison, refusal) = match outcome {
        Ok(value) => (Some(value), None),
        Err(refusal) => (None, Some(refusal)),
    };
    NornScenarioMetric {
        question: question.to_owned(),
        comparison,
        refusal,
    }
}

fn charged(total: &mut usize, document: &impl serde::Serialize) -> Result<bool, Refusal> {
    let size = serde_json::to_string(document)
        .map_err(Refusal::host)?
        .len()
        .saturating_add(1);
    if total.saturating_add(size) > MAX_DIFF_RESPONSE_BYTES {
        return Ok(false);
    }
    *total = total.saturating_add(size);
    Ok(true)
}

#[utoipa::path(get, path = "/v1/scenarios/{scenarioId}:diff", tag = "crate::scenarios", params(ScopeQuery, ("scenarioId" = String, Path, description = "The scenario id."), ("against" = Option<String>, Query, description = "`live` (the default) or another scenario's id."), ("question" = Option<Vec<String>>, Query, description = "Admitted questions to compare, at most 8; repeat the parameter for each.")), responses((status = 200, description = "The records that differ and each question's deltas, under the caller's read rights on each side. A record is compared only where the caller reads it in both worlds, or reads it in one and it is absent from the other; a record the caller may not read on a side is left out. A question compares only buckets disclosed in both answers.", body = NornScenarioDiff), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused (`scenario.not_found`): a scenario is absent, discarded or not visible.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[doc = " Diff a scenario against live or another scenario."]
pub fn diff_scenario<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    (id, against, questions): (&str, Option<&str>, &[String]),
    runtime: Option<&dyn AdHocQuestions<E>>,
    (access, authorization): (&dyn ObjectAccess, Option<&str>),
) -> Result<NornScenarioDiff, Refusal> {
    if questions.len() > MAX_DIFF_QUESTIONS {
        return Err(Refusal::invalid("a diff compares at most 8 questions"));
    }
    let candidate = scenario(host, scope, actor, id)?;
    let actor = admitted(host, scope, actor)?;
    let baseline = match against.filter(|against| *against != LIVE) {
        None => Side::Live,
        Some(other) => Side::Fork(scenario(host, scope, Some(actor), other)?),
    };
    let since = match &baseline {
        Side::Live => candidate.base.commits,
        Side::Fork(other) => candidate.base.commits.min(other.base.commits),
    };
    let caller = Caller {
        scope,
        actor,
        authorization,
        access,
    };
    let candidate_reach = reach_of(host, &candidate)?;
    let baseline_reach = match &baseline {
        Side::Live => Reach::Local(host),
        Side::Fork(other) => reach_of(host, other)?,
    };
    let baseline_world = match &baseline {
        Side::Live => None,
        Side::Fork(other) => Some(other.as_ref()),
    };
    let mut candidates = Candidates::new();
    let mut truncated = candidates.gather(&candidate_reach, Some(candidate.as_ref()), since)?;
    truncated |= candidates.gather(&baseline_reach, baseline_world, since)?;
    let against_name = match &baseline {
        Side::Live => LIVE.to_owned(),
        Side::Fork(other) => other.id().to_owned(),
    };
    let mut bytes = serde_json::to_string(&NornScenarioDiff {
        scenario: candidate.id().to_owned(),
        against: against_name.clone(),
        records: Vec::new(),
        truncated: false,
        metrics: Vec::new(),
    })
    .map_err(Refusal::host)?
    .len();
    let mut records = Vec::new();
    for (object_type, object_id) in candidates.keys {
        if records.len() >= MAX_DIFF_RECORDS {
            truncated = true;
            break;
        }
        let key = (object_type.as_str(), object_id.as_str());
        let before = seen_in(&baseline_reach, &caller, key)?;
        let after = seen_in(&candidate_reach, &caller, key)?;
        let Some((change, baseline_record, candidate_record)) = classify(before, after) else {
            continue;
        };
        let record = NornScenarioRecordChange {
            object_type,
            object_id,
            change,
            baseline: baseline_record,
            candidate: candidate_record,
        };
        if !charged(&mut bytes, &record)? {
            truncated = true;
            break;
        }
        records.push(record);
    }
    let mut metrics = Vec::with_capacity(questions.len());
    for question in questions {
        let metric = metric(
            (host, &baseline, &candidate_reach),
            &caller,
            question,
            runtime,
        );
        if !charged(&mut bytes, &metric)? {
            truncated = true;
            break;
        }
        metrics.push(metric);
    }
    Ok(NornScenarioDiff {
        scenario: candidate.id().to_owned(),
        against: against_name,
        records,
        truncated,
        metrics,
    })
}

fn question_absent() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        "question.not_found",
        "no such admitted question",
        "this cell admits only its declared questions",
    )
}

#[cfg(test)]
mod tests {
    use super::{
        Candidates, MAX_DIFF_CANDIDATE_BYTES, MAX_DIFF_RESPONSE_BYTES, NornQueriedRecord,
        ScenarioChange, Seen, as_seen, charged, classify,
    };

    fn read(version: u64) -> Seen {
        Seen::Read(Box::new(NornQueriedRecord {
            object_type: "t".into(),
            id: "1".into(),
            scope: "s".into(),
            version: Some(version),
            values: None,
            withheld: false,
            withheld_properties: Vec::new(),
            masked: std::collections::BTreeMap::new(),
        }))
    }

    #[test]
    fn a_one_sided_denial_is_never_added_or_removed() {
        let kind = |before, after| classify(before, after).map(|(change, _, _)| change);
        assert_eq!(kind(Seen::Denied, read(1)), None);
        assert_eq!(kind(read(1), Seen::Denied), None);
        assert_eq!(kind(Seen::Denied, Seen::Absent), None);
        assert_eq!(kind(Seen::Absent, Seen::Denied), None);
        assert_eq!(kind(read(1), read(1)), None);
        assert_eq!(kind(Seen::Absent, read(1)), Some(ScenarioChange::Added));
        assert_eq!(kind(read(1), Seen::Absent), Some(ScenarioChange::Removed));
        assert_eq!(kind(read(1), read(2)), Some(ScenarioChange::Changed));
    }

    #[test]
    fn a_withheld_record_is_a_denial() {
        let Seen::Read(record) = read(1) else {
            return;
        };
        let mut withheld = *record;
        withheld.withheld = true;
        assert!(matches!(as_seen(&withheld), Seen::Denied));
        withheld.withheld = false;
        assert!(matches!(as_seen(&withheld), Seen::Read(_)));
    }

    #[test]
    fn a_repeated_key_never_stops_the_candidate_scan() {
        let mut candidates = Candidates::new();
        let big = "k".repeat(MAX_DIFF_CANDIDATE_BYTES.saturating_sub(2));
        assert!(candidates.admit(("t".into(), big.clone())));
        assert!(candidates.admit(("t".into(), big)));
        assert!(!candidates.admit(("t".into(), "other".into())));
    }

    #[test]
    fn a_diff_stops_at_its_response_byte_budget() {
        let mut total = MAX_DIFF_RESPONSE_BYTES.saturating_sub(5);
        assert_eq!(charged(&mut total, &"ab").ok(), Some(true));
        assert_eq!(charged(&mut total, &"ab").ok(), Some(false));
        assert_eq!(total, MAX_DIFF_RESPONSE_BYTES);
    }
}
