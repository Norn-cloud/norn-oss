mod disclosure;
mod refusals;
mod review;
pub(crate) use review::{Mode, stale_snapshot};
#[cfg(all(feature = "scenario-harness", not(target_arch = "wasm32")))]
pub(crate) mod scenario;

pub use refusals::live_law_refusal;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::{CellError, InstalledDefinitionInput, InstalledDefinitionSet, Model};
use norn_checker::v2_ext::value_flows::MarkedPlace;
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::ToSchema;

use crate::authz::{AccessRequest, Operation, read_denied};
use crate::change_lock::Turn;
use crate::host::{ActionCell, CALLS_A_TURN, DevHost, Members, SavedCallers, serves_actions};
use crate::kernel_set::{self, Accepted, AdmittedSet, KernelRefusal, Submission};
use crate::pack_registry::{CompiledPack, global_pack_registry};
use crate::refusal::{Refusal, RefusalDiagnostic};
use crate::scope::ScopeQuery;

pub const PLAN_PATH: &str = "/v1/cell/definitions:plan";
pub const APPLY_PATH: &str = "/v1/cell/definitions:apply";

pub const MAX_CHECKED_OBJECTS: usize = 50_000;
const IMPACT: &[u8] = b"norn.definitions.impact-found/1";

pub mod codes {
    pub const REFUSED: &str = "defs.refused";
    pub const BUSY: &str = "defs.busy";
    pub const SET_TOO_LARGE: &str = "defs.set_too_large";
    pub const MIGRATION_REFUSED: &str = "defs.migration_refused";
    pub const LIVE_DATA_VIOLATION: &str = "defs.live_data_violation";
    pub const LIVE_DATA_REFUSED: &str = "defs.live_data_refused";
    pub const LIVE_DATA_UNCHECKED: &str = "defs.live_data_unchecked";
    pub const LIVE_DATA_UNBOUNDED: &str = "defs.live_data_unbounded";
    pub const NOT_INSTALLED: &str = "defs.not_installed";
    pub const MARKING_ON_SAVED_RECORDS: &str = "defs.marking_on_saved_records";
    pub const MARKING_DROPPED: &str = "defs.marking_dropped";
    pub const MARKING_ON_LINKED_RECORDS: &str = "defs.marking_on_linked_records";
    pub const ACCESS_ENDS: &str = "defs.access_ends";
    pub const ACCESS_CHANGED: &str = "defs.access_changed";
    pub const MARKING_ON_COPIED_VALUES: &str = "defs.marking_on_copied_values";
}

pub(crate) fn submitted_artifacts_schema() -> utoipa::openapi::schema::Array {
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
    #[serde(default)]
    pub approved_law_changes: Vec<String>,
    pub impact_context: Option<String>,
    pub expected_snapshot: Option<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_objects: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact_snapshot: Option<String>,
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

pub(crate) fn unservable(detail: impl Into<String>) -> Refusal {
    refused(vec![RefusalDiagnostic {
        code: codes::REFUSED.to_owned(),
        severity: "error".to_owned(),
        message: detail.into(),
        law: None,
        span: None,
        witness: None,
    }])
}

pub(crate) fn too_large(limit: usize) -> Refusal {
    let size = crate::refusal::byte_size(limit);
    Refusal::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "request.too_large",
        "the change of definitions would be too large to save",
        format!(
            "the installed definitions, the tables they describe and the record of the change are each at most {size}; nothing was changed"
        ),
    )
}

pub(crate) fn set_limit(limit: usize) -> String {
    let size = crate::refusal::byte_size(limit);
    format!("the installed definitions together are at most {size}")
}

pub(crate) fn set_too_large(limit: usize) -> Refusal {
    Refusal::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        codes::SET_TOO_LARGE,
        "the definitions would be too large to install",
        format!("{}; nothing was changed", set_limit(limit)),
    )
}

pub(crate) fn busy() -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        codes::BUSY,
        "a change of definitions is still being checked",
        "try again in a moment; nothing was changed",
    );
    refusal.retryable = true;
    refusal
}

fn conflict(code: &str, message: &str, explanation: String) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, code, message, explanation)
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "`map_err` hands the error over by value"
)]
fn preflight_refusal(error: CellError) -> Refusal {
    if let Some(refusal) = live_law_refusal(&error) {
        return refusal;
    }
    if let Some(limit) = error.payload_limit() {
        return too_large(limit);
    }
    if matches!(error, CellError::StorageBusy) {
        return Refusal::storage_busy();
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
            codes::MIGRATION_REFUSED,
            "the candidate definitions cannot carry the cell's live data",
            reason.clone(),
        );
    }
    unservable(error.to_string())
}

struct Candidate {
    disclosure_catalog: Option<norn_checker::EffectiveCatalog>,
    input: InstalledDefinitionInput,
    model: Model,
    active: Arc<InstalledDefinitionSet>,
    plan: DefinitionsPlan,
    members: Members,
    impact: String,
}

fn canonical(artifact: &ArtifactEnvelope) -> Result<Vec<u8>, Refusal> {
    if kernel_set::json_decode::artifact_fast_canonical_state(artifact).direct_canonical {
        return norn_ir::canonical::canonical_json_of(artifact).map_err(Refusal::host);
    }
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

fn check_body_size(body: &str) -> Result<(), Refusal> {
    if body.len() > crate::route_table::DEFINITION_CHANGE_MAX_BODY_BYTES {
        return Err(Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request.too_large",
            "the request body exceeds the host bound",
            "a definitions change is at most 8 MiB",
        ));
    }
    Ok(())
}

