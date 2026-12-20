use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::Facts;
use norn_ir::v2::decision::DecisionBasis;
use norn_ir::{ActionRoot, ConsumptionMode, Multiplicity, WriteChange};

use super::super::{
    ExtractedSet, action_v2_accepts_receipt, action_v2_decl, action_v2_ext, parent_object_type,
    push_fact, s, v2_action_transitions, v2_json_array, v2_json_get, v2_json_str,
    v2_written_enum_state,
};
use super::term_immutability::{
    TermContext, collect_v2_mutating_bindings, is_immutable_after_produce, link_is_mutable,
    non_v2_action_may_mutate_prop,
};
use super::v2_creators::{
    V2CreatorAnalysis, is_exact_host_actor_stamp_rule, is_pure_v2_action, parse_v2_bindings,
    related_object_types,
};
use super::{decision_grant, emergency_stop::policy_resource_props};
use crate::v2_ext::count::{CountAction, declaration, excluded};

struct Step<'a> {
    id: &'a str,
    spec: CountAction,
    transition: String,
}

fn step<'a>(
    ctx: &TermContext<'_>,
    action: &'a ActionRoot,
    basis: DecisionBasis,
) -> Result<Step<'a>, String> {
    let decl = is_pure_v2_action(action).ok_or("count must be a native V2 action")?;
    let ext = action_v2_ext(action).ok_or("missing count extension")?;
    let raw = serde_json::to_value(decl)
        .map(crate::v2_ext::exact)
        .map_err(|e| e.to_string())?;
    if ctx.ambiguous.contains(action.action_id.as_str())
        || !crate::v2_ext::valid_decision_capability(&raw)
        || v2_json_get(decl, "contract").and_then(|c| v2_json_str(c, "actionId"))
            != Some(action.action_id.as_str())
        || !decision_grant(ctx.set, &action.action_id)
        || !action.ledgered.appends_event()
        || !action.independent_of.is_empty()
        || !action.commands.is_empty()
        || !action.create_links.is_empty()
        || action.compensation.is_some()
        || action.quantity_effect.is_some()
        || ext
            .as_object()
            .is_none_or(|fields| fields.keys().any(|key| excluded(key)))
    {
        return Err("count requires a single authorized, ledgered recording action without additional decision effects".into());
    }
    let spec = declaration(&raw, basis)?;
    let transitions = v2_action_transitions(ctx.set, action);
    let [(ty, prop, transition)] = transitions.as_slice() else {
        return Err("count must have exactly one lifecycle transition".into());
    };
    if *ty != spec.subject
        || prop != "status"
        || action.writes.len() != 1_usize.saturating_add(usize::from(spec.evidence.is_some()))
        || !action
            .writes
            .iter()
            .any(|w| w.entity_kind == spec.subject && w.change == WriteChange::Modified)
        || spec.evidence.as_ref().is_some_and(|evidence| {
            !action
                .writes
                .iter()
                .any(|w| w.entity_kind == *evidence && w.change == WriteChange::Created)
        })
    {
        return Err("count may change only the subject and create a single observation".into());
    }
    if basis == DecisionBasis::BeginCount {
        let parsed = parse_v2_bindings(decl);
        if !v2_json_array(decl, "writes").iter().any(|w| {
            v2_json_str(w, "property") == Some(spec.binding.actor_field.as_str())
                && v2_json_get(w, "rule")
                    .is_some_and(|rule| is_exact_host_actor_stamp_rule(decl, &parsed, rule))
        }) {
            return Err("beginCount must stamp the authenticated actor".into());
        }
    }
    Ok(Step {
        id: &action.action_id,
        spec,
        transition: transition.clone(),
    })
}

fn has_source_identity<'a>(
    set: &'a ExtractedSet,
    resource: &'a norn_ir::ObjectTypeDef,
    fields: &BTreeMap<String, String>,
) -> bool {
    let mut current = Some(resource);
    let mut seen = BTreeSet::new();
    while let Some(ty) = current {
        if !seen.insert(ty.name.as_str()) {
            return false;
        }
        if ty.identity.iter().any(|key| {
            key.properties.len() == fields.len()
                && key
                    .properties
                    .iter()
                    .all(|p| fields.contains_key(p.as_str()))
        }) {
            return true;
        }
        current = parent_object_type(set, ty);
    }
    false
}

