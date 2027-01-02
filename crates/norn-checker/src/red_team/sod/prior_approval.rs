use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
use norn_ir::access::{AccessCondition, ResourceOperand, SeparationOfDutiesDecl};
use norn_ir::{ActionEffectProgram, ActionRoot, Lifecycle};

use super::super::{
    ExtractedSet, SodClassification, effective_object_key_props, effective_object_lifecycles,
    effective_object_properties, effective_protected_props,
};
use super::cycle_binding::{
    ApprovalGraph, action_transitions_for_binding, action_transitions_on, approval_is_single_use,
    build_approval_graph, lifecycle_has_cycle, verify_cycle_field_monotonicity,
};
use super::emergency_stop::SodRejection;
use super::term_immutability::{
    TermContext, TermTarget, check_immutable_terms, check_prop_immutable_post_approval,
    is_immutable_after_produce, link_is_mutable, slice_link_binds,
};
use super::v2_creators::{
    V2BindingMode, V2CreatorAnalysis, is_pure_v2_action, parse_v2_bindings, related_object_types,
};
use super::v2_guard::v2_guarded_bindings_for_action;
use super::v2_predicates::{v2_refuses_binding_field_ne, v2_required_enum_states};

pub(super) struct DirectSodFacts {
    pub(super) independent: BTreeSet<String>,
    pub(super) has_sod: BTreeSet<(String, String)>,
    pub(super) transition_sod: BTreeSet<(String, String, String, String)>,
}

impl DirectSodFacts {
    fn covers_transition(&self, action: &str, ty: &str, lc: &str, tr: &str) -> bool {
        self.independent.contains(action)
            || self.has_sod.contains(&(action.to_owned(), ty.to_owned()))
            || self.transition_sod.contains(&(
                action.to_owned(),
                ty.to_owned(),
                lc.to_owned(),
                tr.to_owned(),
            ))
    }
}

pub(super) struct PriorApprovalAnalysis {
    pub(super) credited: BTreeSet<(String, String, String, String)>,
    pub(super) rejections: BTreeMap<(String, String), SodRejection>,
}

struct PriorApprovalCtx<'a> {
    set: &'a ExtractedSet,
    ambiguous: &'a BTreeSet<&'a str>,
    actions_by_id: BTreeMap<&'a str, &'a ActionRoot>,
    v2_creators: &'a V2CreatorAnalysis,
    direct: &'a DirectSodFacts,
    related: BTreeMap<String, BTreeSet<String>>,
}

impl PriorApprovalCtx<'_> {
    fn term_ctx(&self) -> TermContext<'_> {
        TermContext {
            set: self.set,
            ambiguous: self.ambiguous,
            v2_creators: self.v2_creators,
            related: &self.related,
        }
    }
}

struct ApprovalSideSpec<'a> {
    resource_type: Option<&'a str>,
    binding: Option<&'a str>,
}

struct SubjectBindingSpec<'a> {
    binding_field: Option<&'a str>,
    id_field: Option<&'a str>,
}

struct CycleSpec<'a> {
    field: Option<&'a str>,
    approval_field: Option<&'a str>,
}

struct PriorDeclSpec<'a> {
    action: &'a str,
    resource_type: &'a str,
    binding: Option<&'a str>,
    lifecycle: &'a str,
    approval_actions: &'a [String],
    approval: ApprovalSideSpec<'a>,
    subject: SubjectBindingSpec<'a>,
    cycle: CycleSpec<'a>,
    immutable_terms: &'a [norn_ir::PropertyId],
}

struct BoundLifecycle<'a> {
    ty: &'a norn_ir::ObjectTypeDef,
    lc: &'a Lifecycle,
    binding: &'a str,
}

impl<'a> PriorDeclSpec<'a> {
    fn term_target(&self) -> TermTarget<'a> {
        TermTarget {
            action: self.action,
            resource_type: self.resource_type,
            approval_actions: self.approval_actions,
            immutable_terms: self.immutable_terms,
        }
    }
}