fn submission(
    scope: &crate::scope::CellScope,
    body: &str,
) -> Result<(DefinitionsChangeRequest, Submission), Refusal> {
    check_body_size(body)?;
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
    let added = Submission::read(scope, &request.artifacts, refused)?;
    let mut ids = std::collections::BTreeSet::new();
    let repeated: Vec<RefusalDiagnostic> = added
        .artifacts()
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
    Ok((request, added))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Difference {
    added: Vec<PlannedArtifact>,
    changed: Vec<PlannedArtifact>,
    same: Vec<String>,
}

pub(crate) fn difference(
    tenant: &[ArtifactEnvelope],
    retained: &[ArtifactEnvelope],
) -> Result<Difference, Refusal> {
    let by_id: BTreeMap<&str, &ArtifactEnvelope> = retained
        .iter()
        .map(|artifact| (artifact.artifact_id.as_str(), artifact))
        .collect();
    let (mut added, mut changed, mut same) = (Vec::new(), Vec::new(), Vec::new());
    for artifact in tenant {
        match by_id.get(artifact.artifact_id.as_str()) {
            None => added.push(planned(artifact, None)),
            Some(active)
                if (*active == artifact
                    && kernel_set::json_decode::artifact_fast_canonical_state(artifact)
                        .direct_canonical)
                    || canonical(active)? == canonical(artifact)? =>
            {
                same.push(artifact.artifact_id.clone());
            }
            Some(active) => changed.push(planned(artifact, Some(active))),
        }
    }
    Ok(Difference {
        added,
        changed,
        same,
    })
}

pub(crate) fn already_installed<E: SqlEngine>(
    host: &DevHost<E>,
    body: &str,
) -> Result<bool, Refusal> {
    let (_request, submitted) = submission(host.scope(), body)?;
    let active = active_set(host)?;
    let retained = kernel_set::retained_artifacts(&active.canonical_set).map_err(Refusal::host)?;
    let found = difference(submitted.artifacts(), &retained)?;
    Ok(found.added.is_empty() && found.changed.is_empty())
}

pub(crate) fn admit_installed<E: SqlEngine>(
    host: &DevHost<E>,
    turn: &Turn<'_>,
) -> Result<Option<AdmittedSet>, Refusal> {
    let active = active_set(host)?;
    let base = kernel_set::base_ids(active.admission_receipt.as_deref()).map_err(Refusal::host)?;
    let mut own = kernel_set::retained_artifacts(&active.canonical_set).map_err(Refusal::host)?;
    own.retain(|artifact| !base.contains(&artifact.artifact_id));
    if own.is_empty() {
        return Ok(None);
    }
    kernel_set::admit_over(
        turn,
        &active.canonical_set,
        active.admission_receipt.as_deref(),
        &own,
    )
    .map(Some)
    .map_err(|refusal| not_admitted(refusal, &own))
}

pub(crate) fn base_findings<E: SqlEngine>(
    host: &DevHost<E>,
    turn: &Turn<'_>,
) -> Result<Vec<norn_checker::Diagnostic>, Refusal> {
    let active = active_set(host)?;
    kernel_set::base_findings(
        turn,
        &active.canonical_set,
        active.admission_receipt.as_deref(),
    )
    .map_err(|refusal| not_admitted(refusal, &[]))
}

pub(crate) fn types_with_unapplied_laws<E: SqlEngine>(
    host: &DevHost<E>,
) -> Result<BTreeMap<String, Vec<String>>, Refusal> {
    let active = active_set(host)?;
    let installed = kernel_set::retained_artifacts(&active.canonical_set).map_err(Refusal::host)?;
    Ok(norn_checker::v2_ext::interfaces::affected_types(&installed))
}

pub(crate) fn authorize_write<E: SqlEngine>(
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

fn admission_diagnostics(accepted: &Accepted<'_>) -> Result<Vec<RefusalDiagnostic>, Refusal> {
    let mut diagnostics =
        crate::provision::placed(accepted.admission().diagnostics(), accepted.added());
    diagnostics.extend(accepted.advice().map_err(Refusal::host)?);
    Ok(diagnostics)
}

fn warning(code: &str, message: String) -> RefusalDiagnostic {
    RefusalDiagnostic {
        severity: "warning".to_owned(),
        span: None,
        ..RefusalDiagnostic::error(code, message, "")
    }
}

fn told_of(advice: &[RefusalDiagnostic]) -> Vec<&str> {
    advice.iter().map(|told| told.message.as_str()).collect()
}

type AccessAdvice = (Vec<RefusalDiagnostic>, (BTreeSet<String>, bool, bool));

fn access_advice<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &ActionCell<E>,
    (candidate, saved): (&Model, &SavedCallers),
    mode: Mode,
) -> Result<AccessAdvice, Refusal> {
    const NAMED: usize = 50;
    let mut losing = match mode {
        Mode::Review => host.losing_access(cell, candidate, saved)?,
        Mode::Plan | Mode::Apply { .. } => host.admit_declaration(cell, candidate, saved)?,
    };
    let bound = (losing.every.clone(), losing.owners_stay, losing.cut_short);
    if !losing.named {
        losing = crate::host::Losing::default();
    }
    let mut found = Vec::new();
    if candidate.membership() != cell.owner().model().membership() {
        let rest = if losing.cut_short {
            ". Not every saved action call could be read, so callers may be missing"
        } else {
            ""
        };
        found.push(warning(
            codes::ACCESS_CHANGED,
            format!("this changes the declaration of who may use this workspace. A plan names the callers it knows who would lose access, if you may audit this workspace and read every record the installed declaration uses{rest}"),
        ));
    }
    let callers: Vec<&String> = losing
        .every
        .iter()
        .filter(|id| Some(*id) != losing.caller.as_ref())
        .collect();
    let named: Vec<&str> = callers.iter().take(NAMED).map(|id| id.as_str()).collect();
    let more = match callers.len().saturating_sub(named.len()) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let until_the_first = if losing.owners_stay {
        ", except for callers with the owner role: they get in until the first record of this type is saved"
    } else {
        ""
    };
    if !named.is_empty() {
        found.push(warning(
            codes::ACCESS_ENDS,
            format!(
                "these callers have used this workspace and have no record in force: {}{more}. Their access ends when this is installed{until_the_first}. A service account also gets in through the person its key names as responsible, which isn't known here. Callers who only read aren't listed",
                named.join(", ")
            ),
        ));
    }
    Ok((found, bound))
}

type Reasons<'a, T> = BTreeMap<&'a str, BTreeSet<T>>;

#[derive(Default)]
struct ReachedType<'a> {
    copied: Reasons<'a, String>,
    allowed: Reasons<'a, &'a str>,
}

