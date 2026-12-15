//! Sound v2 creator-stamp and typed action-guard `SoD` recognition (`#495`).

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, CoreEnv};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Op, ReadSource, RulePayloadV3, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ActionEffectProgram, ActionRoot, JsonValue, PropertyType, WriteChange};

use crate::ifc::v2::admission::ProgramFacts;

use super::super::{
    RedTeamIndex, TypeInfo, action_local_name, action_v2_decl, action_v2_ext, matching_transitions,
    v2_json_array, v2_json_get, v2_json_str, v2_str_any, v2_written_enum_state,
};

pub(super) const HOST_ACTOR_PARAM: &str = "__norn_actor_id";
const V2_GUARD_FUEL_BUDGET: u64 = 10_000;
const MAX_GUARD_BINDINGS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum V2BindingMode {
    Consume,
    Pin,
    Produce,
}

#[derive(Debug, Clone, Copy)]
struct V2Binding<'a> {
    mode: V2BindingMode,
    object_type: &'a str,
}

pub(super) struct ParsedBindings<'a> {
    by_name: BTreeMap<&'a str, V2Binding<'a>>,
    mentioned_types: BTreeSet<&'a str>,
    malformed: bool,
}

/// Summary of v2 creator-stamp trustworthiness and actor tracking across a set.
pub(super) struct V2CreatorAnalysis<'a> {
    pub(super) immutable_creator_props: BTreeMap<&'a str, BTreeSet<&'a str>>,
    pub(super) actor_tracked_types: BTreeSet<&'a str>,
    pub(super) parsed_bindings: BTreeMap<usize, ParsedBindings<'a>>,
}

struct CreatorAccumulator<'a> {
    index: &'a RedTeamIndex<'a>,
    poisoned_types: BTreeSet<&'a str>,
    poisoned_props: BTreeSet<(&'a str, &'a str)>,
    producers: BTreeMap<&'a str, Vec<(&'a str, &'a str)>>,
    stamped_producers: BTreeMap<(&'a str, &'a str), BTreeSet<(&'a str, &'a str)>>,
    actor_tracked_types: BTreeSet<&'a str>,
    parsed_bindings: BTreeMap<usize, ParsedBindings<'a>>,
}

impl<'a> CreatorAccumulator<'a> {
    fn new(index: &'a RedTeamIndex<'a>) -> Self {
        Self {
            index,
            poisoned_types: BTreeSet::new(),
            poisoned_props: BTreeSet::new(),
            producers: BTreeMap::new(),
            stamped_producers: BTreeMap::new(),
            actor_tracked_types: BTreeSet::new(),
            parsed_bindings: BTreeMap::new(),
        }
    }

    fn poison(&mut self, object_type: Option<&'a str>, prop: Option<&'a str>) {
        match (object_type, prop) {
            (Some(ty), Some(p)) => {
                self.poisoned_props.insert((ty, p));
                if let Some(rel) = self.index.related_types.get(ty) {
                    self.poisoned_props.extend(rel.iter().map(|&r| (r, p)));
                }
            }
            (Some(ty), None) => {
                self.poisoned_types.insert(ty);
                if let Some(rel) = self.index.related_types.get(ty) {
                    self.poisoned_types.extend(rel.iter().copied());
                }
            }
            (None, Some(p)) => {
                self.poisoned_props
                    .extend(self.index.set.object_types.keys().map(|t| (t.as_str(), p)));
            }
            (None, None) => {
                self.poisoned_types
                    .extend(self.index.set.object_types.keys().map(String::as_str));
            }
        }
    }

    fn poison_action_writes(&mut self, action: &'a ActionRoot) {
        for w in &action.writes {
            self.poison(Some(&w.entity_kind), None);
        }
    }

