//! Ring-1 capability-gated UI-to-backend ontology anchoring checks, evaluated via `norn-datalog`.

pub(crate) mod datalog;
mod facts;
mod peer;
mod pool;
pub mod telemetry;

pub use telemetry::{
    UI_COMPOSITION_FORMAT, UiCheckReport, UiCompositionTelemetry, analyze_ui_composition,
};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use norn_checker::{Diagnostic, DiagnosticSeverity};
use norn_ir::{ArtifactEnvelope, UiSemanticAnchor, WidgetUx};

use datalog::{CompiledProgram, EvalResult, eval, has_str, parse_program, pointer_diag};
use pool::OntologyPool;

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

const RULES: &str = "
err_measure_unit(I) :- anchor_measure(I), measure_requires_unit(I), !measure_binds_unit(I).
err_measure_unknown(I) :- anchor_measure(I), measure_unknown_prop(I).
err_interval_flag(I, F) :- anchor_interval(I), interval_required(I), req_interval_flag(F), !has_interval_flag(I, F).
err_approval_flag(I, F) :- anchor_approval(I), approval_required(I), req_approval_flag(F), !has_approval_flag(I, F).
err_trigger_unresolved(I) :- anchor_trigger(I), !trigger_resolved(I).
err_trigger_flag(I, F) :- anchor_trigger(I), trigger_substructural(I), req_trigger_flag(F), !has_trigger_flag(I, F).
err_lc_unknown(I) :- anchor_lc(I), !lc_badge_resolved(I).
err_lc_missing(I, S) :- lc_badge_state(I, S), !lc_badge_covers(I, S).
err_provenance(I) :- anchor_provenance(I), provenance_required(I), !provenance_exposed(I).

attached_binding(Ab, Db) :- ab_direct_db(Ab, Db).
attached_binding(Ab, Db) :- ab_form(Ab, F), form_db(F, Db).
attached_binding(Ab, Db) :- ab_grid(Ab, G), grid_db(G, Db).
attached_binding(Ab, Db) :- ab_placement(Ab, Pl), pl_surface_db(Pl, Db).
ab_has_attachment(Ab) :- attached_binding(Ab, Db).
trigger_has_attachment(Tr) :- local_trigger_ab(Tr, Ab), ab_has_attachment(Ab).

local_discharges(T, Prop, Trans) :- target_unscoped(T), local_trigger(Tr, ReqObj, ActObj, FiredObj, Prop, Trans), target_lineage(T, ReqObj), target_lineage(T, FiredObj).
local_discharges(T, Prop, Trans) :- target_binding(T, Bid), local_trigger(Tr, ReqObj, ActObj, FiredObj, Prop, Trans), local_trigger_ab(Tr, Ab), attached_binding(Ab, Bid), target_lineage(T, ReqObj), target_lineage(T, FiredObj).
local_discharges(T, Prop, Trans) :- target_binding(T, Bid), local_trigger(Tr, ReqObj, ActObj, FiredObj, Prop, Trans), !trigger_has_attachment(Tr), !ambiguous_action_target(ActObj), target_lineage(T, ReqObj), target_lineage(T, FiredObj).

peer_reached(T, W, P) :- nav_seed(T, W, P).
peer_reached(T, W2, P2) :- peer_reached(T, W1, P1), comp_edge(W1, P1, W2, P2).
peer_reached(T, W, P2) :- peer_reached(T, W, P1), page_nav_edge(W, P1, P2).
peer_reached(T, W2, '*') :- peer_reached(T, W1, P1), obj_nav_site(W1, P1, Obj), target_lineage(T, Obj), widget_handles(W2, Obj2), target_lineage(T, Obj2), !is_owner_whole(W2).

peer_discharges(T, Prop, Trans) :- peer_reached(T, W, P), peer_trigger_fire(W, P, ReqObj, FiredObj, Prop, Trans), target_lineage(T, ReqObj), target_lineage(T, FiredObj).
discharged(T, Prop, Trans) :- local_discharges(T, Prop, Trans).
discharged(T, Prop, Trans) :- peer_discharges(T, Prop, Trans).

