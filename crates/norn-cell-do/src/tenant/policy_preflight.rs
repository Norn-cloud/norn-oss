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
use crate::server::Request;

/// Failure kind returned when refreshing compiled tenant policies.
pub(super) enum RefreshError {
    /// Active definitions failed to compile into reveal/action policies; slots
    /// have been cleared fail-closed, so definitions repair routes may still
    /// inspect or replace the active set.
    PolicyCompile(Refusal),
    /// Storage or lock-poisoning failure; every route must fail closed.
    Fatal(Refusal),
}

impl RefreshError {
    pub(super) fn allows_repair(&self, request: &Request<'_>) -> bool {
        matches!(self, Self::PolicyCompile(_))
            && matches!(
                (request.method, request.path),
                ("GET", "/v1/definitions") | ("POST", PLAN_PATH | APPLY_PATH)
            )
    }

    pub(super) fn into_refusal(self) -> Refusal {
        match self {
            Self::PolicyCompile(refusal) | Self::Fatal(refusal) => refusal,
        }
    }
}

/// Compiled active-definition policy state ready to install atomically.
pub(super) struct CompiledPolicies {
    pub(super) object_types: Vec<String>,
    pub(super) reveal: Option<RevealPolicy>,
    pub(super) actions: Option<ActionPolicy>,
    pub(super) identity: (u64, String),
}

/// Outcome of checking and compiling the active definitions for a tenant refresh.
pub(super) enum PolicyRefresh {
    Unchanged,
    Empty(Option<u64>),
    Compiled(Option<u64>, Box<CompiledPolicies>),
    CompileFailed(String),
}

/// Check whether active definitions changed since `compiled` and compile their
/// reveal and action policies without mutating any tenant slot.
pub(super) fn fetch_policy_refresh<E: SqlEngine>(
    host: &DevHost<E>,
    compiled: Option<u64>,
) -> Result<PolicyRefresh, Refusal> {
    let version = host.active_definitions_version()?;
    if version == compiled && version.is_some() {
        return Ok(PolicyRefresh::Unchanged);
    }
    let Some(set) = host.active_definitions()? else {
        return Ok(PolicyRefresh::Empty(version));
    };
    Ok(match compile_active_policies(host, &set) {
        Ok(policies) => PolicyRefresh::Compiled(version, Box::new(policies)),
        Err(reason) => PolicyRefresh::CompileFailed(reason),
    })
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
/// /v1/cell/definitions:plan` or `:apply` commits, covering both HTTP and
/// `/v1/mcp` loopback callers. Syntax, version, and checker errors continue to
/// the normal definitions route handler.
pub(crate) fn preflight_definitions<E: SqlEngine>(
    host: &DevHost<E>,
    is_apply: bool,
    body: &str,
) -> Result<(), Refusal> {
    if body.len() > norn_api::provision::MAX_PROVISION_BYTES
        || norn_api::kernel_set::reject_lossy_ir_numbers(body).is_err()
    {
        return Ok(());
    }
    let Ok(change) = serde_json::from_str::<DefinitionsChangeRequest>(body) else {
        return Ok(());
    };
    let Ok(Some(active)) = host.active_definitions() else {
        return Ok(());
    };
    if is_apply && change.expected_version != Some(active.version) {
        return Ok(());
    }
    let Ok(retained) = norn_api::kernel_set::retained_artifacts(&active.canonical_set) else {
        return Ok(());
    };
    let mut added = Vec::with_capacity(change.artifacts.len());
    let mut replaced = BTreeSet::new();
    for raw in &change.artifacts {
        let Ok(value) = RuntimeValue::from_json_text(raw.get()) else {
            return Ok(());
        };
        let Ok(artifact) = norn_ir::runtime::decode::<ArtifactEnvelope>(&value) else {
            return Ok(());
        };
        if norn_api::kernel_set::is_reserved(&artifact.artifact_id)
            || !replaced.insert(artifact.artifact_id.clone())
        {
            return Ok(());
        }
        added.push(artifact);
    }
    let mut merged: Vec<ArtifactEnvelope> = retained
        .into_iter()
        .filter(|artifact| !BTreeSet::contains(&replaced, &artifact.artifact_id))
        .collect();
    merged.extend(added);
    let Ok(model) = norn_api::kernel_set::kernel_model(&merged) else {
        return Ok(());
    };
    compile_policies(&model, &merged, host.scope()).map_err(unservable_definition)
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
