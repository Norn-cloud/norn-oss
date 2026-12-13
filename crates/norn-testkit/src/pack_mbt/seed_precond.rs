//! Precondition-aware fixture seeding helpers for `pack_mbt`.
//!
//! Keeps [`super::seed`] focused on stamped-create and lifecycle fixture walks
//! while giving multi-slice, aggregate-reconciled, and `update_only` actions
//! clean, pack-agnostic fixture preparation.

use std::collections::{BTreeMap, BTreeSet};

use norn_kernel::cell_host::{JsonObject, JsonValue};
use norn_kernel::pack_mbt_support::{
    ActionEffectProgram, AggregateFunction, BinOp, Block, CoreProgram, Decimal, IrJsonValue, Let,
    Literal, ObjectTypeDef, Op, PropertyId, PropertyType, PropertyTypeDef, SliceKey, UnOp,
    UpsertWriteMode, ValueId,
};
use norn_kernel::{ActionCall, ActionOutcome, DecisionTurn, TypeCatalog, World, commit_action};

use super::seed::{
    Seeder, fill_missing_action_input_fields, seed_create_links_and_slice_targets_with_visiting,
};

/// The DST id of slot `slot` of target type `type_idx`.
pub(crate) fn entity_id(type_idx: usize, slot: u8) -> String {
    format!("dst-t{type_idx}-s{slot}")
}

/// A DST step that must not have written: the ledger is still `before` long.
pub(crate) fn ensure_unchanged<H: PackHost>(
    host: &H,
    before: usize,
    context: &str,
) -> Result<(), String> {
    super::driver::assert_zero_ledger_writes(host, before, "dst", context)
}

pub(crate) fn encode_action_wire_input(
    schema: &BTreeMap<String, IrJsonValue>,
    values: &mut JsonObject,
) {
    let Some(props) = schema.get("properties").and_then(IrJsonValue::as_object) else {
        return;
    };
    values.retain(|k, _| props.contains_key(k));
    for (name, prop_schema) in props {
        let is_decimal = prop_schema
            .as_object()
            .and_then(|obj| obj.get("nornType"))
            .and_then(IrJsonValue::as_object)
            .and_then(|nt| nt.get("kind"))
            .and_then(IrJsonValue::as_string)
            == Some("decimal");
        if is_decimal && let Some(JsonValue::Number(dec)) = values.get(name) {
            values.insert(name.clone(), JsonValue::String(dec.to_string()));
        }
    }
}
use super::synth::synthesize_object;
use super::{AdmittedAction, AdmittedPack, PackHost};

/// A typed operand extracted from a [`CoreProgram`] precondition comparison.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum PrecondOperand {
    InputField(String),
    SliceProp { slice: String, prop: String },
    Aggregate(String),
    Literal(JsonValue),
    MulInput(String),
}

fn literal_to_json(value: &Literal) -> JsonValue {
    match value {
        Literal::Bool(flag) => JsonValue::Bool(*flag),
        Literal::Int(number) => JsonValue::from(*number),
        Literal::Decimal(decimal) => Decimal::parse_wire(decimal.as_str()).map_or_else(
            |_| JsonValue::String(decimal.as_str().to_owned()),
            JsonValue::Number,
        ),
        Literal::Text(text) | Literal::Enum(text) | Literal::Date(text) => {
            JsonValue::String(text.clone())
        }
        Literal::None => JsonValue::Null,
    }
}

fn block_is_const_bool(block: &Block, bindings: &BTreeMap<ValueId, &Let>, expected: bool) -> bool {
    let op = block
        .lets
        .iter()
        .find(|binding| binding.id == block.result)
        .or_else(|| bindings.get(&block.result).copied())
        .map(|binding| &binding.op);
    matches!(op, Some(Op::Const { value: Literal::Bool(flag) }) if *flag == expected)
}