fn check_evidence(ctx: &TermContext<'_>, finish: &Step<'_>) -> Result<(), String> {
    let spec = &finish.spec;
    let target = spec
        .evidence
        .as_deref()
        .ok_or("missing count observation")?;
    let evidence = ctx
        .set
        .object_types
        .get(target)
        .ok_or("unknown count observation")?;
    if !matches!(evidence.implements.as_slice(), [name] if matches!(name.as_str(), "core.Observation" | "data.Observation"))
        || !evidence.lifecycles.is_empty()
        || evidence.extends.is_some()
        || evidence.accounting_leg.is_some()
        || !evidence.owned_collections.is_empty()
        || !evidence.consumption.is_unrestricted()
        || !policy_resource_props(ctx.set, target).is_empty()
        || ctx.related.get(target).is_some_and(|rel| rel.len() > 1)
    {
        return Err("recordCount requires dedicated observation evidence without ledger, approval or authority effects".into());
    }
    let [link] = evidence.links.as_slice() else {
        return Err("count observation needs a single subject link".into());
    };
    if spec.evidence_link.as_deref() != Some(link.id.as_str())
        || link.target.as_str() != spec.subject
        || !link.cardinality.required
        || link.cardinality.to != Multiplicity::One
        || !link.properties.is_empty()
        || link_is_mutable(ctx, target, link.id.as_str())
    {
        return Err(
            "count evidence needs an immutable required link to the consumed subject".into(),
        );
    }
    if let Some(prop) = evidence
        .properties
        .iter()
        .find(|prop| !is_immutable_after_produce(ctx, target, prop.id.as_str()))
    {
        return Err(format!(
            "count evidence must keep {target}.{} immutable",
            prop.id.as_str()
        ));
    }
    if ctx
        .set
        .actions
        .iter()
        .any(|a| a.action_id != finish.id && a.writes.iter().any(|w| w.entity_kind == target))
    {
        return Err("count evidence needs a single writer".into());
    }
    let source = spec
        .binding
        .source
        .as_ref()
        .ok_or("missing observation source")?;
    let resource = spec
        .instrument
        .as_ref()
        .and_then(|ty| ctx.set.object_types.get(ty))
        .ok_or("missing source type")?;
    if !has_source_identity(ctx.set, resource, &source.key)
        || source
            .key
            .keys()
            .any(|field| !is_immutable_after_produce(ctx, resource.name.as_str(), field))
        || source
            .key
            .values()
            .any(|field| !is_immutable_after_produce(ctx, &spec.subject, field))
    {
        return Err(
            "recordCount must bind a full immutable unique source key to immutable subject fields"
                .into(),
        );
    }
    Ok(())
}

fn preserves_revocation(action: &ActionRoot, ty: &str, active: &str) -> bool {
    let related = |name: &str| name == ty;
    let Some(decl) = is_pure_v2_action(action) else {
        return !non_v2_action_may_mutate_prop(action, active, &related);
    };
    let parsed = parse_v2_bindings(decl);
    let Ok(changed) = collect_v2_mutating_bindings(action, decl, &parsed, active, &related) else {
        return false;
    };
    changed.into_iter().all(|name| {
        if action_v2_accepts_receipt(action) || !v2_json_array(decl, "transfers").is_empty() {
            return false;
        }
        let mut writes = v2_json_array(decl, "writes").iter().filter(|write| {
            v2_json_str(write, "binding") == Some(name)
                && v2_json_str(write, "property") == Some(active)
        });
        writes
            .next()
            .and_then(|write| v2_json_get(write, "rule"))
            .and_then(v2_written_enum_state)
            .is_some_and(|state| state != "active")
            && writes.next().is_none()
    })
}

fn check_authority(ctx: &TermContext<'_>, spec: &CountAction) -> Result<(), String> {
    let ty = &spec.authority;
    let grant = &spec.binding;
    if grant.eligibility.is_some() {
        let owner = ctx
            .set
            .entity_v2_extensions
            .get(ty)
            .and_then(|ext| v2_json_get(ext, "object"))
            .and_then(|object| v2_json_get(object, "countEligibility"))
            .ok_or("count authority needs owner-defined eligibility")?
            .decode::<norn_ir::v2::decision::CountEligibility>()?;
        if !is_immutable_after_produce(ctx, &spec.subject, &owner.subject_company_field)
            || owner.fields().iter().any(|&field| {
                field != owner.active_field && !is_immutable_after_produce(ctx, ty, field)
            })
        {
            return Err("count must preserve the subject company and all issued eligibility facts except revocation state".into());
        }
    }
    if ctx.related.get(ty).is_none_or(|types| types.len() != 1)
        || !ctx
            .v2_creators
            .immutable_creator_props
            .get(ty)
            .is_some_and(|fields| fields.contains(&grant.issuer_field))
        || !is_immutable_after_produce(ctx, ty, &grant.principal_field)
        || !is_immutable_after_produce(ctx, ty, &grant.authority_scope_field)
        || !ctx
            .set
            .actions
            .iter()
            .all(|action| preserves_revocation(action, ty, &grant.active_field))
    {
        return Err("count authority needs a dedicated grant with an immutable authenticated issuer, principal and scope and no reactivation".into());
    }
    Ok(())
}

