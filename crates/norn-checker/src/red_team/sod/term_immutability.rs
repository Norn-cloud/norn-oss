use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ActionEffectProgram, ActionRoot, Lifecycle, SliceKey, UpsertWriteMode, WriteChange};

use super::super::{
    ExtractedSet, SodClassification, action_v2_decl, action_v2_ext, effective_object_key_props,
    effective_object_lifecycles, effective_object_properties, effective_protected_props,
    v2_json_array, v2_json_get, v2_json_str,
};
use super::emergency_stop::SodRejection;
use super::v2_creators::{
    ParsedBindings, V2BindingMode, V2CreatorAnalysis, is_pure_v2_action, parse_v2_bindings,
};
use super::v2_predicates::v2_required_enum_states;

pub(super) struct TermContext<'a> {
    pub(super) set: &'a ExtractedSet,
    pub(super) ambiguous: &'a BTreeSet<&'a str>,
    pub(super) v2_creators: &'a V2CreatorAnalysis,
    pub(super) related: &'a BTreeMap<String, BTreeSet<String>>,
}

pub(super) struct TermTarget<'a> {
    pub(super) action: &'a str,
    pub(super) resource_type: &'a str,
    pub(super) approval_actions: &'a [String],
    pub(super) immutable_terms: &'a [norn_ir::PropertyId],
}

pub(super) fn check_immutable_terms(
    ctx: &TermContext<'_>,
    target: &TermTarget<'_>,
    ty: &norn_ir::ObjectTypeDef,
    lc: &Lifecycle,
    pre_approval_states: &BTreeMap<String, Vec<String>>,
    allow_pre_approval_edits: bool,
) -> Result<(), SodRejection> {
    let all_props = effective_object_properties(ctx.set, ty);
    let stored_names: BTreeSet<&str> = all_props
        .iter()
        .filter(|p| p.computed.is_none())
        .map(|p| p.id.as_str())
        .collect();
    if target.immutable_terms.is_empty() {
        let keys = effective_object_key_props(ctx.set, ty);
        let lcs: BTreeSet<&str> = effective_object_lifecycles(ctx.set, ty)
            .into_iter()
            .map(|l| l.property.as_str())
            .collect();
        let protected = effective_protected_props(ctx.set, ty);
        let creators = ctx
            .v2_creators
            .immutable_creator_props
            .get(ty.name.as_str());
        let has_business_props = stored_names.iter().any(|p| {
            !BTreeSet::contains(&keys, p)
                && !BTreeSet::contains(&lcs, p)
                && !BTreeSet::contains(&protected, p)
                && creators.is_none_or(|c| !BTreeSet::contains(c, *p))
        });
        if has_business_props {
            return Err(unproven(format!(
                "priorApproval on `{}` omits `immutableTerms` while `{}` carries stored business properties",
                target.action, target.resource_type
            )));
        }
        return Ok(());
    }
    for term in target.immutable_terms {
        if !BTreeSet::contains(&stored_names, term.as_str()) {
            return Err(unproven(format!(
                "declared immutableTerm `{}` is not a stored property of `{}`",
                term.as_str(),
                target.resource_type
            )));
        }
        check_prop_immutable_post_approval(
            ctx,
            target,
            lc.property.as_str(),
            term.as_str(),
            pre_approval_states,
            allow_pre_approval_edits,
        )?;
    }
    Ok(())
}

pub(super) fn check_prop_immutable_post_approval(
    ctx: &TermContext<'_>,
    target: &TermTarget<'_>,
    lc_prop: &str,
    term: &str,
    pre_approval_states: &BTreeMap<String, Vec<String>>,
    allow_pre_approval_edits: bool,
) -> Result<(), SodRejection> {
    let related = ctx.related.get(target.resource_type);
    let is_related = |kind: &str| {
        kind == target.resource_type || related.is_some_and(|set| BTreeSet::contains(set, kind))
    };
    for act in &ctx.set.actions {
        if let Some(v2_action) = is_pure_v2_action(act) {
            if BTreeSet::contains(ctx.ambiguous, act.action_id.as_str()) {
                return Err(unproven(format!(
                    "ambiguous action `{}` prevents proving immutability of `{}.{term}`",
                    act.action_id, target.resource_type
                )));
            }
            let parsed = parse_v2_bindings(v2_action);
            if parsed.malformed {
                return Err(unproven(format!(
                    "malformed action `{}` prevents proving immutability of `{}.{term}`",
                    act.action_id, target.resource_type
                )));
            }
            check_v2_action_term_writes(
                act,
                v2_action,
                &parsed,
                target,
                (lc_prop, term),
                &TermWriteCheck {
                    is_related: &is_related,
                    pre_approval_states,
                    allow_pre_approval_edits,
                },
            )?;
        } else if non_v2_action_may_mutate_prop(act, term, &is_related)
            || action_v2_decl(act).is_some()
        {
            return Err(violation(format!(
                "post-approval term mutation possible: action `{}` can mutate `{}.{term}`",
                act.action_id, target.resource_type
            )));
        }
    }
    Ok(())
}

