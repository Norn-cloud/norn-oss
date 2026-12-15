//! `norn-checker`: shared contract/lifecycle diagnostics.
//!
//! Ring 0 is pure, portable and synchronous. See the boundary registry for dependencies.
//! `norn-ir` holds the typed IR and this crate owns admission checks.
//!
//! Moved the existing validators out of `norn-ir` with zero
//! behaviour change: artifact-envelope and graph-load checks ([`envelope`]),
//! ontology packs ([`ontology`]), sealing (`sealing`), the quantity-ledger
//! checker and posting boundary ([`quantity_ledger`], [`posting`]). They still
//! emit the legacy [`norn_ir::Diagnostic`] wire type; [`Diagnostic`] is the
//! checker model with stable codes and JSON-pointer [`Span`]s that they map
//! onto. Every code is registered in [`codes`], and [`diagnostics_to_json`]
//! is the stable JSON output.
//!
//! [`check_artifact_set_with_receipt`] issues the [`CheckReceipt`] of an
//! artifact-set check: the set's identity, the resource-limit profile, the
//! ZEN Expression type environment and checker profile, the checker version,
//! and a digest of the findings ([`receipt`]).

#![deny(clippy::disallowed_types)]

pub mod action_set;
pub mod admission_analysis;
pub mod agent;
pub mod anchoring;
pub mod artifact_set;
/// Pure admission checks for the `automation` retained-definition kind (`AUTOMATION-1`).
pub mod automation;
pub mod cardinality;
pub mod classification;
pub mod codes;
pub mod completeness;
mod concept_roles;
pub mod connector_path;
pub mod consistency;
pub mod consumption;
pub(crate) mod core_expr;
pub mod core_preservation;
/// Data-path lockfile and monotone-widening semantic delta gate (`#409`).
pub mod data_path_lock;
pub mod decision_links;
mod defined_concepts;
pub mod definition_catalog;
pub(crate) mod definitions_diff;
pub mod deontic;
pub mod derivation_bounds;
mod diagnostic;
pub(crate) mod engine_release;
pub mod entity_artifacts;
pub mod entity_instance;
pub mod entity_lowering;
pub mod entity_model;
mod entity_model_origin;
pub mod entity_scopes;
pub mod envelope;
pub mod exact_rational;
mod expression_diagnostics;
mod finite;
/// The `perform` records of a lowered flow's decide rule.
pub mod flow_performs;
pub mod flow_source_map;
pub mod formal;
pub mod function;
/// Per-rule grades and the `norn-checker/grades@1` sidecar (`GRADE-1`).
pub mod grades;
pub mod graph;
/// Record-level ZEN guard expression admission and evaluation (`AUTOMATION-1`).
pub mod guard_expr;
pub mod hygiene;
pub mod ifc;
/// Closure-keyed structural admission evidence reuse.
pub(crate) mod incremental;
mod inheritance;
pub mod interfaces;
pub mod jdm_profile;
pub mod labels;
pub(crate) mod law_core;
mod law_settings;
pub mod layout;
/// Typed Core admission and facts for lifecycle transition guards.
pub mod lifecycle_guard;
pub mod lifecycle_soundness;
pub mod lifecycle_writes;
pub mod lifecycles;
pub mod lint;
pub mod mapping;
mod markings;
pub mod metric;
pub(crate) mod metric_interchange;
mod model;
mod model_privacy;
pub mod partition_analysis;
pub mod posting;
pub mod soundness;
pub mod source_agreement;
pub mod structural;
pub mod table_analysis;
pub(crate) mod tool_effect;
mod unit_admission;
pub use metric::check_metrics_and_questions;
pub mod explain;
pub mod law_enrollment;
pub mod law_examples;
pub mod law_exceptions;
pub mod law_honesty;
pub mod law_support;
pub mod naming_series;
pub mod norm_precedence;
pub mod object_types;
pub mod obligations;
pub mod ontology;
pub mod parameter;
mod parameter_window;
mod predicate_property;
mod predicate_slice;
pub mod principal_inputs;
pub mod property_codec;
pub mod property_types;
pub mod quantity_ledger;
pub mod receipt;
pub mod red_team;
mod residual_slicer;
pub mod ripple;
pub mod rule_bindings;
pub(crate) mod sealing;
mod slice_access;
mod source_commands;
pub mod source_schema;
pub mod tool_ports;
pub mod transform;
pub mod typed_roots;
mod typed_roots_post_slice;
pub mod v2_ext;
mod v2_mc;
pub mod verification;
mod webhook_binding;

