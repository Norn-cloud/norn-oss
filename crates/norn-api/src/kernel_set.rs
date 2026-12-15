//! Admission of a cell's full kernel artifact set: the shared checker over
//! the set (any `core.` or `std.` artifact as the retained trusted base),
//! its canonical text and receipt, and the projected model. Cell
//! provisioning and flow installs run this one path.

use std::collections::{BTreeMap, BTreeSet};

use crate::refusal::RefusalDiagnostic;
use norn_cell::{Model, model::ModelDefinitionSnapshot};
use norn_checker::{EntityArtifactSetContext, ReceiptSources};
use norn_ir::{ArtifactEnvelope, ArtifactKind, EntityRoot, ResourceLimitProfile, RuntimeValue};
use norn_ui_checker::check_artifact_set_with_receipt;
use serde::Deserialize as _;

pub use norn_checker::admission_analysis::scope_reports;

/// An admitted kernel set, ready to install.
#[derive(Debug, Clone)]
pub struct AdmittedSet {
    /// Non-blocking diagnostics from artifact admission.
    pub diagnostics: Vec<norn_checker::Diagnostic>,
    /// The projected model.
    pub model: Model,
    /// Canonical JSON of the full artifact list.
    pub canonical_set: String,
    /// The canonical checker receipt.
    pub receipt: String,
    /// The receipt's content digest.
    pub receipt_sha256: String,
}

/// Why a kernel set was not admitted.
#[derive(Debug, Clone)]
pub enum KernelRefusal {
    /// The checker's findings.
    Refused(Vec<norn_checker::Diagnostic>),
    /// The set could not be checked or projected; the text is diagnostic.
    Invalid(String),
}

fn invalid(context: &str) -> impl Fn(&dyn std::fmt::Display) -> KernelRefusal + '_ {
    move |error| KernelRefusal::Invalid(format!("{context}: {error}"))
}

/// Whether `artifact_id` names a trusted-base artifact by its reserved
/// namespace. Only trusted provisioning code partitions a set by name; a
/// submitted id never makes an artifact trusted (see [`base_ids`]).
#[must_use]
pub fn is_reserved(artifact_id: &str) -> bool {
    artifact_id.starts_with("core.") || artifact_id.starts_with("std.")
}

/// The ids the retained admission receipt recorded as the trusted base: the
/// only source of base membership for a set built from requests.
///
/// # Errors
/// The receipt is not JSON.
pub fn base_ids(receipt: Option<&str>) -> Result<BTreeSet<String>, String> {
    let Some(receipt) = receipt else {
        return Ok(BTreeSet::new());
    };
    let value: serde_json::Value =
        serde_json::from_str(receipt).map_err(|error| error.to_string())?;
    Ok(value
        .pointer("/artifactSet/base")
        .and_then(serde_json::Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|entry| entry.get("artifactId").and_then(serde_json::Value::as_str))
        .map(str::to_owned)
        .collect())
}

/// Admit the full set `artifacts` from trusted provisioning code, its base
/// partitioned by reserved namespace.
///
/// Trusted input only (a compiled-in seed, the local dev host): an artifact
/// named `core.` or `std.` is taken as base, unchecked as a candidate. A
/// request's artifacts never come here; network provisioning supplies the
/// host's own base ([`crate::provision::admit_submission`]) and refuses a
/// reserved id in the submission.
///
/// # Errors
/// The checker's findings, or a set that cannot be encoded or projected.
pub fn admit_kernel_set(artifacts: &[ArtifactEnvelope]) -> Result<AdmittedSet, KernelRefusal> {
    admit_with(artifacts, |_, artifact| is_reserved(&artifact.artifact_id))
}

/// Admit the full set `artifacts` with exactly `base` as the trusted base.
///
/// # Errors
/// The checker's findings, or a set that cannot be encoded or projected.
pub fn admit_kernel_set_with_base(
    artifacts: &[ArtifactEnvelope],
    base: &BTreeSet<String>,
) -> Result<AdmittedSet, KernelRefusal> {
    admit_with(artifacts, |_, artifact| {
        base.contains(&artifact.artifact_id)
    })
}