    fn inspect_non_v2(&mut self, action: &'a ActionRoot) {
        if action.synchronous_rule.is_some() {
            self.poison_action_writes(action);
        }
        match &action.effect_program {
            Some(ActionEffectProgram::UpsertInputObject { object_kind, .. }) => {
                self.poison(Some(object_kind), None);
            }
            Some(ActionEffectProgram::MutateParentWithRows { object_kind, .. }) => {
                self.poison(Some(object_kind), None);
                self.poison_action_writes(action);
            }
            Some(ActionEffectProgram::FireTransition {
                object_kind,
                set_fields,
                accept_receipt,
                ..
            }) => {
                for p in set_fields.keys() {
                    self.poison(Some(object_kind), Some(p.as_str()));
                }
                if let Some(receipt) = accept_receipt {
                    self.poison(Some(object_kind), Some(receipt.digest_property.as_str()));
                    for p in receipt.result_bindings.keys() {
                        self.poison(Some(object_kind), Some(p.as_str()));
                    }
                }
            }
            None => self.poison_action_writes(action),
        }
        for w in &action.writes {
            if w.change == WriteChange::Created {
                self.poison(Some(&w.entity_kind), None);
            }
        }
    }

    fn inspect_v2(
        &mut self,
        idx: usize,
        action: &'a ActionRoot,
        decl: &'a JsonValue,
        ambiguous: bool,
    ) {
        let parsed = parse_v2_bindings(decl);
        collect_guard_tracked_types(decl, &parsed, &mut self.actor_tracked_types);
        if parsed.malformed || ambiguous {
            let mut saw = !parsed.mentioned_types.is_empty() || !action.writes.is_empty();
            for &ty in &parsed.mentioned_types {
                self.poison(Some(ty), None);
            }
            self.poison_action_writes(action);
            for w in v2_json_array(decl, "writes") {
                let obj = v2_json_str(w, "objectType");
                saw |= obj.is_some();
                self.poison(obj, None);
            }
            if !saw {
                self.poison(None, None);
            }
            self.parsed_bindings.insert(idx, parsed);
            return;
        }
        self.inspect_v2_clauses(action, decl, &parsed);
        let mut produced_types = BTreeSet::new();
        for (&name, b) in &parsed.by_name {
            if b.mode == V2BindingMode::Produce {
                produced_types.insert(b.object_type);
                self.producers
                    .entry(b.object_type)
                    .or_default()
                    .push((action.action_id.as_str(), name));
            }
        }
        for w in &action.writes {
            if w.change == WriteChange::Created
                && !BTreeSet::contains(&produced_types, w.entity_kind.as_str())
            {
                self.poison(Some(&w.entity_kind), None);
            }
        }
        let mut counts = BTreeMap::new();
        for w in v2_json_array(decl, "writes") {
            self.inspect_v2_write(action, decl, &parsed, w, &mut counts);
        }
        self.parsed_bindings.insert(idx, parsed);
    }

    fn inspect_v2_clauses(
        &mut self,
        action: &'a ActionRoot,
        decl: &'a JsonValue,
        parsed: &ParsedBindings<'a>,
    ) {
        for rows in v2_json_array(decl, "ownedRows") {
            self.poison(v2_json_str(rows, "childType"), None);
        }
        for receipt in [
            v2_json_get(decl, "acceptReceipt"),
            action_v2_ext(action).and_then(|e| v2_json_get(e, "acceptReceipt")),
        ]
        .into_iter()
        .flatten()
        {
            if matches!(receipt, JsonValue::Null) {
                continue;
            }
            let Some(ot) = v2_json_str(receipt, "binding")
                .and_then(|n| parsed.by_name.get(n))
                .map(|b| b.object_type)
            else {
                self.poison(None, None);
                continue;
            };
            self.poison(Some(ot), v2_json_str(receipt, "digestProperty"));
            if let Some(rb) = v2_json_get(receipt, "resultBindings") {
                if let Some(map) = rb.as_object() {
                    for p in map.keys() {
                        self.poison(Some(ot), Some(p));
                    }
                } else if !matches!(rb, JsonValue::Null) {
                    self.poison(Some(ot), None);
                }
            }
        }
        for tr in v2_json_array(decl, "transfers") {
            let prop = v2_json_str(tr, "property");
            for side in ["from", "to"] {
                let ot = v2_json_str(tr, side)
                    .and_then(|n| parsed.by_name.get(n))
                    .map(|b| b.object_type);
                self.poison(ot, prop);
            }
        }
    }