pub(super) fn analyze_prior_approvals(
    set: &ExtractedSet,
    ambiguous: &BTreeSet<&str>,
    v2_creators: &V2CreatorAnalysis,
    direct: &DirectSodFacts,
) -> PriorApprovalAnalysis {
    let has_prior_approval = set.policies.iter().any(|policy| {
        policy
            .separation_of_duties
            .iter()
            .any(|decl| matches!(decl, SeparationOfDutiesDecl::PriorApproval { .. }))
    });
    if !has_prior_approval {
        return PriorApprovalAnalysis {
            credited: BTreeSet::new(),
            rejections: BTreeMap::new(),
        };
    }
    let actions_by_id = set
        .actions
        .iter()
        .filter(|a| !BTreeSet::contains(ambiguous, a.action_id.as_str()))
        .map(|a| (a.action_id.as_str(), a))
        .keyed();
    let ctx = PriorApprovalCtx {
        set,
        ambiguous,
        actions_by_id,
        v2_creators,
        direct,
        related: related_object_types(set),
    };
    let mut credited = BTreeSet::new();
    let mut rejections = BTreeMap::new();

    for policy in &set.policies {
        for decl in &policy.separation_of_duties {
            let SeparationOfDutiesDecl::PriorApproval {
                action,
                resource_type,
                binding,
                lifecycle,
                approval_actions,
                approval_resource_type,
                approval_binding,
                subject_binding_field,
                subject_id_field,
                cycle_field,
                approval_cycle_field,
                immutable_terms,
            } = decl
            else {
                continue;
            };
            let spec = PriorDeclSpec {
                action: action.as_str(),
                resource_type: resource_type.as_str(),
                binding: binding.as_deref(),
                lifecycle: lifecycle
                    .as_ref()
                    .map_or("status", norn_ir::PropertyId::as_str),
                approval_actions: approval_actions.as_slice(),
                approval: ApprovalSideSpec {
                    resource_type: approval_resource_type
                        .as_ref()
                        .map(norn_ir::ObjectTypeName::as_str),
                    binding: approval_binding.as_deref(),
                },
                subject: SubjectBindingSpec {
                    binding_field: subject_binding_field
                        .as_ref()
                        .map(norn_ir::PropertyId::as_str),
                    id_field: subject_id_field.as_ref().map(norn_ir::PropertyId::as_str),
                },
                cycle: CycleSpec {
                    field: cycle_field.as_ref().map(norn_ir::PropertyId::as_str),
                    approval_field: approval_cycle_field
                        .as_ref()
                        .map(norn_ir::PropertyId::as_str),
                },
                immutable_terms: immutable_terms.as_slice(),
            };
            let key = (spec.action.to_owned(), spec.resource_type.to_owned());
            match verify_prior_approval(&ctx, &spec) {
                Ok(transitions) => {
                    for tr in transitions {
                        credited.insert((
                            spec.action.to_owned(),
                            spec.resource_type.to_owned(),
                            spec.lifecycle.to_owned(),
                            tr,
                        ));
                    }
                }
                Err(rejection) => {
                    rejections.entry(key).or_insert(rejection);
                }
            }
        }
    }

    PriorApprovalAnalysis {
        credited,
        rejections,
    }
}

fn verify_prior_approval(
    ctx: &PriorApprovalCtx<'_>,
    spec: &PriorDeclSpec<'_>,
) -> Result<Vec<String>, SodRejection> {
    if ctx.ambiguous.contains(spec.action) {
        return Err(unproven(format!(
            "priorApproval continuation `{}` has duplicate action definitions",
            spec.action
        )));
    }
    let Some(&action) = ctx.actions_by_id.get(spec.action) else {
        return Err(unproven(format!(
            "priorApproval continuation `{}` is not declared",
            spec.action
        )));
    };
    if !has_explicit_execution_grant(ctx.set, spec.action) {
        return Err(violation(format!(
            "priorApproval continuation `{}` lacks separate explicit AccessRule execution authorization",
            spec.action
        )));
    }
    if spec.approval_actions.is_empty() {
        return Err(unproven(format!(
            "priorApproval on `{}` lists no approvalActions",
            spec.action
        )));
    }
    if ctx
        .v2_creators
        .observed_poisoned_types
        .contains(spec.resource_type)
    {
        return Err(unproven(format!(
            "resource `{}` is subject to observed/mapping writers; prior-approval immutability is unproven",
            spec.resource_type
        )));
    }
    let Some(ty) = ctx.set.object_types.get(spec.resource_type) else {
        return Err(unproven(format!(
            "priorApproval resource `{}` is not declared",
            spec.resource_type
        )));
    };
    let Some(lc) = effective_object_lifecycles(ctx.set, ty)
        .into_iter()
        .find(|l| l.property.as_str() == spec.lifecycle)
    else {
        return Err(unproven(format!(
            "priorApproval resource `{}` has no lifecycle `{}`",
            spec.resource_type, spec.lifecycle
        )));
    };
    let target_binding = resolve_single_binding(action, spec.resource_type, spec.binding)?;
    let Some(cont_transitions) = action_transitions_for_binding(
        ctx.set,
        action,
        spec.resource_type,
        spec.lifecycle,
        &target_binding,
    ) else {
        return Err(violation(format!(
            "multi-binding transition mismatch: priorApproval continuation `{}` transitions a binding other than `{target_binding}` on `{}.{}`",
            spec.action, spec.resource_type, spec.lifecycle
        )));
    };
    if cont_transitions.is_empty() {
        return Err(unproven(format!(
            "priorApproval continuation `{}` fires no transition on `{target_binding}.{}`",
            spec.action, spec.lifecycle
        )));
    }
    let app_type = spec.approval.resource_type.unwrap_or(spec.resource_type);
    if app_type == spec.resource_type {
        verify_single_object(ctx, spec, ty, lc, &cont_transitions)?;
    } else {
        verify_two_object(ctx, spec, action, ty, lc, &target_binding, app_type)?;
    }
    Ok(cont_transitions)
}