fn collect_conjunct_comparisons<'a>(
    block: &'a Block,
    outer: &BTreeMap<ValueId, &'a Let>,
    out: &mut Vec<(BinOp, PrecondOperand, PrecondOperand)>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let mut bindings = outer.clone();
    for binding in &block.lets {
        bindings.insert(binding.id, binding);
    }
    collect_value_comparisons(block.result, &bindings, out, depth.saturating_add(1));
}

fn collect_value_comparisons(
    value_id: ValueId,
    bindings: &BTreeMap<ValueId, &Let>,
    out: &mut Vec<(BinOp, PrecondOperand, PrecondOperand)>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let Some(binding) = bindings.get(&value_id).copied() else {
        return;
    };
    if let Op::Bin { fun, lhs, rhs } = &binding.op {
        if *fun == BinOp::And {
            collect_value_comparisons(*lhs, bindings, out, depth.saturating_add(1));
            collect_value_comparisons(*rhs, bindings, out, depth.saturating_add(1));
        } else if *fun == BinOp::Or {
            collect_value_comparisons(*lhs, bindings, out, depth.saturating_add(1));
        } else if matches!(fun, BinOp::Eq | BinOp::Le | BinOp::Ge)
            && let (Some(left), Some(right)) = (
                resolve_operand(*lhs, bindings, 0),
                resolve_operand(*rhs, bindings, 0),
            )
        {
            out.push((*fun, left, right));
        }
    } else if let Op::If {
        cond,
        then,
        otherwise,
    } = &binding.op
    {
        if block_is_const_bool(otherwise, bindings, false) {
            collect_value_comparisons(*cond, bindings, out, depth.saturating_add(1));
            collect_conjunct_comparisons(then, bindings, out, depth.saturating_add(1));
        } else if block_is_const_bool(then, bindings, true) {
            collect_value_comparisons(*cond, bindings, out, depth.saturating_add(1));
        }
    }
}

fn resolve_operand(
    value_id: ValueId,
    bindings: &BTreeMap<ValueId, &Let>,
    depth: usize,
) -> Option<PrecondOperand> {
    if depth > 32 {
        return None;
    }
    let binding = bindings.get(&value_id).copied()?;
    if let Op::Const { value } = &binding.op {
        return Some(PrecondOperand::Literal(literal_to_json(value)));
    }
    if let Op::Read { path } = &binding.op {
        if path.alias == "input" && path.hops.is_empty() {
            return Some(PrecondOperand::InputField(
                path.property.as_str().to_owned(),
            ));
        }
        if path.alias == "aggregates" && path.hops.is_empty() {
            return Some(PrecondOperand::Aggregate(path.property.as_str().to_owned()));
        }
        if path.alias == "slice"
            && let [slice_hop] = path.hops.as_slice()
        {
            return Some(PrecondOperand::SliceProp {
                slice: slice_hop.as_str().to_owned(),
                prop: path.property.as_str().to_owned(),
            });
        }
        return None;
    }
    if let Op::Field { record, field } = &binding.op {
        let parent = bindings.get(record).copied()?;
        if let Op::Read { path } = &parent.op
            && path.hops.is_empty()
        {
            if path.alias == "slice" {
                return Some(PrecondOperand::SliceProp {
                    slice: path.property.as_str().to_owned(),
                    prop: field.clone(),
                });
            }
            if path.alias == "input" && path.property.as_str() == "aggregates" {
                return Some(PrecondOperand::Aggregate(field.clone()));
            }
        }
        return None;
    }
    if let Op::Unwrap { value } = &binding.op {
        return resolve_operand(*value, bindings, depth.saturating_add(1));
    }
    if let Op::If { cond, .. } = &binding.op
        && let Some(cond_binding) = bindings.get(cond).copied()
        && let Op::Un {
            fun: UnOp::IsSome,
            arg,
        } = &cond_binding.op
    {
        return resolve_operand(*arg, bindings, depth.saturating_add(1));
    }
    if let Op::Bin {
        fun: BinOp::Mul,
        lhs,
        ..
    } = &binding.op
        && let Some(PrecondOperand::InputField(field)) =
            resolve_operand(*lhs, bindings, depth.saturating_add(1))
    {
        return Some(PrecondOperand::MulInput(field));
    }
    None
}