fn grouped<T: Ord + AsRef<str>>(fields: &Reasons<'_, T>) -> Vec<(String, String)> {
    let mut groups: BTreeMap<&BTreeSet<T>, Vec<&str>> = BTreeMap::new();
    for (field, reasons) in fields {
        groups.entry(reasons).or_default().push(field);
    }
    groups
        .into_iter()
        .map(|(reasons, fields)| {
            let reasons: Vec<&str> = reasons.iter().map(AsRef::as_ref).collect();
            (fields.join(", "), reasons.join(", "))
        })
        .collect()
}

impl ReachedType<'_> {
    fn told(&self, object_type: &str) -> String {
        let copied: Vec<String> = grouped(&self.copied)
            .into_iter()
            .map(|(fields, sources)| format!("{fields} from {sources}"))
            .collect();
        let allowed: Vec<String> = grouped(&self.allowed)
            .into_iter()
            .map(|(fields, markings)| format!("{fields} ({markings})"))
            .collect();
        let mut told = Vec::new();
        if !copied.is_empty() {
            told.push(format!(
                "{object_type} may hold values copied from, calculated from or compared with values this marks: {}. State the marking on these fields too if they need it",
                copied.join("; ")
            ));
        }
        if !allowed.is_empty() {
            let these = if told.is_empty() {
                format!("{object_type}: these")
            } else {
                "These".to_owned()
            };
            told.push(format!(
                "{these} fields were saved only if a rule on the marked values allowed it, so they can still tell something about them: {}",
                allowed.join("; ")
            ));
        }
        told.join(". ")
    }
}

fn field_of(place: &MarkedPlace) -> &str {
    place.property.as_deref().unwrap_or("the whole record")
}

const MOST_RANGES_TOLD: usize = 20;

fn version_ranges(versions: &BTreeSet<u64>) -> Vec<(u64, u64)> {
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    for version in versions {
        match ranges.last_mut() {
            Some((_, last)) if last.checked_add(1) == Some(*version) => *last = *version,
            _ => ranges.push((*version, *version)),
        }
    }
    ranges
}

fn told_versions(versions: &BTreeSet<u64>) -> Vec<String> {
    let ranges = version_ranges(versions);
    let mut told: Vec<String> = ranges
        .iter()
        .take(MOST_RANGES_TOLD)
        .map(|(first, last)| {
            if first == last {
                format!("definitions version {first}")
            } else {
                format!("definitions versions {first} to {last}")
            }
        })
        .collect();
    if let Some((next, _)) = ranges.get(MOST_RANGES_TOLD) {
        let more = versions.range(*next..).count();
        let versions = if more == 1 { "version" } else { "versions" };
        told.push(format!("{more} more definitions {versions}"));
    }
    told
}

fn copy_advice(copied: &norn_cell::CopiedMarkings) -> Vec<RefusalDiagnostic> {
    let mut types: BTreeMap<&str, ReachedType<'_>> = BTreeMap::new();
    let mut named = BTreeSet::new();
    for found in &copied.fields.copied {
        named.insert((&found.to, &found.marking));
        let reached = types.entry(&found.to.object_type).or_default();
        let sources = reached.copied.entry(field_of(&found.to)).or_default();
        sources.insert(format!("{} ({})", found.from, found.marking.as_str()));
    }
    for found in &copied.fields.allowed {
        if named.contains(&(&found.to, &found.marking)) {
            continue;
        }
        let reached = types.entry(&found.to.object_type).or_default();
        let markings = reached.allowed.entry(field_of(&found.to)).or_default();
        markings.insert(found.marking.as_str());
    }
    let versions = told_versions(&copied.unread_versions);
    let origin = copied
        .unread_origin
        .then(|| "the definitions the cell was created with".to_owned());
    let unread: Vec<String> = copied
        .unread
        .iter()
        .cloned()
        .chain(versions)
        .chain(origin)
        .collect();
    let mut told: Vec<String> = types
        .iter()
        .map(|(object_type, reached)| reached.told(object_type))
        .collect();
    if !told.is_empty() {
        told.push(
            "the list of fields that may hold or tell something about the values this marks comes from the actions installed now and earlier. It names fields only. It leaves out fields that a rule only read, conditions that only decided whether an action could run, and copies that a person typed, unless a rule compared them with a saved value, and copies that a connector made or that were written without an action"
                .to_owned(),
        );
    }
    if !unread.is_empty() {
        told.push(format!(
            "these could not be checked for copies of the values this marks: {}",
            unread.join(", ")
        ));
    }
    told.into_iter()
        .map(|message| warning(codes::MARKING_ON_COPIED_VALUES, message))
        .collect()
}

fn walked_flows<E: SqlEngine>(
    host: &DevHost<E>,
    active: u64,
    without_markings: &[u64],
) -> Result<norn_cell::FlowWalk, Refusal> {
    let walk = host.cell()?.owner().flow_walk(active);
    let mut walk = walk.map_err(preflight_refusal)?;
    while let Some(version) = walk.next_version() {
        host.let_waiting_requests_in();
        let with_markings = without_markings.contains(&version);
        let found = host.cell()?.owner().earlier_set(version, with_markings);
        walk.add(version, found);
    }
    Ok(walk)
}

fn copied_values<E: SqlEngine>(
    host: &DevHost<E>,
    active: &InstalledDefinitionSet,
    walked: Option<norn_cell::FlowWalk>,
    (candidate, marked): (&Model, &norn_cell::NewlyMarked),
) -> Result<norn_cell::CopiedMarkings, Refusal> {
    let walk = match walked {
        Some(walk) => walk,
        None => walked_flows(host, active.version, &[])?,
    };
    let copied = walk.answer(candidate, marked).map_err(preflight_refusal)?;
    let cell = host.cell()?;
    let store = cell.owner();
    store
        .check_active(active.version, active.commit_seq)
        .and_then(|()| store.keep_flows(walk))
        .map_err(preflight_refusal)?;
    Ok(copied)
}

