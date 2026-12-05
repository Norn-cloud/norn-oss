//! `norn-checker`: shared contract/lifecycle diagnostics.
//!
//! Ring 0 — pure, portable semantic core; see `AGENTS.md` for the allowed and
//! forbidden dependencies. `norn-ir` holds the typed IR; every check over it
//! lives here (SKELETON.md: "`validate_*` functions move to `norn-checker`").
//!
//! Moved the existing validators out of `norn-ir` with zero
//! behaviour change: artifact-envelope and graph-load checks ([`envelope`]),
//! ontology packs ([`ontology`]), sealing ([`sealing`]), the quantity-ledger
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
pub mod agent;
pub mod anchoring;
pub mod artifact_set;
/// Pure admission checks for the `automation` retained-definition kind (`AUTOMATION-1`).
pub mod automation;
pub mod classification;
pub mod codes;
mod concept_roles;
pub mod connector_path;
pub mod consistency;
pub mod core_preservation;
pub mod decision_links;
mod defined_concepts;
pub mod definition_catalog;
pub mod definitions_diff;
pub mod deontic;
mod diagnostic;
pub mod engine_release;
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
/// Closure-keyed structural admission evidence reuse.
pub mod incremental;
mod inheritance;
pub mod interfaces;
pub mod jdm_profile;
pub mod labels;
pub mod layout;
pub mod lifecycle_soundness;
pub mod lifecycle_writes;
pub mod lifecycles;
pub mod lint;
pub mod mapping;
mod markings;
pub mod metric;
pub mod metric_interchange;
mod model;
mod model_privacy;
pub mod posting;
pub mod soundness;
pub mod source_agreement;
pub mod structural;
pub mod table_analysis;
pub mod tool_effect;
mod unit_admission;
mod unit_codes;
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
pub mod ripple;
pub mod rule_bindings;
pub mod sealing;
mod source_commands;
pub mod source_schema;
pub mod tool_ports;
pub mod transform;
pub mod typed_roots;
mod typed_roots_post_slice;
pub mod verification;