struct TermWriteCheck<'a> {
    is_related: &'a dyn Fn(&str) -> bool,
    pre_approval_states: &'a BTreeMap<String, Vec<String>>,
    allow_pre_approval_edits: bool,
}

fn check_v2_action_term_writes(
    act: &ActionRoot,
    v2_action: &norn_ir::JsonValue,
    parsed: &ParsedBindings,
    target: &TermTarget<'_>,
    field: (&str, &str),
    check: &TermWriteCheck<'_>,
) -> Result<(), SodRejection> {
    let (lc_prop, term) = field;
    let mut mutating_bindings =
        collect_v2_mutating_bindings(act, v2_action, parsed, term, check.is_related)?;
    if v2_owned_rows_may_mutate(v2_action, check.is_related) {
        return Err(violation(format!(
            "ownedRows replacement in `{}` can mutate `{}.{term}` post-approval",
            act.action_id, target.resource_type
        )));
    }
    let is_approval_or_cont = act.action_id == target.action
        || target
            .approval_actions
            .iter()
            .any(|id| id == &act.action_id);
    for b_name in std::mem::take(&mut mutating_bindings) {
        if is_approval_or_cont {
            return Err(violation(format!(
                "post-approval term mutation: `{}` mutates bound term `{}.{term}`",
                act.action_id, target.resource_type
            )));
        }
        let restricted_pre = check.allow_pre_approval_edits
            && v2_required_enum_states(act, b_name, lc_prop).is_some_and(|allowed| {
                !allowed.is_empty()
                    && allowed
                        .iter()
                        .all(|s| check.pre_approval_states.contains_key(s))
            });
        if !restricted_pre {
            return Err(violation(format!(
                "post-approval term mutation possible: `{}` can mutate bound term `{}.{term}` outside pre-approval states",
                act.action_id, target.resource_type
            )));
        }
    }
    Ok(())
}

pub(super) fn v2_owned_rows_may_mutate(
    v2_action: &norn_ir::JsonValue,
    is_related: &dyn Fn(&str) -> bool,
) -> bool {
    for rows in v2_json_array(v2_action, "ownedRows") {
        let Some(child_type) = v2_json_str(rows, "childType") else {
            return true;
        };
        if is_related(child_type) {
            return true;
        }
    }
    false
}

pub(super) fn collect_v2_mutating_bindings<'a>(
    act: &'a ActionRoot,
    v2_action: &'a norn_ir::JsonValue,
    parsed: &ParsedBindings,
    term: &str,
    is_related: &dyn Fn(&str) -> bool,
) -> Result<BTreeSet<&'a str>, SodRejection> {
    let mut mutating = BTreeSet::new();
    collect_v2_write_mutators(act, v2_action, parsed, term, is_related, &mut mutating)?;
    collect_v2_transfer_mutators(act, v2_action, parsed, term, is_related, &mut mutating)?;
    collect_v2_receipt_mutators(act, v2_action, parsed, term, is_related, &mut mutating)?;
    Ok(mutating)
}

fn collect_v2_write_mutators<'a>(
    act: &ActionRoot,
    v2_action: &'a norn_ir::JsonValue,
    parsed: &ParsedBindings,
    term: &str,
    is_related: &dyn Fn(&str) -> bool,
    mutating: &mut BTreeSet<&'a str>,
) -> Result<(), SodRejection> {
    for write in v2_json_array(v2_action, "writes") {
        let Some(prop) = v2_json_str(write, "property") else {
            return Err(unproven(format!("untyped write in `{}`", act.action_id)));
        };
        if prop != term {
            continue;
        }
        let Some(b_name) = v2_json_str(write, "binding") else {
            return Err(unproven(format!("unbound write in `{}`", act.action_id)));
        };
        let Some(binding) = parsed.by_name.get(b_name) else {
            return Err(unproven(format!(
                "unknown binding `{b_name}` in `{}`",
                act.action_id
            )));
        };
        if let Some(write_obj) = v2_json_str(write, "objectType")
            && write_obj != binding.object_type
            && (is_related(write_obj) || is_related(&binding.object_type))
        {
            return Err(unproven(format!(
                "misaligned write objectType `{write_obj}` on `{b_name}` in `{}`",
                act.action_id
            )));
        }
        if binding.mode != V2BindingMode::Produce && is_related(&binding.object_type) {
            mutating.insert(b_name);
        }
    }
    Ok(())
}