fn verify_single_object(
    ctx: &PriorApprovalCtx<'_>,
    spec: &PriorDeclSpec<'_>,
    ty: &norn_ir::ObjectTypeDef,
    lc: &Lifecycle,
    cont_transitions: &[String],
) -> Result<(), SodRejection> {
    if !has_trusted_creator_stamp(ctx, ty) {
        return Err(violation(format!(
            "resource `{}` has no proven immutable host-stamped creator field",
            spec.resource_type
        )));
    }
    let valid_approvals = verify_single_object_approvals(ctx, spec)?;
    let graph = build_approval_graph(
        ctx.set,
        spec.resource_type,
        lc,
        &valid_approvals,
        spec.cycle.field.is_some(),
    )?;

    let tr_by_id: BTreeMap<&str, &norn_ir::Transition> =
        lc.transitions.iter().map(|t| (t.id.as_str(), t)).keyed();
    for tr_id in cont_transitions {
        let Some(&tr) = tr_by_id.get(tr_id.as_str()) else {
            return Err(unproven(format!(
                "transition `{tr_id}` missing from lifecycle"
            )));
        };
        if tr.from.is_empty() {
            return Err(unproven(format!(
                "continuation transition `{tr_id}` has no declared source states"
            )));
        }
        for from in &tr.from {
            if let Some(bypass) = graph.unapproved_reachable.get(from) {
                return Err(violation(format!(
                    "alternate unguarded path bypasses independent approval before `{}`: {}",
                    spec.action,
                    bypass.join(" -> ")
                )));
            }
            if !BTreeSet::contains(&graph.post_approval_states, from) {
                return Err(unproven(format!(
                    "continuation `{}` source state `{from}` is not proven reachable from declared approvalActions",
                    spec.action
                )));
            }
        }
    }
    if let Some((from, to, tr_id)) = &graph.reopen_edge
        && spec.cycle.field.is_none()
    {
        return Err(violation(format!(
            "reopened cycle `{tr_id}` ({from} -> {to}) invalidates prior-approval credit for `{}`",
            spec.action
        )));
    }
    if let Some(cycle_prop) = spec.cycle.field {
        let exists = effective_object_properties(ctx.set, ty)
            .into_iter()
            .any(|p| p.id.as_str() == cycle_prop && p.computed.is_none());
        if !exists {
            return Err(unproven(format!(
                "declared `cycleField` `{cycle_prop}` is not a stored property of `{}`",
                spec.resource_type
            )));
        }
        if graph.reopen_edge.is_some() {
            if cont_transitions.iter().any(|id| {
                tr_by_id
                    .get(id.as_str())
                    .is_none_or(|tr| graph.unapproved_reachable.contains_key(&tr.to))
            }) {
                return Err(violation(
                    "continuation cannot reopen its own approval".to_owned(),
                ));
            }
            verify_cycle_field_monotonicity(
                &ctx.term_ctx(),
                spec.resource_type,
                lc,
                cycle_prop,
                Some(&graph),
            )?;
        } else {
            check_prop_immutable_post_approval(
                &ctx.term_ctx(),
                &spec.term_target(),
                lc.property.as_str(),
                cycle_prop,
                &graph.unapproved_reachable,
                true,
            )?;
        }
    }
    check_immutable_terms(
        &ctx.term_ctx(),
        &spec.term_target(),
        ty,
        lc,
        &graph.unapproved_reachable,
        true,
    )
}

