use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::{
    CellError, ForkPromotionHead, ForkPromotionStage, ForkState, InstalledDefinitionSet,
    engine::SqlEngine,
};
use norn_ir::ArtifactEnvelope;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::cell_definitions::{
    DefinitionsApplied, DefinitionsChangeRequest, DefinitionsPlan, busy, canonical,
    check_body_size, check_change_request, codes, plan_definitions_request,
};
use crate::kernel_set;
use crate::policy::{LocalActor, with_actor};
use crate::refusal::{Refusal, codes as refusal_codes};
use crate::runtime::{CellRuntime, CommitCheckedError, PLAN_WAIT};
use crate::scope::ScopeQuery;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForkPromotionRequest {
    #[serde(default)]
    pub expected_version: Option<u64>,
    #[serde(default)]
    pub expected_fork_version: Option<u64>,
    #[serde(default)]
    pub expected_fork_receipt_sha256: Option<String>,
    #[serde(default)]
    pub approved_law_changes: Vec<String>,
    #[serde(default)]
    pub impact_context: Option<String>,
    #[serde(default)]
    pub expected_snapshot: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkPromotionPlan {
    pub fork_world: String,
    pub fork_definitions_version: u64,
    pub fork_receipt_sha256: String,
    pub plan: DefinitionsPlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkPromotionApplied {
    pub fork_world: String,
    pub fork_definitions_version: u64,
    pub fork_receipt_sha256: String,
    pub fork_state: ForkState,
    pub applied: DefinitionsApplied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub enum ForkPromotionReconciliation {
    Idle {
        #[serde(rename = "forkWorld")]
        fork_world: String,
        #[serde(rename = "forkState")]
        fork_state: ForkState,
    },
    Completed {
        #[serde(rename = "forkWorld")]
        fork_world: String,
        #[serde(rename = "forkState")]
        fork_state: ForkState,
        #[serde(rename = "mainVersion")]
        main_version: u64,
        #[serde(rename = "receiptSha256")]
        receipt_sha256: String,
    },
    Aborted {
        #[serde(rename = "forkWorld")]
        fork_world: String,
        #[serde(rename = "forkState")]
        fork_state: ForkState,
    },
}

fn stale(message: &str, explanation: String) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, "defs.stale", message, explanation)
}

fn merge_refused(reason: impl Into<String>) -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "core.world.merge_refused",
        "the fork definitions cannot be promoted onto main",
        reason.into(),
    )
}

fn not_installed() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        codes::NOT_INSTALLED,
        "the cell has no definitions to change",
        "provision the cell with POST /v1/cell:provision first",
    )
}

fn scope_mismatch() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        refusal_codes::SCOPE_DENIED,
        "the fork scope does not match main",
        "a fork may only be promoted into its own organization and environment",
    )
}

pub(crate) fn fork_promotion_refusal(error: CellError) -> Refusal {
    if matches!(error, CellError::WorldSimulationForbidden) {
        return Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "core.world.simulation_forbidden",
            "only an isolated fork may be promoted onto main",
            "promote an open fork descended from this main cell",
        );
    }
    if let CellError::ForkClosed { world, state } = error {
        return Refusal::new(
            StatusCode::CONFLICT,
            "core.world.fork_closed",
            format!("fork `{world}` is {state}"),
            "only an open, non-promoting fork may be mutated or promoted",
        );
    }
    if let CellError::ForkMergeRefused { reason } = error {
        return merge_refused(reason);
    }
    if matches!(error, CellError::ForkInvalidWorld) {
        return Refusal::new(
            StatusCode::BAD_REQUEST,
            "core.world.fork_invalid_world",
            "the fork world name is invalid",
            "choose a valid non-empty fork name distinct from its parent",
        );
    }
    if let CellError::ForkStaleBase { expected, head } = error {
        return Refusal::new(
            StatusCode::CONFLICT,
            "core.world.fork_stale_base",
            "the fork base does not match the current head",
            format!("expected commit {expected}, found commit {head}"),
        );
    }
    if let CellError::DefinitionVersionConflict { expected, actual } = error {
        return stale(
            "the definitions changed since this promotion was planned",
            format!("expected version {expected:?}, found {actual:?}"),
        );
    }
    if matches!(error, CellError::StorageBusy) {
        return Refusal::storage_busy();
    }
    Refusal::from_cell_error(&error)
}

