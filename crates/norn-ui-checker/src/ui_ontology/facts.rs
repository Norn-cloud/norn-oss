//! Single-pass fact extraction for declarative `norn-datalog` UI ontology checks.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::consumption::reachable_states;
use norn_ir::{
    ActionEffectProgram, ArtifactEnvelope, ConsumptionMode, UiSemanticAnchor, WidgetComponent,
    WidgetNode, WidgetUx, WidgetUxActionBinding, WidgetViewSubject,
};

use super::datalog::{FactBag, has_str};
use super::peer::{extract_escapes, extract_peer_graph, extract_tiers};
use super::pool::{MeasurePropertyStatus, OntologyPool};
use super::{APPROVAL_ANCESTORS, PROVENANCE_ANCESTORS};

pub(super) struct LinearTargetMeta {
    pub(super) key: String,
    pub(super) binding_id: Option<String>,
    pub(super) object_name: String,
    pub(super) pointer: String,
    pub(super) lifecycles: Vec<(String, Vec<String>)>,
}

pub(super) struct TriggerMeta {
    pub(super) target_name: String,
    pub(super) effective: &'static str,
    pub(super) incompatible: Option<(String, String)>,
}

pub(super) struct LifecycleBadgeMeta {
    pub(super) resolved: String,
    pub(super) reachable: Vec<String>,
}