fn verify_two_object(
    ctx: &PriorApprovalCtx<'_>,
    spec: &PriorDeclSpec<'_>,
    action: &ActionRoot,
    ty: &norn_ir::ObjectTypeDef,
    lc: &Lifecycle,
    target_binding: &str,
    app_type: &str,
) -> Result<(), SodRejection> {
    if ctx.v2_creators.observed_poisoned_types.contains(app_type) {
        return Err(unproven(format!(
            "approval resource `{app_type}` is subject to observed/mapping writers"
        )));
    }
    let Some(app_ty_def) = ctx.set.object_types.get(app_type) else {
        return Err(unproven(format!(
            "approval resource `{app_type}` is not declared"
        )));
    };
    if !has_trusted_creator_stamp(ctx, ty) || !has_trusted_creator_stamp(ctx, app_ty_def) {
        return Err(violation(format!(
            "both `{}` and `{app_type}` require proven immutable host-stamped creator fields",
            spec.resource_type
        )));
    }
    let Some(app_lc) = effective_object_lifecycles(ctx.set, app_ty_def)
        .into_iter()
        .find(|l| l.property.as_str() == "status")
        .or_else(|| {
            effective_object_lifecycles(ctx.set, app_ty_def)
                .into_iter()
                .next()
        })
    else {
        return Err(unproven(format!(
            "approval resource `{app_type}` has no lifecycle"
        )));
    };
    let approval_binding = resolve_single_binding(action, app_type, spec.approval.binding)?;

    let valid_approvals =
        verify_two_object_approvals(ctx, spec, app_type, app_lc.property.as_str())?;
    let app_graph = build_approval_graph(ctx.set, app_type, app_lc, &valid_approvals, false)?;
    if let Some((from, to, tr_id)) = &app_graph.reopen_edge {
        return Err(violation(format!(
            "approval resource `{app_type}` has reopened cycle `{tr_id}` ({from} -> {to})"
        )));
    }
    let required_app_states = verify_required_approval_states(
        spec,
        action,
        app_type,
        &approval_binding,
        app_lc.property.as_str(),
        &app_graph,
    )?;
    check_two_object_subject_binding(
        ctx,
        spec,
        action,
        app_type,
        target_binding,
        &approval_binding,
    )?;
    check_two_object_replay_and_cycle(
        ctx,
        spec,
        action,
        &BoundLifecycle {
            ty,
            lc,
            binding: target_binding,
        },
        &BoundLifecycle {
            ty: app_ty_def,
            lc: app_lc,
            binding: &approval_binding,
        },
        &required_app_states,
    )?;
    check_immutable_terms(
        &ctx.term_ctx(),
        &spec.term_target(),
        ty,
        lc,
        &BTreeMap::new(),
        false,
    )
}

fn verify_required_approval_states(
    spec: &PriorDeclSpec<'_>,
    action: &ActionRoot,
    app_type: &str,
    approval_binding: &str,
    app_lc_prop: &str,
    app_graph: &ApprovalGraph,
) -> Result<BTreeSet<String>, SodRejection> {
    let Some(required) = v2_required_enum_states(action, approval_binding, app_lc_prop) else {
        return Err(violation(format!(
            "continuation `{}` does not unconditionally require `{approval_binding}.{app_lc_prop}` to be in an approved state",
            spec.action
        )));
    };
    if required.is_empty() {
        return Err(unproven(format!(
            "continuation `{}` admits no state on `{approval_binding}`",
            spec.action
        )));
    }
    for st in &required {
        if let Some(bypass) = app_graph.unapproved_reachable.get(st) {
            return Err(violation(format!(
                "alternate unguarded path on `{app_type}` bypasses independent approval: {}",
                bypass.join(" -> ")
            )));
        }
        if !BTreeSet::contains(&app_graph.post_approval_states, st) {
            return Err(unproven(format!(
                "required state `{st}` on `{app_type}` is not proven reachable from approvalActions"
            )));
        }
    }
    Ok(required)
}

