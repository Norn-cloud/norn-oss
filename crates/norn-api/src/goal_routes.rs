use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_checker::goal::weighted_score;
use norn_ir::v2::goal::{GoalIr, GoalObjective};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::host::{DevHost, Reads};
use crate::object_routes::{ObjectAccess, snapshot_moved};
use crate::refusal::{Refusal, RefusalCategory};
use crate::scope::ScopeQuery;
use crate::view_routes::{NornViewRows, ViewRequest, with_view};

pub const GOAL_PREFIX: &str = "/v1/goals/";

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornGoalRequest {
    #[serde(default)]
    pub weights: BTreeMap<String, u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornGoalScore {
    pub goal_id: String,
    pub actor: String,
    pub snapshot_version: u64,
    pub markings: Vec<String>,
    pub constraints: Vec<String>,
    pub terms: Vec<NornGoalTerm>,
    pub score: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornGoalTerm {
    pub objective: String,
    pub view: String,
    pub column: String,
    pub unit: String,
    pub per: String,
    pub direction: String,
    pub weight: u16,
    pub min_weight: u16,
    pub max_weight: u16,
    pub value: String,
    pub contribution: String,
}

fn withheld() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        "goal.withheld",
        "the goal cannot be read",
        "the goal is not declared, or one of its objectives reads data the caller may not see",
    )
}

fn refused(reason: &str) -> Refusal {
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "goal.refused",
        "the goal could not be evaluated",
        reason,
    )
    .with_category(RefusalCategory::Precondition)
}

fn read<E: SqlEngine>(
    host: &Reads<'_, E>,
    caller: (&ScopeQuery, Option<&str>),
    goal: &GoalIr,
    view_id: &str,
    access: &dyn ObjectAccess,
) -> Result<NornViewRows, Refusal> {
    let page = ViewRequest::Page(None);
    with_view(
        host,
        caller,
        view_id,
        page,
        access,
        |index, view, rows, _| {
            if goal.objectives.iter().any(|objective| {
                objective.view == view_id && rows.withheld.contains(&objective.column)
            }) {
                return Err(withheld());
            }
            let current = index.goal(&goal.goal_id) == Some(goal)
                && view.access.as_deref() == Some(goal.access.as_str())
                && goal
                    .objectives
                    .iter()
                    .filter(|objective| objective.view == view_id)
                    .all(|objective| objective.measure(view).is_some());
            if current {
                Ok(rows)
            } else {
                Err(snapshot_moved())
            }
        },
    )
}

fn read_all<'a, E: SqlEngine>(
    host: &Reads<'_, E>,
    caller: (&ScopeQuery, Option<&str>),
    goal: &'a GoalIr,
    access: &dyn ObjectAccess,
) -> Result<BTreeMap<&'a str, NornViewRows>, Refusal> {
    let views: BTreeSet<&str> = goal
        .objectives
        .iter()
        .map(|objective| objective.view.as_str())
        .collect();
    let mut answers = BTreeMap::new();
    let mut failure = None;
    for view in views {
        match read(host, caller, goal, view, access) {
            Ok(rows) => {
                answers.insert(view, rows);
            }
            Err(refusal) if matches!(refusal.status, 403 | 404) => return Err(withheld()),
            Err(refusal) => failure = failure.or(Some(refusal)),
        }
    }
    failure.map_or(Ok(answers), Err)
}

fn measured<'a>(
    answers: &'a BTreeMap<&str, NornViewRows>,
    objective: &GoalObjective,
) -> Result<&'a Value, Refusal> {
    answers
        .get(objective.view.as_str())
        .and_then(|answer| match answer.rows.as_slice() {
            [row] => row.get(&objective.column),
            _ => None,
        })
        .ok_or_else(|| refused("an objective view did not answer exactly one row"))
}