can_discharge(T, Prop, S) :- target_lc_terminal(T, Prop, S).
can_discharge(T, Prop, From) :- target_lc_edge(T, Prop, Trans, From, To), discharged(T, Prop, Trans), can_discharge(T, Prop, To).
err_linear_stranded(T, Prop, S) :- target_lc_reachable(T, Prop, S), !target_lc_terminal(T, Prop, S), !can_discharge(T, Prop, S).

peer_covers_obj(Obj) :- peer_reached(Key, W, P), peer_trigger_covers(W, P, ReqObj), target_lineage(Key, ReqObj), obj_key_map(Key, Obj).
direct_trait_bound(O, K, D) :- req_trait(O, K, D), obj_lineage(O, A), has_anchor(K, A, D).
direct_trait_bound(O, 'MeasureDisplay', '') :- req_trait(O, 'MeasureDisplay', ''), obj_lineage(O, A), has_anchor('MeasureDisplay', A, P).
direct_trait_bound(O, 'ActionTrigger', M) :- req_trait(O, 'ActionTrigger', M), obj_lineage(O, A), has_anchor('ActionTrigger', A, '').
bound_trait(Obj, K, D) :- req_trait(Obj, K, D), direct_trait_bound(Obj, K, D).
bound_trait(Obj, 'ActionTrigger', Mode) :- req_trait(Obj, 'ActionTrigger', Mode), peer_covers_obj(Obj).
err_missing_trait(Obj, K, D) :- req_trait(Obj, K, D), !bound_trait(Obj, K, D).
ab_has_trigger(I) :- ab_req_trigger(I, Bid), anchor_trigger_id(Bid).
ab_has_trigger(I) :- ab_unique_action(I, Aid), anchor_trigger_id(Aid).
err_unbound_ab(I) :- ab_req_trigger(I, Bid), !ab_has_trigger(I).

sealed_measure_bound(O, P) :- ref_obj_measure(O, P), obj_lineage(O, A), has_sealed_measure(A, P).
unsealed_measure_prop(Prop) :- ref_obj_measure(Obj, Prop), !sealed_measure_bound(Obj, Prop).
err_raw_measure_prop(Site, Entry, PropName, Field) :- custom_prop_member(Site, Entry, PropName, Field), unsealed_measure_prop(Field).
err_raw_expr(Site, Kind) :- raw_expr_escape(Site, Kind).

err_tier2_waiver(S) :- screen_tier2(S), !screen_valid_waiver(S).
err_tier2_dup(S, Tpl) :- screen_tier2(S), !screen_has_island(S), screen_dup_tpl(S, Tpl).
err_tier2_dup_any(S) :- err_tier2_dup(S, Tpl).
tier2_valid(S) :- screen_tier2(S), screen_valid_waiver(S), !err_tier2_dup_any(S).
";

fn compiled_program() -> Option<&'static CompiledProgram> {
    static PROGRAM: OnceLock<Option<CompiledProgram>> = OnceLock::new();
    PROGRAM.get_or_init(|| parse_program(RULES)).as_ref()
}

/// Screen-tier and escape-hatch counts for one widget.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TierStats {
    pub(crate) total_screens: usize,
    pub(crate) tier1_screens: usize,
    pub(crate) trait_generic_screens: usize,
    pub(crate) waived_escape_hatches: usize,
}

/// Aggregate ontology-trait binding counts for one widget.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TraitCoverage {
    pub(crate) required_traits: usize,
    pub(crate) bound_traits: usize,
}

struct OntologyEval {
    diagnostics: Vec<Diagnostic>,
    coverage: TraitCoverage,
    tier: TierStats,
}

fn push(out: &mut Vec<Diagnostic>, owner: &ArtifactEnvelope, code: &str, ptr: &str, msg: String) {
    out.push(pointer_diag(
        Some(owner.artifact_id.clone()),
        DiagnosticSeverity::Error,
        code,
        ptr,
        msg,
    ));
}

