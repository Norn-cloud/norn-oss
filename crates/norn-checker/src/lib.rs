#![deny(clippy::disallowed_types)]

pub mod admission_analysis;
pub mod admitted_world;
mod admitted_world_core;
pub mod agent;
pub mod answerable;
pub mod artifact_set;
pub mod cardinality;
pub mod carried_markings;
pub mod codes;
pub mod connector_path;
pub mod consumption;
pub mod decision;
mod diagnostic;
pub(crate) mod engine_release;
pub mod entity_artifacts;
pub mod entity_instance;
pub mod entity_lowering;
pub mod entity_model;
pub mod entity_scopes;
pub mod envelope;
pub mod exact_rational;
pub mod execution_profile;
mod expression_diagnostics;
pub mod feature_reachability;
pub mod formal;
pub mod goal;
pub mod grades;
pub mod graph;
pub mod ifc;
pub(crate) mod incremental;
mod inheritance;
pub mod inherited_rules;
pub mod interfaces;
pub mod jdm_profile;
pub mod join_graph;
pub mod judged_fields;
pub mod labels;
pub mod law_honesty;
pub mod lcwa;
pub mod lifecycle_guard;
pub mod lifecycle_soundness;
pub mod lifecycle_writes;
pub mod lifecycles;
mod markings;
pub(crate) mod membership;
pub mod metric_interchange;
pub mod naming_series;
pub mod object_types;
pub mod obligations;
pub mod parameter;
pub mod partition_analysis;
pub mod policy_targets;
pub mod posting;
pub mod principal_inputs;
pub mod property_codec;
pub mod property_types;
pub mod quantity_ledger;
pub mod receipt;
pub mod red_team;
mod residual_slicer;
pub mod ripple;
pub mod setting_dates;
pub mod soundness;
pub mod table_analysis;
pub(crate) mod tool_effect;
pub mod tool_ports;
pub mod typed_roots;
mod unit_admission;
pub mod v2_ext;
mod v2_mc;
mod webhook_binding;