pub(super) struct RefObjectMeta {
    pub(super) object_name: String,
    pub(super) pointer: String,
    pub(super) traits: Vec<(String, String, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ScreenTier {
    Tier1Generic,
    Tier1Custom,
    Tier2,
}

pub(super) struct ScreenMeta {
    pub(super) id: String,
    pub(super) surface: String,
    pub(super) pointer: String,
    pub(super) tier: ScreenTier,
}

pub(super) struct ExtractedOntology {
    pub(super) facts: FactBag,
    pub(super) triggers: BTreeMap<String, TriggerMeta>,
    pub(super) lc_badges: BTreeMap<String, LifecycleBadgeMeta>,
    pub(super) linear_targets: Vec<LinearTargetMeta>,
    pub(super) ref_objects: Vec<RefObjectMeta>,
    pub(super) ab_targets: BTreeMap<String, (String, String, String, &'static str)>,
    pub(super) screens: Vec<ScreenMeta>,
}

pub(super) fn extract(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &OntologyPool,
) -> ExtractedOntology {
    let mut facts = FactBag::default();
    for flag in ["bindsStart", "bindsEnd", "bindsTimezone", "validatesOrder"] {
        facts.add("req_interval_flag", [flag]);
    }
    for flag in [
        "enforcesSodInEnabledWhen",
        "exposesApprove",
        "exposesRefuseOrReturn",
    ] {
        facts.add("req_approval_flag", [flag]);
    }
    for flag in [
        "compatible",
        "bindsIdempotencyKey",
        "locksOnPending",
        "locksOnTerminal",
        "noResetToIdle",
    ] {
        facts.add("req_trigger_flag", [flag]);
    }

    let mut triggers = BTreeMap::new();
    let mut lc_badges = BTreeMap::new();
    extract_anchors(
        owner,
        ux,
        ontology,
        &mut facts,
        &mut triggers,
        &mut lc_badges,
    );

    let referenced = collect_referenced_objects(ux, ontology);
    let linear_targets = extract_linear_targets(owner, ux, ontology, &mut facts);
    let ref_objects = extract_reverse_traits(owner, ontology, &referenced, &mut facts);
    let ab_targets = extract_action_binding_traits(ux, ontology, &mut facts);
    extract_peer_graph(
        owner,
        ux,
        ontology,
        &linear_targets,
        &referenced,
        &mut facts,
    );
    extract_escapes(owner, ux, ontology, &referenced, &mut facts);
    let screens = extract_tiers(ux, ontology, &referenced, &mut facts);

    ExtractedOntology {
        facts,
        triggers,
        lc_badges,
        linear_targets,
        ref_objects,
        ab_targets,
        screens,
    }
}

fn extract_anchors(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &OntologyPool,
    facts: &mut FactBag,
    triggers: &mut BTreeMap<String, TriggerMeta>,
    lc_badges: &mut BTreeMap<String, LifecycleBadgeMeta>,
) {
    for (index, anchor) in ux.semantic_anchors.iter().enumerate() {
        let idx = index.to_string();
        match anchor {
            UiSemanticAnchor::ActionTrigger { .. } => {
                extract_trigger_anchor(&idx, anchor, owner, ux, ontology, facts, triggers);
            }
            UiSemanticAnchor::LifecycleBadge { .. } => {
                extract_lc_badge(&idx, anchor, owner, ontology, facts, lc_badges);
            }
            UiSemanticAnchor::MeasureDisplay { .. }
            | UiSemanticAnchor::IntervalView { .. }
            | UiSemanticAnchor::ApprovalGate { .. }
            | UiSemanticAnchor::ProvenanceTrigger { .. } => {
                extract_simple_anchor(&idx, anchor, owner, ontology, facts);
            }
        }
    }
}

fn extract_simple_anchor(
    idx: &str,
    anchor: &UiSemanticAnchor,
    owner: &ArtifactEnvelope,
    ontology: &OntologyPool,
    facts: &mut FactBag,
) {
    match anchor {
        UiSemanticAnchor::MeasureDisplay {
            object_type,
            property,
            binds_unit_or_currency,
            ..
        } => {
            let obj = ontology.resolve_object_name(object_type);
            facts.add("anchor_measure", [idx]);
            facts.add(
                "has_anchor",
                ["MeasureDisplay", obj.as_str(), property.as_str()],
            );
            facts.add_if(*binds_unit_or_currency, "measure_binds_unit", [idx]);
            facts.add_if(
                *binds_unit_or_currency,
                "has_sealed_measure",
                [obj.as_str(), property.as_str()],
            );
            match ontology.measure_property_status(object_type, property, &owner.scope) {
                MeasurePropertyStatus::RequiresUnitOrCurrency => {
                    facts.add("measure_requires_unit", [idx]);
                }
                MeasurePropertyStatus::UnknownProperty => {
                    facts.add("measure_unknown_prop", [idx]);
                }
                MeasurePropertyStatus::Unitless => {}
            }
        }
        UiSemanticAnchor::IntervalView {
            object_type,
            binds_start,
            binds_end,
            binds_timezone,
            validates_order,
            ..
        } => {
            let obj = ontology.resolve_object_name(object_type);
            facts.add("anchor_interval", [idx]);
            facts.add("has_anchor", ["IntervalView", obj.as_str(), ""]);
            facts.add_if(
                ontology.is_interval_object(object_type, &owner.scope),
                "interval_required",
                [idx],
            );
            for (ok, name) in [
                (*binds_start, "bindsStart"),
                (*binds_end, "bindsEnd"),
                (*binds_timezone, "bindsTimezone"),
                (*validates_order, "validatesOrder"),
            ] {
                facts.add_if(ok, "has_interval_flag", [idx, name]);
            }
        }
        UiSemanticAnchor::ApprovalGate {
            object_type,
            enforces_sod_in_enabled_when,
            exposes_approve,
            exposes_refuse_or_return,
            ..
        } => {
            let obj = ontology.resolve_object_name(object_type);
            facts.add("anchor_approval", [idx]);
            facts.add("has_anchor", ["ApprovalGate", obj.as_str(), ""]);
            facts.add_if(
                ontology.implements_or_extends(object_type, APPROVAL_ANCESTORS),
                "approval_required",
                [idx],
            );
            for (ok, name) in [
                (*enforces_sod_in_enabled_when, "enforcesSodInEnabledWhen"),
                (*exposes_approve, "exposesApprove"),
                (*exposes_refuse_or_return, "exposesRefuseOrReturn"),
            ] {
                facts.add_if(ok, "has_approval_flag", [idx, name]);
            }
        }
        UiSemanticAnchor::ProvenanceTrigger {
            object_type,
            exposes_lineage_affordance,
            ..
        } => {
            let obj = ontology.resolve_object_name(object_type);
            facts.add("anchor_provenance", [idx]);
            facts.add("has_anchor", ["ProvenanceTrigger", obj.as_str(), ""]);
            facts.add_if(
                ontology.implements_or_extends(object_type, PROVENANCE_ANCESTORS),
                "provenance_required",
                [idx],
            );
            facts.add_if(*exposes_lineage_affordance, "provenance_exposed", [idx]);
        }
        UiSemanticAnchor::ActionTrigger { .. } | UiSemanticAnchor::LifecycleBadge { .. } => {}
    }
}

fn extract_trigger_anchor(
    idx: &str,
    anchor: &UiSemanticAnchor,
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &OntologyPool,
    facts: &mut FactBag,
    triggers: &mut BTreeMap<String, TriggerMeta>,
) {
    let UiSemanticAnchor::ActionTrigger {
        action_id,
        object_type,
        binds_idempotency_key,
        locks_on_pending,
        locks_on_terminal,
        resets_to_idle_after_success,
        ..
    } = anchor
    else {
        return;
    };
    facts.add("anchor_trigger", [idx]);
    facts.add("anchor_trigger_id", [action_id.as_str()]);
    let declared = object_type
        .as_deref()
        .map(|r| ontology.resolve_object_name(r));
    if let Some(decl) = &declared {
        facts.add("has_anchor", ["ActionTrigger", decl.as_str(), ""]);
    }
    let Some(root) = ontology.resolve_action(owner, ux, action_id) else {
        return;
    };
    facts.add("trigger_resolved", [idx]);
    let action_target = ontology.action_root_target_object(root);
    if let Some(target) = &action_target {
        facts.add("has_anchor", ["ActionTrigger", target.as_str(), ""]);
    }
    let eff_of = |n: &str| ontology.consumption.effective_object_consumption(n);
    let resolved = match (action_target, declared) {
        (Some(act), Some(decl)) => {
            let eff = eff_of(&decl).max(eff_of(&act));
            if ontology.is_subtype_of(&decl, &act) {
                Some((decl, eff, None))
            } else {
                Some((act.clone(), eff, Some((decl, act))))
            }
        }
        (Some(act), None) => Some((act.clone(), eff_of(&act), None)),
        (None, Some(decl)) => Some((decl.clone(), eff_of(&decl), None)),
        (None, None) => None,
    };
    if let Some((target_name, effective, incompatible)) = resolved {
        facts.add_if(
            effective >= ConsumptionMode::Affine,
            "trigger_substructural",
            [idx],
        );
        for (ok, name) in [
            (incompatible.is_none(), "compatible"),
            (*binds_idempotency_key, "bindsIdempotencyKey"),
            (*locks_on_pending, "locksOnPending"),
            (*locks_on_terminal, "locksOnTerminal"),
            (!*resets_to_idle_after_success, "noResetToIdle"),
        ] {
            facts.add_if(ok, "has_trigger_flag", [idx, name]);
        }
        triggers.insert(
            idx.to_owned(),
            TriggerMeta {
                target_name,
                effective: effective.as_str(),
                incompatible,
            },
        );
    }
}

fn extract_lc_badge(
    idx: &str,
    anchor: &UiSemanticAnchor,
    owner: &ArtifactEnvelope,
    ontology: &OntologyPool,
    facts: &mut FactBag,
    lc_badges: &mut BTreeMap<String, LifecycleBadgeMeta>,
) {
    let UiSemanticAnchor::LifecycleBadge {
        object_type,
        lifecycle_property,
        covered_states,
        ..
    } = anchor
    else {
        return;
    };
    facts.add("anchor_lc", [idx]);
    let resolved = ontology.resolve_object_name(object_type);
    facts.add(
        "has_anchor",
        [
            "LifecycleBadge",
            resolved.as_str(),
            lifecycle_property.as_str(),
        ],
    );
    let lifecycles = ontology
        .consumption
        .effective_lifecycles(&resolved, &owner.scope);
    let reachable = if let Some((_, lc)) = lifecycles
        .iter()
        .find(|(p, _)| p.as_str() == lifecycle_property)
    {
        facts.add("lc_badge_resolved", [idx]);
        let states: Vec<String> = reachable_states(lc)
            .into_iter()
            .map(str::to_owned)
            .collect();
        for s in &states {
            facts.add("lc_badge_state", [idx, s.as_str()]);
        }
        for s in covered_states {
            facts.add("lc_badge_covers", [idx, s.as_str()]);
        }
        states
    } else {
        Vec::new()
    };
    lc_badges.insert(
        idx.to_owned(),
        LifecycleBadgeMeta {
            resolved,
            reachable,
        },
    );
}

pub(super) fn anchor_display_object(anchor: &UiSemanticAnchor) -> Option<&str> {
    match anchor {
        UiSemanticAnchor::MeasureDisplay { object_type, .. }
        | UiSemanticAnchor::IntervalView { object_type, .. }
        | UiSemanticAnchor::ApprovalGate { object_type, .. }
        | UiSemanticAnchor::LifecycleBadge { object_type, .. }
        | UiSemanticAnchor::ProvenanceTrigger { object_type, .. } => Some(object_type.as_str()),
        UiSemanticAnchor::ActionTrigger { .. } => None,
    }
}

fn extract_linear_targets(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &OntologyPool,
    facts: &mut FactBag,
) -> Vec<LinearTargetMeta> {
    let is_lin =
        |n: &str| ontology.consumption.effective_object_consumption(n) == ConsumptionMode::Linear;
    let mut raw = Vec::new();
    let mut by_binding = BTreeSet::new();
    for (i, b) in ux.data_bindings.iter().enumerate() {
        let name = ontology.resolve_object_name(&b.object.id);
        if is_lin(&name) {
            by_binding.insert(name.clone());
            raw.push((
                Some(b.binding_id.clone()),
                name,
                format!("/payload/ux/dataBindings/{i}"),
            ));
        }
    }
    let mut seen_anchor = BTreeSet::new();
    for (i, anchor) in ux.semantic_anchors.iter().enumerate() {
        if let Some(r) = anchor_display_object(anchor) {
            let name = ontology.resolve_object_name(r);
            if !has_str(&by_binding, &name) && is_lin(&name) && seen_anchor.insert(name.clone()) {
                raw.push((None, name, format!("/payload/ux/semanticAnchors/{i}")));
            }
        }
    }
    if raw.is_empty() {
        return Vec::new();
    }
    extract_action_attachments(ux, facts);
    let mut lineage_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut targets = Vec::new();
    for (idx, (binding_id, object_name, pointer)) in raw.into_iter().enumerate() {
        let key = format!("lt:{idx}");
        let lineage = ontology.consumption.object_lineage_names(&object_name);
        facts.add("linear_target", [key.as_str()]);
        if let Some(bid) = binding_id.as_deref() {
            facts.add("target_binding", [key.as_str(), bid]);
            for anc in &lineage {
                let entry = lineage_counts.entry(anc.clone()).or_insert(0);
                *entry = entry.saturating_add(1);
            }
        } else {
            facts.add("target_unscoped", [key.as_str()]);
        }
        for anc in &lineage {
            facts.add("target_lineage", [key.as_str(), anc.as_str()]);
        }
        let mut lifecycles = Vec::new();
        for (prop_id, lc) in ontology
            .consumption
            .effective_lifecycles(&object_name, &owner.scope)
        {
            let prop = prop_id.as_str();
            let reachable: Vec<String> = reachable_states(&lc)
                .into_iter()
                .map(str::to_owned)
                .collect();
            for s in &reachable {
                facts.add("target_lc_reachable", [key.as_str(), prop, s.as_str()]);
            }
            for term in &lc.terminal {
                facts.add("target_lc_terminal", [key.as_str(), prop, term.as_str()]);
            }
            for tr in &lc.transitions {
                for src in &tr.from {
                    facts.add(
                        "target_lc_edge",
                        [
                            key.as_str(),
                            prop,
                            tr.id.as_str(),
                            src.as_str(),
                            tr.to.as_str(),
                        ],
                    );
                }
            }
            lifecycles.push((prop.to_owned(), reachable));
        }
        targets.push(LinearTargetMeta {
            key,
            binding_id,
            object_name,
            pointer,
            lifecycles,
        });
    }
    for (anc, count) in lineage_counts {
        facts.add_if(count > 1, "ambiguous_action_target", [anc.as_str()]);
    }
    emit_local_triggers(owner, ux, ontology, facts);
    targets
}

fn emit_local_triggers(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &OntologyPool,
    facts: &mut FactBag,
) {
    for (idx, anchor) in ux.semantic_anchors.iter().enumerate() {
        let UiSemanticAnchor::ActionTrigger {
            action_id,
            object_type,
            ..
        } = anchor
        else {
            continue;
        };
        let Some(root) = ontology.resolve_action(owner, ux, action_id) else {
            continue;
        };
        let Some(act_target) = ontology.action_root_target_object(root) else {
            continue;
        };
        let req_obj = match object_type.as_deref() {
            Some(r) => {
                let d = ontology.resolve_object_name(r);
                if !ontology.is_subtype_of(&d, &act_target) {
                    continue;
                }
                d
            }
            None => act_target.clone(),
        };
        let Some(ActionEffectProgram::FireTransition {
            object_kind,
            lifecycle,
            transition,
            ..
        }) = &root.effect_program
        else {
            continue;
        };
        let fired_obj = ontology.resolve_object_name(object_kind);
        let tid = format!("t:{idx}");
        facts.add(
            "local_trigger",
            [
                tid.as_str(),
                req_obj.as_str(),
                act_target.as_str(),
                fired_obj.as_str(),
                lifecycle.as_str(),
                transition.as_str(),
            ],
        );
        if let Some(ab) = action_binding_for_trigger(ux, action_id) {
            facts.add("local_trigger_ab", [tid.as_str(), ab.binding_id.as_str()]);
        }
    }
}

fn extract_action_attachments(ux: &WidgetUx, facts: &mut FactBag) {
    for form in &ux.forms {
        if let Some(db) = form.data_binding_id.as_deref() {
            facts.add("form_db", [form.form_id.as_str(), db]);
            facts.add("ab_direct_db", [form.submit_binding_id.as_str(), db]);
        }
    }
    let form_db: BTreeMap<&str, &str> = ux
        .forms
        .iter()
        .filter_map(|f| {
            f.data_binding_id
                .as_deref()
                .map(|db| (f.form_id.as_str(), db))
        })
        .collect();
    for page in &ux.pages {
        let mut stack: Vec<(&WidgetNode, Option<&str>)> = vec![(&page.root, None)];
        while let Some((node, surface)) = stack.pop() {
            let next = if let WidgetComponent::Detail { data_binding_id }
            | WidgetComponent::List {
                data_binding_id, ..
            } = &node.component
            {
                Some(data_binding_id.as_str())
            } else if let WidgetComponent::Form { form_id } = &node.component {
                form_db.get(form_id.as_str()).copied()
            } else {
                if let WidgetComponent::ChildGrid {
                    data_binding_id: Some(db),
                    ..
                } = &node.component
                {
                    facts.add("grid_db", [node.node_id.as_str(), db.as_str()]);
                } else if let WidgetComponent::Action { placement_id } = &node.component
                    && let Some(db) = surface
                {
                    facts.add("pl_surface_db", [placement_id.as_str(), db]);
                }
                surface
            };
            stack.extend(node.children.iter().map(|c| (c, next)));
        }
    }
    for ab in &ux.action_bindings {
        let id = ab.binding_id.as_str();
        for db in [
            &ab.inputs.record_binding_id,
            &ab.inputs.selection_binding_id,
        ]
        .into_iter()
        .flatten()
        {
            facts.add("ab_direct_db", [id, db.as_str()]);
        }
        if let Some(fid) = ab.inputs.draft_form_id.as_deref() {
            facts.add("ab_form", [id, fid]);
        }
        if let Some(gid) = ab.inputs.row_grid_id.as_deref() {
            facts.add("ab_grid", [id, gid]);
        }
    }
    for pl in &ux.action_placements {
        let ab = pl.binding_id.as_str();
        facts.add("ab_placement", [ab, pl.placement_id.as_str()]);
        if let Some(db) = pl.selection_binding_id.as_deref() {
            facts.add("ab_direct_db", [ab, db]);
        }
        if let Some(fid) = pl.form_id.as_deref() {
            facts.add("ab_form", [ab, fid]);
        }
        if let Some(cond) = &pl.enabled_when {
            for db in [
                &cond.inputs.record_binding_id,
                &cond.inputs.selection_binding_id,
            ]
            .into_iter()
            .flatten()
            {
                facts.add("ab_direct_db", [ab, db.as_str()]);
            }
        }
    }
}

fn action_binding_for_trigger<'a>(
    ux: &'a WidgetUx,
    action_id: &str,
) -> Option<&'a WidgetUxActionBinding> {
    ux.action_bindings
        .iter()
        .find(|b| b.binding_id == action_id)
        .or_else(|| {
            let mut m = ux
                .action_bindings
                .iter()
                .filter(|b| b.action.id == action_id);
            let first = m.next()?;
            m.next().is_none().then_some(first)
        })
}

fn extract_reverse_traits(
    owner: &ArtifactEnvelope,
    ontology: &OntologyPool,
    referenced: &BTreeMap<String, String>,
    facts: &mut FactBag,
) -> Vec<RefObjectMeta> {
    let mut out = Vec::new();
    for (obj, pointer) in referenced {
        let obj_key = format!("obj:{obj}");
        facts.add("obj_key_map", [obj_key.as_str(), obj.as_str()]);
        facts.add("obj_lineage", [obj.as_str(), obj.as_str()]);
        for anc in ontology.consumption.object_lineage_names(obj) {
            facts.add("obj_lineage", [obj.as_str(), anc.as_str()]);
            facts.add("target_lineage", [obj_key.as_str(), anc.as_str()]);
        }
        let mut traits = Vec::new();
        let mut push = |kind: &str, detail: &str, label: String| {
            facts.add("req_trait", [obj.as_str(), kind, detail]);
            traits.push((kind.to_owned(), detail.to_owned(), label));
        };
        if ontology.implements_or_extends(obj, APPROVAL_ANCESTORS) {
            push("ApprovalGate", "", "ApprovalGate".to_owned());
        }
        let mprops = ontology.object_measure_properties(obj, &owner.scope);
        if !mprops.is_empty() {
            for p in &mprops {
                push("MeasureDisplay", p, format!("MeasureDisplay({p})"));
            }
        } else if ontology.is_measure_object(obj, &owner.scope) {
            push("MeasureDisplay", "", "MeasureDisplay".to_owned());
        }
        if ontology.is_interval_object(obj, &owner.scope) {
            push("IntervalView", "", "IntervalView".to_owned());
        }
        if ontology.implements_or_extends(obj, PROVENANCE_ANCESTORS) {
            push("ProvenanceTrigger", "", "ProvenanceTrigger".to_owned());
        }
        for (prop_id, _) in ontology.consumption.effective_lifecycles(obj, &owner.scope) {
            let p = prop_id.as_str();
            push("LifecycleBadge", p, format!("LifecycleBadge({p})"));
        }
        let mode = ontology.consumption.effective_object_consumption(obj);
        if mode >= ConsumptionMode::Affine {
            push(
                "ActionTrigger",
                mode.as_str(),
                format!("ActionTrigger({})", mode.as_str()),
            );
        }
        out.push(RefObjectMeta {
            object_name: obj.clone(),
            pointer: pointer.clone(),
            traits,
        });
    }
    out
}

fn extract_action_binding_traits(
    ux: &WidgetUx,
    ontology: &OntologyPool,
    facts: &mut FactBag,
) -> BTreeMap<String, (String, String, String, &'static str)> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for b in &ux.action_bindings {
        let entry = counts.entry(b.action.id.as_str()).or_insert(0);
        *entry = entry.saturating_add(1);
    }
    let mut meta = BTreeMap::new();
    for (i, b) in ux.action_bindings.iter().enumerate() {
        let Some(target) = ontology
            .resolve_action_by_ref(&b.action.id, &b.action.version)
            .and_then(|r| ontology.action_root_target_object(r))
        else {
            continue;
        };
        let mode = ontology.consumption.effective_object_consumption(&target);
        if mode < ConsumptionMode::Affine {
            continue;
        }
        let idx = i.to_string();
        facts.add("ab_req_trigger", [idx.as_str(), b.binding_id.as_str()]);
        if counts.get(b.action.id.as_str()).copied() == Some(1) {
            facts.add("ab_unique_action", [idx.as_str(), b.action.id.as_str()]);
        }
        meta.insert(
            idx,
            (
                format!("/payload/ux/actionBindings/{i}"),
                b.binding_id.clone(),
                target,
                mode.as_str(),
            ),
        );
    }
    meta
}

