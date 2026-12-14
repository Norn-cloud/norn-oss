//! Kernel definitions bundle admission and atomic activation for staged bundles.

use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::retained::RetainedDefinitionChange;
use norn_cell::{CellError, InstalledDefinitionInput, InstalledDefinitionSet, Model};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use serde_json::Value;

use super::storage::{StageBeginEvent, bundle_too_large};
use super::{StageInstallRequest, StageLimits};
use crate::cell_definitions::{
    ApplyOutcome, DefinitionsApplied, DefinitionsChangeRequest, DefinitionsPlan, PlannedApproval,
    PlannedArtifact, codes as cell_codes, live_law_refusal, set_action_specs,
};
use crate::definition_routes::{
    DefinitionKinds, InstallDefinitionRequest, RidingApproval, riding_approval,
};
use crate::host::{DevHost, reopen_model, serves_actions};
use crate::kernel_set::{self, AdmittedSet, KernelRefusal};
use crate::refusal::{Refusal, RefusalDiagnostic};

pub(super) struct BundleCandidate {
    admitted: AdmittedSet,
    model: Model,
    active: InstalledDefinitionSet,
    pub(super) plan: DefinitionsPlan,
    expected_version: Option<u64>,
    approvals: Vec<InstallDefinitionRequest>,
}

fn defs_refused(diagnostics: Vec<RefusalDiagnostic>) -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        cell_codes::REFUSED,
        "the submitted definitions are not admissible over the cell's active definitions",
        "each diagnostic names the rule and where in the submission it applies; nothing was changed",
    );
    refusal.diagnostics = diagnostics;
    refusal
}

fn defs_unservable(detail: impl Into<String>) -> Refusal {
    defs_refused(vec![RefusalDiagnostic {
        code: cell_codes::REFUSED.to_owned(),
        severity: "error".to_owned(),
        message: detail.into(),
        law: None,
        span: None,
        witness: None,
    }])
}

fn preflight_refusal(error: CellError) -> Refusal {
    if let Some(refusal) = live_law_refusal(&error) {
        return refusal;
    }
    if let CellError::DefinitionVersionConflict { expected, actual } = error {
        Refusal::new(
            StatusCode::CONFLICT,
            "defs.stale",
            "the definitions changed since this revision was planned",
            format!(
                "planned against {expected:?}, the cell is at {actual:?}; re-plan against the active revision"
            ),
        )
    } else if let CellError::DefinitionMigrationRefused(reason) = error {
        Refusal::new(
            StatusCode::CONFLICT,
            "defs.migration_refused",
            "the candidate definitions cannot carry the cell's live data",
            reason,
        )
    } else {
        defs_unservable(error.to_string())
    }
}

fn canonical_artifact(artifact: &ArtifactEnvelope) -> Result<Vec<u8>, Refusal> {
    let wire = serde_json::to_value(artifact).map_err(Refusal::host)?;
    RuntimeValue::from_json(wire)
        .map_err(Refusal::host)?
        .canonical_json()
        .map_err(Refusal::host)
}

fn planned_artifact(
    artifact: &ArtifactEnvelope,
    from: Option<&ArtifactEnvelope>,
) -> PlannedArtifact {
    PlannedArtifact {
        artifact_id: artifact.artifact_id.clone(),
        kind: serde_json::to_value(artifact.kind())
            .ok()
            .and_then(|kind| kind.as_str().map(str::to_owned))
            .unwrap_or_default(),
        from_version: from.map(|active| active.version.clone()),
        to_version: artifact.version.clone(),
    }
}

fn install_input(
    admitted: &AdmittedSet,
    active: &InstalledDefinitionSet,
    installed_at: u64,
) -> InstalledDefinitionInput {
    InstalledDefinitionInput {
        canonical_set: admitted.canonical_set.clone(),
        registry: vec![],
        receipt_sha256: admitted.receipt_sha256.clone(),
        admission_receipt: Some(admitted.receipt.clone()),
        readmission: None,
        diff: serde_json::json!({}),
        installed_at: installed_at.max(active.installed_at.saturating_add(1)),
        layout: None,
    }
}

fn decode_bundle<E: SqlEngine>(
    host: &DevHost<E>,
    body: &str,
    limits: StageLimits,
) -> Result<(DefinitionsChangeRequest, Vec<ArtifactEnvelope>), Refusal> {
    if body.len() > limits.max_total_bytes {
        return Err(bundle_too_large(limits.max_total_bytes));
    }
    kernel_set::reject_lossy_ir_numbers(body).map_err(Refusal::invalid)?;
    let request: DefinitionsChangeRequest = serde_json::from_str(body).map_err(|error| {
        Refusal::invalid(format!(
            "the staged bundle is not a definitions change: {error}"
        ))
    })?;
    if request.artifacts.is_empty() {
        return Err(Refusal::invalid(
            "a definitions change names at least one artifact",
        ));
    }
    let tenant =
        crate::provision::tenant_artifacts(host.scope(), &request.artifacts, defs_refused)?;
    let mut ids = BTreeSet::new();
    let repeated: Vec<RefusalDiagnostic> = tenant
        .iter()
        .enumerate()
        .filter(|(_, artifact)| !ids.insert(artifact.artifact_id.as_str()))
        .map(|(index, artifact)| {
            RefusalDiagnostic::error(
                crate::refusal::codes::INVALID_REQUEST,
                format!("{} is submitted more than once", artifact.artifact_id),
                format!("/artifacts/{index}/artifactId"),
            )
        })
        .collect();
    if !repeated.is_empty() {
        let mut refusal = Refusal::invalid("a definitions change names each artifact once");
        refusal.diagnostics = repeated;
        return Err(refusal);
    }
    Ok((request, tenant))
}