fn collect_v2_transfer_mutators<'a>(
    act: &ActionRoot,
    v2_action: &'a norn_ir::JsonValue,
    parsed: &ParsedBindings,
    term: &str,
    is_related: &dyn Fn(&str) -> bool,
    mutating: &mut BTreeSet<&'a str>,
) -> Result<(), SodRejection> {
    for transfer in v2_json_array(v2_action, "transfers") {
        let Some(prop) = v2_json_str(transfer, "property") else {
            return Err(unproven(format!("untyped transfer in `{}`", act.action_id)));
        };
        if prop != term {
            continue;
        }
        for side in ["from", "to"] {
            let Some(b_name) = v2_json_str(transfer, side) else {
                return Err(unproven(format!(
                    "transfer missing `{side}` binding in `{}`",
                    act.action_id
                )));
            };
            let Some(binding) = parsed.by_name.get(b_name) else {
                return Err(unproven(format!(
                    "transfer references unknown binding `{b_name}` in `{}`",
                    act.action_id
                )));
            };
            if binding.mode != V2BindingMode::Produce && is_related(&binding.object_type) {
                mutating.insert(b_name);
            }
        }
    }
    Ok(())
}

fn collect_v2_receipt_mutators<'a>(
    act: &'a ActionRoot,
    v2_action: &'a norn_ir::JsonValue,
    parsed: &ParsedBindings,
    term: &str,
    is_related: &dyn Fn(&str) -> bool,
    mutating: &mut BTreeSet<&'a str>,
) -> Result<(), SodRejection> {
    for receipt in [
        v2_json_get(v2_action, "acceptReceipt"),
        action_v2_ext(act).and_then(|e| v2_json_get(e, "acceptReceipt")),
    ]
    .into_iter()
    .flatten()
    {
        if matches!(receipt, norn_ir::JsonValue::Null) {
            continue;
        }
        let Some(b_name) = v2_json_str(receipt, "binding") else {
            return Err(unproven(format!(
                "acceptReceipt missing binding in `{}`",
                act.action_id
            )));
        };
        let Some(binding) = parsed.by_name.get(b_name) else {
            return Err(unproven(format!(
                "acceptReceipt references unknown binding `{b_name}` in `{}`",
                act.action_id
            )));
        };
        if !is_related(&binding.object_type) {
            continue;
        }
        let Some(digest_prop) = v2_json_str(receipt, "digestProperty") else {
            return Err(unproven(format!(
                "acceptReceipt missing digestProperty in `{}`",
                act.action_id
            )));
        };
        if digest_prop == term {
            mutating.insert(b_name);
        }
        match v2_json_get(receipt, "resultBindings") {
            None | Some(norn_ir::JsonValue::Null) => {}
            Some(norn_ir::JsonValue::Object(map)) => {
                if map.contains_key(term) {
                    mutating.insert(b_name);
                }
            }
            Some(
                norn_ir::JsonValue::Bool(_)
                | norn_ir::JsonValue::Number(_)
                | norn_ir::JsonValue::String(_)
                | norn_ir::JsonValue::Array(_),
            ) => {
                return Err(unproven(format!(
                    "malformed acceptReceipt resultBindings in `{}`",
                    act.action_id
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn is_immutable_after_produce(
    ctx: &TermContext<'_>,
    object_type: &str,
    prop: &str,
) -> bool {
    let related = ctx.related.get(object_type);
    let is_related =
        |kind: &str| kind == object_type || related.is_some_and(|s| BTreeSet::contains(s, kind));
    if ctx
        .v2_creators
        .observed_poisoned_types
        .iter()
        .any(|ty| is_related(ty))
    {
        return false;
    }
    for act in &ctx.set.actions {
        if let Some(v2_action) = is_pure_v2_action(act) {
            if BTreeSet::contains(ctx.ambiguous, act.action_id.as_str()) {
                return false;
            }
            let parsed = parse_v2_bindings(v2_action);
            if parsed.malformed || v2_owned_rows_may_mutate(v2_action, &is_related) {
                return false;
            }
            match collect_v2_mutating_bindings(act, v2_action, &parsed, prop, &is_related) {
                Ok(bindings) if bindings.is_empty() => {}
                Ok(_) | Err(_) => return false,
            }
        } else if non_v2_action_may_mutate_prop(act, prop, &is_related)
            || action_v2_decl(act).is_some()
        {
            return false;
        }
    }
    true
}

pub(super) fn slice_link_binds(
    v2_action: &norn_ir::JsonValue,
    from: &str,
    target: &str,
) -> Option<String> {
    for entry in v2_json_array(v2_action, "slice") {
        let Ok(slice) = entry.decode::<norn_ir::SliceDeclaration>() else {
            continue;
        };
        if slice.name == target
            && let SliceKey::Link { from: src, link } = slice.key
            && src == from
        {
            return Some(link);
        }
    }
    None
}

pub(super) fn link_is_mutable(ctx: &TermContext<'_>, object_type: &str, link: &str) -> bool {
    let related = ctx.related.get(object_type);
    let is_related =
        |kind: &str| kind == object_type || related.is_some_and(|s| BTreeSet::contains(s, kind));
    if ctx
        .v2_creators
        .observed_poisoned_types
        .iter()
        .any(|ty| is_related(ty))
    {
        return true;
    }
    for act in &ctx.set.actions {
        if BTreeSet::contains(ctx.ambiguous, act.action_id.as_str()) {
            return true;
        }
        if act.create_links.iter().any(|write| {
            write.link == link
                && write
                    .source
                    .as_ref()
                    .map(|source| source.object_type.as_str())
                    .or_else(|| {
                        act.effect_program
                            .as_ref()
                            .map(|program| program.target().object_kind)
                    })
                    .is_none_or(is_related)
        }) {
            return true;
        }
        let Some(v2_action) = is_pure_v2_action(act) else {
            if action_v2_decl(act).is_some() {
                return true;
            }
            continue;
        };
        let parsed = parse_v2_bindings(v2_action);
        if parsed.malformed {
            return true;
        }
        for container in [Some(v2_action), action_v2_ext(act)].into_iter().flatten() {
            for lw in v2_json_array(container, "linkWrites") {
                let Some(lw_link) = v2_json_str(lw, "link") else {
                    return true;
                };
                if lw_link != link {
                    continue;
                }
                let Some(alias) = v2_json_str(lw, "alias") else {
                    return true;
                };
                let Some(binding) = parsed.by_name.get(alias) else {
                    return true;
                };
                if binding.mode != V2BindingMode::Produce && is_related(&binding.object_type) {
                    return true;
                }
                if v2_json_str(lw, "objectType")
                    .is_some_and(|obj| obj != binding.object_type && is_related(obj))
                {
                    return true;
                }
            }
        }
    }
    false
}

pub(super) fn non_v2_action_may_mutate_prop(
    act: &ActionRoot,
    term: &str,
    is_related: &dyn Fn(&str) -> bool,
) -> bool {
    if act.synchronous_rule.is_some() && act.writes.iter().any(|w| is_related(&w.entity_kind)) {
        return true;
    }
    match &act.effect_program {
        Some(ActionEffectProgram::UpsertInputObject {
            write_mode: UpsertWriteMode::CreateOnly,
            ..
        }) => false,
        Some(ActionEffectProgram::UpsertInputObject { object_kind, .. }) => is_related(object_kind),
        Some(ActionEffectProgram::MutateParentWithRows { object_kind, .. }) => {
            is_related(object_kind) || act.writes.iter().any(|w| is_related(&w.entity_kind))
        }
        Some(ActionEffectProgram::FireTransition {
            object_kind,
            set_fields,
            accept_receipt,
            ..
        }) => {
            is_related(object_kind)
                && (set_fields.keys().any(|p| p.as_str() == term)
                    || accept_receipt.as_ref().is_some_and(|r| {
                        r.digest_property.as_str() == term
                            || r.result_bindings.keys().any(|p| p.as_str() == term)
                    }))
        }
        None => act
            .writes
            .iter()
            .any(|w| w.change != WriteChange::Created && is_related(&w.entity_kind)),
    }
}

pub(super) fn violation(reason: String) -> SodRejection {
    SodRejection {
        classification: SodClassification::DemonstratedViolation,
        reason,
    }
}

pub(super) fn unproven(reason: String) -> SodRejection {
    SodRejection {
        classification: SodClassification::UnprovenPath,
        reason,
    }
}
