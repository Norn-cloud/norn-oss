//! Ring-1 capability-gated UI-to-backend ontology anchoring checks.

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

/// Stable Ring-1 `widget.ontology.*` diagnostic codes.
pub mod codes {
    pub const UNANCHORED_MEASURE: &str = "widget.ontology.unanchored_measure";
    pub const UNANCHORED_INTERVAL: &str = "widget.ontology.unanchored_interval";
    pub const APPROVAL_SOD_BYPASS: &str = "widget.ontology.approval_sod_bypass";
    pub const SUBSTRUCTURAL_DOUBLE_FIRE: &str = "widget.ontology.substructural_double_fire";
    pub const LINEAR_ORPHAN: &str = "widget.ontology.linear_orphan";
    pub const LIFECYCLE_INCOMPLETE: &str = "widget.ontology.lifecycle_incomplete";
    pub const PROVENANCE_MISSING: &str = "widget.ontology.provenance_missing";
    pub const UNBOUND_TRAIT: &str = "widget.ontology.unbound_trait";
    pub const RAW_VALUE_ESCAPE: &str = "widget.ontology.raw_value_escape";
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

    #[expect(
        clippy::too_many_lines,
        reason = "single-pass dispatch over all semantic anchor variants"
    )]
    fn check_anchor(&mut self, index: usize, anchor: &UiSemanticAnchor) {
        let ptr = format!("/payload/ux/semanticAnchors/{index}");
        match anchor {
            UiSemanticAnchor::MeasureDisplay {
                slot,
                object_type,
                property,
                binds_unit_or_currency,
            } => match self.ontology.measure_property_status(
                object_type,
                property,
                &self.owner.scope,
            ) {
                MeasurePropertyStatus::RequiresUnitOrCurrency if !binds_unit_or_currency => {
                    self.push(
                        codes::UNANCHORED_MEASURE,
                        &ptr,
                        format!("slot {slot:?} renders measure {property:?} on {object_type:?} without unit or currency"),
                    );
                }
                MeasurePropertyStatus::UnknownProperty => self.push(
                    codes::UNANCHORED_MEASURE,
                    &ptr,
                    format!(
                        "slot {slot:?} references unknown property {property:?} on {object_type:?}"
                    ),
                ),
                MeasurePropertyStatus::RequiresUnitOrCurrency | MeasurePropertyStatus::Unitless => {
                }
            },
            UiSemanticAnchor::IntervalView {
                slot,
                object_type,
                binds_start,
                binds_end,
                binds_timezone,
                validates_order,
            } => {
                if !self
                    .ontology
                    .is_interval_object(object_type, &self.owner.scope)
                {
                    return;
                }
                let missing = missing_flags(&[
                    (!binds_start, "bindsStart"),
                    (!binds_end, "bindsEnd"),
                    (!binds_timezone, "bindsTimezone"),
                    (!validates_order, "validatesOrder"),
                ]);
                if !missing.is_empty() {
                    let msg = format!("slot {slot:?} on {object_type:?} omits {missing}");
                    self.push(codes::UNANCHORED_INTERVAL, &ptr, msg);
                }
            }
            UiSemanticAnchor::ApprovalGate {
                slot,
                object_type,
                enforces_sod_in_enabled_when,
                exposes_approve,
                exposes_refuse_or_return,
            } => {
                if !self
                    .ontology
                    .implements_or_extends(object_type, APPROVAL_ANCESTORS)
                {
                    return;
                }
                let missing = missing_flags(&[
                    (!enforces_sod_in_enabled_when, "enforcesSodInEnabledWhen"),
                    (!exposes_approve, "exposesApprove"),
                    (!exposes_refuse_or_return, "exposesRefuseOrReturn"),
                ]);
                if !missing.is_empty() {
                    let msg = format!("approval slot {slot:?} on {object_type:?} omits {missing}");
                    self.push(codes::APPROVAL_SOD_BYPASS, &ptr, msg);
                }
            }
            UiSemanticAnchor::ActionTrigger {
                slot,
                action_id,
                object_type,
                binds_idempotency_key,
                locks_on_pending,
                locks_on_terminal,
                resets_to_idle_after_success,
            } => self.check_action_trigger(
                &ptr,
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
            } => {
                let resolved = self.ontology.resolve_object_name(object_type);
                let lifecycles = self
                    .ontology
                    .consumption
                    .effective_lifecycles(&resolved, &self.owner.scope);
                let Some((_, lifecycle)) = lifecycles
                    .iter()
                    .find(|(p, _)| p.as_str() == lifecycle_property)
                else {
                    self.push(
                        codes::LIFECYCLE_INCOMPLETE,
                        &ptr,
                        format!("lifecycle badge {slot:?} references unknown lifecycle {lifecycle_property:?} on {resolved:?}"),
                    );
                    return;
                };
                let covered: BTreeSet<&str> = covered_states.iter().map(String::as_str).collect();
                let missing: Vec<&str> = reachable_states(lifecycle)
                    .into_iter()
                    .filter(|s| !BTreeSet::contains(&covered, *s))
                    .collect();
                if !missing.is_empty() {
                    self.push(
                        codes::LIFECYCLE_INCOMPLETE,
                        &ptr,
                        format!(
                            "lifecycle badge {slot:?} on {resolved:?}.{lifecycle_property:?} omits states: {}",
                            missing.join(", ")
                        ),
                    );
                }
            }
            UiSemanticAnchor::ProvenanceTrigger {
                slot,
                object_type,
                exposes_lineage_affordance,
            } => {
                if !exposes_lineage_affordance
                    && self
                        .ontology
                        .implements_or_extends(object_type, PROVENANCE_ANCESTORS)
                {
                    self.push(
                        codes::PROVENANCE_MISSING,
                        &ptr,
                        format!(
                            "provenance slot {slot:?} on {object_type:?} omits lineage affordance"
                        ),
                    );
                }
            }
        }
    }

    fn check_action_trigger(
        &mut self,
        ptr: &str,
        slot: &str,
        action_id: &str,
        declared_object_type: Option<&str>,
        flags: (bool, bool, bool, bool),
    ) {
        let Some(root) = self.ontology.resolve_action(self.owner, self.ux, action_id) else {
            self.push(
                codes::SUBSTRUCTURAL_DOUBLE_FIRE,
                ptr,
                format!("action slot {slot:?} references unresolved action {action_id:?}"),
            );
            return;
        };
        let act_target = self.ontology.action_root_target_object(root);
        let declared = declared_object_type.map(|r| self.ontology.resolve_object_name(r));
        let eff_of = |n: &str| self.ontology.consumption.effective_object_consumption(n);
        let (target_name, eff, incompat) = match (act_target, declared) {
            (Some(at), Some(d)) => {
                let e = eff_of(&d).max(eff_of(&at));
                if self.ontology.is_subtype_of(&d, &at) {
                    (d, e, None)
                } else {
                    (at.clone(), e, Some((d, at)))
                }
            }
            (Some(at), None) => (at.clone(), eff_of(&at), None),
            (None, Some(d)) => (d.clone(), eff_of(&d), None),
            (None, None) => return,
        };
        if eff < ConsumptionMode::Affine {
            return;
        }
        let (idem, lock_p, lock_t, reset_idle) = flags;
        let mut violations: Vec<String> = incompat
            .into_iter()
            .map(|(decl, act)| format!("declared {decl:?} incompatible with action target {act:?}"))
            .collect();
        for (bad, label) in [
            (!idem, "bindsIdempotencyKey"),
            (!lock_p, "locksOnPending"),
            (!lock_t, "locksOnTerminal"),
            (reset_idle, "resetsToIdleAfterSuccess must be false"),
        ] {
            if bad {
                violations.push(label.to_owned());
            }
        }
        if !violations.is_empty() {
            let msg = format!(
                "action slot {slot:?} ({action_id:?}) targets {:?} {target_name:?} with unsafe settings: {}",
                eff.as_str(),
                violations.join(", ")
            );
            self.push(codes::SUBSTRUCTURAL_DOUBLE_FIRE, ptr, msg);
        }
    }
}

fn missing_flags(items: &[(bool, &str)]) -> String {
    items
        .iter()
        .filter_map(|(miss, nm)| miss.then_some(*nm))
        .collect::<Vec<_>>()
        .join(", ")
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
    for (i, anchor) in ux.semantic_anchors.iter().enumerate() {
        ctx.check_anchor(i, anchor);
    }
    ctx.check_linear_orphans();
    let _ = ctx.check_reverse_trait_coverage();
    ctx.check_raw_value_escapes();
    let _ = ctx.check_tier_gating();
    ctx.findings
}