fn evaluate_widget(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &OntologyPool,
) -> OntologyEval {
    let extracted = facts::extract(owner, ux, ontology);
    let Some(program) = compiled_program() else {
        return OntologyEval {
            diagnostics: Vec::new(),
            coverage: TraitCoverage::default(),
            tier: TierStats::default(),
        };
    };
    let Ok(res) = eval(program, &extracted.facts) else {
        return OntologyEval {
            diagnostics: Vec::new(),
            coverage: TraitCoverage::default(),
            tier: TierStats::default(),
        };
    };
    let mut findings = Vec::new();
    collect_anchor_findings(owner, ux, &extracted, &res, &mut findings);
    collect_linear_findings(owner, &extracted, &res, &mut findings);
    let coverage = collect_trait_findings(owner, &extracted, &res, &mut findings);
    collect_escape_findings(owner, &res, &mut findings);
    let tier = collect_tier_findings(owner, &extracted, &res, &mut findings);
    OntologyEval {
        diagnostics: findings,
        coverage,
        tier,
    }
}

struct AnchorSets {
    measure_unit: BTreeSet<String>,
    measure_unknown: BTreeSet<String>,
    interval_flags: BTreeMap<String, BTreeSet<String>>,
    approval_flags: BTreeMap<String, BTreeSet<String>>,
    trig_unresolved: BTreeSet<String>,
    trig_flags: BTreeMap<String, BTreeSet<String>>,
    lc_unknown: BTreeSet<String>,
    lc_missing: BTreeMap<String, BTreeSet<String>>,
    prov_missing: BTreeSet<String>,
}

fn collect_anchor_findings(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    extracted: &facts::ExtractedOntology,
    res: &EvalResult,
    out: &mut Vec<Diagnostic>,
) {
    let s = AnchorSets {
        measure_unit: res.set1("err_measure_unit"),
        measure_unknown: res.set1("err_measure_unknown"),
        interval_flags: res.map2("err_interval_flag"),
        approval_flags: res.map2("err_approval_flag"),
        trig_unresolved: res.set1("err_trigger_unresolved"),
        trig_flags: res.map2("err_trigger_flag"),
        lc_unknown: res.set1("err_lc_unknown"),
        lc_missing: res.map2("err_lc_missing"),
        prov_missing: res.set1("err_provenance"),
    };
    for (index, anchor) in ux.semantic_anchors.iter().enumerate() {
        emit_anchor_finding(out, owner, index, anchor, extracted, &s);
    }
}