/// Refuse any JSON number in `raw_json` that loses precision when stored in
/// Norn IR (`JsonValue::Number(f64)`), so >53-bit decimals are never silently
/// rounded at admission or split between `canonical_set` and the checker
/// receipt. Exact >53-bit decimals in definitions must be encoded as strings
/// (such as `initial.idDecimal` in `norn.pull/1`).
///
/// # Errors
/// A JSON number inside `raw_json` that does not round-trip losslessly through
/// IEEE-754 binary64.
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

/// Admit the full set `artifacts` from raw JSON text, refusing any JSON number
/// that would lose precision when decoded into Norn IR [`ArtifactEnvelope`].
///
/// # Errors
/// Invalid JSON, a lossy >53-bit JSON number, the checker's findings, or a set
/// that cannot be encoded or projected.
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

/// Validate the submitted artifacts and issue a receipt pinning them as base.
pub(crate) fn admit_initial_base(
    artifacts: &[ArtifactEnvelope],
) -> Result<AdmittedSet, KernelRefusal> {
    if artifacts
        .iter()
        .any(|artifact| !is_reserved(&artifact.artifact_id))
    {
        check_partition(artifacts, |_, artifact| is_reserved(&artifact.artifact_id))?;
    }
    admit_with(artifacts, |_, _| true)
}

fn check_partition(
    artifacts: &[ArtifactEnvelope],
    is_base: impl Fn(usize, &ArtifactEnvelope) -> bool,
) -> Result<(norn_checker::receipt::CheckedArtifactSet, Vec<RuntimeValue>), KernelRefusal> {
    let mut base = Vec::new();
    let mut base_values = Vec::new();
    let mut candidate_values = Vec::new();
    let mut all_values = Vec::with_capacity(artifacts.len());
    for (index, artifact) in artifacts.iter().enumerate() {
        let rv = encode_artifact_value(artifact)?;
        if is_base(index, artifact) {
            base.push(artifact.clone());
            base_values.push(rv.clone());
        } else {
            candidate_values.push(rv.clone());
        }
        all_values.push(rv);
    }
    let checked = check_artifact_set_with_receipt(
        &ReceiptSources::new(&candidate_values, &base_values)
            .map_err(|e| invalid("receipt sources")(&e))?,
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &base,
            tenant: None,
        },
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .map_err(|e| invalid("admission")(&e))?;
    if !checked.receipt.admitted {
        return Err(KernelRefusal::Refused(checked.diagnostics));
    }
    Ok((checked, all_values))
}

fn admit_with(
    artifacts: &[ArtifactEnvelope],
    is_base: impl Fn(usize, &ArtifactEnvelope) -> bool,
) -> Result<AdmittedSet, KernelRefusal> {
    let (checked, all_values) = check_partition(artifacts, is_base)?;
    let model = kernel_model(artifacts)?;
    check_principal_catalog(artifacts, &model)?;
    let receipt = checked
        .receipt
        .canonical_json()
        .map_err(|e| invalid("receipt")(&e))?;
    let canonical_set = RuntimeValue::Array(all_values)
        .canonical_json()
        .map_err(|e| invalid("canonical set")(&e))?;
    Ok(AdmittedSet {
        diagnostics: checked.diagnostics,
        model,
        canonical_set: String::from_utf8(canonical_set).map_err(|e| invalid("set")(&e))?,
        receipt_sha256: checked
            .receipt
            .content_sha256()
            .map_err(|e| invalid("receipt digest")(&e))?,
        receipt: String::from_utf8(receipt).map_err(|e| invalid("receipt")(&e))?,
    })
}

/// PRINCIPAL-INPUT-1: a set that declares a principal attribute
/// catalog is admitted only when the catalog agrees with what the set's own
/// access rules use each principal attribute at
/// ([`norn_kernel::authz::admit_principal_catalog`]). A host compiles its
/// action policy from the installed set; a catalog that cannot compile there
/// would leave the cell serving no action, so it is refused here, before
/// anything is installed. A set that declares no catalog is not checked.
/// `model` is the set's model before the kernel's own types are added.
///
/// # Errors
/// The catalog disagrees with the access rules, as one
/// `artifact_set.policy.principal_catalog_conflict` finding.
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