fn check_pins(
    fork_active: &InstalledDefinitionSet,
    request: &ForkPromotionRequest,
    require_expected_version: bool,
) -> Result<(), Refusal> {
    if require_expected_version && request.expected_version.is_none() {
        return Err(Refusal::invalid(
            "a fork promotion names the expectedVersion its plan was made against",
        ));
    }
    if let Some(expected) = request.expected_fork_version
        && expected != fork_active.version
    {
        return Err(stale(
            "the fork definitions changed since this promotion was planned",
            format!(
                "expected fork definitions version {expected}, found {}",
                fork_active.version
            ),
        ));
    }
    if let Some(expected) = request.expected_fork_receipt_sha256.as_deref()
        && expected != fork_active.receipt_sha256
    {
        return Err(stale(
            "the fork definitions receipt does not match the pinned digest",
            format!(
                "expected fork receipt {expected}, found {}",
                fork_active.receipt_sha256
            ),
        ));
    }
    Ok(())
}

fn extract_promotion_request(
    main_active: &InstalledDefinitionSet,
    fork_active: &InstalledDefinitionSet,
    request: &ForkPromotionRequest,
    require_expected_version: bool,
) -> Result<DefinitionsChangeRequest, Refusal> {
    check_pins(fork_active, request, require_expected_version)?;
    check_body_size(&fork_active.canonical_set)?;
    kernel_set::reject_lossy_ir_numbers(&fork_active.canonical_set).map_err(Refusal::invalid)?;
    let (Some(main_receipt), Some(fork_receipt)) = (
        main_active.admission_receipt.as_deref(),
        fork_active.admission_receipt.as_deref(),
    ) else {
        return Err(merge_refused(
            "active definitions require a verified admission receipt",
        ));
    };
    let main_artifacts =
        kernel_set::retained_artifacts(&main_active.canonical_set).map_err(Refusal::host)?;
    let fork_artifacts =
        kernel_set::retained_artifacts(&fork_active.canonical_set).map_err(Refusal::host)?;
    let main_base = kernel_set::resolved_base_ids(main_receipt, &main_artifacts)
        .map_err(|e| merge_refused(format!("main base definitions could not be resolved: {e}")))?;
    let fork_base = kernel_set::resolved_base_ids(fork_receipt, &fork_artifacts)
        .map_err(|e| merge_refused(format!("fork base definitions could not be resolved: {e}")))?;
    if fork_base != main_base {
        return Err(merge_refused("the fork base definitions do not match main"));
    }
    let main_base_by_id: BTreeMap<&str, &ArtifactEnvelope> = main_artifacts
        .iter()
        .filter(|artifact| main_base.contains(&artifact.artifact_id))
        .map(|artifact| (artifact.artifact_id.as_str(), artifact))
        .collect();
    let raw_fork_items: Vec<Box<RawValue>> =
        serde_json::from_str(&fork_active.canonical_set).map_err(Refusal::host)?;
    if raw_fork_items.len() != fork_artifacts.len() {
        return Err(Refusal::host("fork canonical set length mismatch"));
    }
    let mut tenant_artifacts: Vec<Box<RawValue>> = Vec::new();
    for (artifact, raw) in fork_artifacts.iter().zip(raw_fork_items) {
        if fork_base.contains(&artifact.artifact_id) {
            let Some(main_artifact) = main_base_by_id.get(artifact.artifact_id.as_str()) else {
                return Err(merge_refused("the fork base definitions do not match main"));
            };
            if canonical(main_artifact)? != canonical(artifact)? {
                return Err(merge_refused(format!(
                    "fork base artifact `{}` diverges from main",
                    artifact.artifact_id
                )));
            }
            continue;
        }
        if kernel_set::is_reserved(&artifact.artifact_id) {
            return Err(merge_refused(format!(
                "fork artifact `{}` is in a reserved namespace",
                artifact.artifact_id
            )));
        }
        tenant_artifacts.push(raw);
    }
    if tenant_artifacts.is_empty() {
        return Err(merge_refused(
            "the fork has no promotable tenant definitions",
        ));
    }
    Ok(DefinitionsChangeRequest {
        artifacts: tenant_artifacts,
        expected_version: request.expected_version,
        approved_law_changes: request.approved_law_changes.clone(),
        impact_context: request.impact_context.clone(),
        expected_snapshot: request.expected_snapshot.clone(),
    })
}