/// Each `==` conjunct of `preconditions` as its two typed operands;
/// of a disjunction, its first alternative (one way to satisfy it).
pub(super) fn precondition_equalities(
    preconditions: &[CoreProgram],
) -> Vec<(PrecondOperand, PrecondOperand)> {
    let mut comparisons = Vec::new();
    let empty = BTreeMap::new();
    for program in preconditions {
        collect_conjunct_comparisons(&program.body, &empty, &mut comparisons, 0);
    }
    comparisons
        .into_iter()
        .filter_map(|(op, lhs, rhs)| (op == BinOp::Eq).then_some((lhs, rhs)))
        .collect()
}

/// The slice targets' states each precondition asks for: `slice.S.P == 'state'`.
pub(super) fn parse_slice_precondition_states(
    preconditions: &[CoreProgram],
) -> BTreeMap<String, (String, String)> {
    let mut out = BTreeMap::new();
    for (lhs, rhs) in precondition_equalities(preconditions) {
        let pair = match (lhs, rhs) {
            (
                PrecondOperand::SliceProp { slice, prop },
                PrecondOperand::Literal(JsonValue::String(desired)),
            )
            | (
                PrecondOperand::Literal(JsonValue::String(desired)),
                PrecondOperand::SliceProp { slice, prop },
            ) if !desired.is_empty() => Some((slice, prop, desired)),
            _ => None,
        };
        if let Some((slice, prop, desired)) = pair {
            out.insert(slice, (prop, desired));
        }
    }
    out
}

/// Binds `input.X == <literal>`, `input.X == aggregates.<name>`, and
/// `(input.X * input.Y) == aggregates.<name>` before slice targets are seeded.
/// In a fresh fixture cell with no unrelated aggregate rows, every sum/count
/// aggregate evaluates to zero.
pub(super) fn prebind_input_literals_and_aggregates(
    admitted: &AdmittedAction,
    input: &mut JsonObject,
) {
    for (lhs, rhs) in precondition_equalities(&admitted.root.preconditions) {
        match (lhs, rhs) {
            (PrecondOperand::InputField(field), PrecondOperand::Literal(lit))
            | (PrecondOperand::Literal(lit), PrecondOperand::InputField(field)) => {
                input.insert(field, lit);
            }
            (
                PrecondOperand::InputField(field) | PrecondOperand::MulInput(field),
                PrecondOperand::Aggregate(_),
            )
            | (
                PrecondOperand::Aggregate(_),
                PrecondOperand::InputField(field) | PrecondOperand::MulInput(field),
            ) => {
                input.insert(field, JsonValue::from(0_i64));
            }
            _ => {}
        }
    }
}

/// Collects `slice.<name>.<prop> == input.<field>` bindings from preconditions
/// so related slice targets are seeded with matching cross-slice keys and
/// aggregate-bound quantities.
pub(super) fn slice_input_overrides(
    preconditions: &[CoreProgram],
    input: &JsonObject,
) -> BTreeMap<String, Vec<(String, JsonValue)>> {
    let mut out: BTreeMap<String, Vec<(String, JsonValue)>> = BTreeMap::new();
    for (lhs, rhs) in precondition_equalities(preconditions) {
        let pair = match (lhs, rhs) {
            (PrecondOperand::InputField(field), PrecondOperand::SliceProp { slice, prop })
            | (PrecondOperand::SliceProp { slice, prop }, PrecondOperand::InputField(field)) => {
                Some((field, slice, prop))
            }
            _ => None,
        };
        let Some((field, slice_name, prop_name)) = pair else {
            continue;
        };
        if let Some(val) = input.get(&field) {
            out.entry(slice_name)
                .or_default()
                .push((prop_name, val.clone()));
        }
    }
    out
}

