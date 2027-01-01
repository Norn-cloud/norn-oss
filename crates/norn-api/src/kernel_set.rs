use std::collections::BTreeSet;

use crate::change_lock::{ChangeLock, Turn};
use crate::refusal::RefusalDiagnostic;
use norn_cell::Model;
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_checker::{
    EntityArtifactSetContext, ReceiptSourceReader, check_artifact_set_with_receipt,
};
use norn_ir::{ArtifactEnvelope, ArtifactKind, EntityRoot, ResourceLimitProfile, RuntimeValue};
use serde::Deserialize as _;

mod accepted;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod listed_pairs;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod set_limit;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod setting_warnings;

#[cfg(test)]
pub(crate) use accepted::installed_advice;
pub(crate) use accepted::{Accepted, AcceptedSets, Submission};
use norn_checker::admission_analysis::lacks_waiver;
pub use norn_checker::admission_analysis::scope_reports;

#[doc = r"```compile_fail,E0616
fn overwrite(mut admitted: norn_api::kernel_set::AdmittedSet) {
    admitted.receipt.clear();
}
```"]
#[derive(Debug, Clone)]
pub struct AdmittedSet {
    admission: Admission,
    model: Model,
}

#[derive(Debug, Clone)]
pub struct Admission {
    diagnostics: Vec<norn_checker::Diagnostic>,
    canonical_set: String,
    receipt: String,
    receipt_sha256: String,
}

impl std::ops::Deref for AdmittedSet {
    type Target = Admission;

    fn deref(&self) -> &Admission {
        &self.admission
    }
}

impl AdmittedSet {
    #[must_use]
    pub const fn model(&self) -> &Model {
        &self.model
    }

    pub(crate) fn into_install(self, installed_at: u64) -> norn_cell::InstalledDefinitionInput {
        self.admission.into_install(installed_at)
    }
}

impl Admission {
    #[must_use]
    pub fn diagnostics(&self) -> &[norn_checker::Diagnostic] {
        &self.diagnostics
    }

    #[must_use]
    pub fn canonical_set(&self) -> &str {
        &self.canonical_set
    }

    #[must_use]
    pub fn receipt(&self) -> &str {
        &self.receipt
    }

    #[must_use]
    pub fn receipt_sha256(&self) -> &str {
        &self.receipt_sha256
    }

    fn into_install(self, installed_at: u64) -> norn_cell::InstalledDefinitionInput {
        norn_cell::InstalledDefinitionInput {
            canonical_set: self.canonical_set,
            registry: vec![],
            receipt_sha256: self.receipt_sha256,
            admission_receipt: Some(self.receipt),
            readmission: None,
            diff: serde_json::json!({}),
            installed_at,
            layout: None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum KernelRefusal {
    Refused(Vec<norn_checker::Diagnostic>),
    Invalid(String),
    TooLarge(usize),
}

fn invalid(context: &str) -> impl Fn(&dyn std::fmt::Display) -> KernelRefusal + '_ {
    move |error| KernelRefusal::Invalid(format!("{context}: {error}"))
}

#[must_use]
pub fn is_reserved(artifact_id: &str) -> bool {
    artifact_id.starts_with("core.") || artifact_id.starts_with("std.")
}

pub fn base_ids(receipt: Option<&str>) -> Result<BTreeSet<String>, String> {
    let Some(receipt) = receipt else {
        return Ok(BTreeSet::new());
    };
    let value: serde_json::Value =
        serde_json::from_str(receipt).map_err(|error| error.to_string())?;
    let entries = value
        .pointer("/artifactSet/base")
        .and_then(serde_json::Value::as_array)
        .ok_or("invalid admission receipt base")?;
    let mut ids = BTreeSet::new();
    for entry in entries {
        let id = entry
            .get("artifactId")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .ok_or("invalid admission receipt base artifact id")?;
        if !ids.insert(id.to_owned()) {
            return Err("duplicate admission receipt base artifact id".to_owned());
        }
    }
    Ok(ids)
}

pub(crate) fn resolved_base_ids(
    receipt: &str,
    artifacts: &[ArtifactEnvelope],
) -> Result<BTreeSet<String>, String> {
    let ids = base_ids(Some(receipt))?;
    let mut found = BTreeSet::new();
    for artifact in artifacts {
        let id = artifact.artifact_id.as_str();
        if ids.contains(id) && !found.insert(id) {
            return Err("base artifact appears twice in retained definitions".to_owned());
        }
    }
    if found.len() != ids.len() {
        return Err("admission receipt names an absent base artifact".to_owned());
    }
    Ok(ids)
}

pub fn admit_kernel_set(artifacts: &[ArtifactEnvelope]) -> Result<AdmittedSet, KernelRefusal> {
    admit_with(
        &ChangeLock::default().whenever_free(),
        artifacts,
        |_, artifact| is_reserved(&artifact.artifact_id),
    )
}

pub fn admit_kernel_set_with_base(
    artifacts: &[ArtifactEnvelope],
    base: &BTreeSet<String>,
) -> Result<AdmittedSet, KernelRefusal> {
    admit_with_base(&ChangeLock::default().whenever_free(), artifacts, base)
}

pub(crate) fn admit_with_base(
    turn: &Turn<'_>,
    artifacts: &[ArtifactEnvelope],
    base: &BTreeSet<String>,
) -> Result<AdmittedSet, KernelRefusal> {
    admit_with(turn, artifacts, |_, artifact| {
        base.contains(&artifact.artifact_id)
    })
}

pub fn reject_lossy_ir_numbers(raw_json: &str) -> Result<(), String> {
    fn check(value: &RuntimeValue) -> Result<(), String> {
        match value {
            RuntimeValue::Number(decimal) if !is_binary64_exact(*decimal) => Err(format!(
                "artifact JSON number {decimal} exceeds IEEE-754 binary64 IR precision; encode exact decimals as strings (e.g. initial.idDecimal)"
            )),
            RuntimeValue::Array(items) => {
                for item in items {
                    check(item)?;
                }
                Ok(())
            }
            RuntimeValue::Object(entries) => {
                for item in entries.values() {
                    check(item)?;
                }
                Ok(())
            }
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::String(_) => Ok(()),
        }
    }
    if let Ok(value) = RuntimeValue::from_json_text(raw_json) {
        check(&value)?;
    }
    Ok(())
}

pub fn admit_kernel_set_json(artifacts_json: &str) -> Result<AdmittedSet, KernelRefusal> {
    reject_lossy_ir_numbers(artifacts_json).map_err(KernelRefusal::Invalid)?;
    let RuntimeValue::Array(values) = RuntimeValue::from_json_text(artifacts_json)
        .map_err(|e| invalid("artifact set json")(&e))?
    else {
        return Err(KernelRefusal::Invalid(
            "artifact set json must be an array".to_owned(),
        ));
    };
    let artifacts: Vec<ArtifactEnvelope> = values
        .iter()
        .map(|rv| norn_ir::runtime::decode(rv).map_err(KernelRefusal::Invalid))
        .collect::<Result<_, _>>()?;
    admit_kernel_set(&artifacts)
}

fn encode_artifact_value(artifact: &ArtifactEnvelope) -> Result<RuntimeValue, KernelRefusal> {
    serde_json::to_string(artifact)
        .map_err(|e| invalid("artifact wire")(&e))
        .and_then(|wire| {
            RuntimeValue::from_json_text(&wire).map_err(|e| invalid("artifact value")(&e))
        })
}

pub(crate) fn admit_initial_base(
    turn: &Turn<'_>,
    artifacts: &[ArtifactEnvelope],
) -> Result<AdmittedSet, KernelRefusal> {
    if artifacts
        .iter()
        .any(|artifact| !is_reserved(&artifact.artifact_id))
    {
        let own = check_partition(turn, artifacts, Room::New, |_, artifact| {
            is_reserved(&artifact.artifact_id)
        })?;
        admitted(own)?;
    }
    admit_with(turn, artifacts, |_, _| true)
}

type CheckedValues = (norn_checker::receipt::CheckedArtifactSet, String);

fn admitted((checked, values): CheckedValues) -> Result<CheckedValues, KernelRefusal> {
    if checked.receipt.admitted {
        Ok((checked, values))
    } else {
        Err(KernelRefusal::Refused(checked.diagnostics))
    }
}

#[derive(Debug, Clone, Copy)]
enum Room<'a> {
    Any,
    New,
    Over(&'a [ArtifactEnvelope]),
}

fn fits(turn: &Turn<'_>, bytes: usize, room: Room<'_>) -> Result<(), KernelRefusal> {
    let limit = turn.set_bytes();
    let fits = bytes <= limit
        || match room {
            Room::Any => true,
            Room::New => false,
            Room::Over(installed) => bytes <= canonical_text(installed, |_, _, _| Ok(()))?.len(),
        };
    fits.then_some(()).ok_or(KernelRefusal::TooLarge(limit))
}

pub(crate) fn fits_with_base(
    turn: &Turn<'_>,
    base: &[ArtifactEnvelope],
    app: &[ArtifactEnvelope],
) -> Result<(), KernelRefusal> {
    let ids: BTreeSet<_> = base.iter().map(|own| &own.artifact_id).collect();
    let added = app.iter().filter(|own| !ids.contains(&own.artifact_id));
    let whole = canonical_text(base.iter().chain(added), |_, _, _| Ok(()))?;
    fits(turn, whole.len(), Room::New)
}

fn canonical_text<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
    mut each: impl FnMut(usize, &ArtifactEnvelope, &RuntimeValue) -> Result<(), KernelRefusal>,
) -> Result<String, KernelRefusal> {
    let mut canonical_set = String::from("[");
    for (index, artifact) in artifacts.into_iter().enumerate() {
        let value = encode_artifact_value(artifact)?;
        each(index, artifact, &value)?;
        if index > 0 {
            canonical_set.push(',');
        }
        let mut element = String::new();
        RuntimeValue::Array(vec![value])
            .write_canonical(&mut element)
            .map_err(|e| invalid("canonical set")(&e))?;
        canonical_set.push_str(
            element
                .strip_prefix('[')
                .and_then(|text| text.strip_suffix(']'))
                .ok_or_else(|| KernelRefusal::Invalid("canonical set element".to_owned()))?,
        );
    }
    canonical_set.push(']');
    Ok(canonical_set)
}

fn check_partition(
    turn: &Turn<'_>,
    artifacts: &[ArtifactEnvelope],
    room: Room<'_>,
    is_base: impl Fn(usize, &ArtifactEnvelope) -> bool,
) -> Result<CheckedValues, KernelRefusal> {
    let mut reader = ReceiptSourceReader::default();
    let canonical_set = canonical_text(artifacts, |index, artifact, value| {
        if is_base(index, artifact) {
            reader.push_base(value)
        } else {
            reader.push(value)
        }
        .map_err(|e| invalid("receipt sources")(&e))
    })?;
    fits(turn, canonical_set.len(), room)?;
    let sources = reader
        .finish()
        .map_err(|e| invalid("receipt sources")(&e))?;
    let checked = check_artifact_set_with_receipt(
        &sources,
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: sources.base(),
            tenant: None,
        },
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .map_err(|e| invalid("admission")(&e))?;
    Ok((checked, canonical_set))
}

fn admit_with(
    turn: &Turn<'_>,
    artifacts: &[ArtifactEnvelope],
    is_base: impl Fn(usize, &ArtifactEnvelope) -> bool,
) -> Result<AdmittedSet, KernelRefusal> {
    let checked = check_partition(turn, artifacts, Room::New, is_base)?;
    admitted_set(artifacts, checked)
}

fn admitted_set(
    artifacts: &[ArtifactEnvelope],
    checked: CheckedValues,
) -> Result<AdmittedSet, KernelRefusal> {
    let (checked, canonical_set) = admitted(checked)?;
    let model = kernel_model(artifacts)?;
    if let Some(reason) = access_conflict(&model, artifacts) {
        return Err(KernelRefusal::Invalid(reason));
    }
    check_principal_catalog(artifacts, &model)?;
    let receipt = checked
        .receipt
        .canonical_json()
        .map_err(|e| invalid("receipt")(&e))?;
    Ok(AdmittedSet {
        model,
        admission: Admission {
            diagnostics: checked.diagnostics,
            canonical_set,
            receipt_sha256: checked
                .receipt
                .content_sha256()
                .map_err(|e| invalid("receipt digest")(&e))?,
            receipt: String::from_utf8(receipt).map_err(|e| invalid("receipt")(&e))?,
        },
    })
}

fn held_together<'a>(
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
    kinds: &[ArtifactKind],
) -> Vec<&'a ArtifactEnvelope> {
    let named: BTreeSet<_> = artifacts.iter().map(|own| &own.artifact_id).collect();
    base.iter()
        .filter(|held| !named.contains(&held.artifact_id))
        .chain(artifacts)
        .filter(|artifact| kinds.contains(&artifact.kind()))
        .collect()
}

fn marking_views(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Vec<ArtifactEnvelope>> {
    let held = held_together(artifacts, base, MODEL_KINDS);
    let mut views: Vec<_> = project_views(artifacts, base, MODEL_KINDS).collect();
    for artifact in &held {
        let seen = views
            .iter()
            .flatten()
            .any(|seen| seen.artifact_id == artifact.artifact_id);
        if !seen {
            views.push(view_from(&held, &artifact.scope));
        }
    }
    views
}

fn view_from(held: &[&ArtifactEnvelope], scope: &norn_ir::ScopeRef) -> Vec<ArtifactEnvelope> {
    held.iter()
        .filter(|artifact| norn_checker::scope_conflict(scope, &artifact.scope).is_none())
        .map(|artifact| (*artifact).clone())
        .collect()
}

fn project_views<'a>(
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
    kinds: &'static [ArtifactKind],
) -> impl Iterator<Item = Vec<ArtifactEnvelope>> + 'a {
    let held = held_together(artifacts, base, kinds);
    let mut scopes: Vec<&norn_ir::ScopeRef> = Vec::new();
    for policy in &held {
        if policy.kind() == ArtifactKind::Policy && !scopes.contains(&&policy.scope) {
            scopes.push(&policy.scope);
        }
    }
    scopes.into_iter().map(move |scope| view_from(&held, scope))
}

#[must_use]
pub fn project_scope_conflicts(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> BTreeSet<String> {
    project_views(artifacts, base, &[ArtifactKind::Policy])
        .flat_map(|view| scope_conflicts(&view))
        .collect()
}

#[must_use]
pub fn project_subject_rules(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> BTreeSet<String> {
    project_views(artifacts, base, &[ArtifactKind::Policy])
        .flat_map(|view| crate::policy::subject_rules(&view))
        .collect()
}

const MODEL_KINDS: &[ArtifactKind] = &[
    ArtifactKind::Policy,
    ArtifactKind::Entity,
    ArtifactKind::Action,
    ArtifactKind::Law,
    ArtifactKind::Setting,
];

#[must_use]
pub fn project_unapplied_reads(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut found, mut unchecked) = (BTreeSet::new(), BTreeSet::new());
    for view in project_views(artifacts, base, MODEL_KINDS) {
        if !crate::policy::scopes_reads(&view) {
            continue;
        }
        match kernel_model(&view) {
            Ok(model) => found.extend(crate::policy::unapplied_reads(&model, &view)),
            Err(error) => {
                unchecked.insert(format!("{error:?}"));
            }
        }
    }
    (found, unchecked)
}

pub fn project_inherited_markings(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Result<BTreeSet<String>, String> {
    let mut found = BTreeSet::new();
    for view in marking_views(artifacts, base) {
        found.extend(crate::policy::inherited_markings(&view)?);
    }
    Ok(found)
}

pub fn project_marked_links(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Result<BTreeSet<String>, String> {
    let mut found = BTreeSet::new();
    for view in marking_views(artifacts, base) {
        found.extend(crate::policy::marked_links(&view)?);
    }
    Ok(found)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AccessFinding {
    UnusableGrant,
    ReadsEveryRecord,
    UncheckedLink,
}

pub fn project_access_report(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Result<BTreeSet<(AccessFinding, String)>, String> {
    let mut found = BTreeSet::new();
    for view in project_views(artifacts, base, MODEL_KINDS) {
        if !crate::policy::scopes_reads(&view) {
            continue;
        }
        let model = kernel_model(&view).map_err(|error| format!("{error:?}"))?;
        found.extend(crate::policy::access_report(&model, &view)?);
    }
    Ok(found)
}

pub(crate) fn access_conflict(model: &Model, artifacts: &[ArtifactEnvelope]) -> Option<String> {
    scope_conflicts(artifacts)
        .into_iter()
        .chain(crate::policy::unapplied_reads(model, artifacts))
        .next()
}

fn scope_conflicts(artifacts: &[ArtifactEnvelope]) -> Vec<String> {
    let policies: Vec<_> = artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Policy)
        .filter_map(|artifact| {
            let payload = artifact.payload.to_json_value();
            let Ok(norn_ir::access::PolicyRoot::Access(access)) = payload.decode() else {
                return None;
            };
            Some(access)
        })
        .collect();
    norn_ir::access_scope::scope_conflicts(&policies)
}

pub fn check_principal_catalog(
    artifacts: &[ArtifactEnvelope],
    model: &Model,
) -> Result<(), KernelRefusal> {
    fn payload<T: serde::de::DeserializeOwned>(artifact: &ArtifactEnvelope) -> Option<T> {
        serde_json::to_value(artifact.payload.to_json_value())
            .and_then(serde_json::from_value)
            .ok()
    }
    let mut policies = Vec::new();
    let mut declaring = None;
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Policy)
    {
        if let Some(norn_ir::access::PolicyRoot::Access(access)) = payload(artifact) {
            if declaring.is_none() && !access.principal_catalog.is_empty() {
                declaring = Some(artifact.artifact_id.clone());
            }
            policies.push(access);
        }
    }
    let Some(artifact_id) = declaring else {
        return Ok(());
    };
    let actions: Vec<norn_ir::ActionRoot> = artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Action)
        .filter_map(payload)
        .collect();
    let object_types: Vec<_> = model.object_types().cloned().collect();
    let interfaces: Vec<_> = model.interfaces().cloned().collect();
    norn_kernel::authz::admit_principal_catalog(&policies, &object_types, &interfaces, &actions)
        .map(|_catalog| ())
        .map_err(|error| {
            KernelRefusal::Refused(vec![norn_checker::Diagnostic {
                code: norn_checker::DiagnosticCode::new(
                    norn_checker::principal_inputs::codes::PRINCIPAL_CATALOG_CONFLICT,
                ),
                severity: norn_ir::DiagnosticSeverity::Error,
                message: format!(
                    "the principal catalog does not agree with the set's access rules: {error}"
                ),
                span: Some(norn_checker::Span::pointer("/payload/principalCatalog")),
                artifact_id: Some(artifact_id),
                remediation: norn_checker::RemediationHint::Suggested(
                    norn_ir::DiagnosticRemediation::FixDefinition,
                ),
                witness: None,
            }])
        })
}

pub fn kernel_model(artifacts: &[ArtifactEnvelope]) -> Result<Model, KernelRefusal> {
    let snapshot = kernel_snapshot(artifacts)?;
    let stated = StatedMarkings::of_artifacts(artifacts).map_err(|e| invalid("markings")(&e))?;
    Model::from_snapshot(&snapshot, &stated).map_err(|e| invalid("model")(&e))
}

fn kernel_snapshot(
    artifacts: &[ArtifactEnvelope],
) -> Result<ModelDefinitionSnapshot, KernelRefusal> {
    let scope_findings = norn_checker::entity_scopes::check_entity_reference_scopes_all(artifacts);
    if !scope_findings.is_empty() {
        return Err(KernelRefusal::Refused(scope_findings));
    }
    let (mut objects, mut interfaces, mut properties) = (Vec::new(), Vec::new(), Vec::new());
    let mut extensions = Vec::new();
    for artifact in artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
    {
        let payload = serde_json::to_value(artifact.payload.to_json_value())
            .map_err(|e| invalid(&artifact.artifact_id)(&e))?;
        let root =
            EntityRoot::deserialize(&payload).map_err(|e| invalid(&artifact.artifact_id)(&e))?;
        match root {
            EntityRoot::V2(root) => {
                objects.push(root.object_type);
            }
            EntityRoot::V2Interface(root) => interfaces.push(root.interface),
            EntityRoot::V2PropertyTypes(root) => properties.extend(root.property_types),
            EntityRoot::V2Markings(_) => {}
            EntityRoot::V2Extension(root) => extensions.push(root.object_type_extension),
        }
    }
    Model::apply_extensions(&mut objects, extensions).map_err(|e| invalid("extensions")(&e))?;
    Ok(ModelDefinitionSnapshot {
        object_types: objects,
        property_types: properties,
        interfaces,
        binding_indexes: Vec::new(),
        law_artifacts: artifacts
            .iter()
            .filter(|artifact| artifact.kind() == ArtifactKind::Law)
            .cloned()
            .collect(),
        setting_artifacts: artifacts
            .iter()
            .filter(|artifact| artifact.kind() == ArtifactKind::Setting)
            .cloned()
            .collect(),
        membership: norn_ir::MembershipRoot::declared_in(artifacts)
            .map_err(|(id, error)| invalid(&id)(&error))?
            .map(Box::new),
    })
}

pub fn serving_model(artifacts: &[ArtifactEnvelope]) -> Result<Model, String> {
    serving_model_keeping(artifacts, Serving::ACTIONS)
}

pub fn serving_model_keeping(
    artifacts: &[ArtifactEnvelope],
    kept: Serving,
) -> Result<Model, String> {
    prepare_action_model_keeping(&projected(artifacts)?, artifacts, kept)
        .map_err(|refusal| refusal.message)
}

fn projected(artifacts: &[ArtifactEnvelope]) -> Result<Model, String> {
    kernel_model(artifacts).map_err(|refusal| match refusal {
        KernelRefusal::Refused(findings) => findings
            .iter()
            .map(|f| format!("{}: {}", f.code, f.message))
            .collect::<Vec<_>>()
            .join("; "),
        KernelRefusal::Invalid(detail) => detail,
        KernelRefusal::TooLarge(limit) => crate::cell_definitions::set_limit(limit),
    })
}

pub fn serving_model_installed(
    artifacts: &[ArtifactEnvelope],
    model_hash: &str,
) -> Result<Model, String> {
    prepare_action_model_installed(&projected(artifacts)?, artifacts, model_hash)
        .map_err(|refusal| refusal.message)
}

#[must_use]
fn is_binary64_exact(decimal: norn_ir::Decimal) -> bool {
    let text = decimal.to_string();
    let Ok(float) = text.parse::<f64>() else {
        return false;
    };
    if !float.is_finite() {
        return false;
    }
    let Ok(round_trip) = format!("{float}").parse::<norn_ir::Decimal>() else {
        return false;
    };
    round_trip == decimal
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservedTombstone {
    Absent,
    Served,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamingSeriesCounters {
    Absent,
    Served,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActionRecords {
    Absent,
    Standard,
    PrincipalInputs,
    ClaimDeltas,
}

impl ActionRecords {
    const fn served(principal_inputs: bool) -> Self {
        if principal_inputs {
            Self::PrincipalInputs
        } else {
            Self::Standard
        }
    }

    const fn claiming(self, claim_deltas: bool) -> Self {
        if claim_deltas {
            Self::ClaimDeltas
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Serving {
    action_records: ActionRecords,
    pub function_commands: bool,
    pub observed_tombstone: ObservedTombstone,
    pub naming_series_counters: NamingSeriesCounters,
}

impl Serving {
    pub const ACTIONS: Self = Self {
        action_records: ActionRecords::Standard,
        function_commands: false,
        observed_tombstone: ObservedTombstone::Absent,
        naming_series_counters: NamingSeriesCounters::Absent,
    };

    #[must_use]
    pub const fn serves_actions(self) -> bool {
        !matches!(self.action_records, ActionRecords::Absent)
    }

    #[must_use]
    pub const fn records_principal_inputs(self) -> bool {
        matches!(
            self.action_records,
            ActionRecords::PrincipalInputs | ActionRecords::ClaimDeltas
        )
    }

    #[must_use]
    pub const fn records_claim_deltas(self) -> bool {
        matches!(self.action_records, ActionRecords::ClaimDeltas)
    }

    #[must_use]
    pub const fn serves_observed_tombstone(self) -> bool {
        matches!(self.observed_tombstone, ObservedTombstone::Served)
    }

    #[must_use]
    pub const fn serves_naming_series_counters(self) -> bool {
        matches!(self.naming_series_counters, NamingSeriesCounters::Served)
    }

    #[must_use]
    pub const fn bits(self) -> u8 {
        let action_bits: u8 = match self.action_records {
            ActionRecords::Absent => 0,
            ActionRecords::Standard => 1,
            ActionRecords::PrincipalInputs => 2,
            ActionRecords::ClaimDeltas => 3,
        };
        let fn_bit: u8 = if self.function_commands { 1 << 2 } else { 0 };
        let tomb_bit: u8 = match self.observed_tombstone {
            ObservedTombstone::Absent => 0,
            ObservedTombstone::Served => 1 << 3,
        };
        let series_bit: u8 = match self.naming_series_counters {
            NamingSeriesCounters::Absent => 0,
            NamingSeriesCounters::Served => 1 << 4,
        };
        action_bits | fn_bit | tomb_bit | series_bit
    }

    #[must_use]
    pub fn of(model: &Model) -> Self {
        let call_record = model
            .object_types()
            .find(|declared| declared.name.as_str() == norn_kernel::ACTION_CALL_TYPE);
        let has_tombstone = model
            .object_types()
            .any(|declared| declared.name.as_str() == "norn.ObservedTombstone");
        let has_naming_series = model
            .object_types()
            .any(|declared| declared.name.as_str() == norn_kernel::NAMING_SERIES_COUNTER_TYPE);
        Self {
            action_records: call_record.map_or(ActionRecords::Absent, |record| {
                let has = |id: &str| record.properties.iter().any(|p| p.id.as_str() == id);
                ActionRecords::served(has(norn_cell::PRINCIPAL_INPUTS_PROPERTY))
                    .claiming(has(norn_cell::CLAIM_DELTA_DIGEST_PROPERTY))
            }),
            function_commands: model.object_types().any(|declared| {
                declared.name.as_str() == norn_cell::function_receipt::FUNCTION_COMMAND_TYPE
            }),
            observed_tombstone: if has_tombstone {
                ObservedTombstone::Served
            } else {
                ObservedTombstone::Absent
            },
            naming_series_counters: if has_naming_series {
                NamingSeriesCounters::Served
            } else {
                NamingSeriesCounters::Absent
            },
        }
    }
}

pub fn prepare_action_model_for(
    model: &Model,
    artifacts: &[ArtifactEnvelope],
) -> Result<Model, crate::refusal::Refusal> {
    prepare_action_model_keeping(model, artifacts, Serving::ACTIONS)
}

pub fn prepare_action_model_keeping(
    model: &Model,
    artifacts: &[ArtifactEnvelope],
    kept: Serving,
) -> Result<Model, crate::refusal::Refusal> {
    let action_records = ActionRecords::served(
        declares_principal_inputs(artifacts) || kept.records_principal_inputs(),
    )
    .claiming(declares_v2_actions(artifacts) || kept.records_claim_deltas());
    let observed_tombstone = if declares_mappings(artifacts) {
        ObservedTombstone::Served
    } else {
        kept.observed_tombstone
    };
    let naming_series_counters = if declares_naming_series(model) {
        NamingSeriesCounters::Served
    } else {
        kept.naming_series_counters
    };
    prepare_served_model(
        model,
        Serving {
            action_records,
            function_commands: accepts_function_receipts(artifacts) || kept.function_commands,
            observed_tombstone,
            naming_series_counters,
        },
    )
}

pub fn prepare_action_model_installed(
    model: &Model,
    artifacts: &[ArtifactEnvelope],
    model_hash: &str,
) -> Result<Model, crate::refusal::Refusal> {
    let principal = declares_principal_inputs(artifacts);
    let function = accepts_function_receipts(artifacts);
    let tombstone = declares_mappings(artifacts);
    let v2 = declares_v2_actions(artifacts);
    let series = declares_naming_series(model);
    for (observed_tombstone, claims) in [
        (tombstone, v2),
        (!tombstone, v2),
        (tombstone, !v2),
        (!tombstone, !v2),
    ] {
        for naming_series in [series, !series] {
            for (principal, function) in [
                (principal, function),
                (true, function),
                (principal, true),
                (true, true),
                (principal, false),
                (true, false),
            ] {
                let candidate = prepare_served_model(
                    model,
                    Serving {
                        action_records: ActionRecords::served(principal).claiming(claims),
                        function_commands: function,
                        observed_tombstone: if observed_tombstone {
                            ObservedTombstone::Served
                        } else {
                            ObservedTombstone::Absent
                        },
                        naming_series_counters: if naming_series {
                            NamingSeriesCounters::Served
                        } else {
                            NamingSeriesCounters::Absent
                        },
                    },
                )?;
                if candidate.model_hash() == model_hash {
                    return Ok(candidate);
                }
            }
        }
    }
    Err(crate::refusal::Refusal::host(format!(
        "no served model of the retained set has the recorded model hash {model_hash}"
    )))
}

#[must_use]
pub fn gains_function_commands(stored: Serving, candidate: &Model) -> bool {
    !stored.function_commands && Serving::of(candidate).function_commands
}

fn decode_action_root(artifact: &ArtifactEnvelope) -> Option<norn_ir::ActionRoot> {
    if artifact.kind() != norn_ir::ArtifactKind::Action {
        return None;
    }
    artifact
        .payload
        .to_json_value()
        .decode::<norn_ir::ActionRoot>()
        .ok()
}

fn accepts_function_receipts(artifacts: &[ArtifactEnvelope]) -> bool {
    artifacts.iter().any(|artifact| {
        decode_action_root(artifact).is_some_and(|action| {
            action.decode_spec().is_ok_and(|spec| {
                spec.accepts_function_receipt() || spec.binds_connector_function()
            })
        })
    })
}

fn declares_mappings(artifacts: &[ArtifactEnvelope]) -> bool {
    artifacts
        .iter()
        .any(|artifact| artifact.kind() == norn_ir::ArtifactKind::Mapping)
}

fn declares_naming_series(model: &Model) -> bool {
    model
        .object_types()
        .any(|ty| ty.identity.iter().any(|key| key.naming_series.is_some()))
}

fn declares_v2_actions(artifacts: &[ArtifactEnvelope]) -> bool {
    artifacts.iter().any(|artifact| {
        decode_action_root(artifact)
            .is_some_and(|action| action.decode_spec().is_ok_and(|spec| spec.is_v2()))
    })
}

fn declares_principal_inputs(artifacts: &[ArtifactEnvelope]) -> bool {
    artifacts.iter().any(|artifact| {
        artifact.kind() == norn_ir::ArtifactKind::Rule
            && matches!(
                artifact
                    .payload
                    .to_json_value()
                    .as_object()
                    .and_then(|payload| payload.get("principalInputs")),
                Some(norn_ir::JsonValue::Array(inputs)) if !inputs.is_empty()
            )
    })
}

fn prepare_served_model(model: &Model, serving: Serving) -> Result<Model, crate::refusal::Refusal> {
    let mut snapshot = model.definitions_snapshot();
    let declared = snapshot.object_types.iter().map(|ty| ty.name.as_str());
    if declared
        .chain(snapshot.interfaces.iter().map(|ty| ty.name.as_str()))
        .any(norn_cell::is_reserved_kernel_name)
    {
        return Err(crate::refusal::Refusal::invalid(
            "reserved kernel object type",
        ));
    }
    snapshot
        .object_types
        .extend(if serving.records_claim_deltas() {
            norn_cell::kernel_record_types_recording_claim_deltas()
        } else if serving.records_principal_inputs() {
            norn_cell::kernel_record_types_recording_principal_inputs()
        } else {
            norn_cell::kernel_record_types()
        });
    if serving.function_commands {
        snapshot
            .object_types
            .push(norn_cell::function_command_record_type());
    }
    if serving.serves_observed_tombstone() {
        snapshot
            .object_types
            .push(norn_cell::observed_tombstone_record_type());
    }
    if serving.serves_naming_series_counters() {
        snapshot
            .object_types
            .push(norn_cell::naming_series_counter_record_type());
    }
    Model::from_snapshot(&snapshot, model.stated_markings()).map_err(crate::refusal::Refusal::host)
}

pub(crate) fn admit_over(
    turn: &Turn<'_>,
    canonical_set: &str,
    receipt: Option<&str>,
    added: &[ArtifactEnvelope],
) -> Result<AdmittedSet, KernelRefusal> {
    let installed = retained_artifacts(canonical_set).map_err(KernelRefusal::Invalid)?;
    admit_over_artifacts(turn, &installed, receipt, added)
}

fn admit_over_artifacts(
    turn: &Turn<'_>,
    installed: &[ArtifactEnvelope],
    receipt: Option<&str>,
    added: &[ArtifactEnvelope],
) -> Result<AdmittedSet, KernelRefusal> {
    let base = match receipt {
        Some(stored) => resolved_base_ids(stored, installed).map_err(KernelRefusal::Invalid)?,
        None if installed.is_empty() => BTreeSet::new(),
        None => {
            return Err(KernelRefusal::Invalid(
                "retained definitions require their admission receipt before extension".to_owned(),
            ));
        }
    };
    let replaced: BTreeSet<_> = added
        .iter()
        .map(|artifact| artifact.artifact_id.as_str())
        .filter(|id| !base.contains(*id))
        .collect();
    let mut artifacts: Vec<_> = installed
        .iter()
        .filter(|artifact| !replaced.contains(artifact.artifact_id.as_str()))
        .cloned()
        .collect();
    let retained = artifacts.len();
    artifacts.extend(added.iter().cloned());
    let (mut checked, values) = check_partition(
        turn,
        &artifacts,
        Room::Over(installed),
        |index, artifact| index < retained && base.contains(&artifact.artifact_id),
    )?;
    let untouched = |id: &str| {
        !added
            .iter()
            .any(|artifact| artifact.artifact_id == id && !installed.contains(artifact))
    };
    if checked.may_be_installed(untouched)
        && let Ok((known, _)) = check_partition(turn, installed, Room::Any, |_, artifact| {
            base.contains(&artifact.artifact_id)
        })
    {
        checked = checked
            .over_installed(&known.diagnostics, untouched)
            .map_err(|error| invalid("admission")(&error))?;
    }
    admitted_set(&artifacts, (checked, values))
}

pub(crate) fn base_findings(
    turn: &Turn<'_>,
    canonical_set: &str,
    receipt: Option<&str>,
) -> Result<Vec<norn_checker::Diagnostic>, KernelRefusal> {
    let ids = base_ids(receipt).map_err(KernelRefusal::Invalid)?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let installed = retained_artifacts(canonical_set).map_err(KernelRefusal::Invalid)?;
    let base: Vec<_> = installed
        .iter()
        .filter(|artifact| ids.contains(&artifact.artifact_id))
        .cloned()
        .collect();
    let marked = |finding: &norn_checker::Diagnostic| {
        let code = finding.code.as_str();
        norn_checker::v2_ext::codes::MARKED_PARTS.contains(&code)
            || code == norn_checker::v2_ext::codes::LAW_NOT_APPLIED
    };
    let (alone, _) = check_partition(turn, &base, Room::Any, |_, _| false)?;
    if !alone.diagnostics.iter().any(marked) {
        return Ok(Vec::new());
    }
    drop((alone, base));
    let (mut checked, _) = check_partition(turn, &installed, Room::Any, |_, _| false)?;
    let mut told = BTreeSet::new();
    checked.diagnostics.retain(|finding| {
        marked(finding)
            && finding
                .artifact_id
                .as_ref()
                .is_some_and(|id| ids.contains(id))
            && told.insert(finding.message.clone())
    });
    Ok(checked.diagnostics)
}

pub fn retained_artifacts(canonical_set: &str) -> Result<Vec<ArtifactEnvelope>, String> {
    let RuntimeValue::Array(sources) =
        RuntimeValue::from_json_text(canonical_set).map_err(|error| error.to_string())?
    else {
        return Err("retained definitions must be an artifact array".to_owned());
    };
    sources.iter().map(norn_ir::runtime::decode).collect()
}

#[cfg(feature = "native")]
pub mod proof {
    pub use norn_checker::TenantLayer;
    pub use norn_checker::grades::{
        Evidence, Finding, Graded, Grading, grade_rules_with_solver, sidecar,
    };
    pub use norn_checker::law_honesty::{
        LawProofStatus, LawReceiptEntry, classify_law_honesty_with_evidence,
    };
    pub use norn_checker::obligations::agreement::Solver;
    pub use norn_checker::obligations::evidence::EvidenceIdentity;
    pub use norn_checker::obligations::layers::translation_for_context;
    pub use norn_checker::obligations::prove::{
        LinearSolver, ProofReport, bounded_evidence, prove_admitted_artifact_set,
        prove_artifact_set, prove_artifact_set_with_tenant,
    };
    pub use norn_checker::obligations::quint::{Batch as QuintBatch, Bounds};
    pub use norn_checker::obligations::translation::{Answer, Batch, classify};
    use norn_checker::obligations::{ApprovedContract, ChallengeError, DefinitionSource};
    pub use norn_checker::receipt::ArtifactRef;
    use norn_checker::{Diagnostic, EntityArtifactSetContext, check_artifact_set};
    use norn_ir::{ArtifactEnvelope, PropertyTypeName};
    use serde_json::json;
    use std::collections::BTreeSet;

    pub fn translation(definitions: &str, base: &str) -> Result<Batch, ChallengeError> {
        let source = DefinitionSource::parse(definitions, base)?;
        let registry = BTreeSet::new();
        translation_for_context(
            &source,
            &registry,
            None,
            json!({"expr":"norn-zen/6"}),
            json!({"store":"empty"}),
            json!({"level":"smt"}),
        )
    }

    pub fn translation_with_diagnostics(
        definitions: &str,
        base: &str,
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Result<Batch, String> {
        translation_with_tenant_diagnostics(definitions, base, registry, None)
    }

    pub fn translation_with_tenant_diagnostics(
        definitions: &str,
        base: &str,
        registry: &BTreeSet<PropertyTypeName>,
        tenant: Option<TenantLayer<'_>>,
    ) -> Result<Batch, String> {
        let source = DefinitionSource::parse(definitions, base).map_err(|error| {
            format_admission_diagnostics(definitions, base, registry, tenant, &error)
        })?;
        translation_for_context(
            &source,
            registry,
            tenant,
            json!({"expr":"norn-zen/6"}),
            json!({"store":"empty"}),
            json!({"level":"smt"}),
        )
        .map_err(|error| format_admission_diagnostics(definitions, base, registry, tenant, &error))
    }

    fn format_admission_diagnostics(
        definitions: &str,
        base: &str,
        registry: &BTreeSet<PropertyTypeName>,
        tenant: Option<TenantLayer<'_>>,
        error: &ChallengeError,
    ) -> String {
        if *error != ChallengeError::NotAdmitted {
            return error.to_string();
        }
        let Ok(candidate_envelopes) = serde_json::from_str::<Vec<ArtifactEnvelope>>(definitions)
        else {
            return format!(
                "{error}: candidate definitions failed to decode as artifact envelopes"
            );
        };
        let Ok(base_envelopes) = serde_json::from_str::<Vec<ArtifactEnvelope>>(base) else {
            return format!("{error}: base definitions failed to decode as artifact envelopes");
        };
        let candidate_diags: Vec<Diagnostic> = check_artifact_set(
            &candidate_envelopes,
            &EntityArtifactSetContext {
                registry,
                base: &base_envelopes,
                tenant,
            },
        )
        .into_iter()
        .filter(Diagnostic::is_error)
        .collect();
        let findings = if candidate_diags.is_empty() {
            check_artifact_set(
                &base_envelopes,
                &EntityArtifactSetContext {
                    registry,
                    base: &[],
                    tenant: None,
                },
            )
            .into_iter()
            .filter(Diagnostic::is_error)
            .collect()
        } else {
            candidate_diags
        };
        if findings.is_empty() {
            return error.to_string();
        }
        let lines: Vec<String> = findings
            .iter()
            .take(16)
            .map(|diag| {
                let artifact = diag.artifact_id.as_deref().unwrap_or("<unknown>");
                let pointer = diag
                    .span
                    .as_ref()
                    .map_or_default(|span| format!(" {}", span.pointer));
                format!(
                    "  [{}] {artifact}{pointer}: {}",
                    diag.code.as_str(),
                    diag.message
                )
            })
            .collect();
        format!("{error}:\n{}", lines.join("\n"))
    }

    pub fn quint(
        definitions: &str,
        base: &str,
        bounds: &Bounds,
    ) -> Result<QuintBatch, ChallengeError> {
        let source = DefinitionSource::parse(definitions, base)?;
        let registry = BTreeSet::new();
        ApprovedContract::approve(
            &source,
            &registry,
            json!({"expression":"norn-zen/7","lowering":"norn.quint.one-create/1"}),
            json!({"store":"empty","objects":1,"steps":1}),
            json!({"level":"exhaustive-finite/bounded"}),
        )?
        .quint(&source, &registry, bounds)
    }
}

fn advisory(
    engine: &str,
    check: &str,
    findings: &[serde_json::Value],
    scope: &serde_json::Value,
) -> RefusalDiagnostic {
    RefusalDiagnostic {
        code: "verification.analysis.advisory".into(),
        message: format!("{engine} reported {} {check} findings", findings.len()),
        severity: "warning".into(),
        law: None,
        span: None,
        witness: Some(
            serde_json::json!({"engine":engine,"check":check,"scope":scope,"findings":findings}),
        ),
    }
}

pub(crate) fn verification_advice(verification: Vec<serde_json::Value>) -> Vec<RefusalDiagnostic> {
    let mut diagnostics = Vec::new();
    for report in verification {
        let Some(checks) = report.get("checks") else {
            continue;
        };
        let scope = report.get("scope").unwrap_or(&serde_json::Value::Null);
        status_advice(checks, scope, &mut diagnostics);
        engine_advice(checks, scope, &mut diagnostics);
        derived_advice(checks, scope, &mut diagnostics);
        setting_advice(checks, &mut diagnostics);
    }
    diagnostics
}

fn setting_advice(checks: &serde_json::Value, diagnostics: &mut Vec<RefusalDiagnostic>) {
    let findings = checks
        .pointer("/settingDates/findings")
        .and_then(serde_json::Value::as_array);
    diagnostics.extend(findings.into_iter().flatten().map(|finding| {
        let text = |field: &str| {
            let value = finding.get(field).and_then(serde_json::Value::as_str);
            value.unwrap_or_default().to_owned()
        };
        RefusalDiagnostic {
            code: text("code"),
            message: text("message"),
            severity: text("severity"),
            law: None,
            span: None,
            witness: Some(serde_json::json!({
                "engine": "settingDates", "check": "findings",
                "scope": finding.get("scope"), "findings": [finding]
            })),
        }
    }));
}

fn status_advice(
    checks: &serde_json::Value,
    scope: &serde_json::Value,
    diagnostics: &mut Vec<RefusalDiagnostic>,
) {
    for (engine, status) in [
        ("governance", "invalid"),
        ("anchoring", "unavailable"),
        ("structural", "unavailable"),
    ] {
        if let Some(row) = checks
            .get(engine)
            .filter(|row| row.get("status").and_then(serde_json::Value::as_str) == Some(status))
            .filter(|row| {
                engine != "structural"
                    || row
                        .get("decodeErrors")
                        .and_then(serde_json::Value::as_array)
                        .is_none_or(Vec::is_empty)
            })
        {
            diagnostics.push(advisory(engine, status, std::slice::from_ref(row), scope));
        }
    }
    if let Some(row) = checks
        .get("dependencyMarkings")
        .filter(|row| row.get("status").and_then(serde_json::Value::as_str) == Some("incomplete"))
        .and_then(|row| row.get("diagnostic"))
    {
        diagnostics.push(advisory(
            "dependencyMarkings",
            "incomplete",
            std::slice::from_ref(row),
            scope,
        ));
    }
}

fn engine_advice(
    checks: &serde_json::Value,
    scope: &serde_json::Value,
    diagnostics: &mut Vec<RefusalDiagnostic>,
) {
    for (engine, sources) in [
        (
            "redTeam",
            &[
                "scopeConfinement",
                "rogueBlastRadius",
                "unauthenticatedSettlements",
                "selfRatifiableTransitions",
                "unconstrainedWrites",
                "missingReadPolicies",
                "missingWritePolicies",
                "readScopeBroaderThanWrite",
                "evaluationErrors",
                "decodeErrors",
            ][..],
        ),
        (
            "governance",
            &[
                "hierarchyCoi",
                "circularRatification",
                "delegationSelfRatify",
                "goalCascadeInversions",
                "evaluationErrors",
            ][..],
        ),
        ("structural", &["nonTrivialDuplicates", "decodeErrors"][..]),
        ("anchoring", &["findings"][..]),
        ("ontologyLint", &["findings"][..]),
    ] {
        for key in sources {
            if *key == "nonTrivialDuplicates" {
                diagnostics.extend(checks.get(engine).and_then(|row| pair_advice(row, scope)));
                continue;
            }
            let Some(items) = checks
                .get(engine)
                .and_then(|r| r.get(*key))
                .and_then(serde_json::Value::as_array)
                .filter(|items| !items.is_empty())
            else {
                continue;
            };
            if *key == "rogueBlastRadius" {
                let active = active_findings(key, items);
                if !active.is_empty() {
                    diagnostics.push(advisory(engine, key, &active, scope));
                }
            } else {
                diagnostics.push(advisory(engine, key, items, scope));
            }
        }
    }
}

fn pair_advice(report: &serde_json::Value, scope: &serde_json::Value) -> Option<RefusalDiagnostic> {
    let key = "nonTrivialDuplicates";
    let listed = active_findings(key, report.get(key)?.as_array()?);
    let total = report
        .get("unwaived")
        .and_then(serde_json::Value::as_u64)
        .and_then(|total| usize::try_from(total).ok())
        .unwrap_or(listed.len());
    if total == 0 {
        return None;
    }
    let mut advice = advisory("structural", key, &listed, scope);
    if total > listed.len() {
        let shown = match listed.len() {
            0 => "none of them are listed".to_owned(),
            1 => "1 of them is listed".to_owned(),
            count => format!("{count} of them are listed"),
        };
        advice.message = format!("structural reported {total} {key} findings, {shown}");
        if let Some(witness) = advice
            .witness
            .as_mut()
            .and_then(serde_json::Value::as_object_mut)
        {
            witness.insert("total".to_owned(), total.into());
        }
    }
    Some(advice)
}

fn active_findings(key: &str, items: &[serde_json::Value]) -> Vec<serde_json::Value> {
    items
        .iter()
        .filter(|item| {
            if key == "nonTrivialDuplicates" {
                return lacks_waiver(item);
            }
            ["markedReadableTypes", "unreviewedIrreversibleActions"]
                .iter()
                .any(|field| {
                    item.get(*field)
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|rows| !rows.is_empty())
                })
        })
        .cloned()
        .collect()
}

fn derived_advice(
    checks: &serde_json::Value,
    scope: &serde_json::Value,
    diagnostics: &mut Vec<RefusalDiagnostic>,
) {
    if let Some(grades) = checks
        .get("derivedChecks")
        .and_then(serde_json::Value::as_array)
    {
        for grade in grades {
            if let Some(items) = grade
                .get("findings")
                .and_then(serde_json::Value::as_array)
                .filter(|rows| !rows.is_empty())
            {
                diagnostics.push(advisory(
                    "derivedChecks",
                    grade
                        .get("subject")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("findings"),
                    items,
                    scope,
                ));
            }
        }
    }
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "matches fallible closure hook in cell_definitions install"
)]
pub(crate) fn check_retained_disclosure<E: norn_cell::engine::SqlEngine>(
    _store: &norn_cell::store::HostStore<E>,
    _catalog: Option<&norn_checker::EffectiveCatalog>,
) -> Result<(), crate::refusal::Refusal> {
    Ok(())
}
