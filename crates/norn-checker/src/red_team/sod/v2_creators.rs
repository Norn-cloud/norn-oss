//! Immutable trustworthy v2 creator-stamp analysis for `RED-TEAM-1` `SoD`.
//!
//! A property `P` on object type `T` is credited as an immutable host-identity
//! creator stamp only when:
//!
//! 1. `P` is a non-nullable stored text property on `T` with no default,
//!    computed expression, key role, or lifecycle role.
//! 2. At least one pure v2 `produce` binding creates `T`, and every `produce`
//!    binding of `T` writes `P` once from the exact verified host parameter
//!    `__norn_actor_id` (declared as text in `systemParams` and absent from
//!    `inputSchema`).
//! 3. No other action (v1, v2 non-produce mutation, later actor stamp, constant
//!    overwrite, `ownedRows`, `acceptReceipt`, `transfers`, `synchronousRule`,
//!    or malformed/ambiguous producer) can produce `T` unstamped or mutate `P`
//!    on `T` or its inheritance hierarchy.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, CoreEnv};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Op, ReadSource, RulePayloadV3, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ActionEffectProgram, ActionRoot, JsonValue, PropertyType, WriteChange};

use crate::ifc::v2::admission::ProgramFacts;

use super::super::{
    ExtractedSet, action_v2_decl, action_v2_ext, effective_object_key_props,
    effective_object_lifecycles, effective_object_properties, parent_object_type, v2_json_array,
    v2_json_get, v2_json_str,
};

pub(super) const HOST_ACTOR_PARAM: &str = "__norn_actor_id";
const HOST_SYSTEM_AUDIT_PARAMS: [&str; 3] = ["__norn_actor_id", "__norn_now", "__norn_today"];
const V2_GUARD_FUEL_BUDGET: u64 = 10_000;
pub(super) const MAX_GUARD_BINDINGS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum V2BindingMode {
    Consume,
    Pin,
    Produce,
}

#[derive(Debug, Clone)]
pub(super) struct V2Binding {
    pub(super) mode: V2BindingMode,
    pub(super) object_type: String,
}

pub(super) struct ParsedBindings {
    pub(super) by_name: BTreeMap<String, V2Binding>,
    pub(super) mentioned_types: BTreeSet<String>,
    pub(super) malformed: bool,
}

/// Summary of v2 creator-stamp trustworthiness and actor tracking across a set.
pub(super) struct V2CreatorAnalysis {
    /// Per object type, properties proven to be immutable exact host-identity
    /// creator stamps across every producer and writer in the artifact set.
    pub(super) immutable_creator_props: BTreeMap<String, BTreeSet<String>>,
    /// Object types carrying any v2 host-actor write or actor-equality guard,
    /// kept in `protected_creator` so overwrites and caller-supplied stamps
    /// cannot silence `self_ratifiable_transition`.
    pub(super) actor_tracked_types: BTreeSet<String>,
    /// Object types whose immutability is unproven due to observed/source mappings.
    pub(super) observed_poisoned_types: BTreeSet<String>,
    /// `(object_type, property)` pairs poisoned by non-produce writes or
    /// caller-supplied / non-host-actor produce writes.
    pub(super) poisoned_props: BTreeSet<(String, String)>,
}

struct CreatorAccumulator<'a> {
    set: &'a ExtractedSet,
    related: BTreeMap<String, BTreeSet<String>>,
    poisoned_types: BTreeSet<String>,
    observed_poisoned_types: BTreeSet<String>,
    poisoned_props: BTreeSet<(String, String)>,
    producers: BTreeMap<String, Vec<(String, String)>>,
    stamped_producers: BTreeMap<(String, String), BTreeSet<(String, String)>>,
    actor_tracked_types: BTreeSet<String>,
}

impl<'a> CreatorAccumulator<'a> {
    fn new(set: &'a ExtractedSet) -> Self {
        Self {
            set,
            related: related_object_types(set),
            poisoned_types: BTreeSet::new(),
            observed_poisoned_types: BTreeSet::new(),
            poisoned_props: BTreeSet::new(),
            producers: BTreeMap::new(),
            stamped_producers: BTreeMap::new(),
            actor_tracked_types: BTreeSet::new(),
        }
    }