fn emit_anchor_finding(
    out: &mut Vec<Diagnostic>,
    owner: &ArtifactEnvelope,
    index: usize,
    anchor: &UiSemanticAnchor,
    extracted: &facts::ExtractedOntology,
    s: &AnchorSets,
) {
    let idx = index.to_string();
    let ptr = format!("/payload/ux/semanticAnchors/{index}");
    match anchor {
        UiSemanticAnchor::MeasureDisplay {
            slot,
            object_type,
            property,
            ..
        } => {
            if has_str(&s.measure_unit, &idx) {
                push(
                    out,
                    owner,
                    codes::UNANCHORED_MEASURE,
                    &ptr,
                    format!(
                        "widget slot {slot:?} renders measure property {property:?} on {object_type:?} without binding its unit or currency"
                    ),
                );
            } else if has_str(&s.measure_unknown, &idx) {
                push(
                    out,
                    owner,
                    codes::UNANCHORED_MEASURE,
                    &ptr,
                    format!(
                        "widget slot {slot:?} references unknown property {property:?} on {object_type:?}"
                    ),
                );
            }
        }
        UiSemanticAnchor::IntervalView {
            slot, object_type, ..
        } => {
            emit_flag_diag(
                out,
                owner,
                codes::UNANCHORED_INTERVAL,
                &ptr,
                s.interval_flags.get(&idx),
                &["bindsStart", "bindsEnd", "bindsTimezone", "validatesOrder"],
                |m| {
                    format!(
                        "widget slot {slot:?} binds interval object type {object_type:?} but omits {m}"
                    )
                },
            );
        }
        UiSemanticAnchor::ApprovalGate {
            slot, object_type, ..
        } => {
            emit_flag_diag(
                out,
                owner,
                codes::APPROVAL_SOD_BYPASS,
                &ptr,
                s.approval_flags.get(&idx),
                &[
                    "enforcesSodInEnabledWhen",
                    "exposesApprove",
                    "exposesRefuseOrReturn",
                ],
                |m| format!("widget approval slot {slot:?} on {object_type:?} omits {m}"),
            );
        }
        UiSemanticAnchor::ActionTrigger {
            slot, action_id, ..
        } => {
            emit_trigger_diag(out, owner, (&ptr, &idx, slot, action_id), extracted, s);
        }
        UiSemanticAnchor::LifecycleBadge {
            slot,
            lifecycle_property,
            ..
        } => {
            emit_lc_badge_diag(
                out,
                owner,
                (&ptr, &idx, slot, lifecycle_property),
                extracted,
                s,
            );
        }
        UiSemanticAnchor::ProvenanceTrigger {
            slot, object_type, ..
        } => {
            if has_str(&s.prov_missing, &idx) {
                push(
                    out,
                    owner,
                    codes::PROVENANCE_MISSING,
                    &ptr,
                    format!(
                        "widget provenance slot {slot:?} bound to {object_type:?} omits an inspectable lineage affordance"
                    ),
                );
            }
        }
    }
}

fn emit_flag_diag(
    out: &mut Vec<Diagnostic>,
    owner: &ArtifactEnvelope,
    code: &str,
    ptr: &str,
    flags: Option<&BTreeSet<String>>,
    order: &[&str],
    msg: impl FnOnce(String) -> String,
) {
    let Some(flags) = flags else {
        return;
    };
    let missing: Vec<&str> = order
        .iter()
        .copied()
        .filter(|f| has_str(flags, f))
        .collect();
    if !missing.is_empty() {
        push(out, owner, code, ptr, msg(missing.join(", ")));
    }
}

fn emit_trigger_diag(
    out: &mut Vec<Diagnostic>,
    owner: &ArtifactEnvelope,
    (ptr, idx, slot, action_id): (&str, &str, &str, &str),
    extracted: &facts::ExtractedOntology,
    s: &AnchorSets,
) {
    if has_str(&s.trig_unresolved, idx) {
        push(
            out,
            owner,
            codes::SUBSTRUCTURAL_DOUBLE_FIRE,
            ptr,
            format!(
                "widget action slot {slot:?} references unresolved action {action_id:?} matching neither a widget action binding nor a known action artifact"
            ),
        );
        return;
    }
    let (Some(meta), Some(flags)) = (extracted.triggers.get(idx), s.trig_flags.get(idx)) else {
        return;
    };
    let mut violations = Vec::new();
    if has_str(flags, "compatible")
        && let Some((decl, act)) = &meta.incompatible
    {
        violations.push(format!(
            "declared objectType {decl:?} is incompatible with action target {act:?}"
        ));
    }
    for (flag, text) in [
        ("bindsIdempotencyKey", "bindsIdempotencyKey"),
        ("locksOnPending", "locksOnPending"),
        ("locksOnTerminal", "locksOnTerminal"),
        ("noResetToIdle", "resetsToIdleAfterSuccess must be false"),
    ] {
        if has_str(flags, flag) {
            violations.push(text.to_owned());
        }
    }
    if !violations.is_empty() {
        push(
            out,
            owner,
            codes::SUBSTRUCTURAL_DOUBLE_FIRE,
            ptr,
            format!(
                "widget action slot {slot:?} ({action_id:?}) targets {:?} object type {:?} with unsafe double-fire settings: {}",
                meta.effective,
                meta.target_name,
                violations.join(", ")
            ),
        );
    }
}