fn check_pair(ctx: &TermContext<'_>, start: &Step<'_>, finish: &Step<'_>) -> Result<(), String> {
    let spec = &start.spec;
    let ty = &spec.subject;
    let subject = ctx
        .set
        .object_types
        .get(ty)
        .ok_or("unknown count subject")?;
    let mut shared = finish.spec.binding.clone();
    shared.source = None;
    shared.subject.clone_from(&spec.binding.subject);
    shared.authority.clone_from(&spec.binding.authority);
    if spec.authority != finish.spec.authority
        || spec.binding != shared
        || !matches!(subject.implements.as_slice(), [name] if name.as_str() == "core.Process")
        || subject.extends.is_some()
        || subject.consumption != ConsumptionMode::Affine
        || subject.accounting_leg.is_some()
        || ctx.related.get(ty).is_some_and(|rel| rel.len() > 1)
    {
        return Err(
            "count pair must bind the same affine process, authority, scope and actor field".into(),
        );
    }
    let [life] = subject.lifecycles.as_slice() else {
        return Err("count subject needs one lifecycle".into());
    };
    if life.property.as_str() != "status"
        || life.initial != ["open"]
        || life.terminal != ["closed"]
        || life.transitions.len() != 2
        || !life
            .transitions
            .iter()
            .any(|t| t.id.as_str() == start.transition && t.from == ["open"] && t.to == "counting")
        || !life.transitions.iter().any(|t| {
            t.id.as_str() == finish.transition && t.from == ["counting"] && t.to == "closed"
        })
    {
        return Err(
            "count must follow open to counting to closed with no alternative state changes".into(),
        );
    }
    let policy = policy_resource_props(ctx.set, ty);
    if policy.contains("status")
        || policy.contains(spec.binding.actor_field.as_str())
        || !is_immutable_after_produce(ctx, ty, &spec.binding.scope_field)
        || ctx.set.actions.iter().any(|action| {
            action.action_id != start.id
                && action.action_id != finish.id
                && action
                    .writes
                    .iter()
                    .any(|w| &w.entity_kind == ty && w.change != WriteChange::Created)
        })
    {
        return Err("a count cannot grant authority, change scope or share its subject with another mutator".into());
    }
    check_authority(ctx, spec)?;
    check_evidence(ctx, finish)
}

pub(super) fn emit(
    set: &ExtractedSet,
    ambiguous: &BTreeSet<&str>,
    creators: &V2CreatorAnalysis,
    facts: &mut Facts,
    invalid: &mut Vec<(String, String)>,
) {
    let mut actions = set
        .actions
        .iter()
        .filter_map(|action| {
            let basis = v2_json_str(action_v2_decl(action)?, "decisionBasis")
                .and_then(DecisionBasis::parse)?;
            basis.is_count().then_some((action, basis))
        })
        .peekable();
    if actions.peek().is_none() {
        return;
    }
    let ctx = TermContext {
        set,
        ambiguous,
        v2_creators: creators,
        related: &related_object_types(set),
    };
    let mut pairs = BTreeMap::<String, Vec<Step<'_>>>::new();
    for (action, basis) in actions {
        match step(&ctx, action, basis) {
            Ok(step) => pairs
                .entry(step.spec.subject.clone())
                .or_default()
                .push(step),
            Err(reason) => invalid.push((action.action_id.clone(), reason)),
        }
    }
    for (ty, mut steps) in pairs {
        steps.sort_by_key(|step| step.spec.evidence.is_some());
        let result = match steps.as_slice() {
            [start, finish] if start.spec.evidence.is_none() && finish.spec.evidence.is_some() => {
                check_pair(&ctx, start, finish)
            }
            _ => Err("expected exactly one beginCount and one recordCount for this subject".into()),
        };
        for step in steps {
            if let Err(reason) = &result {
                invalid.push((step.id.to_owned(), reason.clone()));
            } else {
                push_fact(
                    facts,
                    "decision_basis",
                    vec![s(step.id), s(&ty), s("status"), s(&step.transition)],
                );
            }
        }
    }
}