    fn poison_all_types(&mut self) {
        self.poisoned_types
            .extend(self.set.object_types.keys().cloned());
    }

    fn poison_related_type(&mut self, object_type: &str) {
        self.poisoned_types.insert(object_type.to_owned());
        if let Some(rel) = self.related.get(object_type) {
            self.poisoned_types.extend(rel.iter().cloned());
        }
    }

    fn poison_related_prop(&mut self, object_type: &str, prop: &str) {
        self.poisoned_props
            .insert((object_type.to_owned(), prop.to_owned()));
        if let Some(rel) = self.related.get(object_type) {
            for ty in rel {
                self.poisoned_props.insert((ty.clone(), prop.to_owned()));
            }
        }
    }

    fn poison_all_types_prop(&mut self, prop: &str) {
        for ty in self.set.object_types.keys() {
            self.poisoned_props.insert((ty.clone(), prop.to_owned()));
        }
    }

    fn poison_fire_transition(
        &mut self,
        object_kind: &str,
        set_fields: &BTreeMap<norn_ir::PropertyId, String>,
        accept_receipt: Option<&norn_ir::ReceiptAcceptance>,
    ) {
        for prop in set_fields.keys() {
            self.poison_related_prop(object_kind, prop.as_str());
        }
        if let Some(receipt) = accept_receipt {
            self.poison_related_prop(object_kind, receipt.digest_property.as_str());
            for prop in receipt.result_bindings.keys() {
                self.poison_related_prop(object_kind, prop.as_str());
            }
        }
    }

    fn inspect_non_v2_action(&mut self, action: &ActionRoot) {
        if action.synchronous_rule.is_some() {
            for write in &action.writes {
                self.poison_related_type(&write.entity_kind);
            }
        }
        match &action.effect_program {
            Some(ActionEffectProgram::UpsertInputObject { object_kind, .. }) => {
                self.poison_related_type(object_kind);
            }
            Some(ActionEffectProgram::MutateParentWithRows { object_kind, .. }) => {
                self.poison_related_type(object_kind);
                for write in &action.writes {
                    self.poison_related_type(&write.entity_kind);
                }
            }
            Some(ActionEffectProgram::FireTransition {
                object_kind,
                set_fields,
                accept_receipt,
                ..
            }) => self.poison_fire_transition(object_kind, set_fields, accept_receipt.as_ref()),
            None => {
                for write in &action.writes {
                    self.poison_related_type(&write.entity_kind);
                }
            }
        }
        for write in &action.writes {
            if write.change == WriteChange::Created {
                self.poison_related_type(&write.entity_kind);
            }
        }
    }

    fn inspect_v2_action(&mut self, action: &ActionRoot, v2_action: &JsonValue, ambiguous: bool) {
        let parsed = parse_v2_bindings(v2_action);
        collect_guard_tracked_types(action, v2_action, &parsed, &mut self.actor_tracked_types);
        if parsed.malformed || ambiguous {
            self.poison_malformed_v2_action(action, v2_action, &parsed);
            return;
        }
        self.inspect_v2_clauses(action, v2_action, &parsed);
        self.record_v2_producers(action, &parsed);
        let mut write_counts: BTreeMap<(String, String), usize> = BTreeMap::new();
        for write in v2_json_array(v2_action, "writes") {
            self.inspect_single_v2_write(action, v2_action, &parsed, write, &mut write_counts);
        }
    }

    fn poison_malformed_v2_action(
        &mut self,
        action: &ActionRoot,
        v2_action: &JsonValue,
        parsed: &ParsedBindings,
    ) {
        let mut saw_specific = false;
        for ty in &parsed.mentioned_types {
            saw_specific = true;
            self.poison_related_type(ty);
        }
        for write in &action.writes {
            saw_specific = true;
            self.poison_related_type(&write.entity_kind);
        }
        for write in v2_json_array(v2_action, "writes") {
            self.record_write_actor_tracking(
                v2_json_get(write, "rule"),
                v2_json_str(write, "binding").and_then(|name| parsed.by_name.get(name)),
                v2_json_str(write, "objectType"),
            );
            if let Some(obj) = v2_json_str(write, "objectType") {
                saw_specific = true;
                self.poison_related_type(obj);
            } else {
                self.poison_all_types();
            }
        }
        if !saw_specific {
            self.poison_all_types();
        }
    }