pub use action_set::{check_action_firing, check_action_set};
pub use agent::{AgentContext, check_agent};
pub use anchoring::{ANCHORING_FORMAT, AnchoringFinding, AnchoringReport, analyze_anchoring};
pub use artifact_set::{
    CheckObserver, CheckPhase, CheckPhaseEvent, ResolvedArtifactSet, Ring0ArtifactSetPhases,
    check_artifact_set, check_artifact_set_observed, check_artifact_set_ring0_phases,
    check_artifact_set_ring0_phases_observed, may_reference, resolve_artifact_set, scope_conflict,
};
pub use codes::{CodeEntry, Tier, conformance_manifest};
pub use core_preservation::check_core_preservation_set;
pub use data_path_lock::{
    DATA_PATH_LOCK_FORMAT, DATA_PATH_LOCK_REVIEW_REQUIRED, DataPathDelta, DataPathEntry,
    DataPathLockfile, DeltaVerdict, derive_data_path_lockfile, diff_data_path_lockfiles,
};
pub use definitions_diff::{
    AdditivityChange, DefinitionDiff, DefinitionId, Narrowing, diff_definition_sets,
};
pub use diagnostic::{
    CounterexampleWitness, DIAGNOSTICS_FORMAT, Diagnostic, DiagnosticCode, DiagnosticRemediation,
    DiagnosticSeverity, DiagnosticWitness, RemediationHint, SourceSpan, Span, StructuralEvidence,
    WitnessMove, WitnessSide, WitnessStep, diagnostics_to_json,
};
pub use engine_release::{ENGINE_DOWNGRADE, ENGINE_UNKNOWN_VERSION, ENGINE_UPGRADE_UNSUPPORTED};
pub use entity_artifacts::{
    EntityArtifactSetContext, TenantLayer, check_artifact_set_entity_model, check_entity_artifacts,
    check_property_type_catalog_local,
};
pub use entity_instance::{
    ComputedInputs, EffectiveCatalog, EffectiveKey, EffectiveKind, EffectiveLifecycle,
    EffectiveLink, EffectiveObjectType, EffectiveProperty, IDENTITY_COLLISION, IDENTITY_REUSE,
    IDENTITY_REUSE_MESSAGE, InstanceError, InvariantPresence, KeyComponent, LinkPresence,
    PostCreateMutability, PropertyKind, Unsupported, WriteAuthority, normalize_text,
};
pub use entity_lowering::{
    EntityForm, EntityObjectType, LoweredRelation, entity_object_type, entity_v1_deprecation,
    lower_cardinality_v1, lower_entity_v1, lower_relation_v1, relation_link,
};
pub use entity_model::{
    EffectiveViewRefused, EntityContext, EntityModel, check_entity_model, check_interface_local,
    check_object_type_extension_local, check_object_type_local, effective_object_types,
};
pub use envelope::{ArtifactValidation, plan_graph_load, validate_artifact};
pub use flow_source_map::validate_flow_source_map;
pub use formal::{
    AgreementReport, AgreementVerdict, AllenRelation, Bound, BrokenTransition, DeterministicLts,
    FairLivelockLasso, GuardEntailment, GuardLoweringResult, GuardSatResult, LassoStep,
    LawLockApproval, LawLockReport, LawLockVerdict, LawSetEntryStatus, LawSetLockEntry,
    LawSetLockReport, LivenessEdge, LivenessGraph, LivenessVerdict, LockEvidence, MAX_DNF_BRANCHES,
    MinimalMachine, MinimizationReport, MisreadDetail, OctagonConstraint, OctagonDomain,
    OctagonError, QuotientTransition, RedundantStateGroup, SizeChange, SizeChangeGraph,
    StateObservation, StrandedReason, StrandedState, SymbolicWitness, TerminationVerdict,
    TraceStep, TransitionModeKey, TransitionSignature, TransitionTriggerKey, UpgradeLts,
    UpgradeTransition, UpgradeVerdict, VarId, add_allen_relation, check_fair_liveness,
    check_guard_entailment, check_guard_satisfiable, check_guards_overlap, check_law_set_lock,
    check_law_set_lock_with_approvals, check_law_weakening, check_lifecycle_upgrade,
    check_size_change_termination, check_stuttering_simulation, extract_integer_model,
    lower_guard_conjunction, minimize_lifecycle, minimize_lts, verify_octagon_witness,
    verify_symbolic_agreement,
};
pub use incremental::{Admission, AdmissionCache, EvidenceOrigin, JobEvidence};
pub use jdm_profile::{RuleClosure, RuleClosureError, rule_closure};
pub use layout::{
    PreparedArtifact, extract_inline_layout, hydrate_inline_layout,
    layout_merge_conflict_diagnostic, prepare_artifact_source, prune_layout,
    widget_list_column_key,
};
pub use lifecycle_writes::check_lifecycle_write_set;
pub use lifecycles::{
    DeclaredLifecycle, LifecycleWrite, check_lifecycle_writes, check_transition_firing,
    declared_lifecycles,
};
pub use markings::{marking_catalog_from_artifacts, path_markings};
pub use metric_interchange::{
    OntologyBinding, admit_metric_ir, export_osi, generate_metric_ir, import_metricflow,
    import_osi, ontology_projection,
};
pub use naming_series::{NamingPatternError, NamingPatternToken, parse_naming_series_pattern};
pub use object_types::check_object_type_defs;
pub use ontology::{
    LinkCoverage, ontology_term_is_a, validate_link_registry, validate_ontology_instance,
    validate_ontology_instance_in_registry, validate_ontology_pack, validate_ontology_registry,
};
pub use property_types::{check_property_type_defs, resolved_property_type};
pub use receipt::{
    ArtifactRef, ArtifactSetRef, CheckReceipt, CheckedArtifactSet, DiagnosticsDigest,
    IDENTIFIER_ADMISSION_PROFILE, ReceiptError, ReceiptSources, ReceiptVersion, SetCheck,
    admission_receipt_sha256, check_artifact_set_for_install,
    check_artifact_set_for_install_with_flow_source_map, check_artifact_set_with_flow_source_map,
    check_artifact_set_with_receipt, check_artifact_set_with_verified_receipt,
    check_artifact_set_with_verified_receipt_by, recover_legacy_admission_receipt,
    verify_admission_receipt,
};
pub use residual_slicer::{
    LawCertificate, LawSite, ResidualCheck, ResidualPlan, ResidualReason, SliceRefusal,
    residual_runtime_checks, slice_residual_plan,
};