fn verify_single_object_approvals(
    ctx: &PriorApprovalCtx<'_>,
    spec: &PriorDeclSpec<'_>,
) -> Result<BTreeSet<(String, String)>, SodRejection> {
    let mut valid = BTreeSet::new();
    for app_id in spec.approval_actions {
        if BTreeSet::contains(ctx.ambiguous, app_id.as_str()) {
            return Err(unproven(format!(
                "approval action `{app_id}` has duplicate definitions"
            )));
        }
        let Some(&app_action) = ctx.actions_by_id.get(app_id.as_str()) else {
            return Err(unproven(format!(
                "approval action `{app_id}` is not declared"
            )));
        };
        let trs = action_transitions_on(ctx.set, app_action, spec.resource_type, spec.lifecycle);
        if trs.is_empty() {
            return Err(unproven(format!(
                "approval action `{app_id}` fires no transition on `{}.{}`",
                spec.resource_type, spec.lifecycle
            )));
        }
        for tr_id in trs {
            if !ctx
                .direct
                .covers_transition(app_id, spec.resource_type, spec.lifecycle, &tr_id)
            {
                return Err(violation(format!(
                    "approval action `{app_id}` does not enforce proven actor independence on `{}`",
                    spec.resource_type
                )));
            }
            valid.insert((app_id.clone(), tr_id));
        }
    }
    Ok(valid)
}

fn verify_two_object_approvals(
    ctx: &PriorApprovalCtx<'_>,
    spec: &PriorDeclSpec<'_>,
    app_type: &str,
    app_lc_prop: &str,
) -> Result<BTreeSet<(String, String)>, SodRejection> {
    let mut valid = BTreeSet::new();
    for app_id in spec.approval_actions {
        if BTreeSet::contains(ctx.ambiguous, app_id.as_str()) {
            return Err(unproven(format!(
                "approval action `{app_id}` has duplicate definitions"
            )));
        }
        let Some(&app_action) = ctx.actions_by_id.get(app_id.as_str()) else {
            return Err(unproven(format!(
                "approval action `{app_id}` is not declared"
            )));
        };
        let app_target_binding = resolve_single_binding(app_action, spec.resource_type, None)?;
        let app_req_binding = resolve_single_binding(app_action, app_type, None)?;
        let Some(trs) = action_transitions_for_binding(
            ctx.set,
            app_action,
            app_type,
            app_lc_prop,
            &app_req_binding,
        ) else {
            return Err(violation(format!(
                "multi-binding transition mismatch: approval action `{app_id}` transitions a binding other than `{app_req_binding}` on `{app_type}.{app_lc_prop}`"
            )));
        };
        if trs.is_empty() {
            return Err(unproven(format!(
                "approval action `{app_id}` fires no transition on `{app_type}.{app_lc_prop}`"
            )));
        }
        for tr_id in &trs {
            if !ctx
                .direct
                .covers_transition(app_id, app_type, app_lc_prop, tr_id)
            {
                return Err(violation(format!(
                    "approval action `{app_id}` lacks actor independence on `{app_type}`"
                )));
            }
        }
        let target_guarded = BTreeSet::contains(&ctx.direct.independent, app_id)
            || BTreeSet::contains(
                &ctx.direct.has_sod,
                &(app_id.clone(), spec.resource_type.to_owned()),
            )
            || action_guards_resource_binding(ctx, app_action, spec.resource_type);
        if !target_guarded {
            return Err(violation(format!(
                "two-resource masking: approval action `{app_id}` checks `{app_type}` but does not enforce independence from `{}` creator",
                spec.resource_type
            )));
        }
        check_two_object_subject_binding(
            ctx,
            spec,
            app_action,
            app_type,
            &app_target_binding,
            &app_req_binding,
        )?;
        if let Some(cycle_prop) = spec.cycle.field {
            let app_cycle_prop = spec.cycle.approval_field.unwrap_or(cycle_prop);
            if !v2_refuses_binding_field_ne(
                app_action,
                &app_req_binding,
                app_cycle_prop,
                &app_target_binding,
                cycle_prop,
            ) {
                return Err(violation(format!(
                    "approval action `{app_id}` lacks an unconditional guard enforcing `{app_req_binding}.{app_cycle_prop} == {app_target_binding}.{cycle_prop}`"
                )));
            }
        }
        for tr_id in trs {
            valid.insert((app_id.clone(), tr_id));
        }
    }
    Ok(valid)
}