    fn inspect_v2_write(
        &mut self,
        action: &'a ActionRoot,
        decl: &'a JsonValue,
        parsed: &ParsedBindings<'a>,
        write: &'a JsonValue,
        counts: &mut BTreeMap<(&'a str, &'a str), usize>,
    ) {
        let bname = v2_json_str(write, "binding");
        let wobj = v2_json_str(write, "objectType");
        let prop = v2_json_str(write, "property");
        let rule = v2_json_get(write, "rule");
        let binfo = bname.and_then(|n| parsed.by_name.get(n)).copied();
        if rule.is_some_and(|r| {
            BTreeSet::contains(
                &super::super::writes::v2_rule_used_params(r),
                HOST_ACTOR_PARAM,
            )
        }) {
            self.actor_tracked_types
                .extend(binfo.map(|b| b.object_type).into_iter().chain(wobj));
        }
        let Some(prop) = prop else {
            if let Some(b) = binfo {
                self.poison(Some(b.object_type), None);
            }
            if let Some(obj) = wobj {
                self.poison(Some(obj), None);
            }
            if binfo.is_none() && wobj.is_none() {
                self.poison(None, None);
            }
            return;
        };
        let (Some(bname), Some(binding)) = (bname, binfo) else {
            self.poison(wobj, Some(prop));
            return;
        };
        if let Some(obj) = wobj
            && obj != binding.object_type
        {
            self.poison(Some(binding.object_type), Some(prop));
            self.poison(Some(obj), Some(prop));
            return;
        }
        let count = counts.entry((bname, prop)).or_default();
        *count = count.saturating_add(1);
        if binding.mode == V2BindingMode::Produce
            && wobj == Some(binding.object_type)
            && *count == 1
            && rule.is_some_and(|r| is_exact_host_actor_stamp_rule(decl, parsed, r))
        {
            self.stamped_producers
                .entry((binding.object_type, prop))
                .or_default()
                .insert((action.action_id.as_str(), bname));
        } else {
            self.poison(Some(binding.object_type), Some(prop));
        }
    }

    fn finish(self) -> V2CreatorAnalysis<'a> {
        let mut immutable_creator_props = BTreeMap::new();
        for (&ty, info) in &self.index.types {
            if BTreeSet::contains(&self.poisoned_types, ty) {
                continue;
            }
            let Some(prods) = self.producers.get(ty).filter(|p| !p.is_empty()) else {
                continue;
            };
            let trusted: BTreeSet<&'a str> = eligible_creator_props(info)
                .into_iter()
                .filter(|&p| {
                    let key = (ty, p);
                    !BTreeSet::contains(&self.poisoned_props, &key)
                        && self
                            .stamped_producers
                            .get(&key)
                            .is_some_and(|s| prods.iter().all(|pair| BTreeSet::contains(s, pair)))
                })
                .collect();
            if !trusted.is_empty() {
                immutable_creator_props.insert(ty, trusted);
            }
        }
        V2CreatorAnalysis {
            immutable_creator_props,
            actor_tracked_types: self.actor_tracked_types,
            parsed_bindings: self.parsed_bindings,
        }
    }
}

pub(super) fn analyze_v2_creators<'a>(index: &'a RedTeamIndex<'a>) -> V2CreatorAnalysis<'a> {
    let mut acc = CreatorAccumulator::new(index);
    if let Some(targets) = &index.set.observed_types {
        for t in targets {
            acc.poison(Some(t), None);
        }
    } else {
        acc.poison(None, None);
    }
    for (idx, action) in index.set.actions.iter().enumerate() {
        if let Some(decl) = is_pure_v2_action(action) {
            acc.inspect_v2(
                idx,
                action,
                decl,
                BTreeSet::contains(&index.ambiguous_actions, action.action_id.as_str()),
            );
        } else {
            acc.inspect_non_v2(action);
        }
    }
    acc.finish()
}

