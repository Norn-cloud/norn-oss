//! Ring-1 capability-gated UI-to-backend ontology anchoring checks.
//!
//! Pure, deterministic validation of `WidgetUx.semanticAnchors` and displayed
//! substructural objects against the scope-visible backend L1/L2 ontology,
//! keeping visual craft and layout 100% opaque:
//!
//! 1. `widget.ontology.unanchored_measure`
//! 2. `widget.ontology.unanchored_interval`
//! 3. `widget.ontology.approval_sod_bypass`
//! 4. `widget.ontology.substructural_double_fire`
//! 5. `widget.ontology.linear_orphan`
//! 6. `widget.ontology.lifecycle_incomplete`
//! 7. `widget.ontology.provenance_missing`
//! 8. `widget.ontology.unbound_trait`
//! 9. `widget.ontology.raw_value_escape`
//! 10. `widget.tier2.unwaived`

mod linear;
mod pool;
mod reverse;
pub mod telemetry;
mod tier;

pub use telemetry::{
    UI_COMPOSITION_FORMAT, UiCheckReport, UiCompositionTelemetry, analyze_ui_composition,
};

use std::collections::BTreeSet;

use norn_checker::consumption::reachable_states;
use norn_checker::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};
use norn_ir::{ArtifactEnvelope, ConsumptionMode, UiSemanticAnchor, WidgetUx};

use pool::{MeasurePropertyStatus, OntologyPool};

/// Stable Ring-1 `widget.ontology.*` (T3) diagnostic codes.
pub mod codes {
    /// A `MeasureDisplay` on a unit/currency-bearing or `core.Measure` property omits `bindsUnitOrCurrency`.
    pub const UNANCHORED_MEASURE: &str = "widget.ontology.unanchored_measure";
    /// An `IntervalView` on `core.TimeInterval` or an interval-bearing object omits required bounds, timezone, or order validation.
    pub const UNANCHORED_INTERVAL: &str = "widget.ontology.unanchored_interval";
    /// An `ApprovalGate` on `gov.Approval` omits separation-of-duties gating or resolution paths.
    pub const APPROVAL_SOD_BYPASS: &str = "widget.ontology.approval_sod_bypass";
    /// An `ActionTrigger` targeting an `affine` or `linear` object violates substructural double-fire guards.
    pub const SUBSTRUCTURAL_DOUBLE_FIRE: &str = "widget.ontology.substructural_double_fire";
    /// A widget displaying a `linear` object omits a discharge `ActionTrigger` for a reachable non-terminal state.
    pub const LINEAR_ORPHAN: &str = "widget.ontology.linear_orphan";
    /// A `LifecycleBadge` omits one or more reachable states of the bound backend lifecycle.
    pub const LIFECYCLE_INCOMPLETE: &str = "widget.ontology.lifecycle_incomplete";
    /// A `ProvenanceTrigger` bound to `core.Observation` or `core.Evidence` omits `exposesLineageAffordance`.
    pub const PROVENANCE_MISSING: &str = "widget.ontology.provenance_missing";
    /// A widget references an ontology type/action carrying a governed trait without a matching `UiSemanticAnchor`.
    pub const UNBOUND_TRAIT: &str = "widget.ontology.unbound_trait";
    /// A widget performs unsealed raw payload/property access or client-side collection aggregation.
    pub const RAW_VALUE_ESCAPE: &str = "widget.ontology.raw_value_escape";
    /// A Tier-2 escape hatch omits a valid structured waiver or duplicates a standard Tier-1 trait template.
    pub const TIER2_UNWAIVED: &str = "widget.tier2.unwaived";
}

const APPROVAL_ANCESTORS: &[&str] = &["gov.Approval"];
const PROVENANCE_ANCESTORS: &[&str] = &[
    "core.Observation",
    "core.Evidence",
    "norn.SourceEvidence",
    "norn.SourceDocument",
];

struct CheckCtx<'a> {
    owner: &'a ArtifactEnvelope,
    ux: &'a WidgetUx,
    ontology: &'a OntologyPool,
    findings: Vec<Diagnostic>,
}