fn action_guards_resource_binding(
    ctx: &PriorApprovalCtx<'_>,
    action: &ActionRoot,
    resource_type: &str,
) -> bool {
    let Some(v2_action) = is_pure_v2_action(action) else {
        return false;
    };
    let parsed = parse_v2_bindings(v2_action);
    if parsed.malformed {
        return false;
    }
    let guarded = v2_guarded_bindings_for_action(action, &ctx.v2_creators.immutable_creator_props);
    let target_bindings: Vec<&str> = parsed
        .by_name
        .iter()
        .filter(|(_, b)| b.mode != V2BindingMode::Produce && b.object_type == resource_type)
        .map(|(name, _)| name.as_str())
        .collect();
    !target_bindings.is_empty()
        && target_bindings
            .iter()
            .all(|b| BTreeSet::contains(&guarded, *b))
}

fn check_two_object_subject_binding(
    ctx: &PriorApprovalCtx<'_>,
    spec: &PriorDeclSpec<'_>,
    action: &ActionRoot,
    app_type: &str,
    target_binding: &str,
    approval_binding: &str,
) -> Result<(), SodRejection> {
    let Some(v2_action) = is_pure_v2_action(action) else {
        return Err(unproven(format!(
            "two-object priorApproval action `{}` must be a pure v2 action",
            action.action_id
        )));
    };
    let tctx = ctx.term_ctx();
    let link_bound = slice_link_binds(v2_action, approval_binding, target_binding)
        .filter(|link| !link_is_mutable(&tctx, app_type, link))
        .or_else(|| {
            slice_link_binds(v2_action, target_binding, approval_binding)
                .filter(|link| !link_is_mutable(&tctx, spec.resource_type, link))
        });
    if link_bound.is_some() {
        return Ok(());
    }
    let (Some(app_field), Some(target_id_field)) =
        (spec.subject.binding_field, spec.subject.id_field)
    else {
        return Err(violation(format!(
            "cross-object substitution possible on `{}`: bind `{approval_binding}` to `{target_binding}` via an immutable link or declare `subjectBindingField` + `subjectIdField` with an equality guard",
            action.action_id
        )));
    };
    let Some(ty) = ctx.set.object_types.get(spec.resource_type) else {
        return Err(unproven("resource missing".to_owned()));
    };
    if !effective_object_key_props(ctx.set, ty).contains(target_id_field) {
        return Err(violation(format!(
            "cross-object substitution possible: `subjectIdField` `{target_id_field}` is not an identity key of `{}`",
            spec.resource_type
        )));
    }
    if !is_immutable_after_produce(&tctx, app_type, app_field)
        || !is_immutable_after_produce(&tctx, spec.resource_type, target_id_field)
    {
        return Err(violation(format!(
            "cross-object substitution possible: subject binding fields `{app_type}.{app_field}` and `{}.{target_id_field}` must be immutable after creation",
            spec.resource_type
        )));
    }
    if !v2_refuses_binding_field_ne(
        action,
        approval_binding,
        app_field,
        target_binding,
        target_id_field,
    ) {
        return Err(violation(format!(
            "cross-object substitution possible: `{}` lacks an unconditional guard enforcing `{approval_binding}.{app_field} == {target_binding}.{target_id_field}`",
            action.action_id
        )));
    }
    Ok(())
}

fn check_two_object_replay_and_cycle(
    ctx: &PriorApprovalCtx<'_>,
    spec: &PriorDeclSpec<'_>,
    action: &ActionRoot,
    target: &BoundLifecycle<'_>,
    approval: &BoundLifecycle<'_>,
    required_app_states: &BTreeSet<String>,
) -> Result<(), SodRejection> {
    let app_type = approval.ty.name.as_str();
    if !approval_is_single_use(
        ctx.set,
        action,
        approval.ty,
        approval.lc,
        approval.binding,
        required_app_states,
    ) {
        return Err(violation(format!(
            "approval replay possible: `{}` neither consumes affine/linear `{}` nor transitions `{app_type}` out of approved state",
            spec.action, approval.binding
        )));
    }
    let target_has_cycle = lifecycle_has_cycle(target.lc);
    if let Some(cycle_prop) = spec.cycle.field {
        let app_cycle_prop = spec.cycle.approval_field.unwrap_or(cycle_prop);
        let tctx = ctx.term_ctx();
        if !is_immutable_after_produce(&tctx, app_type, app_cycle_prop) {
            return Err(violation(format!(
                "cycle binding `{app_type}.{app_cycle_prop}` is mutable after creation"
            )));
        }
        if !v2_refuses_binding_field_ne(
            action,
            approval.binding,
            app_cycle_prop,
            target.binding,
            cycle_prop,
        ) {
            return Err(violation(format!(
                "continuation `{}` lacks an unconditional guard enforcing `{}.{app_cycle_prop} == {}.{cycle_prop}`",
                spec.action, approval.binding, target.binding
            )));
        }
        if target_has_cycle {
            verify_cycle_field_monotonicity(
                &tctx,
                target.ty.name.as_str(),
                target.lc,
                cycle_prop,
                None,
            )?;
        } else if !is_immutable_after_produce(&tctx, target.ty.name.as_str(), cycle_prop) {
            return Err(violation(format!(
                "cycle binding `{}.{cycle_prop}` is mutable after creation",
                target.ty.name.as_str()
            )));
        }
    } else if target_has_cycle {
        return Err(violation(format!(
            "reopened cycle on `{}` without a verified `cycleField` binding allows replaying prior approval",
            target.ty.name.as_str()
        )));
    }
    Ok(())
}