pub use action_set::{check_action_firing, check_action_set};
pub use agent::{AgentContext, check_agent};
pub use anchoring::{ANCHORING_FORMAT, AnchoringFinding, AnchoringReport, analyze_anchoring};
pub use artifact_set::{
    ResolvedArtifactSet, Ring0ArtifactSetPhases, check_artifact_set,
    check_artifact_set_ring0_phases, may_reference, resolve_artifact_set, scope_conflict,
};
pub use codes::{CodeEntry, Tier, conformance_manifest};
pub use core_preservation::check_core_preservation_set;
pub use definitions_diff::{
    AdditivityChange, DefinitionDiff, DefinitionId, Narrowing, diff_definition_sets,
};
pub use diagnostic::{
    CounterexampleWitness, DIAGNOSTICS_FORMAT, Diagnostic, DiagnosticCode, DiagnosticRemediation,
    DiagnosticSeverity, DiagnosticWitness, SourceSpan, Span, StructuralEvidence, WitnessMove,
    WitnessSide, WitnessStep, diagnostics_to_json,
};
pub use engine_release::{ENGINE_DOWNGRADE, ENGINE_UNKNOWN_VERSION, ENGINE_UPGRADE_UNSUPPORTED};
pub use entity_artifacts::{
    EntityArtifactSetContext, TenantLayer, check_artifact_set_entity_model, check_entity_artifacts,
    check_property_type_catalog_local,
};
pub use entity_instance::{
    ComputedInputs, EffectiveCatalog, EffectiveKey, EffectiveKind, EffectiveLifecycle,
    EffectiveLink, EffectiveObjectType, EffectiveProperty, IDENTITY_COLLISION, IDENTITY_REUSE,
    IDENTITY_REUSE_MESSAGE, InstanceError, KeyComponent, PostCreateMutability, PropertyKind,
    Unsupported, WriteAuthority, normalize_text,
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
pub use markings::marking_catalog_from_artifacts;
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

pub use ripple::{
    BudgetRefusal, DEFAULT_RIPPLE_BUDGET, ImpactKind, RIPPLE_FORMAT, RippleEntry, RippleReport,
    RippleStatus, compute_ripple_effects, compute_ripple_effects_with_budget,
};
pub use sealing::{
    seal, validate_customization_overlay, validate_runtime_capability_backstop,
    validate_seal_upgrade,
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
    if let Some(finding) = definition_catalog::catalog_write(artifact) {
        return vec![finding];
    }
    let (normalized, findings) = match crate::layout::normalize_artifact(artifact) {
        Ok((normalized, _layout)) => (normalized, Vec::new()),
        Err(findings) => (artifact.clone(), findings),
    };
    let (legacy, locations) = crate::envelope::collect_artifact_diagnostics(&normalized);
    let document = serde_json::to_value(artifact).ok();
    let mut checked =
        expression_diagnostics::convert(artifact, legacy, locations, document.as_ref());
    for finding in findings {
        if !checked.iter().any(|existing| {
            existing.code == finding.code
                && existing.artifact_id == finding.artifact_id
                && existing.span.as_ref().map(|span| &span.pointer)
                    == finding.span.as_ref().map(|span| &span.pointer)
        }) {
            checked.push(finding);
        }
    }
    checked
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
mod ring0_boundary_tests {
    use crate::{Diagnostic, DiagnosticCode, DiagnosticSeverity, Span};

    #[test]
    fn ring0_widget_runs_shape_and_typed_root_before_emitting_ring1_required()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut malformed_widget: serde_json::Value = serde_json::from_str(include_str!(
            "../../../fixtures/ir/retail-replenishment.widget.json"
        ))?;
        // Include BOTH an unknown payload field (caught by `validate_root_shape`)
        // AND null `projectionHints` (caught by `check_typed_root`).
        if let Some(payload) = malformed_widget
            .get_mut("payload")
            .and_then(serde_json::Value::as_object_mut)
        {
            payload.insert(
                "unknownExtraField".to_owned(),
                serde_json::Value::Bool(true),
            );
            payload.insert("projectionHints".to_owned(), serde_json::Value::Null);
        } else {
            return Err("widget fixture payload must be an object".into());
        }
        let env: norn_ir::ArtifactEnvelope = serde_json::from_value(malformed_widget)?;

        let findings = crate::check_artifact(&env);
        let unknown_idx = findings.iter().position(|d| {
            d.is_error()
                && d.code.as_str() == "widget.validation.invalid_payload"
                && d.span
                    .as_ref()
                    .is_some_and(|s| s.pointer == "/payload/unknownExtraField")
        });
        let typed_root_idx = findings.iter().position(|d| {
            d.is_error()
                && d.code.as_str() == "widget.validation.invalid_payload"
                && d.span
                    .as_ref()
                    .is_some_and(|s| s.pointer == "/payload/projectionHints")
        });
        let ring1_required_idx = findings
            .iter()
            .position(|d| d.is_error() && d.code.as_str() == crate::codes::WIDGET_RING1_REQUIRED);

        assert!(
            unknown_idx.is_some(),
            "Ring-0 root-shape error must fire on widgets: {findings:#?}"
        );
        assert!(
            typed_root_idx.is_some(),
            "Ring-0 typed-root error must still fire even with unknown fields: {findings:#?}"
        );
        assert!(
            ring1_required_idx.is_some(),
            "Ring-0 must also fail closed with WIDGET_RING1_REQUIRED: {findings:#?}"
        );
        assert!(
            unknown_idx < typed_root_idx && typed_root_idx < ring1_required_idx,
            "Ring-0 order must be root-shape < typed-root < WIDGET_RING1_REQUIRED: {findings:#?}"
        );
        Ok(())
    }

    #[test]
    fn dedupe_findings_retains_higher_severity_on_key_collision() {
        let warning = Diagnostic {
            witness: None,
            code: DiagnosticCode::new("ir.validation.unsupported_version"),
            severity: DiagnosticSeverity::Warning,
            message: "advisory warning".to_owned(),
            span: Some(Span::pointer("/irVersion")),
            artifact_id: Some("a.widget".to_owned()),
            remediation: None,
        };
        let error = Diagnostic {
            severity: DiagnosticSeverity::Error,
            message: "unsupported IR version".to_owned(),
            ..warning.clone()
        };
        let info = Diagnostic {
            severity: DiagnosticSeverity::Info,
            message: "advisory info".to_owned(),
            ..warning.clone()
        };
        for pair in [
            [warning.clone(), error.clone()],
            [error.clone(), warning],
            [info, error],
        ] {
            let deduped = crate::entity_artifacts::dedupe_findings(pair);
            assert_eq!(deduped.len(), 1);
            assert_eq!(
                deduped.first().map(|d| &d.severity),
                Some(&DiagnosticSeverity::Error)
            );
        }
    }
}