    fn inspect_v2_clauses(
        &mut self,
        action: &ActionRoot,
        v2_action: &JsonValue,
        parsed: &ParsedBindings,
    ) {
        for rows in v2_json_array(v2_action, "ownedRows") {
            if let Some(child_type) = v2_json_str(rows, "childType") {
                self.poison_related_type(child_type);
            } else {
                self.poison_all_types();
            }
        }
        for receipt in [
            v2_json_get(v2_action, "acceptReceipt"),
            action_v2_ext(action).and_then(|ext| v2_json_get(ext, "acceptReceipt")),
        ]
        .into_iter()
        .flatten()
        {
            if !matches!(receipt, JsonValue::Null) {
                self.inspect_v2_receipt(receipt, parsed);
            }
        }
        for transfer in v2_json_array(v2_action, "transfers") {
            self.inspect_v2_transfer(transfer, parsed);
        }
    }

    fn inspect_v2_receipt(&mut self, receipt: &JsonValue, parsed: &ParsedBindings) {
        let Some(obj_type) = v2_json_str(receipt, "binding")
            .and_then(|name| parsed.by_name.get(name))
            .map(|binding| binding.object_type.as_str())
        else {
            self.poison_all_types();
            return;
        };
        if let Some(digest_prop) = v2_json_str(receipt, "digestProperty") {
            self.poison_related_prop(obj_type, digest_prop);
        } else {
            self.poison_related_type(obj_type);
        }
        match v2_json_get(receipt, "resultBindings") {
            None | Some(JsonValue::Null) => {}
            Some(JsonValue::Object(map)) => {
                for prop in map.keys() {
                    self.poison_related_prop(obj_type, prop);
                }
            }
            Some(
                JsonValue::Bool(_)
                | JsonValue::Number(_)
                | JsonValue::String(_)
                | JsonValue::Array(_),
            ) => self.poison_related_type(obj_type),
        }
    }

    fn inspect_v2_transfer(&mut self, transfer: &JsonValue, parsed: &ParsedBindings) {
        let prop = v2_json_str(transfer, "property");
        for side in ["from", "to"] {
            let obj_type = v2_json_str(transfer, side)
                .and_then(|name| parsed.by_name.get(name))
                .map(|binding| binding.object_type.as_str());
            match (obj_type, prop) {
                (Some(ty), Some(p)) => self.poison_related_prop(ty, p),
                (Some(ty), None) => self.poison_related_type(ty),
                (None, Some(p)) => self.poison_all_types_prop(p),
                (None, None) => self.poison_all_types(),
            }
        }
    }

    fn record_v2_producers(&mut self, action: &ActionRoot, parsed: &ParsedBindings) {
        for (name, binding) in &parsed.by_name {
            if binding.mode == V2BindingMode::Produce {
                self.producers
                    .entry(binding.object_type.clone())
                    .or_default()
                    .push((action.action_id.clone(), name.clone()));
            }
        }
        for write in &action.writes {
            if write.change == WriteChange::Created {
                let matched = parsed.by_name.values().any(|binding| {
                    binding.mode == V2BindingMode::Produce
                        && binding.object_type == write.entity_kind
                });
                if !matched {
                    self.poison_related_type(&write.entity_kind);
                }
            }
        }
    }

    fn record_write_actor_tracking(
        &mut self,
        rule: Option<&JsonValue>,
        binding_info: Option<&V2Binding>,
        write_obj: Option<&str>,
    ) {
        if !rule.is_some_and(|r| {
            super::super::writes::v2_rule_used_params(r).contains(HOST_ACTOR_PARAM)
        }) {
            return;
        }
        if let Some(binding) = binding_info {
            self.actor_tracked_types.insert(binding.object_type.clone());
        }
        if let Some(obj) = write_obj {
            self.actor_tracked_types.insert(obj.to_owned());
        }
    }