fn check_distinct_and_scoped<E: SqlEngine>(
    main: &CellRuntime<E>,
    fork: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
) -> Result<(), Refusal> {
    if std::ptr::eq(main, fork) {
        return Err(fork_promotion_refusal(CellError::WorldSimulationForbidden));
    }
    main.may_change_definitions(scope, actor)?;
    if main.scope() != fork.scope() {
        return Err(scope_mismatch());
    }
    Ok(())
}

fn begin_fork<E: SqlEngine>(
    fork: &CellRuntime<E>,
    head: &ForkPromotionHead,
) -> Result<(), Refusal> {
    let _epoch = fork.definitions_epoch.write().map_err(Refusal::host)?;
    let mut cell = fork.host.fork_cell()?;
    cell.begin_fork_promotion(head)
        .map_err(fork_promotion_refusal)
}

fn mark_fork_committing<E: SqlEngine>(
    fork: &CellRuntime<E>,
    expected: &ForkPromotionHead,
    target_version: u64,
    target_receipt_sha256: &str,
) -> Result<ForkPromotionHead, Refusal> {
    let _epoch = fork.definitions_epoch.write().map_err(Refusal::host)?;
    let mut cell = fork.host.fork_cell()?;
    cell.mark_fork_promotion_committing(expected, target_version, target_receipt_sha256)
        .map_err(fork_promotion_refusal)
}

fn complete_fork<E: SqlEngine>(
    fork: &CellRuntime<E>,
    expected: &ForkPromotionHead,
) -> Result<(), Refusal> {
    let _epoch = fork.definitions_epoch.write().map_err(Refusal::host)?;
    let mut cell = fork.host.fork_cell()?;
    cell.complete_fork_promotion(expected)
        .map_err(fork_promotion_refusal)
}

fn abort_fork<E: SqlEngine>(
    fork: &CellRuntime<E>,
    expected: &ForkPromotionHead,
) -> Result<(), Refusal> {
    let _epoch = fork.definitions_epoch.write().map_err(Refusal::host)?;
    let mut cell = fork.host.fork_cell()?;
    cell.abort_fork_promotion(expected)
        .map_err(fork_promotion_refusal)
}