pub use ripple::{
    BudgetRefusal, DEFAULT_RIPPLE_BUDGET, ImpactKind, RIPPLE_FORMAT, RippleEntry, RippleReport,
    RippleStatus, compute_ripple_effects, compute_ripple_effects_with_budget,
};
pub use sealing::{
    seal, validate_customization_overlay, validate_runtime_capability_backstop,
    validate_seal_upgrade,
};
pub use tool_effect::{
    EFFECT_INVALID, EFFECT_KEY_FIXED, EFFECT_KEY_NOT_INPUT, EFFECT_NO_DEDUP_CONTRACT,
    EFFECT_QUERY_CONTRACT, EFFECT_RECONCILE_NOT_QUERY, Effect, EffectRefusal,
    TOOL_EFFECT_EXTENSION, check_effect, check_reconcile,
};
pub use typed_roots::decode_artifact_json;

/// Check one artifact envelope and return every finding in the checker
/// [`Diagnostic`] model. The artifact is valid when no returned finding
/// satisfies [`Diagnostic::is_error`]; informational notes may remain.
///
/// Same checks, codes, and messages as [`validate_artifact`]; only the
/// location is re-expressed as a JSON-pointer [`Span`], resolved against the
/// envelope's wire JSON (see [`Span::from_legacy_path_in`]).
/// `ArtifactPayload::Widget` fails closed here with
/// [`codes::WIDGET_RING1_REQUIRED`] because widget validation lives in Ring-1
/// `norn-ui-checker`.
#[must_use]
pub fn check_artifact(artifact: &norn_ir::ArtifactEnvelope) -> Vec<Diagnostic> {
    use std::borrow::Cow;

    if let Some(finding) = definition_catalog::catalog_write(artifact) {
        return vec![finding];
    }
    let (normalized, findings) = match crate::layout::normalize_artifact_cow(artifact) {
        Ok((normalized, _layout)) => (normalized, Vec::new()),
        Err(findings) => (Cow::Borrowed(artifact), findings),
    };
    let mut checked = check_normalized_artifact_inner(artifact, &normalized);
    merge_unique_findings(&mut checked, findings);
    checked
}