fn marking_advice(changes: &norn_cell::MarkingChanges) -> Vec<RefusalDiagnostic> {
    let mut found = Vec::new();
    if !changes.marked_after_saving.is_empty() {
        let types: Vec<&str> = changes
            .marked_after_saving
            .iter()
            .map(String::as_str)
            .collect();
        found.push(warning(
            codes::MARKING_ON_SAVED_RECORDS,
            format!(
                "this adds a marking to types that already have records: {}. The marking also applies to those records. From this change on, releases that read a storage version below {} refuse to open this cell or restore a later backup of it. Make a backup first if you may need to go back",
                types.join(", "),
                norn_cell::engine_release::JOINED_MARKINGS_VERSION
            ),
        ));
    }
    if !changes.marked_after_linking.is_empty() {
        let types: Vec<&str> = changes
            .marked_after_linking
            .iter()
            .map(String::as_str)
            .collect();
        found.push(warning(
            codes::MARKING_ON_LINKED_RECORDS,
            format!(
                "this marks types as a whole that already have links: {}. Saved links stay, but an action that makes or changes a link from or to these records can be refused. If they still need new links, mark only the fields that need it",
                types.join(", ")
            ),
        ));
    }
    found.extend(changes.dropped.iter().map(|dropped| {
        let place = dropped.property.as_ref().map_or_else(
            || dropped.object_type.clone(),
            |property| format!("{}.{property}", dropped.object_type),
        );
        warning(
            codes::MARKING_DROPPED,
            format!(
                "{place} no longer carries the marking {}. It came only from a part of a norn.v2 form that could not be read, or no definition declares it. If a marking belongs there, state it before you install this. Records saved while it applied keep it, older ones lose it",
                dropped.marking
            ),
        )
    }));
    found
}

struct LawApproval {
    actor: String,
    ids: BTreeSet<String>,
}

impl LawApproval {
    fn authorize<E: SqlEngine>(
        host: &DevHost<E>,
        actor: Option<&str>,
        changes: &[String],
    ) -> Result<Option<Self>, Refusal> {
        if changes.is_empty() {
            return Ok(None);
        }
        let principal = actor
            .and_then(|id| host.authorizer.verified_principal(id))
            .ok_or_else(read_denied)?;
        let caller = crate::policy::current_actor(&principal.subject).ok_or_else(read_denied)?;
        if !caller.verified || caller.is_legacy_static_key() || !caller.has_any(&["admin", "owner"])
        {
            return Err(read_denied());
        }
        let ids: BTreeSet<_> = changes.iter().cloned().collect();
        if ids.len() != changes.len() || ids.iter().any(|id| id.trim().is_empty()) {
            return Err(Refusal::invalid(
                "approvedLawChanges requires distinct nonempty law IDs",
            ));
        }
        Ok(Some(Self {
            actor: principal.subject,
            ids,
        }))
    }
}

fn candidate<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    body: &str,
    mode: review::Mode,
    now_ms: u64,
    turn: &Turn<'_>,
) -> Result<(Candidate, review::Guard), Refusal> {
    let (request, added) = submission(host.scope(), body)?;
    let approval = LawApproval::authorize(host, actor, &request.approved_law_changes)?;
    let active = Arc::new(active_set(host)?);
    let accepted = host
        .accepted_sets
        .admit(turn, &active, &added)
        .map_err(|refusal| not_admitted(refusal, added.artifacts()))?;
    let as_of = request
        .impact_context
        .as_ref()
        .map(|_| now_ms.max(active.installed_at.saturating_add(1)));
    let dates = as_of
        .map(|at| accepted.law_dates(at))
        .transpose()?
        .unwrap_or_default();
    let guard = review::Guard::capture(
        host,
        actor,
        &request,
        &active,
        (accepted.admission().receipt_sha256(), &dates),
        mode,
    )?;
    let mut prepared = prepare_change(host, active, &accepted, mode, as_of, approval.as_ref())
        .map_err(|error| guard.disclose(error))?;
    if let Some(snapshot) = &guard.snapshot {
        let current = review::Guard::capture(
            host,
            actor,
            &request,
            &prepared.active,
            (&prepared.plan.receipt_sha256, &dates),
            mode,
        )?;
        if current.snapshot.as_ref() != Some(snapshot) {
            return Err(stale_snapshot());
        }
        prepared.plan.checked_objects = None;
        prepared.plan.impact_snapshot = Some(snapshot.handle().to_owned());
    }
    Ok((prepared, guard))
}

fn prepare_change<E: SqlEngine>(
    host: &DevHost<E>,
    active: Arc<InstalledDefinitionSet>,
    accepted: &Accepted<'_>,
    mode: Mode,
    as_of: Option<u64>,
    approval: Option<&LawApproval>,
) -> Result<Candidate, Refusal> {
    let admission = accepted.admission();
    host.check_pack_seal(&active, admission.canonical_set())?;
    let Difference {
        added,
        changed,
        same,
    } = accepted.difference()?;
    let mut diagnostics = if mode.advisory() {
        admission_diagnostics(accepted)?
    } else {
        Vec::new()
    };
    let mut input =
        crate::provision::install_input(admission, active.installed_at.saturating_add(1));
    if let Some(at) = as_of {
        input.installed_at = at;
    }
    let mut impact = String::new();
    let served = served_ahead(host, accepted)?;
    let walked = read_earlier_definitions(host, served.as_ref(), active.version)?;
    let (
        model,
        unchanged,
        new_object_types,
        next_version,
        checked_objects,
        disclosure_catalog,
        marked,
        members,
    ) = {
        let (cell, saved) = host.cell_with_callers(served.as_ref(), CALLS_A_TURN)?;
        let store = cell.owner();
        store
            .check_active(active.version, active.commit_seq)
            .map_err(preflight_refusal)?;
        let disclosure_catalog =
            disclosure::disclosure_catalog(store, &host.scope().as_scope_ref(), accepted, &same)?;
        kernel_set::check_retained_disclosure(store, disclosure_catalog.as_ref())?;
        let serving = serves_actions(store.model());
        let model = accepted
            .served(serving)
            .map_err(|refusal| unservable(refusal.explanation))?;
        let unchanged = input.canonical_set == active.canonical_set
            && !kernel_set::gains_function_commands(serving, &model);
        let (next_version, checked) = if unchanged {
            (active.version, 0)
        } else {
            preflight_version(store, &model, &input, active.version)?
        };
        let marked = if unchanged {
            None
        } else {
            let changes = store.marking_changes(&model).map_err(preflight_refusal)?;
            let marking = marking_advice(&changes);
            let (access, losing) = access_advice(host, &cell, (&model, &saved), mode)?;
            impact = norn_ir::canonical::domain_hash_hex(IMPACT, &(losing, told_of(&marking)))
                .map_err(Refusal::host)?;
            diagnostics.extend(marking);
            diagnostics.extend(access);
            store
                .newly_marked(&model, &changes.marked_after_saving)
                .map_err(preflight_refusal)?
        };
        let new_object_types = unserved_object_types(store.model(), &model);
        (
            model,
            unchanged,
            new_object_types,
            next_version,
            checked,
            disclosure_catalog,
            marked,
            saved.members,
        )
    };
    check_upgrade(accepted, approval)?;
    if let Some(marked) = &marked {
        let copied = copied_values(host, &active, walked, (&model, marked))?;
        let copies = copy_advice(&copied);
        impact = norn_ir::canonical::domain_hash_hex(IMPACT, &(impact, told_of(&copies)))
            .map_err(Refusal::host)?;
        diagnostics.extend(copies);
    }
    if let Some(approval) = approval {
        input.diff = serde_json::json!({
            "approvedLawChanges": approval.ids,
            "approvedBy": approval.actor,
            "previousReceiptSha256": active.receipt_sha256,
        });
    }
    Ok(Candidate {
        disclosure_catalog,
        plan: DefinitionsPlan {
            base_version: active.version,
            next_version,
            unchanged,
            added,
            changed,
            same,
            new_object_types,
            checked_objects: Some(checked_objects),
            impact_snapshot: None,
            diagnostics,
            receipt_sha256: input.receipt_sha256.clone(),
        },
        input,
        model,
        active,
        members,
        impact,
    })
}