fn value_compatible_with_type(
    ty: &PropertyType,
    shared: &BTreeMap<&str, &PropertyTypeDef>,
    val: &JsonValue,
) -> bool {
    match super::resolve_property_type_chain(ty, shared) {
        PropertyType::Text { .. }
        | PropertyType::Ref { .. }
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {} => matches!(val, JsonValue::String(_)),
        PropertyType::Enum { values } => {
            matches!(val, JsonValue::String(s) if values.iter().any(|v| v.value == *s))
        }
        PropertyType::Integer { .. }
        | PropertyType::Decimal { .. }
        | PropertyType::DecimalBinding { .. } => matches!(val, JsonValue::Number(_)),
        PropertyType::Boolean {} => matches!(val, JsonValue::Bool(_)),
        PropertyType::Record { .. } | PropertyType::JsonExt { .. } => false,
    }
}

/// Applies type-checked precondition overrides onto a synthesized slice object,
/// skipping primary identity keys, lifecycle properties, and read-only fields.
pub(super) fn apply_safe_overrides(
    pack: &AdmittedPack,
    target_ty: &ObjectTypeDef,
    vals: &mut JsonObject,
    overrides: &[(String, JsonValue)],
) {
    if overrides.is_empty() {
        return;
    }
    let shared: BTreeMap<&str, &PropertyTypeDef> = pack
        .property_types
        .iter()
        .map(|def| (def.name.as_str(), def))
        .collect();
    let key_props: BTreeSet<&str> = target_ty
        .identity
        .first()
        .map_or_default(|spec| spec.properties.iter().map(PropertyId::as_str).collect());
    let lifecycle_props: BTreeSet<&str> = target_ty
        .lifecycles
        .iter()
        .map(|lc| lc.property.as_str())
        .collect();
    let chain = super::object_type_ancestors(pack, target_ty);
    for (prop_name, value) in overrides {
        if key_props.contains(prop_name.as_str()) || lifecycle_props.contains(prop_name.as_str()) {
            continue;
        }
        let prop = chain
            .iter()
            .flat_map(|def| def.properties.iter())
            .find(|p| p.id.as_str() == prop_name.as_str());
        if let Some(prop) = prop
            && !prop.is_read_only()
            && value_compatible_with_type(&prop.property_type, &shared, value)
        {
            vals.insert(prop_name.clone(), value.clone());
        }
    }
}

/// Identifies the slice index of an `update_only` action's own target object,
/// returning `(slice_idx, can_defer)` where `can_defer` is true when no other
/// slice entry depends on reading a property from that slice.
pub(super) fn update_self_slice(admitted: &AdmittedAction) -> Option<(usize, bool)> {
    let Some(ActionEffectProgram::UpsertInputObject {
        object_kind,
        object_id_field,
        write_mode: UpsertWriteMode::UpdateOnly,
        ..
    }) = &admitted.root.effect_program
    else {
        return None;
    };
    admitted.root.slice.iter().enumerate().find_map(|(idx, s)| {
        let is_self = s.object_type.as_str() == object_kind.as_str()
            && matches!(
                &s.key,
                SliceKey::Property { from, property }
                    if from == "input" && property.as_str() == object_id_field.as_str()
            );
        if !is_self {
            return None;
        }
        let depended_on = admitted.root.slice.iter().any(|other| {
            matches!(
                &other.key,
                SliceKey::Property { from, .. } if from == &s.name
            )
        });
        Some((idx, !depended_on))
    })
}

fn create_only_candidates<'p>(
    pack: &'p AdmittedPack,
    target_ty_name: &str,
    input: &JsonObject,
) -> Vec<(usize, &'p AdmittedAction, &'p str)> {
    let mut candidates: Vec<(usize, &'p AdmittedAction, &'p str)> = pack
        .actions
        .iter()
        .filter_map(|action| {
            let Some(ActionEffectProgram::UpsertInputObject {
                object_kind,
                object_id_field,
                write_mode: UpsertWriteMode::CreateOnly,
                ..
            }) = &action.root.effect_program
            else {
                return None;
            };
            if object_kind != target_ty_name {
                return None;
            }
            let overlap = action
                .root
                .input_schema
                .get("properties")
                .and_then(IrJsonValue::as_object)
                .map_or(0, |props| {
                    props.keys().filter(|k| input.contains_key(*k)).count()
                });
            Some((overlap, action, object_id_field.as_str()))
        })
        .collect();
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.0));
    candidates
}