pub(super) fn has_explicit_execution_grant(set: &ExtractedSet, action_id: &str) -> bool {
    set.policies.iter().any(|p| {
        p.rules.iter().any(|r| {
            r.actions.iter().any(|a| a == action_id)
                && r.all_of.iter().any(is_explicit_authz_condition)
        })
    })
}

fn is_explicit_authz_condition(cond: &AccessCondition) -> bool {
    match cond {
        AccessCondition::Role(role) => !role.any_of.is_empty(),
        AccessCondition::Rel(_) | AccessCondition::Entitlement(_) => true,
        AccessCondition::Resource(res) => {
            matches!(res.value, ResourceOperand::PrincipalAttribute(_))
        }
        AccessCondition::Context(_) | AccessCondition::Marking(_) => false,
    }
}

fn has_trusted_creator_stamp(ctx: &PriorApprovalCtx<'_>, ty: &norn_ir::ObjectTypeDef) -> bool {
    !effective_protected_props(ctx.set, ty).is_empty()
        || ctx
            .v2_creators
            .immutable_creator_props
            .get(ty.name.as_str())
            .is_some_and(|props| !props.is_empty())
}

fn resolve_single_binding(
    action: &ActionRoot,
    object_type: &str,
    explicit: Option<&str>,
) -> Result<String, SodRejection> {
    let Some(v2_action) = is_pure_v2_action(action) else {
        if let Some(ActionEffectProgram::FireTransition { object_kind, .. }) =
            &action.effect_program
            && object_kind == object_type
        {
            return Ok(object_kind.clone());
        }
        return Err(unproven(format!(
            "priorApproval continuation `{}` is not an inspectable binding contract",
            action.action_id
        )));
    };
    let parsed = parse_v2_bindings(v2_action);
    if parsed.malformed {
        return Err(unproven(format!(
            "priorApproval continuation `{}` has malformed bindings",
            action.action_id
        )));
    }
    if let Some(name) = explicit {
        let Some(binding) = parsed.by_name.get(name) else {
            return Err(unproven(format!(
                "priorApproval binding `{name}` does not exist on `{}`",
                action.action_id
            )));
        };
        if binding.mode == V2BindingMode::Produce || binding.object_type != object_type {
            return Err(violation(format!(
                "priorApproval binding `{name}` on `{}` does not bind an existing `{object_type}`",
                action.action_id
            )));
        }
        return Ok(name.to_owned());
    }
    let matches: Vec<&str> = parsed
        .by_name
        .iter()
        .filter(|(_, b)| b.mode != V2BindingMode::Produce && b.object_type == object_type)
        .map(|(name, _)| name.as_str())
        .collect();
    match matches.as_slice() {
        [single] => Ok((*single).to_owned()),
        [] => Err(unproven(format!(
            "priorApproval continuation `{}` binds no existing `{object_type}`",
            action.action_id
        ))),
        _ => Err(unproven(format!(
            "priorApproval continuation `{}` binds multiple `{object_type}` rows; specify `binding`",
            action.action_id
        ))),
    }
}

fn violation(reason: String) -> SodRejection {
    SodRejection {
        classification: SodClassification::DemonstratedViolation,
        reason,
    }
}

fn unproven(reason: String) -> SodRejection {
    SodRejection {
        classification: SodClassification::UnprovenPath,
        reason,
    }
}
