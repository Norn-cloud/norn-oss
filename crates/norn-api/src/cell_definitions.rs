#![doc = " HOST-INSTALL-1: change a running cell's kernel definitions, plan first."]
#![doc = ""]
#![doc = " `POST /v1/cell/definitions:plan` and `POST /v1/cell/definitions:apply`"]
#![doc = " take a pack's artifacts (none in a reserved namespace) and admit them over"]
#![doc = " the cell's active set the way an install does ([`kernel_set::admit_over`]):"]
#![doc = " the retained artifacts, any of the same id replaced by its new version,"]
#![doc = " re-admitted whole on the base the retained receipt records. Nothing is"]
#![doc = " removed through this path."]
#![doc = ""]
#![doc = " - **Authority** is [`Operation::WriteDefinitions`](crate::authz::Operation::WriteDefinitions) (the grant table's"]
#![doc = "   definition writers: owner and admin), decided with the explicit scope"]
#![doc = "   before the body is read. Anyone else gets the one opaque 403."]
#![doc = " - **A refused set** (the checker's findings, a set the cell cannot serve,"]
#![doc = "   or live data the new laws break) answers the same refusal from plan and"]
#![doc = "   apply, and apply writes nothing."]
#![doc = " - **Live data** (HOST-INSTALL-LIVE-1): the store checks it on every"]
#![doc = "   install, whatever path installs (this route, the dev host's reload,"]
#![doc = "   source and upload packs, a seed upgrade). Every stored object whose"]
#![doc = "   effective law dependencies the candidate changes (its declaration or"]
#![doc = "   laws, a type it extends, a type a link its laws read reaches) is"]
#![doc = "   evaluated under the candidate laws on the migration candidate's view"]
#![doc = "   (materialized defaults, the stored links). A violation, or an object no"]
#![doc = "   law could be evaluated on, is a finding naming the object, and the set"]
#![doc = "   is held back: it is never installed over data it would refuse."]
#![doc = " - **Apply** is compare-and-set on the planned `expectedVersion` and"]
#![doc = "   installs atomically (`HostStore::install_definitions`: the version, its"]
#![doc = "   receipt and the ledger event in one transaction) under the model a"]
#![doc = "   restarted host rebuilds from the retained set (HOST-REOPEN-1). A set"]
#![doc = "   that is already the active one installs nothing (`unchanged`)."]

mod disclosure;
mod refusals;

pub use refusals::live_law_refusal;

use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::{CellError, InstalledDefinitionInput, InstalledDefinitionSet, Model};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::ToSchema;

use crate::authz::{AccessRequest, Operation, read_denied};
use crate::host::{DevHost, reopen_model, serves_actions};
use crate::kernel_set::{self, AdmittedSet, KernelRefusal};
use crate::refusal::{Refusal, RefusalDiagnostic};
use crate::scope::ScopeQuery;

#[doc = " The plan route."]
pub const PLAN_PATH: &str = "/v1/cell/definitions:plan";
#[doc = " The apply route."]
pub const APPLY_PATH: &str = "/v1/cell/definitions:apply";

#[doc = " The most stored objects one plan evaluates under the candidate laws; a"]
#[doc = " change that would need more is refused rather than checked in part (the"]
#[doc = " store's `MAX_LAW_CHECKED_OBJECTS`, which enforces it)."]
pub const MAX_CHECKED_OBJECTS: usize = 50_000;

#[doc = " Stable refusal and finding codes."]
pub mod codes {
    #[doc = " The submitted definitions are not admissible over the active set (422)."]
    pub const REFUSED: &str = "defs.refused";
    #[doc = " A stored object the candidate laws refuse (a finding of"]
    #[doc = " [`LIVE_DATA_REFUSED`])."]
    pub const LIVE_DATA_VIOLATION: &str = "defs.live_data_violation";
    #[doc = " Stored objects the candidate laws refuse: the set is held back (409)."]
    pub const LIVE_DATA_REFUSED: &str = "defs.live_data_refused";
    #[doc = " A stored object a candidate law could not be evaluated on (a finding"]
    #[doc = " of [`LIVE_DATA_REFUSED`]): unchecked is refused, never admitted."]
    pub const LIVE_DATA_UNCHECKED: &str = "defs.live_data_unchecked";
    #[doc = " More stored objects than one plan evaluates (409)."]
    pub const LIVE_DATA_UNBOUNDED: &str = "defs.live_data_unbounded";
    #[doc = " The cell has no active definitions to change (409)."]
    pub const NOT_INSTALLED: &str = "defs.not_installed";
}