pub use admitted_world::{
    AdmittedAction, AdmittedActionRule, AdmittedViewPlan, AdmittedWorld, AdmittedWorldError,
    AdmittedWorldKey, EffectiveObjectMarkings, MakerBinding, ObservationIngress, OwnershipContract,
    ViewIfcTier, ViewPlanError, ViewWithheldReason, WithheldView, admit_view_plan, admit_world,
    admit_world_over_installed,
};
pub use agent::{AgentContext, check_agent};
pub use answerable::{
    ANSWERABLE_FORMAT, AnswerabilityBlocker, AnswerabilityContext, AnswerabilityReport,
    AnswerabilityRequest, ResolvedItem, ResolvedItemKind, check_answerable,
};
pub use artifact_set::{
    CheckObserver, CheckPhase, CheckPhaseEvent, ResolvedArtifactSet, Ring0ArtifactSetPhases,
    check_artifact_set, check_artifact_set_observed, check_artifact_set_ring0_phases,
    check_artifact_set_ring0_phases_observed, may_reference, resolve_artifact_set, scope_conflict,
};
pub use codes::{CodeEntry, Tier, conformance_manifest};
pub use diagnostic::{
    BoundedIncomplete, CounterexampleWitness, DIAGNOSTICS_FORMAT, Diagnostic, DiagnosticCode,
    DiagnosticRemediation, DiagnosticSeverity, DiagnosticWitness, RemediationHint, SourceSpan,
    Span, StructuralEvidence, WitnessMove, WitnessSide, WitnessStep, diagnostics_to_json,
};
pub use engine_release::{ENGINE_DOWNGRADE, ENGINE_UNKNOWN_VERSION, ENGINE_UPGRADE_UNSUPPORTED};
pub use entity_artifacts::{
    ConceptOwnership, EntityArtifactSetContext, TenantLayer, check_artifact_set_entity_model,
    check_entity_artifacts, check_property_type_catalog_local,
};
pub use entity_instance::{
    ComputedInputs, EffectiveCatalog, EffectiveKey, EffectiveKind, EffectiveLifecycle,
    EffectiveLink, EffectiveObjectType, EffectiveProperty, IDENTITY_COLLISION, IDENTITY_REUSE,
    IDENTITY_REUSE_MESSAGE, InstanceError, InvariantPresence, KeyComponent, LinkPresence,
    PostCreateMutability, PropertyKind, Unsupported, WriteAuthority, normalize_text,
};
pub use entity_lowering::{EntityForm, EntityObjectType, entity_object_type};
pub use entity_model::{
    EffectiveViewRefused, EntityContext, EntityModel, check_entity_model, check_interface_local,
    check_object_type_extension_local, check_object_type_local, effective_object_types,
    effective_object_types_as_saved,
};
pub use envelope::{ArtifactValidation, validate_artifact};
pub use expression_diagnostics::json_source_span_entry;
pub use feature_reachability::{
    FORMAT as FEATURE_REACHABILITY_FORMAT, analyze_feature_reachability,
    validate_feature_reachability_certificate,
};
pub use formal::{
    AllenRelation, Bound, GuardEntailment, GuardLoweringResult, GuardSatResult, LawLockReport,
    LawLockVerdict, LawSetEntryStatus, LawSetLockEntry, LawSetLockReport, LockEvidence,
    OctagonConstraint, OctagonDomain, OctagonError, VarId, add_allen_relation,
    check_guard_entailment, check_guard_satisfiable, check_guards_overlap, check_law_weakening,
    lower_guard_conjunction,
};
pub use incremental::{Admission, AdmissionCache, EvidenceOrigin, JobEvidence};
pub use jdm_profile::{RuleClosure, RuleClosureError, rule_closure};
pub use join_graph::{
    DEFAULT_MAX_JOIN_HOPS, JoinEdge, JoinEdgeCardinality, JoinGraph, JoinNode, JoinPath,
    JoinPathError, JoinPathOptions, JoinResolution, JoinStep, SharedHubBridge,
};
pub use lifecycles::{DeclaredLifecycle, declared_lifecycles};
pub use markings::{marking_catalog_from_artifacts, path_markings};
pub use metric_interchange::{
    OntologyBinding, admit_metric_ir, export_osi, export_ossie_v020, generate_metric_ir,
    import_metricflow, import_osi, ontology_projection,
};
pub use naming_series::{NamingPatternError, NamingPatternToken, parse_naming_series_pattern};
pub use object_types::check_object_type_defs;
pub use policy_targets::rules_without_effect;
pub use property_types::{check_property_type_defs, resolved_property_type};
pub use receipt::{
    ArtifactRef, ArtifactSetRef, CheckReceipt, CheckedArtifactSet, DiagnosticsDigest,
    IDENTIFIER_ADMISSION_PROFILE, ReceiptError, ReceiptSourceReader, ReceiptSources,
    ReceiptVersion, SetCheck, admission_receipt_sha256, check_artifact_set_for_install,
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
pub use tool_effect::{
    EFFECT_INVALID, EFFECT_KEY_FIXED, EFFECT_KEY_NOT_INPUT, EFFECT_NO_DEDUP_CONTRACT,
    EFFECT_QUERY_CONTRACT, EFFECT_RECONCILE_NOT_QUERY, Effect, EffectRefusal,
    TOOL_EFFECT_EXTENSION, check_effect, check_reconcile,
};
pub use typed_roots::{decode_artifact_json, decode_artifact_json_owned};

#[must_use]
pub fn check_artifact(artifact: &norn_ir::ArtifactEnvelope) -> Vec<Diagnostic> {
    let (legacy, locations) = crate::envelope::collect_artifact_diagnostics(artifact);
    let document = if legacy.is_empty() {
        None
    } else {
        serde_json::to_value(artifact).ok()
    };
    expression_diagnostics::convert(artifact, legacy, locations, document.as_ref())
}

#[must_use]
pub fn check_artifact_json(value: &serde_json::Value) -> Vec<Diagnostic> {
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