impl CheckCtx<'_> {
    fn push(&mut self, code: &str, pointer: &str, message: String) {
        self.findings.push(Diagnostic {
            witness: None,
            code: DiagnosticCode::new(code),
            severity: DiagnosticSeverity::Error,
            message,
            span: Some(Span::pointer(pointer)),
            artifact_id: Some(self.owner.artifact_id.clone()),
            remediation: norn_checker::RemediationHint::Suggested(
                DiagnosticRemediation::FixDefinition,
            ),
        });
    }

    fn check_anchor(&mut self, index: usize, anchor: &UiSemanticAnchor) {
        let pointer = format!("/payload/ux/semanticAnchors/{index}");
        match anchor {
            UiSemanticAnchor::MeasureDisplay {
                slot,
                object_type,
                property,
                binds_unit_or_currency,
            } => self.check_measure(
                &pointer,
                slot,
                object_type,
                property,
                *binds_unit_or_currency,
            ),
            UiSemanticAnchor::IntervalView {
                slot,
                object_type,
                binds_start,
                binds_end,
                binds_timezone,
                validates_order,
            } => self.check_interval(
                &pointer,
                slot,
                object_type,
                (*binds_start, *binds_end, *binds_timezone, *validates_order),
            ),
            UiSemanticAnchor::ApprovalGate {
                slot,
                object_type,
                enforces_sod_in_enabled_when,
                exposes_approve,
                exposes_refuse_or_return,
            } => self.check_approval(
                &pointer,
                slot,
                object_type,
                (
                    *enforces_sod_in_enabled_when,
                    *exposes_approve,
                    *exposes_refuse_or_return,
                ),
            ),
            UiSemanticAnchor::ActionTrigger {
                slot,
                action_id,
                object_type,
                binds_idempotency_key,
                locks_on_pending,
                locks_on_terminal,
                resets_to_idle_after_success,
            } => self.check_action_trigger(
                &pointer,
                slot,
                action_id,
                object_type.as_deref(),
                (
                    *binds_idempotency_key,
                    *locks_on_pending,
                    *locks_on_terminal,
                    *resets_to_idle_after_success,
                ),
            ),
            UiSemanticAnchor::LifecycleBadge {
                slot,
                object_type,
                lifecycle_property,
                covered_states,
            } => self.check_lifecycle_badge(
                &pointer,
                slot,
                object_type,
                lifecycle_property,
                covered_states,
            ),
            UiSemanticAnchor::ProvenanceTrigger {
                slot,
                object_type,
                exposes_lineage_affordance,
            } => self.check_provenance(&pointer, slot, object_type, *exposes_lineage_affordance),
        }
    }

    fn check_measure(
        &mut self,
        pointer: &str,
        slot: &str,
        object_type: &str,
        property: &str,
        binds_unit_or_currency: bool,
    ) {
        match self
            .ontology
            .measure_property_status(object_type, property, &self.owner.scope)
        {
            MeasurePropertyStatus::RequiresUnitOrCurrency if !binds_unit_or_currency => {
                self.push(
                    codes::UNANCHORED_MEASURE,
                    pointer,
                    format!(
                        "widget slot {slot:?} renders measure property {property:?} on {object_type:?} without binding its unit or currency"
                    ),
                );
            }
            MeasurePropertyStatus::UnknownProperty => {
                self.push(
                    codes::UNANCHORED_MEASURE,
                    pointer,
                    format!(
                        "widget slot {slot:?} references unknown property {property:?} on {object_type:?}"
                    ),
                );
            }
            MeasurePropertyStatus::RequiresUnitOrCurrency | MeasurePropertyStatus::Unitless => {}
        }
    }

    fn check_provenance(
        &mut self,
        pointer: &str,
        slot: &str,
        object_type: &str,
        exposes_lineage_affordance: bool,
    ) {
        if !exposes_lineage_affordance
            && self
                .ontology
                .implements_or_extends(object_type, PROVENANCE_ANCESTORS)
        {
            self.push(
                codes::PROVENANCE_MISSING,
                pointer,
                format!(
                    "widget provenance slot {slot:?} bound to {object_type:?} omits an inspectable lineage affordance"
                ),
            );
        }
    }

    fn check_interval(
        &mut self,
        pointer: &str,
        slot: &str,
        object_type: &str,
        flags: (bool, bool, bool, bool),
    ) {
        if !self
            .ontology
            .is_interval_object(object_type, &self.owner.scope)
        {
            return;
        }
        let (binds_start, binds_end, binds_timezone, validates_order) = flags;
        let mut missing = Vec::new();
        if !binds_start {
            missing.push("bindsStart");
        }
        if !binds_end {
            missing.push("bindsEnd");
        }
        if !binds_timezone {
            missing.push("bindsTimezone");
        }
        if !validates_order {
            missing.push("validatesOrder");
        }
        if !missing.is_empty() {
            self.push(
                codes::UNANCHORED_INTERVAL,
                pointer,
                format!(
                    "widget slot {slot:?} binds interval object type {object_type:?} but omits {}",
                    missing.join(", "),
                ),
            );
        }
    }

    fn check_approval(
        &mut self,
        pointer: &str,
        slot: &str,
        object_type: &str,
        flags: (bool, bool, bool),
    ) {
        if !self
            .ontology
            .implements_or_extends(object_type, APPROVAL_ANCESTORS)
        {
            return;
        }
        let (enforces_sod, exposes_approve, exposes_refuse_or_return) = flags;
        let mut missing = Vec::new();
        if !enforces_sod {
            missing.push("enforcesSodInEnabledWhen");
        }
        if !exposes_approve {
            missing.push("exposesApprove");
        }
        if !exposes_refuse_or_return {
            missing.push("exposesRefuseOrReturn");
        }
        if !missing.is_empty() {
            self.push(
                codes::APPROVAL_SOD_BYPASS,
                pointer,
                format!(
                    "widget approval slot {slot:?} on {object_type:?} omits {}",
                    missing.join(", "),
                ),
            );
        }
    }

    fn check_action_trigger(
        &mut self,
        pointer: &str,
        slot: &str,
        action_id: &str,
        declared_object_type: Option<&str>,
        flags: (bool, bool, bool, bool),
    ) {
        let Some(root) = self.ontology.resolve_action(self.owner, self.ux, action_id) else {
            self.push(
                codes::SUBSTRUCTURAL_DOUBLE_FIRE,
                pointer,
                format!(
                    "widget action slot {slot:?} references unresolved action {action_id:?} matching neither a widget action binding nor a known action artifact"
                ),
            );
            return;
        };
        let action_target = self.ontology.action_root_target_object(root);
        let declared = declared_object_type.map(|raw| self.ontology.resolve_object_name(raw));
        let eff_of = |name: &str| self.ontology.consumption.effective_object_consumption(name);
        let (target_name, effective, incompatible_decl) = match (action_target, declared) {
            (Some(act_target), Some(decl)) => {
                let eff = eff_of(&decl).max(eff_of(&act_target));
                if self.ontology.is_subtype_of(&decl, &act_target) {
                    (decl, eff, None)
                } else {
                    (act_target.clone(), eff, Some((decl, act_target)))
                }
            }
            (Some(act_target), None) => (act_target.clone(), eff_of(&act_target), None),
            (None, Some(decl)) => (decl.clone(), eff_of(&decl), None),
            (None, None) => return,
        };
        if effective < ConsumptionMode::Affine {
            return;
        }
        let (binds_idempotency, locks_pending, locks_terminal, resets_to_idle) = flags;
        let mut violations = Vec::new();
        if let Some((decl, act_target)) = incompatible_decl {
            violations.push(format!(
                "declared objectType {decl:?} is incompatible with action target {act_target:?}"
            ));
        }
        if !binds_idempotency {
            violations.push("bindsIdempotencyKey".to_owned());
        }
        if !locks_pending {
            violations.push("locksOnPending".to_owned());
        }
        if !locks_terminal {
            violations.push("locksOnTerminal".to_owned());
        }
        if resets_to_idle {
            violations.push("resetsToIdleAfterSuccess must be false".to_owned());
        }
        if !violations.is_empty() {
            self.push(
                codes::SUBSTRUCTURAL_DOUBLE_FIRE,
                pointer,
                format!(
                    "widget action slot {slot:?} ({action_id:?}) targets {:?} object type {target_name:?} with unsafe double-fire settings: {}",
                    effective.as_str(),
                    violations.join(", "),
                ),
            );
        }
    }

    fn check_lifecycle_badge(
        &mut self,
        pointer: &str,
        slot: &str,
        object_type: &str,
        lifecycle_property: &str,
        covered_states: &[String],
    ) {
        let resolved = self.ontology.resolve_object_name(object_type);
        let lifecycles = self
            .ontology
            .consumption
            .effective_lifecycles(&resolved, &self.owner.scope);
        let Some((_, lifecycle)) = lifecycles
            .iter()
            .find(|(prop, _)| prop.as_str() == lifecycle_property)
        else {
            self.push(
                codes::LIFECYCLE_INCOMPLETE,
                pointer,
                format!(
                    "widget lifecycle badge slot {slot:?} references unknown lifecycle {lifecycle_property:?} on {resolved:?}",
                ),
            );
            return;
        };
        let covered: BTreeSet<&str> = covered_states.iter().map(String::as_str).collect();
        let missing: Vec<&str> = reachable_states(lifecycle)
            .into_iter()
            .filter(|state| !covered.contains(state))
            .collect();
        if !missing.is_empty() {
            self.push(
                codes::LIFECYCLE_INCOMPLETE,
                pointer,
                format!(
                    "widget lifecycle badge slot {slot:?} on {resolved:?}.{lifecycle_property:?} omits reachable states: {}",
                    missing.join(", "),
                ),
            );
        }
    }
}

/// Check Ring-1 UI-to-backend ontology anchoring laws for one widget UX contract.
#[must_use]
pub fn check(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    pool: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    check_in(owner, ux, pool.iter())
}

pub(crate) fn check_in<'a>(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    pool: impl IntoIterator<Item = &'a ArtifactEnvelope>,
) -> Vec<Diagnostic> {
    let ontology = OntologyPool::build(pool);
    let mut ctx = CheckCtx {
        owner,
        ux,
        ontology: &ontology,
        findings: Vec::new(),
    };
    for (index, anchor) in ux.semantic_anchors.iter().enumerate() {
        ctx.check_anchor(index, anchor);
    }
    ctx.check_linear_orphans();
    let _ = ctx.check_reverse_trait_coverage();
    ctx.check_raw_value_escapes();
    let _ = ctx.check_tier_gating();
    ctx.findings
}