fn is_pure_v2_action(action: &ActionRoot) -> Option<&JsonValue> {
    (action.effect_program.is_none() && action.synchronous_rule.is_none())
        .then(|| action_v2_decl(action))
        .flatten()
}

fn parse_v2_bindings(decl: &JsonValue) -> ParsedBindings<'_> {
    let mut out = ParsedBindings {
        by_name: BTreeMap::new(),
        mentioned_types: BTreeSet::new(),
        malformed: false,
    };
    let Some(bindings) = v2_json_get(decl, "contract")
        .and_then(|c| v2_json_get(c, "bindings"))
        .and_then(JsonValue::as_array)
    else {
        out.malformed = true;
        return out;
    };
    for item in bindings {
        let name = v2_json_str(item, "name").filter(|v| !v.is_empty());
        let ot = v2_json_str(item, "objectType").filter(|v| !v.is_empty());
        let mode = match v2_json_str(item, "mode") {
            Some("consume") => Some(V2BindingMode::Consume),
            Some("pin") => Some(V2BindingMode::Pin),
            Some("produce") => Some(V2BindingMode::Produce),
            Some(_) | None => None,
        };
        if let Some(ty) = ot {
            out.mentioned_types.insert(ty);
        }
        let (Some(name), Some(mode), Some(object_type)) = (name, mode, ot) else {
            out.malformed = true;
            continue;
        };
        if out
            .by_name
            .insert(name, V2Binding { mode, object_type })
            .is_some()
        {
            out.malformed = true;
        }
    }
    out
}

fn host_actor_system_param_type(decl: &JsonValue) -> Option<CoreType> {
    if let Some(schema) = v2_json_get(decl, "inputSchema")
        && schema.as_object()?.contains_key(HOST_ACTOR_PARAM)
    {
        return None;
    }
    let ty = v2_json_get(decl, "systemParams")?
        .as_object()?
        .get(HOST_ACTOR_PARAM)?
        .decode::<CoreType>()
        .ok()?;
    matches!(ty, CoreType::Text { .. }).then_some(ty)
}

fn decode_v3_rule(rule_json: &JsonValue) -> Option<RulePayloadV3> {
    RulePayloadV3::decode(serde_json::to_value(rule_json).ok()?).ok()
}

fn v2_core_env(parsed: &ParsedBindings<'_>) -> CoreEnv {
    CoreEnv {
        aliases: parsed
            .by_name
            .iter()
            .filter(|(_, b)| b.mode != V2BindingMode::Produce)
            .map(|(&name, _)| (name.to_owned(), ReadSource::Snapshot))
            .collect(),
        budget: V2_GUARD_FUEL_BUDGET,
    }
}

fn admit_v2_rule(rule: &RulePayloadV3, env: &CoreEnv, sys_ty: &CoreType) -> Option<ProgramFacts> {
    if rule.params.get(HOST_ACTOR_PARAM) != Some(sys_ty)
        || !rule.program.tables.is_empty()
        || rule.program.body.lets.len() > MAX_GUARD_BINDINGS
    {
        return None;
    }
    let facts = ProgramFacts::admit_rule(rule, env).ok()?;
    let admitted = facts.admitted();
    let fp = &admitted.footprints().prefetch;
    (admitted.settings().is_empty() && fp.whole_aliases.is_empty() && fp.link_hops.is_empty())
        .then_some(facts)
}

fn is_exact_host_actor_let(program: &CoreProgram, sys_ty: &CoreType, entry: &Let) -> bool {
    let Op::Param { param } = &entry.op else {
        return false;
    };
    program.params.get(*param).is_some_and(|p| {
        p.name == HOST_ACTOR_PARAM && p.ty == *sys_ty && matches!(entry.ty, CoreType::Text { .. })
    })
}