    fn inspect_single_v2_write(
        &mut self,
        action: &ActionRoot,
        v2_action: &JsonValue,
        parsed: &ParsedBindings,
        write: &JsonValue,
        write_counts: &mut BTreeMap<(String, String), usize>,
    ) {
        let binding_name = v2_json_str(write, "binding");
        let write_obj = v2_json_str(write, "objectType");
        let prop = v2_json_str(write, "property");
        let rule = v2_json_get(write, "rule");
        let binding_info = binding_name.and_then(|name| parsed.by_name.get(name));
        self.record_write_actor_tracking(rule, binding_info, write_obj);
        let Some(prop) = prop else {
            self.poison_untyped_write(binding_info, write_obj);
            return;
        };
        let (Some(binding_name), Some(binding)) = (binding_name, binding_info) else {
            if let Some(obj) = write_obj {
                self.poison_related_prop(obj, prop);
            } else {
                self.poison_all_types_prop(prop);
            }
            return;
        };
        if let Some(obj) = write_obj
            && obj != binding.object_type
        {
            self.poison_related_prop(&binding.object_type, prop);
            self.poison_related_prop(obj, prop);
            return;
        }
        let count = write_counts
            .entry((binding_name.to_owned(), prop.to_owned()))
            .or_default();
        *count = count.saturating_add(1);
        if binding.mode != V2BindingMode::Produce {
            self.poison_related_prop(&binding.object_type, prop);
            return;
        }
        let exact_stamp = write_obj == Some(binding.object_type.as_str())
            && *count == 1
            && rule.is_some_and(|r| is_exact_host_actor_stamp_rule(v2_action, parsed, r));
        if exact_stamp {
            self.stamped_producers
                .entry((binding.object_type.clone(), prop.to_owned()))
                .or_default()
                .insert((action.action_id.clone(), binding_name.to_owned()));
        } else {
            self.poison_related_prop(&binding.object_type, prop);
        }
    }

    fn poison_untyped_write(&mut self, binding_info: Option<&V2Binding>, write_obj: Option<&str>) {
        if let Some(binding) = binding_info {
            self.poison_related_type(&binding.object_type);
        }
        if let Some(obj) = write_obj {
            self.poison_related_type(obj);
        }
        if binding_info.is_none() && write_obj.is_none() {
            self.poison_all_types();
        }
    }

    fn finish(self) -> V2CreatorAnalysis {
        let mut immutable_creator_props: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (type_name, ty) in &self.set.object_types {
            if BTreeSet::contains(&self.poisoned_types, type_name) {
                continue;
            }
            let Some(type_producers) = self.producers.get(type_name) else {
                continue;
            };
            if type_producers.is_empty() {
                continue;
            }
            let mut trusted = BTreeSet::new();
            for prop in eligible_creator_props(self.set, ty) {
                let key = (type_name.clone(), prop.clone());
                if BTreeSet::contains(&self.poisoned_props, &key) {
                    continue;
                }
                let all_stamped = self.stamped_producers.get(&key).is_some_and(|stamped| {
                    type_producers
                        .iter()
                        .all(|pair| BTreeSet::contains(stamped, pair))
                });
                if all_stamped {
                    trusted.insert(prop);
                }
            }
            if !trusted.is_empty() {
                immutable_creator_props.insert(type_name.clone(), trusted);
            }
        }
        V2CreatorAnalysis {
            immutable_creator_props,
            actor_tracked_types: self.actor_tracked_types,
            observed_poisoned_types: self.observed_poisoned_types,
            poisoned_props: self.poisoned_props,
        }
    }
}

/// Computes immutable trustworthy v2 creator stamps and actor-tracked types.
pub(super) fn analyze_v2_creators(
    set: &ExtractedSet,
    ambiguous: &BTreeSet<&str>,
) -> V2CreatorAnalysis {
    let mut acc = CreatorAccumulator::new(set);
    if let Some(targets) = &set.observed_types {
        for target in targets {
            acc.poison_related_type(target);
            acc.observed_poisoned_types.insert(target.clone());
            if let Some(rel) = acc.related.get(target) {
                acc.observed_poisoned_types.extend(rel.iter().cloned());
            }
        }
    } else {
        acc.poison_all_types();
        acc.observed_poisoned_types
            .extend(set.object_types.keys().cloned());
    }
    for action in &set.actions {
        if let Some(v2_action) = is_pure_v2_action(action) {
            acc.inspect_v2_action(
                action,
                v2_action,
                BTreeSet::contains(ambiguous, action.action_id.as_str()),
            );
        } else {
            acc.inspect_non_v2_action(action);
            if let Some(decl) = action_v2_decl(action) {
                acc.inspect_v2_action(action, decl, true);
            }
        }
    }
    acc.finish()
}