#[doc = " The submitted artifacts: artifact envelopes, as the IR defines them."]
fn submitted_artifacts_schema() -> utoipa::openapi::schema::Array {
    utoipa::openapi::schema::ArrayBuilder::new()
        .items(utoipa::openapi::Ref::from_schema_name(
            "NornArtifactEnvelope",
        ))
        .description(Some(
            "The pack's artifact envelopes; none in a reserved namespace (core., std.). Each one is added, or replaces the active artifact of its id.",
        ))
        .build()
}

#[doc = " `POST /v1/cell/definitions:plan` and `:apply`."]
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DefinitionsChangeRequest {
    #[doc = " The artifacts to add or replace."]
    #[schema(schema_with = submitted_artifacts_schema)]
    pub artifacts: Vec<Box<RawValue>>,
    #[doc = " The active definitions version the change was planned against."]
    #[doc = " Required by apply; a plan reports the version it planned against."]
    #[serde(default)]
    pub expected_version: Option<u64>,
}

#[doc = " One artifact the change adds or replaces."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlannedArtifact {
    #[doc = " The artifact id."]
    pub artifact_id: String,
    #[doc = " The artifact kind (`entity`, `law`, `action`, …)."]
    pub kind: String,
    #[doc = " The active artifact's version, when the change replaces one."]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_version: Option<String>,
    #[doc = " The submitted artifact's version."]
    pub to_version: String,
}

#[doc = " What applying the submission would change."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionsPlan {
    #[doc = " The active definitions version the plan was made against: apply's"]
    #[doc = " `expectedVersion`."]
    pub base_version: u64,
    #[doc = " The definitions version an apply would install, or the active one when"]
    #[doc = " nothing changes."]
    pub next_version: u64,
    #[doc = " Whether the submission is already the active set (apply writes nothing)."]
    pub unchanged: bool,
    #[doc = " Artifacts the change adds."]
    pub added: Vec<PlannedArtifact>,
    #[doc = " Artifacts the change replaces."]
    pub changed: Vec<PlannedArtifact>,
    #[doc = " Submitted artifacts identical to the active ones."]
    pub same: Vec<String>,
    #[doc = " Object types the installed set would serve that the active one does not."]
    pub new_object_types: Vec<String>,
    #[doc = " Stored objects evaluated under the candidate laws."]
    pub checked_objects: u64,
    #[doc = " The checker's non-blocking findings and live-data warnings."]
    pub diagnostics: Vec<RefusalDiagnostic>,
    #[doc = " The candidate set's admission receipt digest."]
    pub receipt_sha256: String,
}

#[doc = " Whether an apply installed a new version."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ApplyOutcome {
    #[doc = " A new definitions version was installed."]
    Installed,
    #[doc = " The submission is already the active set; nothing was written."]
    Unchanged,
}

#[doc = " The installed definitions."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionsApplied {
    #[doc = " Whether this call installed a version."]
    pub outcome: ApplyOutcome,
    #[doc = " The active definitions version now."]
    pub definitions_version: u64,
    #[doc = " The version the change was applied over."]
    pub previous_version: u64,
    #[doc = " The installed set's admission receipt digest."]
    pub receipt_sha256: String,
    #[doc = " The ledger commit that installed it."]
    pub commit_seq: u64,
    #[doc = " What the change added, replaced and found identical."]
    pub plan: DefinitionsPlan,
}

pub(crate) fn refused(diagnostics: Vec<RefusalDiagnostic>) -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        codes::REFUSED,
        "the submitted definitions are not admissible over the cell's active definitions",
        "each diagnostic names the rule and where in the submission it applies; nothing was changed",
    );
    refusal.diagnostics = diagnostics;
    refusal
}

fn unservable(detail: impl Into<String>) -> Refusal {
    refused(vec![RefusalDiagnostic {
        code: codes::REFUSED.to_owned(),
        severity: "error".to_owned(),
        message: detail.into(),
        law: None,
        span: None,
        witness: None,
    }])
}

fn conflict(code: &str, message: &str, explanation: String) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, code, message, explanation)
}