fn actor_compared_read<'a>(
    program: &CoreProgram,
    lets: &BTreeMap<ValueId, &'a Let>,
    sys_ty: &CoreType,
    lhs: ValueId,
    rhs: ValueId,
) -> Option<(&'a str, &'a str, &'a CoreType)> {
    let (left, right) = (lets.get(&lhs).copied()?, lets.get(&rhs).copied()?);
    for (actor, field) in [(left, right), (right, left)] {
        if is_exact_host_actor_let(program, sys_ty, actor)
            && let Op::Read { path } = &field.op
            && path.hops.is_empty()
        {
            return Some((path.alias.as_str(), path.property.as_str(), &field.ty));
        }
    }
    None
}

fn is_exact_host_actor_stamp_rule(
    decl: &JsonValue,
    parsed: &ParsedBindings<'_>,
    rule_json: &JsonValue,
) -> bool {
    let (Some(sys_ty), Some(rule)) = (
        host_actor_system_param_type(decl),
        decode_v3_rule(rule_json),
    ) else {
        return false;
    };
    matches!(rule.output, CoreType::Text { .. })
        && admit_v2_rule(&rule, &v2_core_env(parsed), &sys_ty).is_some_and(|facts| {
            let adm = facts.admitted();
            matches!(adm.totality(), norn_core::Totality::Total)
                && matches!(adm.range(), Abs::Text { .. })
                && adm.footprints().prefetch.by_source.is_empty()
                && rule
                    .program
                    .body
                    .lets
                    .iter()
                    .find(|e| e.id == rule.program.body.result)
                    .is_some_and(|e| is_exact_host_actor_let(&rule.program, &sys_ty, e))
        })
}

fn eligible_creator_props<'a>(info: &TypeInfo<'a>) -> Vec<&'a str> {
    info.prop_by_id
        .values()
        .filter(|p| {
            matches!(p.property_type, PropertyType::Text { .. })
                && !p.constraints.nullable
                && p.computed.is_none()
                && p.default.is_none()
                && !BTreeSet::contains(&info.key_props, p.id.as_str())
                && !info.lc_by_prop.contains_key(p.id.as_str())
        })
        .map(|p| p.id.as_str())
        .collect()
}

fn collect_guard_tracked_types<'a>(
    decl: &'a JsonValue,
    parsed: &ParsedBindings<'a>,
    tracked: &mut BTreeSet<&'a str>,
) {
    let Some(sys_ty) = host_actor_system_param_type(decl) else {
        return;
    };
    for guard in v2_json_array(decl, "preconditions") {
        if let Some(rule) = v2_json_get(guard, "rule").and_then(decode_v3_rule) {
            let mut lets = BTreeMap::new();
            collect_block_tracked(
                &rule.program,
                &rule.program.body,
                &sys_ty,
                parsed,
                &mut lets,
                tracked,
            );
        }
    }
}

fn eq_pair(op: &Op, lets: &BTreeMap<ValueId, &Let>) -> Option<(ValueId, ValueId)> {
    if let Op::Bin {
        fun: BinOp::Eq,
        lhs,
        rhs,
    } = op
    {
        return Some((*lhs, *rhs));
    }
    if let Op::Un {
        fun: UnOp::Not,
        arg,
    } = op
        && let Some(inner) = lets.get(arg)
        && let Op::Bin {
            fun: BinOp::Ne,
            lhs,
            rhs,
        } = inner.op
    {
        return Some((lhs, rhs));
    }
    None
}