/// The normalized model of the set's entity roots and their governing laws.
///
/// # Errors
/// An entity root outside the supported profile, or a model that does not
/// project.
pub fn kernel_model(artifacts: &[ArtifactEnvelope]) -> Result<Model, KernelRefusal> {
    Model::from_snapshot(&kernel_snapshot(artifacts)?).map_err(|e| invalid("model")(&e))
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
    let mut path_equations = BTreeMap::new();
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
                if let Some(equations) = payload
                    .get("extensions")
                    .and_then(|extensions| extensions.get(norn_ir::entity::PATH_EQUATIONS_SLOT))
                {
                    let equations =
                        Vec::deserialize(equations).map_err(|e| invalid("path equations")(&e))?;
                    if path_equations
                        .insert(root.object_type.name.clone(), equations)
                        .is_some()
                    {
                        return Err(KernelRefusal::Invalid(
                            "duplicate path equation owner".into(),
                        ));
                    }
                }
                objects.push(root.object_type);
            }
            EntityRoot::V2Interface(root) => interfaces.push(root.interface),
            EntityRoot::V2PropertyTypes(root) => properties.extend(root.property_types),
            EntityRoot::V2Markings(_) => {}
            EntityRoot::V2Extension(root) => extensions.push(root.object_type_extension),
            EntityRoot::V1(_) => {
                return Err(KernelRefusal::Invalid(format!(
                    "{} is outside the supported entity profile",
                    artifact.artifact_id
                )));
            }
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
        path_equations,
    })
}

/// HOST-REOPEN-1: the model a host serves `artifacts` under, as provisioning
/// installs it and a restarted host rebuilds it from the retained set: the
/// kernel model with the kernel's action receipt and owned-row types. Every
/// definitions install uses it (DEFS-REOPEN-1), so no install commits a
/// layout the next open would refuse.
///
/// # Errors
/// The set's model does not project, or declares a kernel-reserved name.
pub fn serving_model(artifacts: &[ArtifactEnvelope]) -> Result<Model, String> {
    serving_model_keeping(artifacts, Serving::ACTIONS)
}

/// [`serving_model`], keeping the call record's `principalInputs` column when
/// the cell already records it ([`Serving`]).
///
/// # Errors
/// As [`serving_model`].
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
    })
}

pub fn serving_model_installed(
    artifacts: &[ArtifactEnvelope],
    model_hash: &str,
) -> Result<Model, String> {
    prepare_action_model_installed(&projected(artifacts)?, artifacts, model_hash)
        .map_err(|refusal| refusal.message)
}

/// Whether `decimal` round-trips through IEEE-754 binary64 without losing precision.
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

/// Whether a cell's stored model serves `norn.ObservedTombstone` records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservedTombstone {
    /// No tombstone record type is registered in the stored model.
    Absent,
    /// `norn.ObservedTombstone` is registered for mapping deletes.
    Served,
}

/// Whether a cell's stored model serves `norn.NamingSeriesCounter` records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamingSeriesCounters {
    /// No naming-series counter record type is registered in the stored model.
    Absent,
    /// `norn.NamingSeriesCounter` is registered for declared naming series.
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

/// What a cell's stored model serves, which the model of every later revision keeps (DEFS-REOPEN-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Serving {
    action_records: ActionRecords,
    /// Whether the cell records function commands.
    pub function_commands: bool,
    /// The kernel's `norn.ObservedTombstone` record type for mapping deletes.
    pub observed_tombstone: ObservedTombstone,
    /// The kernel's `norn.NamingSeriesCounter` record type for naming series.
    pub naming_series_counters: NamingSeriesCounters,
}

impl Serving {
    /// A cell that serves actions and has recorded no principal inputs.
    pub const ACTIONS: Self = Self {
        action_records: ActionRecords::Standard,
        function_commands: false,
        observed_tombstone: ObservedTombstone::Absent,
        naming_series_counters: NamingSeriesCounters::Absent,
    };

    /// Whether this model serves the kernel's action receipt and owned-row types.
    #[must_use]
    pub const fn serves_actions(self) -> bool {
        !matches!(self.action_records, ActionRecords::Absent)
    }

    /// Whether receipt rows already record `principalInputs`.
    #[must_use]
    pub const fn records_principal_inputs(self) -> bool {
        matches!(
            self.action_records,
            ActionRecords::PrincipalInputs | ActionRecords::ClaimDeltas
        )
    }