fn served_ahead<E: SqlEngine>(
    host: &DevHost<E>,
    accepted: &Accepted<'_>,
) -> Result<Option<Model>, Refusal> {
    let serving = serves_actions(host.cell()?.owner().model());
    Ok(accepted.served(serving).ok())
}

fn read_earlier_definitions<E: SqlEngine>(
    host: &DevHost<E>,
    candidate: Option<&Model>,
    active: u64,
) -> Result<Option<norn_cell::FlowWalk>, Refusal> {
    let Some(candidate) = candidate else {
        return Ok(None);
    };
    let mut goal = None;
    loop {
        let more = host.cell()?.owner().read_saves_ahead(candidate, goal);
        let Ok(Some(more)) = more else {
            break;
        };
        goal = Some(more);
        host.let_waiting_requests_in();
    }
    let unread = host.cell()?.owner().unread_definitions(candidate);
    let unread = unread.unwrap_or_default();
    let mut walked = None;
    if !unread.is_empty() {
        let marks = host.cell()?.owner().marks_saved_values(candidate);
        if marks.is_ok_and(|marks| marks) {
            walked = Some(walked_flows(host, active, &unread)?);
        }
    }
    let unread = host.cell()?.owner().unread_definitions(candidate);
    for version in unread.unwrap_or_default() {
        host.let_waiting_requests_in();
        let read = host.cell()?.owner().read_definitions_ahead(version);
        if !read.is_ok_and(|more| more) {
            break;
        }
    }
    Ok(walked)
}

fn active_set<E: SqlEngine>(host: &DevHost<E>) -> Result<InstalledDefinitionSet, Refusal> {
    host.active_definitions()?.ok_or_else(|| {
        conflict(
            codes::NOT_INSTALLED,
            "the cell has no definitions to change",
            "provision the cell with POST /v1/cell:provision first".to_owned(),
        )
    })
}

fn not_admitted(refusal: KernelRefusal, tenant: &[ArtifactEnvelope]) -> Refusal {
    match refusal {
        KernelRefusal::Refused(findings) => refused(crate::provision::placed(&findings, tenant)),
        KernelRefusal::Invalid(detail) => unservable(detail),
        KernelRefusal::TooLarge(limit) => set_too_large(limit),
    }
}

fn check_upgrade(accepted: &Accepted<'_>, approval: Option<&LawApproval>) -> Result<(), Refusal> {
    let empty = BTreeSet::new();
    let upgrade = accepted
        .upgrade(approval.map_or(&empty, |approved| &approved.ids))
        .map_err(Refusal::host)?;
    if upgrade.is_empty() {
        Ok(())
    } else {
        Err(refused(crate::provision::placed(
            &upgrade,
            accepted.added(),
        )))
    }
}

fn preflight_version<E: SqlEngine>(
    store: &norn_cell::HostStore<E>,
    model: &Model,
    input: &InstalledDefinitionInput,
    active_version: u64,
) -> Result<(u64, u64), Refusal> {
    let version = store
        .check_definitions(model, input, Some(active_version))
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

#[doc = " `POST /v1/cell/definitions:plan`: what applying the submission over the"]
#[doc = " active definitions would change. Never writes."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " The opaque 403; 400 for a body that is not a change or names a reserved"]
#[doc = " or repeated artifact; 413 over the bound, or `defs.set_too_large` when the"]
#[doc = " installed definitions together would be too large; 422 `defs.refused` with the"]
#[doc = " checker's findings; 409 `defs.live_data_refused`, `defs.migration_refused`,"]
#[doc = " or `defs.not_installed`; 503 `defs.busy`, retryable, while another change"]
#[doc = " of definitions is being checked."]
#[utoipa::path(post, path = "/v1/cell/definitions:plan", operation_id = "plan_cell_definitions", params(ScopeQuery), request_body = DefinitionsChangeRequest, responses((status = 200, description = "What applying the submission would change.", body = DefinitionsPlan), (status = 400, description = "The request was refused as invalid, or names an artifact in a reserved namespace.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 409, description = "The request was refused: stored objects break the candidate laws (`defs.live_data_refused`), the live data cannot be migrated, or the cell has no definitions.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound, or the installed definitions together would be too large (`defs.set_too_large`).", body = Refusal), (status = 422, description = "The request was refused (`defs.refused`): the definitions are not admissible over the active set.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (`defs.busy`, retryable): a change of definitions is still being checked; nothing was changed.", body = Refusal)))]
pub(crate) fn plan_definitions<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    body: &str,
    now_ms: u64,
    turn: &Turn<'_>,
) -> Result<DefinitionsPlan, Refusal> {
    authorize_write(host, scope, actor)?;
    let (candidate, _guard) = candidate(host, actor, body, review::Mode::Plan, now_ms, turn)?;
    Ok(candidate.plan)
}