#[doc = " The refusal of a store preflight, as a definitions install words it."]
#[allow(
    clippy::needless_pass_by_value,
    reason = "`map_err` hands the error over by value"
)]
fn preflight_refusal(error: CellError) -> Refusal {
    if let Some(refusal) = live_law_refusal(&error) {
        return refusal;
    }
    if let CellError::DefinitionVersionConflict { expected, actual } = &error {
        return conflict(
            "defs.stale",
            "the definitions changed since this revision was planned",
            format!(
                "planned against {expected:?}, the cell is at {actual:?}; re-plan against the active revision"
            ),
        );
    }
    if let CellError::DefinitionMigrationRefused(reason) = &error {
        return conflict(
            "defs.migration_refused",
            "the candidate definitions cannot carry the cell's live data",
            reason.clone(),
        );
    }
    unservable(error.to_string())
}

#[doc = " A checked submission: what it admits to, and its plan."]
struct Candidate {
    disclosure_catalog: Option<norn_checker::EffectiveCatalog>,
    admitted: AdmittedSet,
    model: Model,
    active: InstalledDefinitionSet,
    plan: DefinitionsPlan,
}

fn canonical(artifact: &ArtifactEnvelope) -> Result<Vec<u8>, Refusal> {
    let wire = serde_json::to_value(artifact).map_err(Refusal::host)?;
    RuntimeValue::from_json(wire)
        .map_err(Refusal::host)?
        .canonical_json()
        .map_err(Refusal::host)
}

fn planned(artifact: &ArtifactEnvelope, from: Option<&ArtifactEnvelope>) -> PlannedArtifact {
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

#[doc = " The submission's request and its own artifacts: bounded, decoded, none"]
#[doc = " reserved, none repeated, each scoped inside the cell."]
fn submission<E: SqlEngine>(
    host: &DevHost<E>,
    body: &str,
) -> Result<(DefinitionsChangeRequest, Vec<ArtifactEnvelope>), Refusal> {
    if body.len() > crate::provision::MAX_PROVISION_BYTES {
        return Err(Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request.too_large",
            "the request body exceeds the host bound",
            "a definitions change is at most 1 MiB",
        ));
    }
    kernel_set::reject_lossy_ir_numbers(body).map_err(Refusal::invalid)?;
    let request: DefinitionsChangeRequest = serde_json::from_str(body).map_err(|error| {
        Refusal::invalid(format!(
            "the request body is not a definitions change: {error}"
        ))
    })?;
    if request.artifacts.is_empty() {
        return Err(Refusal::invalid(
            "a definitions change names at least one artifact",
        ));
    }
    let tenant = crate::provision::tenant_artifacts(host.scope(), &request.artifacts, refused)?;
    let mut ids = std::collections::BTreeSet::new();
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

#[doc = " The submitted artifacts against the active ones: added, replaced, identical."]
#[allow(clippy::type_complexity, reason = "the three lists of a plan")]
fn diff(
    tenant: &[ArtifactEnvelope],
    retained: &[ArtifactEnvelope],
) -> Result<(Vec<PlannedArtifact>, Vec<PlannedArtifact>, Vec<String>), Refusal> {
    let by_id: BTreeMap<&str, &ArtifactEnvelope> = retained
        .iter()
        .map(|artifact| (artifact.artifact_id.as_str(), artifact))
        .collect();
    let (mut added, mut changed, mut same) = (Vec::new(), Vec::new(), Vec::new());
    for artifact in tenant {
        match by_id.get(artifact.artifact_id.as_str()) {
            None => added.push(planned(artifact, None)),
            Some(active) if canonical(active)? == canonical(artifact)? => {
                same.push(artifact.artifact_id.clone());
            }
            Some(active) => changed.push(planned(artifact, Some(active))),
        }
    }
    Ok((added, changed, same))
}

fn authorize_write<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
) -> Result<(), Refusal> {
    let allowed = host
        .authorizer
        .authorize(&AccessRequest {
            actor,
            scope: host.scope(),
            operation: Operation::WriteDefinitions,
        })
        .is_ok();
    let scoped = host
        .scope()
        .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
        .is_ok();
    if allowed && scoped {
        Ok(())
    } else {
        Err(read_denied())
    }
}