    /// Whether receipt rows already record a v2 call's `claimDeltaDigest`.
    #[must_use]
    pub const fn records_claim_deltas(self) -> bool {
        matches!(self.action_records, ActionRecords::ClaimDeltas)
    }

    /// Whether this model serves `norn.ObservedTombstone`.
    #[must_use]
    pub const fn serves_observed_tombstone(self) -> bool {
        matches!(self.observed_tombstone, ObservedTombstone::Served)
    }

    /// Whether this model serves `norn.NamingSeriesCounter`.
    #[must_use]
    pub const fn serves_naming_series_counters(self) -> bool {
        matches!(self.naming_series_counters, NamingSeriesCounters::Served)
    }

    /// What `model` serves.
    #[must_use]
    pub fn of(model: &Model) -> Self {
        let call_record = model
            .object_types()
            .find(|declared| declared.name.as_str() == norn_kernel::ACTION_CALL_TYPE);
        let has_tombstone = model.object_types().any(|declared| {
            declared.name.as_str() == norn_kernel::snapshot_observe::OBSERVED_TOMBSTONE_TYPE
        });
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

/// Add kernel-owned receipt and owned-row schemas before provisioning the store.
///
/// # Errors
/// Tenant declarations using SQLite-equivalent reserved names or invalid models refuse.
pub fn prepare_action_model(model: &Model) -> Result<Model, crate::refusal::Refusal> {
    prepare_served_model(model, Serving::ACTIONS)
}

/// Prepare an action-serving model for `artifacts`.
///
/// # Errors
/// As [`prepare_action_model`].
pub fn prepare_action_model_for(
    model: &Model,
    artifacts: &[ArtifactEnvelope],
) -> Result<Model, crate::refusal::Refusal> {
    prepare_action_model_keeping(model, artifacts, Serving::ACTIONS)
}

/// Prepare an action-serving model keeping previously recorded columns.
///
/// # Errors
/// As [`prepare_action_model`].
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

/// Rebuild the served model matching `model_hash` when reopening a cell.
///
/// # Errors
/// Returns `host.error` if no served variant matches `model_hash`.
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

/// Whether installing `candidate` enables function command tables that were previously absent.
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
    Model::from_snapshot(&snapshot).map_err(crate::refusal::Refusal::host)
}

/// Admit `added` over an installed set, as installing it would: the retained
/// artifacts, any of the same id replaced by its new version, re-admitted
/// whole on the base the retained receipt records.
///
/// # Errors
/// The checker's findings, or a retained set or receipt that cannot be read.
pub fn admit_over(
    canonical_set: &str,
    receipt: Option<&str>,
    added: &[ArtifactEnvelope],
) -> Result<AdmittedSet, KernelRefusal> {
    let base = base_ids(receipt).map_err(KernelRefusal::Invalid)?;
    let mut replaced: BTreeSet<&str> = added.iter().map(|a| a.artifact_id.as_str()).collect();
    for id in &base {
        replaced.remove(id.as_str());
    }
    let mut artifacts: Vec<ArtifactEnvelope> = retained_artifacts(canonical_set)
        .map_err(KernelRefusal::Invalid)?
        .into_iter()
        .filter(|artifact| !replaced.contains(artifact.artifact_id.as_str()))
        .collect();
    let retained = artifacts.len();
    artifacts.extend(added.iter().cloned());
    admit_with(&artifacts, |index, artifact| {
        index < retained && base.contains(&artifact.artifact_id)
    })
}

/// The artifact envelopes of an installed set's canonical text.
///
/// # Errors
/// The retained set is not an artifact array.
pub fn retained_artifacts(canonical_set: &str) -> Result<Vec<ArtifactEnvelope>, String> {
    let RuntimeValue::Array(sources) =
        RuntimeValue::from_json_text(canonical_set).map_err(|error| error.to_string())?
    else {
        return Err("retained definitions must be an artifact array".to_owned());
    };
    sources.iter().map(norn_ir::runtime::decode).collect()
}

/// The native CLI uses the same admitted declarations as the verification engines.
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

    /// Reconstruct and lower the admitted translation challenge, supporting
    /// multi-layer flat bases via automatic stratification.
    ///
    /// # Errors
    /// The declarations, retained base or challenge cannot be admitted.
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