fn collect_block_tracked<'a, 'b>(
    program: &'b CoreProgram,
    block: &'b Block,
    sys_ty: &CoreType,
    parsed: &ParsedBindings<'a>,
    lets: &mut BTreeMap<ValueId, &'b Let>,
    tracked: &mut BTreeSet<&'a str>,
) {
    for entry in &block.lets {
        lets.insert(entry.id, entry);
        if let Op::If {
            then, otherwise, ..
        } = &entry.op
        {
            collect_block_tracked(program, then, sys_ty, parsed, lets, tracked);
            collect_block_tracked(program, otherwise, sys_ty, parsed, lets, tracked);
        } else if let Some((lhs, rhs)) = eq_pair(&entry.op, lets)
            && let Some((alias, _, _)) = actor_compared_read(program, lets, sys_ty, lhs, rhs)
            && let Some(b) = parsed.by_name.get(alias)
            && b.mode != V2BindingMode::Produce
        {
            tracked.insert(b.object_type);
        }
    }
}

struct GuardCtx<'a> {
    program: &'a CoreProgram,
    lets: BTreeMap<ValueId, &'a Let>,
    sys_ty: &'a CoreType,
}

type TransitionBindings<'a> = BTreeMap<(&'a str, &'a str, &'a str), BTreeSet<&'a str>>;

pub(super) fn v2_guarded_sod_transitions<'a>(
    index: &'a RedTeamIndex<'a>,
    action: &'a ActionRoot,
    cached_bindings: Option<&ParsedBindings<'a>>,
    immutable_creator_props: &BTreeMap<&'a str, BTreeSet<&'a str>>,
) -> BTreeSet<(&'a str, &'a str, &'a str)> {
    let Some(decl) = is_pure_v2_action(action) else {
        return BTreeSet::new();
    };
    let owned_parsed;
    let parsed = if let Some(b) = cached_bindings {
        b
    } else {
        owned_parsed = parse_v2_bindings(decl);
        &owned_parsed
    };
    if parsed.malformed {
        return BTreeSet::new();
    }
    let Some(sys_ty) = host_actor_system_param_type(decl) else {
        return BTreeSet::new();
    };
    let mut unaligned_lc = BTreeSet::new();
    for container in [Some(decl), action_v2_ext(action)].into_iter().flatten() {
        for tr in v2_json_array(container, "stateTransitions") {
            let Some(ot) = v2_str_any(tr, &["objectType", "objectKind"]) else {
                return BTreeSet::new();
            };
            unaligned_lc.insert((
                ot,
                v2_str_any(tr, &["lifecycle", "property"]).unwrap_or("status"),
            ));
        }
    }
    let (tr_bindings, unaligned_tr) = extract_transition_bindings(index, action, decl, parsed);
    if tr_bindings.is_empty() {
        return BTreeSet::new();
    }
    let guarded = collect_guarded_bindings(decl, parsed, &sys_ty, immutable_creator_props);
    tr_bindings
        .into_iter()
        .filter(|(k, req)| {
            !BTreeSet::contains(&unaligned_lc, &(k.0, k.1))
                && !BTreeSet::contains(&unaligned_tr, k)
                && !req.is_empty()
                && req.iter().all(|b| BTreeSet::contains(&guarded, b))
        })
        .map(|(k, _)| k)
        .collect()
}

fn mark_unaligned<'a>(
    index: &'a RedTeamIndex<'a>,
    ot: &'a str,
    prop: Option<&str>,
    unaligned: &mut BTreeSet<(&'a str, &'a str, &'a str)>,
) {
    if let Some(info) = index.types.get(ot) {
        for lc in info.lc_by_prop.values() {
            if prop.is_none_or(|p| lc.property.as_str() == p) {
                unaligned.extend(
                    lc.transitions
                        .iter()
                        .map(|tr| (ot, lc.property.as_str(), tr.id.as_str())),
                );
            }
        }
    }
}