#[utoipa::path(post, path = "/v1/goals/{goalId}/evaluate", operation_id = "evaluate_goal",
    params(("goalId" = String, Path), ScopeQuery), request_body = NornGoalRequest,
    responses(
        (status = 200, description = "Every objective measured as the caller at one snapshot, over the rows the caller may read. A contribution is value / per * weight, negated for a `min` objective, and the score is their exact sum, so a higher score is better. Both are rounded half-even to six places.", body = NornGoalScore),
        (status = 400, description = "A weight names no objective, lies outside its declared bounds, or leaves every weight at zero.", body = Refusal),
        (status = 403, description = "The goal is unknown, or the caller may not see one of its objectives (`goal.withheld`). No objective is reported.", body = Refusal),
        (status = 409, description = "The data or the definitions changed between the reads (`object.snapshot_moved`, retryable).", body = Refusal),
        (status = 413, description = "An objective view exceeds the scan bound.", body = Refusal),
        (status = 422, description = "An objective view refused the read, or the score exceeds the exact range (`goal.refused`).", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal),
        (status = 501, description = "Views are unavailable on this host.", body = Refusal),
        (status = 503, description = "The request was refused; repeat it. `object.reads_busy`: too many reads are waiting. `object.read_expired`: the read took too long, and nothing is returned in part.", body = Refusal)
    )
)]
pub fn evaluate_goal<E: SqlEngine>(
    host: &DevHost<E>,
    caller: (&ScopeQuery, Option<&str>),
    goal_id: &str,
    body: &str,
    access: &dyn ObjectAccess,
) -> Result<NornGoalScore, Refusal> {
    if body.len() > crate::route_table::DEFAULT_MAX_BODY_BYTES {
        return Err(Refusal::invalid("goal request too large"));
    }
    let request: NornGoalRequest = serde_json::from_str(body)
        .map_err(|_error| Refusal::invalid("expected {weights: {objective: whole number}}"))?;
    let actor = caller.1.ok_or_else(withheld)?;
    let reads = host.reads();
    let index = reads.view_index()?.ok_or_else(withheld)?;
    let goal = index.goal(goal_id).ok_or_else(withheld)?;
    let answers = read_all(&reads, caller, goal, access)?;
    let weights = goal
        .weights(&request.weights)
        .map_err(|reason| Refusal::invalid(reason.as_str()))?;
    let mut versions = answers.values().map(|answer| answer.snapshot_version);
    let snapshot_version = versions
        .next()
        .ok_or_else(|| refused("the goal has no objective"))?;
    if versions.any(|version| version != snapshot_version) {
        return Err(snapshot_moved());
    }
    let mut measures = Vec::with_capacity(goal.objectives.len());
    for (objective, weight) in goal.objectives.iter().zip(weights) {
        measures.push((objective, weight, measured(&answers, objective)?));
    }
    let weighted =
        weighted_score(&measures).ok_or_else(|| refused("the score exceeds the exact range"))?;
    let markings: BTreeSet<&String> = measures
        .iter()
        .filter_map(|(objective, _, _)| {
            answers
                .get(objective.view.as_str())?
                .field_markings
                .get(&objective.column)
        })
        .flatten()
        .collect();
    let terms = measures
        .iter()
        .zip(weighted.contributions)
        .map(|((objective, weight, value), contribution)| NornGoalTerm {
            objective: objective.id.clone(),
            view: objective.view.clone(),
            column: objective.column.clone(),
            unit: objective.unit.clone(),
            per: objective.per.as_str().to_owned(),
            direction: objective.direction.as_str().to_owned(),
            weight: *weight,
            min_weight: objective.min_weight,
            max_weight: objective.max_weight,
            value: value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned),
            contribution,
        })
        .collect();
    Ok(NornGoalScore {
        goal_id: goal.goal_id.clone(),
        actor: actor.to_owned(),
        snapshot_version,
        markings: markings.into_iter().cloned().collect(),
        constraints: goal
            .constraints
            .iter()
            .map(|constraint| constraint.law.clone())
            .collect(),
        terms,
        score: weighted.score,
    })
}