fn emit_lc_badge_diag(
    out: &mut Vec<Diagnostic>,
    owner: &ArtifactEnvelope,
    (ptr, idx, slot, prop): (&str, &str, &str, &str),
    extracted: &facts::ExtractedOntology,
    s: &AnchorSets,
) {
    let Some(meta) = extracted.lc_badges.get(idx) else {
        return;
    };
    if has_str(&s.lc_unknown, idx) {
        push(
            out,
            owner,
            codes::LIFECYCLE_INCOMPLETE,
            ptr,
            format!(
                "widget lifecycle badge slot {slot:?} references unknown lifecycle {prop:?} on {:?}",
                meta.resolved
            ),
        );
    } else if let Some(mset) = s.lc_missing.get(idx) {
        let missing: Vec<&str> = meta
            .reachable
            .iter()
            .map(String::as_str)
            .filter(|st| has_str(mset, st))
            .collect();
        if !missing.is_empty() {
            push(
                out,
                owner,
                codes::LIFECYCLE_INCOMPLETE,
                ptr,
                format!(
                    "widget lifecycle badge slot {slot:?} on {:?}.{prop:?} omits reachable states: {}",
                    meta.resolved,
                    missing.join(", ")
                ),
            );
        }
    }
}

fn collect_linear_findings(
    owner: &ArtifactEnvelope,
    extracted: &facts::ExtractedOntology,
    res: &EvalResult,
    out: &mut Vec<Diagnostic>,
) {
    let mut stranded_map: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for t in res.tuples("err_linear_stranded") {
        if let [target, prop, state] = t.as_slice() {
            stranded_map
                .entry((res.text(target), res.text(prop)))
                .or_default()
                .insert(res.text(state));
        }
    }
    for target in &extracted.linear_targets {
        for (prop, reachable) in &target.lifecycles {
            let Some(sset) = stranded_map.get(&(target.key.clone(), prop.clone())) else {
                continue;
            };
            let stranded: Vec<&str> = reachable
                .iter()
                .map(String::as_str)
                .filter(|s| has_str(sset, s))
                .collect();
            if !stranded.is_empty() {
                let subject = target.binding_id.as_deref().map_or_else(
                    || format!("linear object type {:?}", target.object_name),
                    |bid| {
                        format!(
                            "linear binding {bid:?} (object type {:?})",
                            target.object_name
                        )
                    },
                );
                push(
                    out,
                    owner,
                    codes::LINEAR_ORPHAN,
                    &target.pointer,
                    format!(
                        "widget displays {subject} lifecycle {prop:?} with reachable non-terminal states lacking a widget discharge path to a terminal state: {}",
                        stranded.join(", ")
                    ),
                );
            }
        }
    }
}

fn collect_trait_findings(
    owner: &ArtifactEnvelope,
    extracted: &facts::ExtractedOntology,
    res: &EvalResult,
    out: &mut Vec<Diagnostic>,
) -> TraitCoverage {
    let missing_traits: BTreeSet<(String, String, String)> = res
        .tuples("err_missing_trait")
        .iter()
        .filter_map(|t| match t.as_slice() {
            [o, k, d] => Some((res.text(o), res.text(k), res.text(d))),
            _ => None,
        })
        .collect();
    let mut cov = TraitCoverage::default();
    for meta in &extracted.ref_objects {
        let mut missing = Vec::new();
        for (kind, detail, label) in &meta.traits {
            cov.required_traits = cov.required_traits.saturating_add(1);
            if BTreeSet::contains(
                &missing_traits,
                &(meta.object_name.clone(), kind.clone(), detail.clone()),
            ) {
                missing.push(label.as_str());
            } else {
                cov.bound_traits = cov.bound_traits.saturating_add(1);
            }
        }
        if !missing.is_empty() {
            push(
                out,
                owner,
                codes::UNBOUND_TRAIT,
                &meta.pointer,
                format!(
                    "widget references ontology type {:?} without required UiSemanticAnchor(s): {}",
                    meta.object_name,
                    missing.join(", ")
                ),
            );
        }
    }
    let unbound_abs = res.set1("err_unbound_ab");
    for (idx, (ptr, bid, target, mode)) in &extracted.ab_targets {
        if has_str(&unbound_abs, idx) {
            cov.required_traits = cov.required_traits.saturating_add(1);
            push(
                out,
                owner,
                codes::UNBOUND_TRAIT,
                ptr,
                format!(
                    "widget binds action {bid:?} targeting {mode:?} object type {target:?} without a matching ActionTrigger UiSemanticAnchor"
                ),
            );
        }
    }
    cov
}