pub(crate) fn review_definitions<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    (body, mode): (&str, Mode),
    now_ms: u64,
    turn: &Turn<'_>,
) -> Result<(DefinitionsPlan, String, String), Refusal> {
    authorize_write(host, scope, actor)?;
    let (candidate, _guard) = candidate(host, actor, body, mode, now_ms, turn)?;
    Ok((
        candidate.plan,
        candidate.input.canonical_set,
        candidate.impact,
    ))
}

pub(crate) fn check_change<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    body: &str,
    now_ms: u64,
    turn: &Turn<'_>,
) -> Result<CheckedChange, Refusal> {
    authorize_write(host, scope, actor)?;
    let (candidate, guard) = candidate(
        host,
        actor,
        body,
        review::Mode::Apply {
            include_advisory: true,
        },
        now_ms,
        turn,
    )?;
    let expected = guard.expected_version.ok_or_else(|| {
        guard.disclose(Refusal::invalid(
            "an apply names the expectedVersion its plan was made against",
        ))
    })?;
    if expected != candidate.active.version {
        return Err(
            guard.disclose(preflight_refusal(CellError::DefinitionVersionConflict {
                expected: Some(expected),
                actual: Some(candidate.active.version),
            })),
        );
    }
    Ok(CheckedChange { candidate, guard })
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum InstallFor<'a> {
    Itself,
    Change(&'a str),
    Rebase(&'a norn_cell::fork_rebase::Rebase),
}

impl<'a> InstallFor<'a> {
    const fn change(self) -> Option<&'a str> {
        match self {
            Self::Change(operation) => Some(operation),
            Self::Itself | Self::Rebase(_) => None,
        }
    }

    const fn rebase(self) -> Option<&'a norn_cell::fork_rebase::Rebase> {
        match self {
            Self::Rebase(rebase) => Some(rebase),
            Self::Itself | Self::Change(_) => None,
        }
    }
}

#[doc = " `POST /v1/cell/definitions:apply`: install the submission over the active"]
#[doc = " definitions as the next version, compare-and-set on `expectedVersion`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " As [`plan_definitions`]; 400 without `expectedVersion`; 409 `defs.stale`"]
#[doc = " when the active version is no longer the planned one."]
#[utoipa::path(post, path = "/v1/cell/definitions:apply", operation_id = "apply_cell_definitions", params(ScopeQuery), request_body = crate::definition_changes::DefinitionsApplyRequest, responses((status = 200, description = "The definitions were installed, or already are the active set. A body of only `operation` installs that proposed change and answers with `DefinitionsChangeState`.", body = crate::definition_changes::DefinitionsApplyAnswer), (status = 400, description = "The request was refused as invalid: no `expectedVersion`, a reserved or repeated artifact.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 409, description = "The request was refused: the definitions changed since the plan (`defs.stale`), stored objects break the candidate laws (`defs.live_data_refused`), or the live data cannot be migrated.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound, or the installed definitions together would be too large (`defs.set_too_large`).", body = Refusal), (status = 422, description = "The request was refused (`defs.refused`): the definitions are not admissible over the active set.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (`defs.busy`, retryable): a change of definitions is still being checked; nothing was changed.", body = Refusal)))]
pub(crate) fn apply_definitions<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    checked: CheckedChange,
    (now_ms, asked_for): (u64, InstallFor<'_>),
) -> Result<DefinitionsApplied, Refusal> {
    authorize_write(host, scope, actor)?;
    let CheckedChange { candidate, guard } = checked;
    let Candidate {
        active,
        mut plan,
        mut input,
        model,
        disclosure_catalog,
        members,
        impact,
    } = candidate;
    input.installed_at = now_ms.max(active.installed_at.saturating_add(1));
    guard.check_dates(&input.canonical_set, input.installed_at)?;
    let change = DefinitionInstall {
        model: &model,
        input,
        disclosure_catalog: disclosure_catalog.as_ref(),
        snapshot: guard.snapshot.as_ref(),
        members,
        by: actor.map(|subject| norn_cell::promotion::Installer {
            person: crate::policy::current_actor(subject).map_or_else(
                || subject.to_owned(),
                |actor| crate::definition_changes::person(&actor),
            ),
            operation: asked_for.change().map(str::to_owned),
            approver_has_access: false,
            impact,
            rebase: asked_for.rebase().cloned(),
        }),
    };
    let installed = change
        .install_if_changed(host, &active, plan.unchanged)
        .map_err(|error| guard.disclose(error))?;
    let Some(installed) = installed else {
        return Ok(DefinitionsApplied {
            outcome: ApplyOutcome::Unchanged,
            definitions_version: active.version,
            previous_version: active.version,
            receipt_sha256: active.receipt_sha256.clone(),
            commit_seq: active.commit_seq,
            plan,
        });
    };
    if let Some(checked) = &mut plan.checked_objects {
        *checked = host.cell()?.owner().live_law_checked();
    }
    Ok(DefinitionsApplied {
        outcome: ApplyOutcome::Installed,
        definitions_version: installed.version,
        previous_version: active.version,
        receipt_sha256: installed.receipt_sha256,
        commit_seq: installed.commit_seq,
        plan,
    })
}

pub(crate) struct CheckedChange {
    candidate: Candidate,
    guard: review::Guard,
}

impl CheckedChange {
    pub(crate) fn compiled(&self) -> Option<Arc<CompiledPack>> {
        let Candidate {
            input, model, plan, ..
        } = &self.candidate;
        if plan.unchanged {
            return None;
        }
        let sources = crate::pack_registry::PackSources::from(input);
        if let Some(pack) = global_pack_registry().matching(sources, model) {
            return Some(pack);
        }
        let artifacts = kernel_set::retained_artifacts(&input.canonical_set).ok()?;
        let compiled = global_pack_registry().prepare(sources, model, &artifacts);
        Some(Arc::new(compiled))
    }
}