fn extract_transition_bindings<'a>(
    index: &'a RedTeamIndex<'a>,
    action: &'a ActionRoot,
    decl: &'a JsonValue,
    parsed: &ParsedBindings<'a>,
) -> (
    TransitionBindings<'a>,
    BTreeSet<(&'a str, &'a str, &'a str)>,
) {
    let local = action_local_name(action);
    let (mut out, mut unaligned) = (TransitionBindings::new(), BTreeSet::new());
    for w in v2_json_array(decl, "writes") {
        let (bname, wobj, prop) = (
            v2_json_str(w, "binding"),
            v2_json_str(w, "objectType"),
            v2_json_str(w, "property"),
        );
        let binfo = bname.and_then(|n| parsed.by_name.get(n)).copied();
        if let Some(b) = binfo
            && b.mode == V2BindingMode::Produce
        {
            if let Some(obj) = wobj
                && obj != b.object_type
            {
                mark_unaligned(index, obj, prop, &mut unaligned);
            }
            continue;
        }
        let Some((bname, ot, prop)) = bname
            .zip(binfo)
            .zip(wobj.zip(prop))
            .and_then(|((n, b), (o, p))| (o == b.object_type).then_some((n, o, p)))
        else {
            if let Some(b) = binfo {
                mark_unaligned(index, b.object_type, prop, &mut unaligned);
            }
            if let Some(obj) = wobj {
                mark_unaligned(index, obj, prop, &mut unaligned);
            }
            continue;
        };
        if let Some(lc) = index
            .types
            .get(ot)
            .and_then(|info| info.lc_by_prop.get(prop).copied())
        {
            let target = v2_json_get(w, "rule").and_then(v2_written_enum_state);
            for tr_id in matching_transitions(lc, target, local) {
                out.entry((ot, prop, tr_id)).or_default().insert(bname);
            }
        }
    }
    (out, unaligned)
}

fn collect_guarded_bindings<'a>(
    decl: &'a JsonValue,
    parsed: &ParsedBindings<'a>,
    sys_ty: &CoreType,
    immutable_creator_props: &BTreeMap<&'a str, BTreeSet<&'a str>>,
) -> BTreeSet<&'a str> {
    let env = v2_core_env(parsed);
    let mut guarded = BTreeSet::new();
    for guard in v2_json_array(decl, "preconditions") {
        if v2_json_str(guard, "refusal").is_none_or(str::is_empty) {
            continue;
        }
        let Some(rule) = v2_json_get(guard, "rule")
            .and_then(decode_v3_rule)
            .filter(|r| guard_rule_is_sound(r, parsed, &env, sys_ty))
        else {
            continue;
        };
        let ctx = GuardCtx {
            program: &rule.program,
            lets: rule.program.body.lets.iter().map(|e| (e.id, e)).collect(),
            sys_ty,
        };
        for (&name, b) in &parsed.by_name {
            if b.mode != V2BindingMode::Produce
                && let Some(trusted) = immutable_creator_props.get(b.object_type)
                && refuses_on_actor_eq(
                    &ctx,
                    rule.program.body.result,
                    true,
                    (name, trusted),
                    &mut BTreeSet::new(),
                )
            {
                guarded.insert(name);
            }
        }
    }
    guarded
}

fn guard_rule_is_sound(
    rule: &RulePayloadV3,
    parsed: &ParsedBindings<'_>,
    env: &CoreEnv,
    sys_ty: &CoreType,
) -> bool {
    rule.output == CoreType::Bool
        && rule.program.body.lets.iter().all(|e| {
            matches!(
                &e.op,
                Op::Const { .. } | Op::Param { .. } | Op::Un { .. } | Op::Bin { .. }
            ) || matches!(&e.op, Op::Read { path } if path.hops.is_empty())
        })
        && rule.slice.iter().all(|e| {
            parsed
                .by_name
                .get(e.name.as_str())
                .is_none_or(|b| e.object_type.as_str() == b.object_type)
        })
        && admit_v2_rule(rule, env, sys_ty).is_some_and(|facts| {
            let adm = facts.admitted();
            facts.total()
                && *adm.range() == Abs::Bool
                && adm.footprints().prefetch.by_source.iter().all(|(src, fp)| {
                    *src == ReadSource::Snapshot
                        && fp.exists.is_empty()
                        && fp.reads.iter().all(|p| p.hops.is_empty())
                })
        })
}