fn collect_escape_findings(owner: &ArtifactEnvelope, res: &EvalResult, out: &mut Vec<Diagnostic>) {
    for t in res.tuples("err_raw_expr") {
        if let [site, kind] = t.as_slice() {
            let msg = if res.text(kind) == "raw_payload" {
                "expression accesses unsealed raw payload data instead of a typed semantic anchor or projection"
            } else {
                "expression performs client-side aggregation `fold(...)` over a domain collection instead of binding a declarative View/Transform/Question projection"
            };
            push(
                out,
                owner,
                codes::RAW_VALUE_ESCAPE,
                &res.text(site),
                msg.to_owned(),
            );
        }
    }
    for t in res.tuples("err_raw_measure_prop") {
        if let [site, entry, prop_name, field] = t.as_slice() {
            push(
                out,
                owner,
                codes::RAW_VALUE_ESCAPE,
                &res.text(site),
                format!(
                    "custom catalog component {:?} reads unsealed domain measure/money property {:?} in prop {:?} without a sealed MeasureDisplay UiSemanticAnchor",
                    res.text(entry),
                    res.text(field),
                    res.text(prop_name)
                ),
            );
        }
    }
}

fn collect_tier_findings(
    owner: &ArtifactEnvelope,
    extracted: &facts::ExtractedOntology,
    res: &EvalResult,
    out: &mut Vec<Diagnostic>,
) -> TierStats {
    let (missing_waiver, dup_tpls, valid_tier2) = (
        res.set1("err_tier2_waiver"),
        res.map2("err_tier2_dup"),
        res.set1("tier2_valid"),
    );
    let mut stats = TierStats::default();
    for screen in &extracted.screens {
        stats.total_screens = stats.total_screens.saturating_add(1);
        match screen.tier {
            facts::ScreenTier::Tier1Generic => {
                stats.tier1_screens = stats.tier1_screens.saturating_add(1);
                stats.trait_generic_screens = stats.trait_generic_screens.saturating_add(1);
                continue;
            }
            facts::ScreenTier::Tier1Custom => {
                stats.tier1_screens = stats.tier1_screens.saturating_add(1);
                continue;
            }
            facts::ScreenTier::Tier2 => {}
        }
        if has_str(&missing_waiver, &screen.id) {
            push(
                out,
                owner,
                codes::TIER2_UNWAIVED,
                &screen.pointer,
                format!(
                    "{} declares `escape_hatch_t2` without a valid `tier2Waiver` (non-empty `reason` and substantive `justification`)",
                    screen.surface
                ),
            );
        }
        if let Some(tpls) = dup_tpls.get(&screen.id) {
            for tpl in tpls {
                push(
                    out,
                    owner,
                    codes::TIER2_UNWAIVED,
                    &screen.pointer,
                    format!(
                        "{} declares `escape_hatch_t2` while duplicating standard Tier-1 trait template `{tpl}`; compose it as `catalog_t1` instead",
                        screen.surface
                    ),
                );
            }
        }
        if has_str(&valid_tier2, &screen.id) {
            stats.waived_escape_hatches = stats.waived_escape_hatches.saturating_add(1);
        }
    }
    stats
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
    evaluate_widget(owner, ux, &ontology).diagnostics
}