const CYCLIC_SEED_PREFIX: &str = "cyclic creator seeding dependency";

/// Fallback seeder for an `update_only` target object whose laws require
/// governed links or derived fields: invokes a matching `create_only` action on
/// the same entity type using synthesized defaults overlaid with the fixture
/// input.
#[allow(
    clippy::too_many_arguments,
    reason = "threads pack, catalog, host, target binding, and active recursion cycle guard"
)]
pub(super) fn seed_update_target_via_creator<H: PackHost>(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    host: &mut H,
    target_ty_name: &str,
    target_id: &str,
    input: &JsonObject,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<bool, String> {
    let Some(target_ty) = pack
        .object_types
        .iter()
        .find(|ty| ty.name.as_str() == target_ty_name)
    else {
        return Ok(false);
    };
    for (_overlap, creator, object_id_field) in create_only_candidates(pack, target_ty_name, input)
    {
        let mut create_input = synthesize_object(pack, target_ty, target_id, seq);
        for (k, v) in input {
            create_input.insert(k.clone(), v.clone());
        }
        create_input.insert(
            object_id_field.to_owned(),
            JsonValue::String(target_id.to_owned()),
        );
        fill_missing_action_input_fields(
            &creator.root.input_schema,
            &mut create_input,
            target_id,
            seq,
        );
        if let Err(err) = seed_create_links_and_slice_targets_with_visiting(
            pack,
            catalog,
            creator,
            &mut create_input,
            host,
            seq,
            visiting,
        ) {
            if err.starts_with(CYCLIC_SEED_PREFIX) {
                return Err(err);
            }
            continue;
        }
        encode_action_wire_input(&creator.root.input_schema, &mut create_input);
        for field in norn_kernel::pack_mbt_support::server_derived_input_fields(&creator.root) {
            create_input.remove(&field);
        }
        if commit_seeded_creator(
            host,
            catalog,
            creator,
            target_ty_name,
            target_id,
            create_input,
        ) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn should_seed_self_before_states(
    pack: &AdmittedPack,
    admitted: &AdmittedAction,
    self_slice: Option<(usize, bool)>,
    input: &JsonObject,
    desired_states: &BTreeMap<String, (String, String)>,
) -> bool {
    self_slice.is_some_and(|(idx, can_defer)| {
        can_defer
            && admitted.root.slice.get(idx).is_some_and(|spec| {
                creator_needs_pre_state(pack, spec.object_type.as_str(), input, desired_states)
            })
    })
}

pub(super) fn walk_existing_object_to_state<H: PackHost>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    target_ty: &ObjectTypeDef,
    lc_prop: &str,
    target_id: &str,
    stored: Option<&JsonObject>,
    target_state: &str,
) -> Result<(), String> {
    let Some(current) = stored
        .and_then(|vals| vals.get(lc_prop))
        .and_then(JsonValue::as_str)
    else {
        return Ok(());
    };
    if current == target_state {
        return Ok(());
    }
    let lifecycles = catalog.lifecycles(&target_ty.name);
    let Some(lc) = lifecycles.values().find(|l| l.property.as_str() == lc_prop) else {
        return Ok(());
    };
    let Some(path) = bfs_path_between(lc, current, target_state) else {
        return Ok(());
    };
    let ty_name = target_ty.name.as_str();
    for (idx, transition_id) in path.iter().enumerate() {
        let nonce = u64::try_from(idx).unwrap_or(0).saturating_add(1);
        super::fire_transition_decision(
            host,
            catalog,
            ty_name,
            lc_prop,
            target_id,
            transition_id,
            nonce,
        )
        .map_err(|err| format!("advance {ty_name}/{target_id} via {transition_id}: {err}"))?;
    }
    Ok(())
}

fn bfs_path_between(
    lc: &norn_kernel::pack_mbt_support::Lifecycle,
    start: &str,
    goal: &str,
) -> Option<Vec<String>> {
    use std::collections::VecDeque;
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    visited.insert(start.to_owned());
    queue.push_back((start.to_owned(), Vec::new()));
    while let Some((state, path)) = queue.pop_front() {
        for tr in &lc.transitions {
            if !tr.from.iter().any(|src| src == &state) {
                continue;
            }
            let mut next_path = path.clone();
            next_path.push(tr.id.as_str().to_owned());
            if tr.to == goal {
                return Some(next_path);
            }
            if visited.insert(tr.to.clone()) {
                queue.push_back((tr.to.clone(), next_path));
            }
        }
    }
    None
}

/// Returns true when a `create_only` creator of `target_ty_name` requires a
/// sibling slice target to be in an earlier lifecycle state than the calling
/// `update_only` action's `desired_states` (e.g., `draft` order to create a
/// line before transitioning the order to `submitted` for receipt updates).
pub(super) fn creator_needs_pre_state(
    pack: &AdmittedPack,
    target_ty_name: &str,
    input: &JsonObject,
    desired_states: &BTreeMap<String, (String, String)>,
) -> bool {
    if desired_states.is_empty() {
        return false;
    }
    create_only_candidates(pack, target_ty_name, input)
        .into_iter()
        .any(|(_overlap, creator, _id_field)| {
            let creator_states = parse_slice_precondition_states(&creator.root.preconditions);
            creator_states
                .iter()
                .any(|(slice_name, (prop, creator_state))| {
                    desired_states
                        .get(slice_name)
                        .is_some_and(|(d_prop, d_state)| d_prop == prop && d_state != creator_state)
                })
        })
}

/// Extracts `(input_field, aggregate_name)` pairs from `input.X <= aggregates.Y`
/// or `aggregates.Y >= input.X` conjuncts in `preconditions`.
pub(super) fn aggregate_upper_bounds(preconditions: &[CoreProgram]) -> Vec<(String, String)> {
    let mut comparisons = Vec::new();
    let empty = BTreeMap::new();
    for program in preconditions {
        collect_conjunct_comparisons(&program.body, &empty, &mut comparisons, 0);
    }
    let mut out = Vec::new();
    for (op, lhs, rhs) in comparisons {
        match (op, lhs, rhs) {
            (BinOp::Le, PrecondOperand::InputField(field), PrecondOperand::Aggregate(agg))
            | (BinOp::Ge, PrecondOperand::Aggregate(agg), PrecondOperand::InputField(field)) => {
                out.push((field, agg));
            }
            _ => {}
        }
    }
    out
}

/// Seeds matching aggregate member objects (via their admitted `create_only`
/// actions) when a precondition requires `input.<field> <= aggregates.<name>`
/// over a `Sum` aggregate, so authorized controls can reconcile nonzero values
/// without weakening physical-evidence guards.
pub(super) fn seed_aggregate_members<H: PackHost>(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    admitted: &AdmittedAction,
    input: &JsonObject,
    host: &mut H,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    if admitted.root.aggregates.is_empty() {
        return Ok(());
    }
    for (input_field, agg_name) in aggregate_upper_bounds(&admitted.root.preconditions) {
        let Some(agg) = admitted
            .root
            .aggregates
            .iter()
            .find(|item| item.name == agg_name)
        else {
            continue;
        };
        let AggregateFunction::Sum { property: sum_prop } = &agg.aggregate else {
            continue;
        };
        let Some(bound_val) = input.get(&input_field).cloned() else {
            continue;
        };
        let mut required_fields: Vec<(String, JsonValue)> = Vec::new();
        for (filter_prop, filter_input) in &agg.filter {
            if let Some(val) = input.get(filter_input).cloned() {
                required_fields.push((filter_prop.as_str().to_owned(), val));
            }
        }
        required_fields.push((sum_prop.as_str().to_owned(), bound_val));
        let mut seed_input = JsonObject::new();
        for (k, v) in &required_fields {
            seed_input.insert(k.clone(), v.clone());
        }
        for shared_key in ["unit", "currency"] {
            if let Some(val) = input.get(shared_key).cloned() {
                seed_input.entry(shared_key.to_owned()).or_insert(val);
            }
        }
        let member_id = format!("mbt-agg-{agg_name}-{seq}");
        seed_aggregate_member_via_creator(
            pack,
            catalog,
            host,
            agg.object_type.as_str(),
            &member_id,
            &seed_input,
            &required_fields,
            seq,
            visiting,
        )?;
    }
    Ok(())
}

fn commit_seeded_creator<H: PackHost>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    creator: &AdmittedAction,
    target_ty_name: &str,
    target_id: &str,
    create_input: JsonObject,
) -> bool {
    let scope: BTreeMap<String, String> = creator
        .root
        .scope_required
        .iter()
        .map(|dim| (dim.clone(), format!("mbt-{dim}")))
        .collect();
    let key = format!(
        "seed-agg-{target_ty_name}-{target_id}-{}",
        host.ledger_len()
    );
    let call = ActionCall {
        action: &creator.root,
        action_artifact_id: &creator.artifact_id,
        action_version: &creator.version,
        scope,
        actor: "mbt-seed-creator".to_owned(),
        approved_intent: None,
        input: create_input,
        idempotency_key: key.clone(),
        object_type: None,
        turn: DecisionTurn {
            id: key,
            now: host.logical_now(),
            world: World::Main,
            consumes: None,
        },
        trace: None,
    };
    matches!(
        commit_action(host, catalog, &call, &Seeder),
        Ok(ActionOutcome::Committed { .. })
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "invokes matching create_only creator for an aggregate member while preserving filter bindings and cycle guard"
)]
fn seed_aggregate_member_via_creator<H: PackHost>(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    host: &mut H,
    target_ty_name: &str,
    target_id: &str,
    seed_input: &JsonObject,
    required_fields: &[(String, JsonValue)],
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<bool, String> {
    let Some(target_ty) = pack
        .object_types
        .iter()
        .find(|ty| ty.name.as_str() == target_ty_name)
    else {
        return Ok(false);
    };
    for (_overlap, creator, object_id_field) in
        create_only_candidates(pack, target_ty_name, seed_input)
    {
        for zero_other_decimals in [false, true] {
            let mut create_input = synthesize_object(pack, target_ty, target_id, seq);
            if zero_other_decimals {
                for prop in &target_ty.properties {
                    if matches!(prop.property_type, PropertyType::Decimal { .. }) {
                        create_input.insert(prop.id.as_str().to_owned(), JsonValue::from(0_i64));
                    }
                }
            }
            for (k, v) in seed_input {
                create_input.insert(k.clone(), v.clone());
            }
            create_input.insert(
                object_id_field.to_owned(),
                JsonValue::String(target_id.to_owned()),
            );
            fill_missing_action_input_fields(
                &creator.root.input_schema,
                &mut create_input,
                target_id,
                seq,
            );
            if let Err(err) = seed_create_links_and_slice_targets_with_visiting(
                pack,
                catalog,
                creator,
                &mut create_input,
                host,
                seq,
                visiting,
            ) {
                if err.starts_with(CYCLIC_SEED_PREFIX) {
                    return Err(err);
                }
                continue;
            }
            if !required_fields
                .iter()
                .all(|(k, expected)| create_input.get(k) == Some(expected))
            {
                break;
            }
            encode_action_wire_input(&creator.root.input_schema, &mut create_input);
            for field in norn_kernel::pack_mbt_support::server_derived_input_fields(&creator.root) {
                create_input.remove(&field);
            }
            if commit_seeded_creator(
                host,
                catalog,
                creator,
                target_ty_name,
                target_id,
                create_input,
            ) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