pub(crate) fn plan_fork_promotion<E: SqlEngine>(
    main: &CellRuntime<E>,
    fork: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    request: &ForkPromotionRequest,
) -> Result<ForkPromotionPlan, Refusal> {
    check_distinct_and_scoped(main, fork, scope, actor)?;
    let turn = main.changes.within(PLAN_WAIT).ok_or_else(busy)?;
    let _main_epoch = main.definitions_epoch.read().map_err(Refusal::host)?;
    let (fork_payload, main_active) = {
        let _fork_epoch = fork.definitions_epoch.read().map_err(Refusal::host)?;
        let main_cell = with_actor(actor, || main.host.cell())?;
        let fork_cell = fork.host.fork_cell()?;
        main_cell
            .verify_fork_lineage_for(&fork_cell)
            .map_err(fork_promotion_refusal)?;
        let fork_payload = fork_cell
            .active_definitions_for_promotion()
            .map_err(fork_promotion_refusal)?;
        let main_active = main_cell
            .owner()
            .read()
            .installed_definitions(None)
            .map_err(Refusal::host)?
            .ok_or_else(not_installed)?;
        (fork_payload, main_active)
    };
    let change_request =
        extract_promotion_request(&main_active, &fork_payload.definitions, request, false)?;
    let actor_id = actor.map(|a| a.user_id.as_str());
    let plan = with_actor(actor, || {
        plan_definitions_request(
            &main.host,
            scope,
            actor_id,
            &change_request,
            main.clock_ms(),
            &turn,
        )
    })?;
    Ok(ForkPromotionPlan {
        fork_world: fork_payload.pin.world,
        fork_definitions_version: fork_payload.definitions.version,
        fork_receipt_sha256: fork_payload.definitions.receipt_sha256,
        plan,
    })
}

pub(crate) fn promote_fork_definitions<E: SqlEngine>(
    main: &CellRuntime<E>,
    fork: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    request: &ForkPromotionRequest,
) -> Result<ForkPromotionApplied, Refusal> {
    check_distinct_and_scoped(main, fork, scope, actor)?;
    let turn = main.definition_turn()?;
    let (fork_payload, main_active) = {
        let _main_epoch = main.definitions_epoch.read().map_err(Refusal::host)?;
        let _fork_epoch = fork.definitions_epoch.read().map_err(Refusal::host)?;
        let main_cell = with_actor(actor, || main.host.cell())?;
        let fork_cell = fork.host.fork_cell()?;
        main_cell
            .verify_fork_lineage_for(&fork_cell)
            .map_err(fork_promotion_refusal)?;
        let fork_payload = fork_cell
            .active_definitions_for_promotion()
            .map_err(fork_promotion_refusal)?;
        let main_active = main_cell
            .owner()
            .read()
            .installed_definitions(None)
            .map_err(Refusal::host)?
            .ok_or_else(not_installed)?;
        (fork_payload, main_active)
    };
    let change_request =
        extract_promotion_request(&main_active, &fork_payload.definitions, request, true)?;
    let checking_head = ForkPromotionHead {
        main_version: main_active.version,
        main_receipt_sha256: main_active.receipt_sha256,
        fork_version: fork_payload.definitions.version,
        fork_receipt_sha256: fork_payload.definitions.receipt_sha256.clone(),
        stage: ForkPromotionStage::Checking,
    };
    begin_fork(fork, &checking_head)?;
    let mut active_head = checking_head;
    let actor_id = actor.map(|a| a.user_id.as_str());
    let checked = {
        let _epoch = main.definitions_epoch.read().map_err(Refusal::host)?;
        with_actor(actor, || {
            check_change_request(
                &main.host,
                scope,
                actor_id,
                &change_request,
                main.clock_ms(),
                &turn,
            )
        })
    };
    let checked = match checked {
        Ok(checked) => checked,
        Err(refusal) => {
            abort_fork(fork, &active_head)?;
            return Err(refusal);
        }
    };
    if !checked.plan().unchanged {
        let next_version = checked.plan().next_version;
        let next_receipt = checked.plan().receipt_sha256.as_str();
        match mark_fork_committing(fork, &active_head, next_version, next_receipt) {
            Ok(committing_head) => active_head = committing_head,
            Err(refusal) => {
                if matches!(refusal.status, 400 | 403 | 409 | 413 | 422) {
                    abort_fork(fork, &active_head)?;
                }
                return Err(refusal);
            }
        }
    }
    let applied = match main.commit_checked_change(scope, actor, checked) {
        Ok(applied) => applied,
        Err(CommitCheckedError::ConfirmedPreCommit(refusal)) => {
            abort_fork(fork, &active_head)?;
            return Err(refusal);
        }
        Err(CommitCheckedError::UnconfirmedOrAfterCommit(refusal)) => {
            return Err(refusal);
        }
    };
    complete_fork(fork, &active_head)?;
    Ok(ForkPromotionApplied {
        fork_world: fork_payload.pin.world,
        fork_definitions_version: fork_payload.definitions.version,
        fork_receipt_sha256: fork_payload.definitions.receipt_sha256,
        fork_state: ForkState::Promoted,
        applied,
    })
}