type ArtifactDiff = (Vec<PlannedArtifact>, Vec<PlannedArtifact>, Vec<String>);

fn diff_artifacts(
    tenant: &[ArtifactEnvelope],
    before: &[ArtifactEnvelope],
) -> Result<ArtifactDiff, Refusal> {
    let by_id: BTreeMap<&str, &ArtifactEnvelope> = before
        .iter()
        .map(|artifact| (artifact.artifact_id.as_str(), artifact))
        .collect();
    let (mut added, mut changed, mut same) = (Vec::new(), Vec::new(), Vec::new());
    for artifact in tenant {
        match by_id.get(artifact.artifact_id.as_str()) {
            None => added.push(planned_artifact(artifact, None)),
            Some(prev) if canonical_artifact(prev)? == canonical_artifact(artifact)? => {
                same.push(artifact.artifact_id.clone());
            }
            Some(prev) => changed.push(planned_artifact(artifact, Some(prev))),
        }
    }
    Ok((added, changed, same))
}

fn preflight_model<E: SqlEngine>(
    host: &DevHost<E>,
    admitted: &AdmittedSet,
    active: &InstalledDefinitionSet,
) -> Result<(Model, bool, Vec<String>, u64, u64), Refusal> {
    let cell = host.cell()?;
    let store = cell.owner();
    let serving = serves_actions(store.model());
    let model = reopen_model(&admitted.canonical_set, serving)
        .map_err(|refusal| defs_unservable(refusal.explanation))?;
    let unchanged = admitted.canonical_set == active.canonical_set
        && !crate::action_admission::gains_function_commands(serving, &model);
    let (next_version, checked) = if unchanged {
        (active.version, 0)
    } else {
        let version = store
            .check_definitions(
                &model,
                &install_input(admitted, active, 0),
                Some(active.version),
            )
            .map_err(preflight_refusal)?
            .version;
        (version, store.live_law_checked())
    };
    let served: BTreeSet<&str> = store
        .model()
        .object_types()
        .map(|object| object.name.as_str())
        .collect();
    let new_object_types = model
        .object_types()
        .map(|object| object.name.as_str())
        .filter(|name| !served.contains(name))
        .map(str::to_owned)
        .collect();
    Ok((model, unchanged, new_object_types, next_version, checked))
}

pub(super) fn build_bundle_candidate<E: SqlEngine>(
    host: &DevHost<E>,
    body: &str,
    limits: StageLimits,
) -> Result<BundleCandidate, Refusal> {
    let (request, tenant) = decode_bundle(host, body, limits)?;
    let active = host.active_definitions()?.ok_or_else(|| {
        Refusal::new(
            StatusCode::CONFLICT,
            cell_codes::NOT_INSTALLED,
            "the cell has no definitions to change",
            "provision the cell with POST /v1/cell:provision first",
        )
    })?;
    let admitted = kernel_set::admit_over(
        &active.canonical_set,
        active.admission_receipt.as_deref(),
        &tenant,
    )
    .map_err(|refusal| match refusal {
        KernelRefusal::Refused(findings) => {
            defs_refused(crate::provision::placed(&findings, &tenant))
        }
        KernelRefusal::Invalid(detail) => defs_unservable(detail),
    })?;
    host.check_pack_seal(&active, &admitted.canonical_set)?;
    let before = kernel_set::retained_artifacts(&active.canonical_set).map_err(Refusal::host)?;
    let after = kernel_set::retained_artifacts(&admitted.canonical_set).map_err(Refusal::host)?;
    let (added, changed, same) = diff_artifacts(&tenant, &before)?;
    let ripples = Some(crate::plan_ripples::compute(
        &before, &after, &added, &changed,
    ));
    let (model, unchanged, new_object_types, next_version, checked_objects) =
        preflight_model(host, &admitted, &active)?;
    let plan = DefinitionsPlan {
        base_version: active.version,
        next_version,
        unchanged,
        added,
        changed,
        same,
        new_object_types,
        checked_objects,
        diagnostics: Vec::new(),
        receipt_sha256: admitted.receipt_sha256.clone(),
        approvals: Vec::new(),
        ripples,
    };
    Ok(BundleCandidate {
        admitted,
        model,
        active,
        plan,
        expected_version: request.expected_version,
        approvals: request.approvals,
    })
}