pub(crate) fn check_normalized_artifact(artifact: &norn_ir::ArtifactEnvelope) -> Vec<Diagnostic> {
    if let Some(finding) = definition_catalog::catalog_write(artifact) {
        return vec![finding];
    }
    check_normalized_artifact_inner(artifact, artifact)
}

fn check_normalized_artifact_inner(
    source_artifact: &norn_ir::ArtifactEnvelope,
    normalized: &norn_ir::ArtifactEnvelope,
) -> Vec<Diagnostic> {
    let (legacy, locations) = crate::envelope::collect_artifact_diagnostics(normalized);
    let document = if legacy.is_empty() {
        None
    } else {
        serde_json::to_value(source_artifact).ok()
    };
    expression_diagnostics::convert(source_artifact, legacy, locations, document.as_ref())
}

pub(crate) fn merge_unique_findings(checked: &mut Vec<Diagnostic>, extra: Vec<Diagnostic>) {
    if extra.is_empty() {
        return;
    }
    let mut seen: std::collections::BTreeSet<(String, Option<String>, Option<String>)> = checked
        .iter()
        .map(|existing| {
            (
                existing.code.as_str().to_owned(),
                existing.artifact_id.clone(),
                existing.span.as_ref().map(|span| span.pointer.clone()),
            )
        })
        .collect();
    for finding in extra {
        let key = (
            finding.code.as_str().to_owned(),
            finding.artifact_id.clone(),
            finding.span.as_ref().map(|span| span.pointer.clone()),
        );
        if seen.insert(key) {
            checked.push(finding);
        }
    }
}

/// Decode an artifact envelope from its wire JSON and check it: the JSON/UI
/// admission path. Decode failures ([`decode_artifact_json`]) and envelope
/// findings ([`check_artifact`]) are both returned in the checker
/// [`Diagnostic`] model, with spans resolved against `value`.
/// `ArtifactPayload::Widget` fails closed here with
/// [`codes::WIDGET_RING1_REQUIRED`]; use Ring-1 `norn-ui-checker` to validate
/// widget envelopes.
#[must_use]
pub fn check_artifact_json(value: &serde_json::Value) -> Vec<Diagnostic> {
    if let Some(finding) = definition_catalog::catalog_write_json(value) {
        return vec![finding];
    }
    match decode_artifact_json(value) {
        Ok(artifact) => {
            let mut diagnostics = check_artifact(&artifact);
            let source = expression_diagnostics::json_source_span(value);
            for diagnostic in &mut diagnostics {
                expression_diagnostics::attach_source_span(diagnostic, source);
            }
            diagnostics
        }
        Err(legacy) => legacy
            .into_iter()
            .map(|diagnostic| Diagnostic::from_legacy_in(diagnostic, value))
            .collect(),
    }
}

/// Single-cell execution diagnostic shared with runtime admission.
pub mod execution_profile;

/// Whether `text` is a timestamp the engine admits: the RFC 3339 subset that
/// the mapping's `timestamp(...)` coercion and stored timestamps accept.
/// Callers outside the admission path (upload column typing) classify with
/// this instead of a looser parser of their own.
#[must_use]
pub fn is_canonical_timestamp(text: &str) -> bool {
    norn_expr::temporal::canonical_timestamp(text).is_ok()
}

#[cfg(test)]
pub(crate) fn hegel(cases: u64, test: impl FnMut(norn_testkit::hegel::TestCase)) {
    norn_testkit::assert_hegel(cases, test);
}

#[cfg(test)]
pub(crate) fn ints<T: norn_testkit::hegel::generators::Integer>(
    lo: T,
    hi: T,
) -> norn_testkit::hegel::generators::IntegerGenerator<T> {
    norn_testkit::hegel::generators::integers()
        .min_value(lo)
        .max_value(hi)
}