fn admission_diagnostics(
    tenant: &[ArtifactEnvelope],
    after_artifacts: &[ArtifactEnvelope],
    admitted: &AdmittedSet,
) -> Vec<RefusalDiagnostic> {
    let submitted: std::collections::BTreeSet<_> = tenant.iter().map(|a| &a.artifact_id).collect();
    let retained: Vec<_> = after_artifacts
        .iter()
        .filter(|a| !submitted.contains(&a.artifact_id))
        .cloned()
        .collect();
    let verification =
        kernel_set::scope_reports(tenant, &retained, &std::collections::BTreeSet::new());
    let mut diagnostics = crate::provision::placed(&admitted.diagnostics, tenant);
    diagnostics.extend(kernel_set::verification_advice(verification));
    diagnostics
}

fn candidate<E: SqlEngine>(
    host: &DevHost<E>,
    body: &str,
    include_advisory: bool,
) -> Result<(Candidate, Option<u64>), Refusal> {
    let (request, tenant) = submission(host, body)?;
    let (active, admitted) = admit_submission(host, &tenant)?;
    let before_artifacts =
        kernel_set::retained_artifacts(&active.canonical_set).map_err(Refusal::host)?;
    let after_artifacts =
        kernel_set::retained_artifacts(&admitted.canonical_set).map_err(Refusal::host)?;
    let (added, changed, same) = diff(&tenant, &before_artifacts)?;
    let diagnostics = if include_advisory {
        admission_diagnostics(&tenant, &after_artifacts, &admitted)
    } else {
        Vec::new()
    };
    let (model, unchanged, new_object_types, next_version, checked_objects, disclosure_catalog) = {
        let cell = host.cell()?;
        let store = cell.owner();
        let disclosure_catalog = disclosure::disclosure_catalog(
            store,
            &host.scope().as_scope_ref(),
            &tenant,
            &after_artifacts,
            &same,
        )?;
        kernel_set::check_retained_disclosure(store, disclosure_catalog.as_ref())?;
        let serving = serves_actions(store.model());
        let model = reopen_model(&admitted.canonical_set, serving)
            .map_err(|refusal| unservable(refusal.explanation))?;
        let unchanged = admitted.canonical_set == active.canonical_set
            && !kernel_set::gains_function_commands(serving, &model);
        let (next_version, checked) = if unchanged {
            (active.version, 0)
        } else {
            preflight_version(store, &model, &admitted, &active)?
        };
        let new_object_types = unserved_object_types(store.model(), &model);
        (
            model,
            unchanged,
            new_object_types,
            next_version,
            checked,
            disclosure_catalog,
        )
    };
    check_upgrade(&before_artifacts, &after_artifacts, &tenant)?;
    Ok((
        Candidate {
            disclosure_catalog,
            plan: DefinitionsPlan {
                base_version: active.version,
                next_version,
                unchanged,
                added,
                changed,
                same,
                new_object_types,
                checked_objects,
                diagnostics,
                receipt_sha256: admitted.receipt_sha256.clone(),
            },
            admitted,
            model,
            active,
        },
        request.expected_version,
    ))
}

fn admit_submission<E: SqlEngine>(
    host: &DevHost<E>,
    tenant: &[ArtifactEnvelope],
) -> Result<(InstalledDefinitionSet, AdmittedSet), Refusal> {
    let active = host.active_definitions()?.ok_or_else(|| {
        conflict(
            codes::NOT_INSTALLED,
            "the cell has no definitions to change",
            "provision the cell with POST /v1/cell:provision first".to_owned(),
        )
    })?;
    let admitted = kernel_set::admit_over(
        &active.canonical_set,
        active.admission_receipt.as_deref(),
        tenant,
    )
    .map_err(|refusal| match refusal {
        KernelRefusal::Refused(findings) => refused(crate::provision::placed(&findings, tenant)),
        KernelRefusal::Invalid(detail) => unservable(detail),
    })?;
    host.check_pack_seal(&active, &admitted.canonical_set)?;
    Ok((active, admitted))
}

fn check_upgrade(
    before_artifacts: &[ArtifactEnvelope],
    after_artifacts: &[ArtifactEnvelope],
    tenant: &[ArtifactEnvelope],
) -> Result<(), Refusal> {
    let upgrade = norn_checker::formal::check_upgrade(
        before_artifacts,
        after_artifacts,
        &std::collections::BTreeSet::new(),
    );
    if upgrade.is_empty() {
        Ok(())
    } else {
        Err(refused(crate::provision::placed(&upgrade, tenant)))
    }
}