struct DefinitionInstall<'a> {
    model: &'a Model,
    input: InstalledDefinitionInput,
    disclosure_catalog: Option<&'a norn_checker::EffectiveCatalog>,
    snapshot: Option<&'a norn_cell::store::DefinitionSnapshot>,
    members: Members,
    by: Option<norn_cell::promotion::Installer>,
}

impl DefinitionInstall<'_> {
    fn install_if_changed<E: SqlEngine>(
        self,
        host: &DevHost<E>,
        active: &InstalledDefinitionSet,
        unchanged: bool,
    ) -> Result<Option<InstalledDefinitionSet>, Refusal> {
        let still_active = |store: &norn_cell::HostStore<E>| {
            store
                .check_active(active.version, active.commit_seq)
                .map_err(preflight_refusal)
        };
        if unchanged {
            let cell = host.cell()?;
            still_active(cell.owner())?;
            if let Some(snapshot) = self.snapshot
                && !cell
                    .owner()
                    .snapshot_holds(snapshot)
                    .map_err(Refusal::from_compute)?
            {
                return Err(stale_snapshot());
            }
            return Ok(None);
        }
        host.install_reopened_definitions(
            self.model.clone(),
            self.input,
            active.version,
            |store| {
                still_active(store)?;
                kernel_set::check_retained_disclosure(store, self.disclosure_catalog)
            },
            (self.snapshot, self.members, self.by),
        )
        .map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::{ArtifactEnvelope, check_body_size};
    use crate::kernel_set::installed_advice;
    use crate::route_table::DEFINITION_CHANGE_MAX_BODY_BYTES;
    use http::StatusCode;
    use serde_json::json;

    #[test]
    fn incremental_plan_distinguishes_installed_tenant_objects_from_the_receipted_base() {
        let make = |name: &str, waivers: serde_json::Value| -> ArtifactEnvelope {
            serde_json::from_value(json!({
                "irVersion":"0.1","artifactId":format!("demo.{name}.entity"),"kind":"entity","name":name,"namespace":"demo",
                "scope":{"orgId":"org_demo","environmentId":"dev"},"version":"1.0.0","lifecycle":"draft",
                "provenance":{"source":"authoring_sdk"},"dependencies":[],
                "payload":{"entityVersion":"2.0","objectType":{"name":format!("demo.{name}"),"distinctFrom":waivers,
                    "properties":[{"id":"a","type":{"kind":"text"}},{"id":"b","type":{"kind":"text"}},{"id":"c","type":{"kind":"text"}}]
                }}
            })).expect("entity")
        };
        let prior = make(
            "Prior",
            json!([{"target":"demo.New","reason":"Independently governed"}]),
        );
        let submitted = make("New", json!([]));
        let after = [prior, submitted];
        let admit = |base: serde_json::Value| {
            installed_advice(&after, &json!({"artifactSet":{"base":base}}).to_string())
        };
        for invalid in [
            json!(null),
            json!([{}]),
            json!([{"artifactId":42}]),
            json!([{"artifactId":" "}]),
            json!([{"artifactId":"demo.Missing.entity"}]),
            json!([{"artifactId":"demo.Prior.entity"},{"artifactId":"demo.Prior.entity"}]),
        ] {
            assert!(admit(invalid).is_err());
        }
        let compare = |base| {
            admit(base)
                .expect("analyzable install")
                .into_iter()
                .filter_map(|row| row.witness)
                .find(|witness| witness["check"] == "nonTrivialDuplicates")
        };
        assert_eq!(compare(json!([])), None);
        let finding =
            compare(json!([{"artifactId":"demo.Prior.entity"}])).expect("cannot use base waiver");
        assert_eq!(finding["findings"][0]["kind"], "base_duplicate");
        assert_eq!(finding["findings"][0]["leftId"], "demo.New");
        assert_eq!(finding["findings"][0]["rightId"], "demo.Prior");
    }

    #[test]
    fn retained_concept_owner_blocks_a_second_definition_on_apply() -> Result<(), serde_json::Error>
    {
        use crate::change_lock::ChangeLock;
        use crate::kernel_set::{KernelRefusal, admit_over};
        let entity = |name: &str| {
            json!({
                "irVersion":"0.1","artifactId":format!("demo.{name}.entity"),"kind":"entity","name":name,"namespace":"demo",
                "scope":{},"version":"1.0.0","lifecycle":"draft","provenance":{"source":"authoring_sdk"},"dependencies":[],
                "payload":{"entityVersion":"2.0","objectType":{"name":format!("demo.{name}"),"conceptId":"canon.Party"}}
            })
        };
        let receipt =
            json!({"artifactSet":{"base":[{"artifactId":"demo.Party.entity"}]}}).to_string();
        let candidate: ArtifactEnvelope = serde_json::from_value(entity("Contact"))?;
        for scope in [json!({}), json!({"orgId":"org_demo","environmentId":"dev"})] {
            let mut party = entity("Party");
            party["scope"] = scope;
            let retained = json!([party]).to_string();
            assert!(matches!(
                admit_over(&ChangeLock::default().whenever_free(), &retained, Some(&receipt), std::slice::from_ref(&candidate)),
                Err(KernelRefusal::Refused(findings)) if findings.iter().any(|d| d.code == norn_checker::object_types::codes::CONCEPT_CONFLICT)
            ));
        }
        Ok(())
    }

    #[test]
    fn version_ranges_hold_each_version_once() {
        use super::{MOST_RANGES_TOLD, told_versions, version_ranges};
        use std::collections::BTreeSet;
        for chosen in 0_u32..256 {
            let versions: BTreeSet<u64> = (0_u32..8)
                .filter(|version| chosen.wrapping_shr(*version) & 1 == 1)
                .map(u64::from)
                .collect();
            let ranges = version_ranges(&versions);
            let held = ranges.iter().flat_map(|(first, last)| *first..=*last);
            assert!(held.eq(versions.iter().copied()), "{ranges:?}");
            let apart = ranges
                .windows(2)
                .all(|pair| pair[0].1.saturating_add(1) < pair[1].0);
            assert!(apart, "{ranges:?}");
            assert_eq!(told_versions(&versions).len(), ranges.len());
        }
        let most = MOST_RANGES_TOLD.saturating_add(3);
        let scattered: BTreeSet<u64> = (0..).step_by(2).take(most).collect();
        let told = told_versions(&scattered);
        let (last, shown) = told.split_last().expect("versions were told");
        assert_eq!(shown.len(), MOST_RANGES_TOLD);
        assert_eq!(last, "3 more definitions versions");
    }

    #[test]
    fn each_marking_of_a_field_is_in_one_of_the_two_lists() {
        use super::{ReachedType, copy_advice};
        use norn_checker::v2_ext::value_flows::{CopiedMarking, MarkedPlace};
        assert_eq!(ReachedType::default().told("demo.Count"), "");
        let markings = ["demo.first", "demo.second"];
        let choices: [&[&str]; 4] = [&[], &["demo.first"], &["demo.second"], &markings];
        let reached = |chosen: &[&str]| -> Vec<CopiedMarking> {
            chosen
                .iter()
                .map(|marking| CopiedMarking {
                    to: MarkedPlace::field("demo.Count", "status"),
                    from: MarkedPlace::field("demo.Stock", "held"),
                    marking: norn_ir::MarkingId((*marking).to_owned()),
                })
                .collect()
        };
        for copied in choices {
            for allowed in choices {
                let mut given = norn_cell::CopiedMarkings::default();
                given.fields.copied.extend(reached(copied));
                given.fields.allowed.extend(reached(allowed));
                let told = copy_advice(&given);
                let text = told.first().map_or("", |found| found.message.as_str());
                let (first, second) = text
                    .split_once("fields were saved only")
                    .unwrap_or((text, ""));
                for marking in markings {
                    let found = (first.contains(marking), second.contains(marking));
                    let is_copied = copied.contains(&marking);
                    let expected = (is_copied, !is_copied && allowed.contains(&marking));
                    assert_eq!(found, expected, "{marking}: {text}");
                }
            }
        }
    }

    #[test]
    fn retained_base_must_resolve_before_submission_can_replace_an_id() {
        use crate::change_lock::ChangeLock;
        use crate::kernel_set::{KernelRefusal, admit_over, base_ids, resolved_base_ids};
        let raw = json!({
            "irVersion":"0.1","artifactId":"demo.Prior.entity","kind":"entity","name":"Prior","namespace":"demo",
            "scope":{"orgId":"org_demo","environmentId":"dev"},"version":"1.0.0","lifecycle":"draft",
            "provenance":{"source":"authoring_sdk"},"dependencies":[],
            "payload":{"entityVersion":"2.0","objectType":{"name":"demo.Prior"}}
        });
        let prior: ArtifactEnvelope = serde_json::from_value(raw.clone()).expect("entity");
        let retained = json!([raw]).to_string();
        let receipt =
            json!({"artifactSet":{"base":[{"artifactId":"demo.Prior.entity"}]}}).to_string();
        let empty = json!({"artifactSet":{"base":[]}}).to_string();
        let copy = std::slice::from_ref(&prior);
        assert!(base_ids(Some("{}")).is_err());
        assert!(
            resolved_base_ids(&empty, copy)
                .expect("explicitly empty base")
                .is_empty()
        );
        assert!(
            resolved_base_ids(&receipt, copy)
                .expect("resolved base")
                .contains("demo.Prior.entity")
        );
        assert!(resolved_base_ids(&receipt, &[prior.clone(), prior.clone()]).is_err());
        for (set, record) in [
            (retained.as_str(), None),
            (&retained, Some("{}")),
            ("[]", Some(receipt.as_str())),
        ] {
            assert!(matches!(
                admit_over(&ChangeLock::default().whenever_free(), set, record, copy),
                Err(KernelRefusal::Invalid(_))
            ));
        }
    }

    #[test]
    fn plan_keeps_incomplete_analysis_and_unexplained_waivers_visible() {
        for errors in [json!([]), json!(["missing entity"])] {
            let report =
                json!({"checks":{"structural":{"status":"unavailable","decodeErrors":errors}}});
            let findings = crate::kernel_set::verification_advice(vec![report]);
            assert_eq!(findings.len(), 1);
            let advice = findings.first().and_then(|row| row.witness.as_ref());
            assert_eq!(
                advice
                    .and_then(|row| row.get("engine"))
                    .and_then(serde_json::Value::as_str),
                Some("structural")
            );
        }
        let cases = [
            json!({"waived":false}),
            json!({"waived":true}),
            json!({"waived":true,"waiverReason":"  "}),
            json!({"waived":true,"waiverReason":42}),
            json!({"waived":true,"waiverReason":"Separate retention boundary"}),
        ];
        let report = json!({"scope":{"orgId":"example"},"checks":{
            "anchoring":{"status":"unavailable","error":"missing entity","findings":[]},
            "structural":{"status":"complete","nonTrivialDuplicates":cases}
        }});
        let witnesses: Vec<_> = crate::kernel_set::verification_advice(vec![report])
            .into_iter()
            .filter_map(|row| row.witness)
            .collect();
        assert_eq!(witnesses.len(), 2);
        let ancestry = witnesses
            .iter()
            .find(|row| row["engine"] == "anchoring")
            .expect("anchoring warning");
        assert_eq!(ancestry["check"], "unavailable");
        let duplicates = witnesses
            .iter()
            .find(|row| row["engine"] == "structural")
            .expect("reuse warning");
        assert_eq!(
            duplicates["findings"].as_array().map(Vec::as_slice),
            cases.get(..4)
        );
    }

    #[test]
    fn definitions_change_body_bound_includes_the_limit_only() {
        let at_limit = "x".repeat(DEFINITION_CHANGE_MAX_BODY_BYTES);
        assert!(check_body_size(&at_limit).is_ok());

        let over_limit = "x".repeat(DEFINITION_CHANGE_MAX_BODY_BYTES + 1);
        assert_eq!(
            check_body_size(&over_limit)
                .err()
                .map(|refusal| refusal.status),
            Some(StatusCode::PAYLOAD_TOO_LARGE.as_u16())
        );
    }
}