pub(crate) fn reconcile_fork_promotion<E: SqlEngine>(
    main: &CellRuntime<E>,
    fork: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
) -> Result<ForkPromotionReconciliation, Refusal> {
    check_distinct_and_scoped(main, fork, scope, actor)?;
    let _turn = main.definition_turn()?;
    let _main_epoch = main.definitions_epoch.read().map_err(Refusal::host)?;
    let _fork_epoch = fork.definitions_epoch.write().map_err(Refusal::host)?;
    let main_cell = with_actor(actor, || main.host.cell())?;
    let mut fork_cell = fork.host.fork_cell()?;
    main_cell
        .verify_fork_lineage_for(&fork_cell)
        .map_err(fork_promotion_refusal)?;
    let fork_world = fork_cell
        .owner()
        .fork_pin()
        .ok_or_else(|| fork_promotion_refusal(CellError::WorldSimulationForbidden))?
        .world
        .clone();
    let state = fork_cell
        .fork_state()
        .map_err(fork_promotion_refusal)?
        .ok_or_else(|| fork_promotion_refusal(CellError::WorldSimulationForbidden))?;
    if !state.is_open() {
        return Err(fork_promotion_refusal(CellError::ForkClosed {
            world: fork_world,
            state: state.as_str().to_owned(),
        }));
    }
    let Some(head) = fork_cell.promoting_head().map_err(fork_promotion_refusal)? else {
        return Ok(ForkPromotionReconciliation::Idle {
            fork_world,
            fork_state: ForkState::Open,
        });
    };
    let fork_identity = fork_cell
        .owner()
        .read()
        .active_definitions_identity()
        .map_err(Refusal::host)?;
    if fork_identity.as_ref().map(|(v, d)| (*v, d.as_str()))
        != Some((head.fork_version, head.fork_receipt_sha256.as_str()))
    {
        return Err(merge_refused(
            "the fork definitions do not match the in-progress promotion marker",
        ));
    }
    match &head.stage {
        ForkPromotionStage::Checking => {
            fork_cell
                .abort_fork_promotion(&head)
                .map_err(fork_promotion_refusal)?;
            Ok(ForkPromotionReconciliation::Aborted {
                fork_world,
                fork_state: ForkState::Open,
            })
        }
        ForkPromotionStage::Committing {
            target_version,
            target_receipt_sha256,
        } => {
            let reader = main_cell.owner().read();
            let base_matches = reader
                .installed_definitions(Some(head.main_version))
                .map_err(Refusal::host)?
                .is_some_and(|installed| installed.receipt_sha256 == head.main_receipt_sha256);
            let target_matches = *target_version > head.main_version
                && reader
                    .installed_definitions(Some(*target_version))
                    .map_err(Refusal::host)?
                    .is_some_and(|installed| installed.receipt_sha256 == *target_receipt_sha256);
            if base_matches && target_matches {
                let main_version = *target_version;
                let receipt_sha256 = target_receipt_sha256.clone();
                fork_cell
                    .complete_fork_promotion(&head)
                    .map_err(fork_promotion_refusal)?;
                Ok(ForkPromotionReconciliation::Completed {
                    fork_world,
                    fork_state: ForkState::Promoted,
                    main_version,
                    receipt_sha256,
                })
            } else {
                fork_cell
                    .abort_fork_promotion(&head)
                    .map_err(fork_promotion_refusal)?;
                Ok(ForkPromotionReconciliation::Aborted {
                    fork_world,
                    fork_state: ForkState::Open,
                })
            }
        }
    }
}
