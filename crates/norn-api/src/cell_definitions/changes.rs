use norn_cell::engine::SqlEngine;
use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{DefinitionsPlan, PlannedArtifact, authorize_write};
use crate::authz::read_denied;
use crate::host::DevHost;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub(super) const KEY: &str = "change";
pub(crate) const CHANGES_PATH: &str = "/v1/definitions/changes";
const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 50;
const MAX_REASON: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangedDefinition {
    artifact_id: String,
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from_version: Option<String>,
    to_version: String,
}

impl From<&PlannedArtifact> for ChangedDefinition {
    fn from(planned: &PlannedArtifact) -> Self {
        Self {
            artifact_id: planned.artifact_id.clone(),
            kind: planned.kind.clone(),
            from_version: planned.from_version.clone(),
            to_version: planned.to_version.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecordedChange {
    actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    artifacts: Vec<ChangedDefinition>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionsChange {
    version: u64,
    commit: u64,
    at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    change: Option<RecordedChange>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionsChanges {
    changes: Vec<DefinitionsChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_before: Option<u64>,
}

#[derive(Debug, Default, Clone, utoipa::IntoParams)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct DefinitionsChangesQuery {
    #[doc = " Only versions older than this one; the `nextBefore` of the page before."]
    #[param(nullable = false)]
    pub before: Option<u64>,
    #[doc = " Page size, 1 to 50; 20 when absent."]
    #[param(value_type = Option<u32>, minimum = 1, maximum = 50, nullable = false)]
    pub limit: Option<usize>,
}

pub(super) fn check_reason(reason: &str) -> Result<(), Refusal> {
    if reason.trim().is_empty()
        || reason.chars().count() > MAX_REASON
        || reason.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err(Refusal::invalid(
            "reason is one line of 1 to 500 characters",
        ));
    }
    Ok(())
}

pub(super) fn recorded(
    actor: Option<&str>,
    reason: Option<String>,
    plan: &DefinitionsPlan,
) -> Result<serde_json::Value, Refusal> {
    let change = RecordedChange {
        actor: actor.ok_or_else(read_denied)?.to_owned(),
        reason,
        artifacts: plan
            .added
            .iter()
            .chain(&plan.changed)
            .map(Into::into)
            .collect(),
    };
    serde_json::to_value(change).map_err(Refusal::host)
}

fn read_change(diff: &RuntimeValue) -> Result<Option<RecordedChange>, Refusal> {
    diff.get(KEY)
        .map(|change| {
            serde_json::to_value(change)
                .and_then(serde_json::from_value)
                .map_err(Refusal::host)
        })
        .transpose()
}

#[utoipa::path(get, path = "/v1/definitions/changes", operation_id = "get_definitions_changes",
    params(ScopeQuery, DefinitionsChangesQuery),
    responses(
        (status = 200, description = "Installed definitions versions, newest first, from the hash-linked ledger. `change` names who applied the version (a person, or `local:owner` for the server itself), the reason when one was given (kept permanently), and each artifact it added or replaced. It is absent for the first version and for versions installed before changes were recorded.", body = DefinitionsChanges),
        (status = 400, description = "Invalid page", body = Refusal),
        (status = 403, description = "The caller may neither change definitions nor audit activity", body = Refusal),
        (status = 500, description = "Host failure", body = Refusal)
    )
)]
pub fn get_definitions_changes<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    query: &DefinitionsChangesQuery,
) -> Result<DefinitionsChanges, Refusal> {
    if authorize_write(host, scope, actor).is_err() {
        host.scope()
            .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
            .map_err(|_refusal| read_denied())?;
        if !actor.is_some_and(|actor| host.audits(actor)) {
            return Err(read_denied());
        }
    }
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(Refusal::invalid("limit must be 1 to 50"));
    }
    let _epoch = host.definition_read()?;
    let cell = host.cell()?;
    let reader = cell.owner().read();
    let mut found = reader
        .definition_installs_before(query.before, limit.saturating_add(1))
        .map_err(Refusal::host)?;
    let more = found.len() > limit;
    found.truncate(limit);
    let next_before = found.last().filter(|_last| more).map(|last| last.version);
    let changes = found
        .into_iter()
        .map(|install| {
            Ok(DefinitionsChange {
                version: install.version,
                commit: install.commit,
                at: install.at,
                change: read_change(&install.diff)?,
            })
        })
        .collect::<Result<_, Refusal>>()?;
    Ok(DefinitionsChanges {
        changes,
        next_before,
    })
}
