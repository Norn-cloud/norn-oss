//! Policy compilation, pre-commit dry-run, and lock-safe slot updates for
//! tenant cells. Refuses uncompilable action or reveal policies before storage
//! commits so admitted revisions never silently degrade.

use std::collections::BTreeSet;
use std::sync::Arc;

use http::StatusCode;
use norn_api::cell_definitions::{APPLY_PATH, DefinitionsChangeRequest, PLAN_PATH, codes};
use norn_api::host::DevHost;
use norn_api::refusal::{Refusal, RefusalDiagnostic};
use norn_api::scope::CellScope;
use norn_cell::engine::SqlEngine;
use norn_cell::{InstalledDefinitionSet, Model};
use norn_ir::{ArtifactEnvelope, RuntimeValue};

use crate::actions::ActionPolicy;
use crate::policy::{ActionSlot, AuthoritySlot, RevealSlot};
use crate::reveal::RevealPolicy;
use crate::server::{self, Request, Response};

/// Compiled active-definition policy state ready to install atomically.
pub(super) struct CompiledPolicies {
    pub(super) object_types: Vec<String>,
    pub(super) reveal: Option<RevealPolicy>,
    pub(super) actions: Option<ActionPolicy>,
    pub(super) identity: (u64, String),
}

/// Fail-closed refusal when a tenant state synchronization lock is poisoned.
pub(super) fn poisoned_state(detail: &dyn std::fmt::Display) -> Refusal {
    Refusal::host(format!("tenant state lock poisoned: {detail}"))
}

/// Fail-closed opaque refusal when already-admitted definitions fail to compile
/// during a tenant refresh.
pub(super) fn refresh_invariant_refusal(detail: String) -> Refusal {
    Refusal::from_cell_error(&norn_cell::CellError::InvariantViolation {
        id: "TENANT-POLICY-REFRESH-1",
        detail,
    })
}

/// Update the tenant's reveal, action, and authority policy slots together,
/// failing closed on any poisoned lock without partial mutation.
pub(super) fn write_policy_slots(
    reveal_slot: &RevealSlot,
    actions_slot: &ActionSlot,
    authority_slot: &AuthoritySlot,
    reveal: Option<RevealPolicy>,
    actions: Option<ActionPolicy>,
    identity: Option<(u64, String)>,
) -> Result<(), Refusal> {
    let mut reveal_guard = reveal_slot.write().map_err(|e| poisoned_state(&e))?;
    let mut actions_guard = actions_slot.write().map_err(|e| poisoned_state(&e))?;
    let mut authority_guard = authority_slot.write().map_err(|e| poisoned_state(&e))?;
    *reveal_guard = reveal.map(Arc::new);
    *actions_guard = actions.map(Arc::new);
    *authority_guard = identity;
    Ok(())
}

/// Compile active definitions into live collections, reveal policy, and action
/// policy before mutating any tenant slot.
pub(super) fn compile_active_policies<E: SqlEngine>(
    host: &DevHost<E>,
    set: &InstalledDefinitionSet,
) -> Result<CompiledPolicies, String> {
    let identity = (set.version, set.receipt_sha256.clone());
    let arts = norn_api::kernel_set::retained_artifacts(&set.canonical_set)?;
    let model = norn_api::kernel_set::kernel_model(&arts).map_err(|e| format!("{e:?}"))?;
    let live = host.object_type_names().map_err(|r| r.explanation)?;
    let scope = host.scope();
    let reveal = RevealPolicy::compile(&model, &arts, scope).map_err(|e| e.0)?;
    let actions = ActionPolicy::compile(&model, &arts, scope).map_err(|e| e.0)?;
    Ok(CompiledPolicies {
        object_types: collections(live.iter().map(String::as_str)),
        reveal,
        actions,
        identity,
    })
}

/// Dry-run both [`RevealPolicy::compile`] and [`ActionPolicy::compile`] over a
/// candidate kernel artifact set before committing provisioning.
pub(super) fn dry_run_policies(canonical_set: &str, scope: &CellScope) -> Result<(), String> {
    let arts = norn_api::kernel_set::retained_artifacts(canonical_set)?;
    let model = norn_api::kernel_set::kernel_model(&arts).map_err(|e| format!("{e:?}"))?;
    compile_policies(&model, &arts, scope)
}

/// Dry-run reveal and action policy compilation before `POST
/// /v1/cell/definitions:plan` or `:apply` commits. Returns `Some(response)`
/// only when a syntactically valid candidate fails policy compilation; syntax,
/// scope, version, and checker errors continue to the normal route handler.
pub(super) fn preflight_definitions_change<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &CellScope,
    request: &Request<'_>,
) -> Option<Response> {
    if request.method != "POST"
        || !matches!(request.path, PLAN_PATH | APPLY_PATH)
        || request.body.len() > norn_api::provision::MAX_PROVISION_BYTES
        || server::parse(request.query, &["orgId", "environmentId"]).is_err()
        || norn_api::kernel_set::reject_lossy_ir_numbers(request.body).is_err()
    {
        return None;
    }
    let change: DefinitionsChangeRequest = serde_json::from_str(request.body).ok()?;
    let active = host.active_definitions().ok()??;
    if request.path == APPLY_PATH && change.expected_version != Some(active.version) {
        return None;
    }
    let retained = norn_api::kernel_set::retained_artifacts(&active.canonical_set).ok()?;
    let mut added = Vec::with_capacity(change.artifacts.len());
    let mut replaced = BTreeSet::new();
    for raw in &change.artifacts {
        let value = RuntimeValue::from_json_text(raw.get()).ok()?;
        let artifact: ArtifactEnvelope = norn_ir::runtime::decode(&value).ok()?;
        if norn_api::kernel_set::is_reserved(&artifact.artifact_id)
            || !replaced.insert(artifact.artifact_id.clone())
        {
            return None;
        }
        added.push(artifact);
    }
    let mut merged: Vec<ArtifactEnvelope> = retained
        .into_iter()
        .filter(|artifact| !BTreeSet::contains(&replaced, &artifact.artifact_id))
        .collect();
    merged.extend(added);
    let model = norn_api::kernel_set::kernel_model(&merged).ok()?;
    match compile_policies(&model, &merged, scope) {
        Ok(()) => None,
        Err(detail) => {
            let refusal = unservable_definition(detail);
            Some(server::respond_at(Err(refusal), request.now))
        }
    }
}

/// The cell's own collections, for `GET /v1/access`: every model type but the
/// kernel's call records, which only definition writers read.
pub(super) fn collections<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    names
        .into_iter()
        .filter(|name| {
            *name != norn_kernel::ACTION_CALL_TYPE
                && *name != norn_kernel::OWNED_ROWS_TYPE
                && *name != norn_cell::function_receipt::FUNCTION_COMMAND_TYPE
        })
        .map(str::to_owned)
        .collect()
}

fn compile_policies(
    model: &Model,
    arts: &[ArtifactEnvelope],
    scope: &CellScope,
) -> Result<(), String> {
    let _reveal = RevealPolicy::compile(model, arts, scope).map_err(|e| e.0)?;
    let _actions = ActionPolicy::compile(model, arts, scope).map_err(|e| e.0)?;
    Ok(())
}

fn unservable_definition(detail: String) -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        codes::REFUSED,
        "the submitted definitions are not admissible over the cell's active definitions",
        "each diagnostic names the rule and where in the submission it applies; nothing was changed",
    );
    refusal.diagnostics = vec![RefusalDiagnostic {
        code: codes::REFUSED.to_owned(),
        severity: "error".to_owned(),
        message: detail,
        law: None,
        span: None,
        witness: None,
    }];
    refusal
}