pub(super) fn is_pure_v2_action(action: &ActionRoot) -> Option<&JsonValue> {
    if action.effect_program.is_some() || action.synchronous_rule.is_some() {
        return None;
    }
    action_v2_decl(action)
}

pub(super) fn parse_v2_bindings(v2_action: &JsonValue) -> ParsedBindings {
    let mut out = ParsedBindings {
        by_name: BTreeMap::new(),
        mentioned_types: BTreeSet::new(),
        malformed: false,
    };
    let Some(bindings) = v2_json_get(v2_action, "contract")
        .and_then(|contract| v2_json_get(contract, "bindings"))
        .and_then(JsonValue::as_array)
    else {
        out.malformed = true;
        return out;
    };
    for item in bindings {
        let name = v2_json_str(item, "name").filter(|value| !value.is_empty());
        let object_type = v2_json_str(item, "objectType").filter(|value| !value.is_empty());
        let mode = match v2_json_str(item, "mode") {
            Some("consume") => Some(V2BindingMode::Consume),
            Some("pin") => Some(V2BindingMode::Pin),
            Some("produce") => Some(V2BindingMode::Produce),
            Some(_) | None => None,
        };
        if let Some(ty) = object_type {
            out.mentioned_types.insert(ty.to_owned());
        }
        let (Some(name), Some(mode), Some(object_type)) = (name, mode, object_type) else {
            out.malformed = true;
            continue;
        };
        if out.by_name.contains_key(name) {
            out.malformed = true;
            continue;
        }
        out.by_name.insert(
            name.to_owned(),
            V2Binding {
                mode,
                object_type: object_type.to_owned(),
            },
        );
    }
    out
}

pub(super) fn host_actor_system_param_type(v2_action: &JsonValue) -> Option<CoreType> {
    if let Some(schema) = v2_json_get(v2_action, "inputSchema") {
        let map = schema.as_object()?;
        if map.contains_key(HOST_ACTOR_PARAM) {
            return None;
        }
    }
    let sys_map = v2_json_get(v2_action, "systemParams")?.as_object()?;
    let ty = sys_map.get(HOST_ACTOR_PARAM)?.decode::<CoreType>().ok()?;
    matches!(ty, CoreType::Text { .. }).then_some(ty)
}

pub(super) fn decode_v3_rule(rule_json: &JsonValue) -> Option<RulePayloadV3> {
    let raw = serde_json::to_value(rule_json).ok()?;
    RulePayloadV3::decode(raw).ok()
}

pub(super) fn v2_core_env(parsed: &ParsedBindings) -> CoreEnv {
    let aliases = parsed
        .by_name
        .iter()
        .filter(|(_, binding)| binding.mode != V2BindingMode::Produce)
        .map(|(name, _)| (name.clone(), ReadSource::Snapshot))
        .collect();
    CoreEnv {
        aliases,
        budget: V2_GUARD_FUEL_BUDGET,
    }
}

pub(super) fn is_exact_host_actor_let(
    program: &CoreProgram,
    sys_ty: &CoreType,
    entry: &Let,
) -> bool {
    let Op::Param { param } = &entry.op else {
        return false;
    };
    let Some(param_def) = program.params.get(*param) else {
        return false;
    };
    param_def.name == HOST_ACTOR_PARAM
        && param_def.ty == *sys_ty
        && matches!(entry.ty, CoreType::Text { .. })
}