fn collect_referenced_objects(ux: &WidgetUx, ontology: &OntologyPool) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut rec = |raw: &str, ptr: String| {
        let r = ontology.resolve_object_name(raw);
        if ontology.consumption.object(&r).is_some() || ontology.consumption.interface(&r).is_some()
        {
            out.entry(r).or_insert(ptr);
        }
    };
    for (i, b) in ux.data_bindings.iter().enumerate() {
        rec(&b.object.id, format!("/payload/ux/dataBindings/{i}"));
    }
    for (i, p) in ux.pages.iter().enumerate() {
        if let Some(v) = &p.view {
            if let WidgetViewSubject::ObjectType { object } = &v.subject {
                rec(&object.id, format!("/payload/ux/pages/{i}/view/subject"));
            } else if let WidgetViewSubject::Action { action } = &v.subject
                && let Some(t) = ontology
                    .resolve_action_by_ref(&action.id, &action.version)
                    .and_then(|r| ontology.action_root_target_object(r))
            {
                rec(&t, format!("/payload/ux/pages/{i}/view/subject"));
            }
        }
        if let Some(lc) = p.machine.as_ref().and_then(|m| m.lifecycle.as_ref()) {
            rec(
                &lc.object_type,
                format!("/payload/ux/pages/{i}/machine/lifecycle"),
            );
        }
    }
    for (i, b) in ux.action_bindings.iter().enumerate() {
        if let Some(t) = ontology
            .resolve_action_by_ref(&b.action.id, &b.action.version)
            .and_then(|r| ontology.action_root_target_object(r))
        {
            rec(&t, format!("/payload/ux/actionBindings/{i}"));
        }
    }
    for (i, a) in ux.semantic_anchors.iter().enumerate() {
        let raw = anchor_display_object(a).or(match a {
            UiSemanticAnchor::ActionTrigger { object_type, .. } => object_type.as_deref(),
            UiSemanticAnchor::MeasureDisplay { .. }
            | UiSemanticAnchor::IntervalView { .. }
            | UiSemanticAnchor::ApprovalGate { .. }
            | UiSemanticAnchor::LifecycleBadge { .. }
            | UiSemanticAnchor::ProvenanceTrigger { .. } => None,
        });
        if let Some(name) = raw {
            rec(name, format!("/payload/ux/semanticAnchors/{i}"));
        }
    }
    out
}