fn preflight_version<E: SqlEngine>(
    store: &norn_cell::HostStore<E>,
    model: &Model,
    admitted: &AdmittedSet,
    active: &InstalledDefinitionSet,
) -> Result<(u64, u64), Refusal> {
    let version = store
        .check_definitions(
            model,
            &install_input(admitted, active, 0),
            Some(active.version),
        )
        .map_err(preflight_refusal)?
        .version;
    Ok((version, store.live_law_checked()))
}

fn unserved_object_types(served: &Model, model: &Model) -> Vec<String> {
    let served: std::collections::BTreeSet<&str> =
        served.object_types().map(|t| t.name.as_str()).collect();
    model
        .object_types()
        .map(|t| t.name.as_str())
        .filter(|name| !served.contains(name))
        .map(str::to_owned)
        .collect()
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

#[doc = " `POST /v1/cell/definitions:plan`: what applying the submission over the"]
#[doc = " active definitions would change. Never writes."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " The opaque 403; 400 for a body that is not a change or names a reserved"]
#[doc = " or repeated artifact; 413 over the bound; 422 `defs.refused` with the"]
#[doc = " checker's findings; 409 `defs.live_data_refused`, `defs.migration_refused`,"]
#[doc = " or `defs.not_installed`."]
#[utoipa::path(post, path = "/v1/cell/definitions:plan", operation_id = "plan_cell_definitions", params(ScopeQuery), request_body = DefinitionsChangeRequest, responses((status = 200, description = "What applying the submission would change.", body = DefinitionsPlan), (status = 400, description = "The request was refused as invalid, or names an artifact in a reserved namespace.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 409, description = "The request was refused: stored objects break the candidate laws (`defs.live_data_refused`), the live data cannot be migrated, or the cell has no definitions.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 422, description = "The request was refused (`defs.refused`): the definitions are not admissible over the active set.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn plan_definitions<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    body: &str,
) -> Result<DefinitionsPlan, Refusal> {
    authorize_write(host, scope, actor)?;
    let (candidate, _expected) = candidate(host, body, true)?;
    Ok(candidate.plan)
}

#[doc = " `POST /v1/cell/definitions:apply`: install the submission over the active"]
#[doc = " definitions as the next version, compare-and-set on `expectedVersion`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " As [`plan_definitions`]; 400 without `expectedVersion`; 409 `defs.stale`"]
#[doc = " when the active version is no longer the planned one."]
#[utoipa::path(post, path = "/v1/cell/definitions:apply", operation_id = "apply_cell_definitions", params(ScopeQuery), request_body = DefinitionsChangeRequest, responses((status = 200, description = "The definitions were installed, or already are the active set.", body = DefinitionsApplied), (status = 400, description = "The request was refused as invalid: no `expectedVersion`, a reserved or repeated artifact.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 409, description = "The request was refused: the definitions changed since the plan (`defs.stale`), stored objects break the candidate laws (`defs.live_data_refused`), or the live data cannot be migrated.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 422, description = "The request was refused (`defs.refused`): the definitions are not admissible over the active set.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn apply_definitions<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    body: &str,
    now_ms: u64,
) -> Result<DefinitionsApplied, Refusal> {
    apply_definitions_internal(host, scope, actor, body, now_ms, true)
}

pub(crate) fn apply_definitions_internal<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    body: &str,
    now_ms: u64,
    include_advisory: bool,
) -> Result<DefinitionsApplied, Refusal> {
    authorize_write(host, scope, actor)?;
    let (candidate, expected) = candidate(host, body, include_advisory)?;
    let input = install_input(&candidate.admitted, &candidate.active, now_ms);
    let expected = expected.ok_or_else(|| {
        Refusal::invalid("an apply names the expectedVersion its plan was made against")
    })?;
    let Candidate {
        disclosure_catalog,
        model,
        active,
        mut plan,
        ..
    } = candidate;
    if expected != active.version {
        return Err(preflight_refusal(CellError::DefinitionVersionConflict {
            expected: Some(expected),
            actual: Some(active.version),
        }));
    }
    if plan.unchanged {
        return Ok(DefinitionsApplied {
            outcome: ApplyOutcome::Unchanged,
            definitions_version: active.version,
            previous_version: active.version,
            receipt_sha256: active.receipt_sha256.clone(),
            commit_seq: active.commit_seq,
            plan,
        });
    }
    let installed = host.install_reopened_definitions(
        model,
        input,
        expected,
        |store| kernel_set::check_retained_disclosure(store, disclosure_catalog.as_ref()),
        &[],
    )?;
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