/// Requires a total expression. A narrower text output can only reject the
/// write with `core.out_of_range`, never truncate the committed actor ID.
fn is_exact_host_actor_stamp_rule(
    v2_action: &JsonValue,
    parsed: &ParsedBindings,
    rule_json: &JsonValue,
) -> bool {
    let Some(sys_ty) = host_actor_system_param_type(v2_action) else {
        return false;
    };
    let Some(rule) = decode_v3_rule(rule_json) else {
        return false;
    };
    if !matches!(rule.output, CoreType::Text { .. })
        || rule.params.get(HOST_ACTOR_PARAM) != Some(&sys_ty)
        || !rule.program.tables.is_empty()
        || rule.program.body.lets.len() > MAX_GUARD_BINDINGS
    {
        return false;
    }
    let Ok(facts) = ProgramFacts::admit_rule(&rule, &v2_core_env(parsed)) else {
        return false;
    };
    let admitted = facts.admitted();
    let prefetch = &admitted.footprints().prefetch;
    if !matches!(admitted.totality(), norn_core::Totality::Total)
        || !matches!(admitted.range(), Abs::Text { .. })
        || !admitted.settings().is_empty()
        || !prefetch.whole_aliases.is_empty()
        || !prefetch.link_hops.is_empty()
        || !prefetch.by_source.is_empty()
    {
        return false;
    }
    let Some(result_let) = rule
        .program
        .body
        .lets
        .iter()
        .find(|entry| entry.id == rule.program.body.result)
    else {
        return false;
    };
    is_exact_host_actor_let(&rule.program, &sys_ty, result_let)
}

fn eligible_creator_props(set: &ExtractedSet, ty: &norn_ir::ObjectTypeDef) -> BTreeSet<String> {
    let key_props = effective_object_key_props(set, ty);
    let lc_props: BTreeSet<&str> = effective_object_lifecycles(set, ty)
        .into_iter()
        .map(|lc| lc.property.as_str())
        .collect();
    effective_object_properties(set, ty)
        .into_iter()
        .filter(|prop| {
            matches!(prop.property_type, PropertyType::Text { .. })
                && !prop.constraints.nullable
                && prop.computed.is_none()
                && prop.default.is_none()
                && !BTreeSet::contains(&key_props, prop.id.as_str())
                && !BTreeSet::contains(&lc_props, prop.id.as_str())
        })
        .map(|prop| prop.id.as_str().to_owned())
        .collect()
}

/// Returns `true` when `rule_json` is a total direct copy of a verified host
/// system audit parameter (`__norn_actor_id`, `__norn_now`, or `__norn_today`).
pub(super) fn is_exact_host_audit_stamp_rule(
    v2_action: &JsonValue,
    parsed: &ParsedBindings,
    rule_json: &JsonValue,
) -> bool {
    let input_keys = v2_json_get(v2_action, "inputSchema").and_then(JsonValue::as_object);
    let Some(sys_map) = v2_json_get(v2_action, "systemParams").and_then(JsonValue::as_object)
    else {
        return false;
    };
    let Some(rule) = decode_v3_rule(rule_json) else {
        return false;
    };
    if !rule.program.tables.is_empty() || rule.program.body.lets.len() > MAX_GUARD_BINDINGS {
        return false;
    }
    let Ok(facts) = ProgramFacts::admit_rule(&rule, &v2_core_env(parsed)) else {
        return false;
    };
    let admitted = facts.admitted();
    let prefetch = &admitted.footprints().prefetch;
    if !matches!(admitted.totality(), norn_core::Totality::Total)
        || !admitted.settings().is_empty()
        || !prefetch.whole_aliases.is_empty()
        || !prefetch.link_hops.is_empty()
        || !prefetch.by_source.is_empty()
    {
        return false;
    }
    let Some(result_let) = rule
        .program
        .body
        .lets
        .iter()
        .find(|entry| entry.id == rule.program.body.result)
    else {
        return false;
    };
    let Op::Param { param } = &result_let.op else {
        return false;
    };
    let Some(param_def) = rule.program.params.get(*param) else {
        return false;
    };
    let name = param_def.name.as_str();
    if !HOST_SYSTEM_AUDIT_PARAMS.contains(&name)
        || input_keys.is_some_and(|map| map.contains_key(name))
    {
        return false;
    }
    let Some(sys_ty) = sys_map
        .get(name)
        .and_then(|raw| raw.decode::<CoreType>().ok())
    else {
        return false;
    };
    param_def.ty == sys_ty && rule.params.get(name) == Some(&sys_ty)
}