fn refuses_on_actor_eq(
    ctx: &GuardCtx<'_>,
    value_id: ValueId,
    refuse_when_true: bool,
    target: (&str, &BTreeSet<&str>),
    visited: &mut BTreeSet<(ValueId, bool)>,
) -> bool {
    if !visited.insert((value_id, refuse_when_true)) {
        return false;
    }
    let Some(entry) = ctx.lets.get(&value_id).copied() else {
        return false;
    };
    if let Op::Un {
        fun: UnOp::Not,
        arg,
    } = &entry.op
    {
        return refuses_on_actor_eq(ctx, *arg, !refuse_when_true, target, visited);
    }
    let Op::Bin { fun, lhs, rhs } = &entry.op else {
        return false;
    };
    if matches!(
        (fun, refuse_when_true),
        (BinOp::Eq, true) | (BinOp::Ne, false)
    ) {
        actor_compared_read(ctx.program, &ctx.lets, ctx.sys_ty, *lhs, *rhs).is_some_and(
            |(alias, prop, ty)| {
                alias == target.0
                    && BTreeSet::contains(target.1, prop)
                    && matches!(ty, CoreType::Text { .. })
            },
        )
    } else if matches!(
        (fun, refuse_when_true),
        (BinOp::Or, true) | (BinOp::And, false)
    ) {
        refuses_on_actor_eq(ctx, *lhs, refuse_when_true, target, visited)
            || refuses_on_actor_eq(ctx, *rhs, refuse_when_true, target, visited)
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_ir::v2::core::Param;
    use norn_ir::v2::idx::Idx;
    use norn_testkit::hegel::generators as gs;

    #[test]
    fn only_a_matching_creator_comparison_that_refuses_equality_is_credited() {
        crate::hegel(128, |tc| {
            let reverse = tc.draw(gs::booleans());
            let equality = tc.draw(gs::booleans());
            let same_binding = tc.draw(gs::booleans());
            let trusted = tc.draw(gs::booleans());
            let host = tc.draw(gs::booleans());
            let negate = tc.draw(gs::booleans());
            let ty = CoreType::Text { max_bytes: 256 };
            let mut program = CoreProgram::direct_read("item", "creator", ty.clone());
            let param = program
                .params
                .push(Param {
                    name: if host { HOST_ACTOR_PARAM } else { "input" }.to_owned(),
                    ty: ty.clone(),
                })
                .expect("one parameter");
            let actor = ValueId::from_raw(1);
            let field = program.body.result;
            program.body.lets.push(Let {
                id: actor,
                ty: ty.clone(),
                op: Op::Param { param },
            });
            let (lhs, rhs) = if reverse {
                (actor, field)
            } else {
                (field, actor)
            };
            let fun = if equality { BinOp::Eq } else { BinOp::Ne };
            let comparison = ValueId::from_raw(2);
            program.body.lets.push(Let {
                id: comparison,
                ty: CoreType::Bool,
                op: Op::Bin { fun, lhs, rhs },
            });
            program.body.result = comparison;
            if negate {
                program.body.result = ValueId::from_raw(3);
                program.body.lets.push(Let {
                    id: program.body.result,
                    ty: CoreType::Bool,
                    op: Op::Un {
                        fun: UnOp::Not,
                        arg: comparison,
                    },
                });
            }
            let ctx = GuardCtx {
                program: &program,
                lets: program.body.lets.iter().map(|b| (b.id, b)).collect(),
                sys_ty: &ty,
            };
            let trusted_props = BTreeSet::from([if trusted { "creator" } else { "editor" }]);
            let binding = if same_binding { "item" } else { "other" };
            assert_eq!(
                refuses_on_actor_eq(
                    &ctx,
                    program.body.result,
                    true,
                    (binding, &trusted_props),
                    &mut BTreeSet::new()
                ),
                host && same_binding && trusted && (equality != negate)
            );
        });
    }
}