pub(super) fn check_riding_approvals<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    kinds: &DefinitionKinds,
    candidate: &BundleCandidate,
    signed_at: Option<u64>,
) -> Result<Vec<RidingApproval>, Refusal> {
    let actions = set_action_specs(&candidate.admitted.canonical_set)?;
    let mut ids = BTreeSet::new();
    let mut gated = BTreeSet::new();
    for (index, request) in candidate.approvals.iter().enumerate() {
        let action = serde_json::from_str::<Value>(request.payload.get())
            .ok()
            .and_then(|payload| payload.get("action")?.as_str().map(str::to_owned));
        if !ids.insert(request.id.clone()) || action.is_some_and(|name| !gated.insert(name)) {
            return Err(defs_refused(vec![RefusalDiagnostic::error(
                crate::approval_definitions::codes::DUPLICATE,
                "an approval id or its action appears more than once in the change",
                format!("/approvals/{index}"),
            )]));
        }
    }
    let retained_gated =
        crate::approval_definitions::gated_except(host, &|other| ids.contains(other))?;
    for action_id in &retained_gated {
        if actions.get(action_id).copied().unwrap_or(false) {
            return Err(defs_refused(vec![RefusalDiagnostic::error(
                crate::approval_definitions::codes::INVALID,
                format!(
                    "action {action_id:?} derives from `clock` and is gated by an active approval"
                ),
                "/artifacts",
            )]));
        }
    }
    candidate
        .approvals
        .iter()
        .enumerate()
        .map(|(index, request)| {
            riding_approval(
                host,
                actor,
                kinds,
                request,
                &actions,
                signed_at,
                &format!("/approvals/{index}"),
                &ids,
            )
        })
        .collect()
}

pub(super) fn attach_planned_approvals(plan: &mut DefinitionsPlan, approvals: &[RidingApproval]) {
    plan.approvals = approvals
        .iter()
        .map(|approval| PlannedApproval {
            id: approval.id.clone(),
            from_revision: approval.from_revision,
            unchanged: approval.unchanged,
            restatement: approval.restatement.clone(),
            restatement_sha256: approval.restatement_sha256.clone(),
        })
        .collect();
    if plan.unchanged && plan.approvals.iter().any(|approval| !approval.unchanged) {
        plan.unchanged = false;
        plan.next_version = plan.base_version.saturating_add(1);
    }
}

pub(super) fn resolve_expected_version(
    pinned: Option<u64>,
    bundle: Option<u64>,
    install_req: Option<u64>,
) -> Result<Option<u64>, Refusal> {
    let mut chosen: Option<u64> = None;
    for candidate in [pinned, bundle, install_req].into_iter().flatten() {
        if let Some(prev) = chosen
            && prev != candidate
        {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "defs.stale",
                "conflicting expectedVersion pins across stage and activation request",
                format!("stage pinned version {prev}, request named {candidate}"),
            ));
        }
        chosen = Some(candidate);
    }
    Ok(chosen)
}

pub(super) fn apply_staged_bundle<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    kinds: &DefinitionKinds,
    (begin, body, request, now_ms): (&StageBeginEvent, &str, &StageInstallRequest, u64),
    limits: StageLimits,
) -> Result<DefinitionsApplied, Refusal> {
    let candidate = build_bundle_candidate(host, body, limits)?;
    let expected = resolve_expected_version(
        begin.expected_version,
        candidate.expected_version,
        request.expected_version,
    )?
    .ok_or_else(|| {
        Refusal::invalid("an install names the expectedVersion its plan was made against")
    })?;
    let floor = host.cell()?.now().as_millis();
    let input = install_input(&candidate.admitted, &candidate.active, now_ms.max(floor));
    let approvals =
        check_riding_approvals(host, actor, kinds, &candidate, Some(input.installed_at))?;
    let changes: Vec<RetainedDefinitionChange> = approvals
        .iter()
        .filter_map(|approval| approval.change.clone())
        .collect();
    let BundleCandidate {
        model,
        active,
        mut plan,
        ..
    } = candidate;
    attach_planned_approvals(&mut plan, &approvals);
    if expected != active.version {
        return Err(preflight_refusal(CellError::DefinitionVersionConflict {
            expected: Some(expected),
            actual: Some(active.version),
        }));
    }
    if plan.unchanged && changes.is_empty() {
        return Ok(DefinitionsApplied {
            outcome: ApplyOutcome::Unchanged,
            definitions_version: active.version,
            previous_version: active.version,
            receipt_sha256: active.receipt_sha256,
            commit_seq: active.commit_seq,
            plan,
        });
    }
    let installed = host.install_definitions_riding(model, input, Some(expected), &changes)?;
    plan.checked_objects = host.cell()?.owner().live_law_checked();
    Ok(DefinitionsApplied {
        outcome: ApplyOutcome::Installed,
        definitions_version: installed.version,
        previous_version: active.version,
        receipt_sha256: installed.receipt_sha256,
        commit_seq: installed.commit_seq,
        plan,
    })
}