pub(super) fn related_object_types(set: &ExtractedSet) -> BTreeMap<String, BTreeSet<String>> {
    let mut related: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (type_name, ty) in &set.object_types {
        related
            .entry(type_name.clone())
            .or_default()
            .insert(type_name.clone());
        let mut current = parent_object_type(set, ty);
        let mut visited = BTreeSet::new();
        visited.insert(type_name.as_str());
        while let Some(ancestor) = current {
            let anc_name = ancestor.name.as_str();
            if !visited.insert(anc_name) {
                break;
            }
            related
                .entry(type_name.clone())
                .or_default()
                .insert(anc_name.to_owned());
            related
                .entry(anc_name.to_owned())
                .or_default()
                .insert(type_name.clone());
            current = parent_object_type(set, ancestor);
        }
    }
    related
}

fn collect_guard_tracked_types(
    action: &ActionRoot,
    v2_action: &JsonValue,
    parsed: &ParsedBindings,
    tracked: &mut BTreeSet<String>,
) {
    if let Some(ext) = action_v2_ext(action) {
        for mc in v2_json_array(ext, "makerChecker") {
            if let Some(name) = v2_json_str(mc, "binding")
                && let Some(binding) = parsed.by_name.get(name)
                && binding.mode != V2BindingMode::Produce
            {
                tracked.insert(binding.object_type.clone());
            }
        }
    }
    let Some(sys_ty) = host_actor_system_param_type(v2_action) else {
        return;
    };
    for guard in v2_json_array(v2_action, "preconditions") {
        let Some(rule) = v2_json_get(guard, "rule").and_then(decode_v3_rule) else {
            continue;
        };
        let mut lets = BTreeMap::new();
        collect_block_tracked_types(
            &rule.program,
            &rule.program.body,
            &sys_ty,
            parsed,
            &mut lets,
            tracked,
        );
    }
}

fn collect_block_tracked_types<'a>(
    program: &'a CoreProgram,
    block: &'a Block,
    sys_ty: &CoreType,
    parsed: &ParsedBindings,
    lets: &mut BTreeMap<ValueId, &'a Let>,
    tracked: &mut BTreeSet<String>,
) {
    for entry in &block.lets {
        lets.insert(entry.id, entry);
        match &entry.op {
            Op::Bin {
                fun: BinOp::Eq,
                lhs,
                rhs,
            } => record_compared_binding_type(program, lets, sys_ty, (*lhs, *rhs), parsed, tracked),
            Op::Un {
                fun: UnOp::Not,
                arg,
            } => {
                if let Some(inner) = lets.get(arg).copied()
                    && let Op::Bin {
                        fun: BinOp::Ne,
                        lhs,
                        rhs,
                    } = &inner.op
                {
                    record_compared_binding_type(
                        program,
                        lets,
                        sys_ty,
                        (*lhs, *rhs),
                        parsed,
                        tracked,
                    );
                }
            }
            Op::If {
                then, otherwise, ..
            } => {
                collect_block_tracked_types(program, then, sys_ty, parsed, lets, tracked);
                collect_block_tracked_types(program, otherwise, sys_ty, parsed, lets, tracked);
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::Tally { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
}

fn record_compared_binding_type(
    program: &CoreProgram,
    lets: &BTreeMap<ValueId, &Let>,
    sys_ty: &CoreType,
    pair: (ValueId, ValueId),
    parsed: &ParsedBindings,
    tracked: &mut BTreeSet<String>,
) {
    if let Some(alias) = actor_compared_alias(program, lets, sys_ty, pair.0, pair.1)
        && let Some(binding) = parsed.by_name.get(alias)
        && binding.mode != V2BindingMode::Produce
    {
        tracked.insert(binding.object_type.clone());
    }
}

fn actor_compared_alias<'a>(
    program: &CoreProgram,
    lets: &BTreeMap<ValueId, &'a Let>,
    sys_ty: &CoreType,
    lhs: ValueId,
    rhs: ValueId,
) -> Option<&'a str> {
    let (left, right) = (lets.get(&lhs).copied()?, lets.get(&rhs).copied()?);
    if is_exact_host_actor_let(program, sys_ty, left)
        && let Op::Read { path } = &right.op
        && path.hops.is_empty()
    {
        return Some(path.alias.as_str());
    }
    if is_exact_host_actor_let(program, sys_ty, right)
        && let Op::Read { path } = &left.op
        && path.hops.is_empty()
    {
        return Some(path.alias.as_str());
    }
    None
}