    /// Reconstruct and lower the admitted translation challenge, returning
    /// detailed checker diagnostics whenever admission fails.
    ///
    /// # Errors
    /// Returns a formatted diagnostic error string when parsing, admission, or
    /// translation lowering fails.
    pub fn translation_with_diagnostics(
        definitions: &str,
        base: &str,
        registry: &BTreeSet<PropertyTypeName>,
    ) -> Result<Batch, String> {
        translation_with_tenant_diagnostics(definitions, base, registry, None)
    }

    /// Tenant-aware variant of [`translation_with_diagnostics`].
    ///
    /// # Errors
    /// Returns a formatted diagnostic error string when parsing, admission, or
    /// translation lowering fails.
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

    /// Lower the admitted one-create challenge using the declared finite bounds.
    ///
    /// # Errors
    /// The declarations, base, or bounds cannot generate the challenge.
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
    }
    diagnostics
}

fn status_advice(
    checks: &serde_json::Value,
    scope: &serde_json::Value,
    diagnostics: &mut Vec<RefusalDiagnostic>,
) {
    if let Some(row) = checks
        .get("governance")
        .filter(|row| row.get("status").and_then(serde_json::Value::as_str) == Some("invalid"))
    {
        diagnostics.push(advisory(
            "governance",
            "invalid",
            std::slice::from_ref(row),
            scope,
        ));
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
            let Some(items) = checks
                .get(engine)
                .and_then(|r| r.get(*key))
                .and_then(serde_json::Value::as_array)
                .filter(|items| !items.is_empty())
            else {
                continue;
            };
            if matches!(*key, "nonTrivialDuplicates" | "rogueBlastRadius") {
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

fn active_findings(key: &str, items: &[serde_json::Value]) -> Vec<serde_json::Value> {
    items
        .iter()
        .filter(|item| {
            if key == "nonTrivialDuplicates" {
                return item.get("waived").and_then(serde_json::Value::as_bool) != Some(true);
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

pub(crate) fn check_retained_disclosure<E: norn_cell::engine::SqlEngine>(
    store: &norn_cell::store::HostStore<E>,
    catalog: Option<&norn_checker::EffectiveCatalog>,
    metrics: &[norn_ir::MetricDefinition],
) -> Result<(), crate::refusal::Refusal> {
    use crate::cell_definitions::refused;
    use crate::refusal::Refusal;
    let Some(catalog) = catalog else {
        return Ok(());
    };
    let marked = norn_checker::metric::retained_metric_markings(metrics, catalog);
    if !marked.is_empty() {
        return Err(refused(RefusalDiagnostic::from_checker(&marked, "")));
    }
    let reader = store.read();
    let mut bytes = 16_usize * 1024 * 1024;
    for kind in ["question", "dashboard"] {
        let mut after = None;
        loop {
            let page = reader
                .retained_definitions(kind, false, after.as_deref(), 32)
                .map_err(Refusal::host)?;
            let done = page.len() < 32;
            for record in page {
                let def = record.definition;
                bytes = bytes.checked_sub(def.payload.len()).ok_or_else(|| {
                    refused(vec![RefusalDiagnostic::error(
                        "verification.analysis.refused",
                        "saved-question verification exceeds 16 MiB",
                        "/artifacts",
                    )])
                })?;
                let value: serde_json::Value =
                    serde_json::from_str(&def.payload).map_err(Refusal::host)?;
                let check = |doc: &serde_json::Value| -> Result<(), Refusal> {
                    let question = serde_json::from_value(doc.clone()).map_err(Refusal::host)?;
                    let findings = norn_checker::metric::retained_question_markings(
                        metrics, &question, catalog,
                    );
                    if findings.is_empty() {
                        return Ok(());
                    }
                    let mut placed = RefusalDiagnostic::from_checker(&findings, "");
                    for d in &mut placed {
                        d.span = None;
                        d.message = format!("saved {kind} {}: {}", def.id, d.message);
                    }
                    Err(refused(placed))
                };
                if kind == "question" {
                    check(&value)?;
                } else if let Some(tiles) = value.get("tiles").and_then(serde_json::Value::as_array)
                {
                    for q in tiles.iter().filter_map(|t| t.get("question")) {
                        check(q)?;
                    }
                }
                after = Some(def.id);
            }
            if done {
                break;
            }
        }
    }
    Ok(())
}
