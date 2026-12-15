//! Precondition-aware fixture seeding helpers for `pack_mbt`.

use std::collections::{BTreeMap, BTreeSet};

use norn_kernel::cell_host::{JsonObject, JsonValue};
use norn_kernel::pack_mbt_support::{
    ActionEffectProgram, AggregateFunction, BinOp, Block, CoreProgram, Decimal, IrJsonValue, Let,
    Literal, ObjectTypeDef, Op, PropertyId, PropertyType, PropertyTypeDef, SliceKey, UnOp,
    UpsertWriteMode, ValueId,
};
use norn_kernel::{ActionOutcome, TypeCatalog, commit_action};

use super::seed::{Seeder, fill_missing_action_input_fields, seed_create_links_and_slice_targets};
use super::synth::synthesize_object;
use super::{
    AdmittedAction, AdmittedPack, PackEnv, PackHost, action_call, bfs_from, is_decimal_schema_prop,
    prop_map, strip_server_derived,
};

const CYCLIC_SEED_PREFIX: &str = "cyclic creator seeding dependency";

pub(crate) fn entity_id(type_idx: usize, slot: u8) -> String {
    format!("dst-t{type_idx}-s{slot}")
}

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
    let Some(props) = prop_map(schema) else {
        return;
    };
    values.retain(|k, _| props.contains_key(k));
    for (name, ps) in props {
        if is_decimal_schema_prop(ps)
            && let Some(JsonValue::Number(dec)) = values.get(name)
        {
            values.insert(name.clone(), JsonValue::String(dec.to_string()));
        }
    }
}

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
        Literal::Bool(b) => JsonValue::Bool(*b),
        Literal::Int(n) => JsonValue::from(*n),
        Literal::Decimal(d) => Decimal::parse_wire(d.as_str())
            .map_or_else(|_| JsonValue::String(d.as_str().into()), JsonValue::Number),
        Literal::Text(s) | Literal::Enum(s) | Literal::Date(s) => JsonValue::String(s.clone()),
        Literal::None => JsonValue::Null,
    }
}

fn block_is_const_bool(block: &Block, bindings: &BTreeMap<ValueId, &Let>, expected: bool) -> bool {
    let op = block
        .lets
        .iter()
        .find(|b| b.id == block.result)
        .or_else(|| bindings.get(&block.result).copied())
        .map(|b| &b.op);
    matches!(op, Some(Op::Const { value: Literal::Bool(flag) }) if *flag == expected)
}

fn collect_conjuncts<'a>(
    block: &'a Block,
    outer: &BTreeMap<ValueId, &'a Let>,
    out: &mut Vec<(BinOp, PrecondOperand, PrecondOperand)>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let mut b = outer.clone();
    b.extend(block.lets.iter().map(|l| (l.id, l)));
    collect_value_comparisons(block.result, &b, out, depth.saturating_add(1));
}

fn collect_value_comparisons(
    vid: ValueId,
    bindings: &BTreeMap<ValueId, &Let>,
    out: &mut Vec<(BinOp, PrecondOperand, PrecondOperand)>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let Some(binding) = bindings.get(&vid).copied() else {
        return;
    };
    let next = depth.saturating_add(1);
    if let Op::Bin { fun, lhs, rhs } = &binding.op {
        if *fun == BinOp::And {
            collect_value_comparisons(*lhs, bindings, out, next);
            collect_value_comparisons(*rhs, bindings, out, next);
        } else if *fun == BinOp::Or {
            collect_value_comparisons(*lhs, bindings, out, next);
        } else if matches!(fun, BinOp::Eq | BinOp::Le | BinOp::Ge)
            && let (Some(l), Some(r)) = (
                resolve_operand(*lhs, bindings, 0),
                resolve_operand(*rhs, bindings, 0),
            )
        {
            out.push((*fun, l, r));
        }
    } else if let Op::If {
        cond,
        then,
        otherwise,
    } = &binding.op
    {
        if block_is_const_bool(otherwise, bindings, false) {
            collect_value_comparisons(*cond, bindings, out, next);
            collect_conjuncts(then, bindings, out, next);
        } else if block_is_const_bool(then, bindings, true) {
            collect_value_comparisons(*cond, bindings, out, next);
        }
    }
}

fn resolve_operand(
    vid: ValueId,
    bindings: &BTreeMap<ValueId, &Let>,
    depth: usize,
) -> Option<PrecondOperand> {
    if depth > 32 {
        return None;
    }
    let next = depth.saturating_add(1);
    let op = &bindings.get(&vid)?.op;
    if let Op::Const { value } = op {
        return Some(PrecondOperand::Literal(literal_to_json(value)));
    }
    if let Op::Read { path } = op {
        return match (path.alias.as_str(), path.hops.as_slice()) {
            ("input", []) => Some(PrecondOperand::InputField(path.property.as_str().into())),
            ("aggregates", []) => Some(PrecondOperand::Aggregate(path.property.as_str().into())),
            ("slice", [hop]) => Some(PrecondOperand::SliceProp {
                slice: hop.as_str().into(),
                prop: path.property.as_str().into(),
            }),
            _ => None,
        };
    }
    if let Op::Field { record, field } = op {
        let Op::Read { path } = &bindings.get(record)?.op else {
            return None;
        };
        if !path.hops.is_empty() {
            return None;
        }
        return match (path.alias.as_str(), path.property.as_str()) {
            ("slice", s) => Some(PrecondOperand::SliceProp {
                slice: s.into(),
                prop: field.clone(),
            }),
            ("input", "aggregates") => Some(PrecondOperand::Aggregate(field.clone())),
            _ => None,
        };
    }
    if let Op::Unwrap { value } = op {
        return resolve_operand(*value, bindings, next);
    }
    if let Op::If { cond, .. } = op
        && let Op::Un {
            fun: UnOp::IsSome,
            arg,
        } = &bindings.get(cond)?.op
    {
        return resolve_operand(*arg, bindings, next);
    }
    if let Op::Bin {
        fun: BinOp::Mul,
        lhs,
        ..
    } = op
        && let Some(PrecondOperand::InputField(f)) = resolve_operand(*lhs, bindings, next)
    {
        return Some(PrecondOperand::MulInput(f));
    }
    None
}

fn all_comparisons(preconds: &[CoreProgram]) -> Vec<(BinOp, PrecondOperand, PrecondOperand)> {
    let (mut out, empty) = (Vec::new(), BTreeMap::new());
    for prog in preconds {
        collect_conjuncts(&prog.body, &empty, &mut out, 0);
    }
    out
}

pub(super) fn precondition_equalities(
    preconds: &[CoreProgram],
) -> Vec<(PrecondOperand, PrecondOperand)> {
    all_comparisons(preconds)
        .into_iter()
        .filter_map(|(op, l, r)| (op == BinOp::Eq).then_some((l, r)))
        .collect()
}

pub(super) fn parse_slice_precondition_states(
    preconds: &[CoreProgram],
) -> BTreeMap<String, (String, String)> {
    let mut out = BTreeMap::new();
    for (l, r) in precondition_equalities(preconds) {
        if let (
            PrecondOperand::SliceProp { slice, prop },
            PrecondOperand::Literal(JsonValue::String(d)),
        )
        | (
            PrecondOperand::Literal(JsonValue::String(d)),
            PrecondOperand::SliceProp { slice, prop },
        ) = (l, r)
            && !d.is_empty()
        {
            out.insert(slice, (prop, d));
        }
    }
    out
}

pub(super) fn prebind_input_literals_and_aggregates(
    admitted: &AdmittedAction,
    input: &mut JsonObject,
) {
    for (l, r) in precondition_equalities(&admitted.root.preconditions) {
        match (l, r) {
            (PrecondOperand::InputField(f), PrecondOperand::Literal(v))
            | (PrecondOperand::Literal(v), PrecondOperand::InputField(f)) => {
                input.insert(f, v);
            }
            (
                PrecondOperand::InputField(f) | PrecondOperand::MulInput(f),
                PrecondOperand::Aggregate(_),
            )
            | (
                PrecondOperand::Aggregate(_),
                PrecondOperand::InputField(f) | PrecondOperand::MulInput(f),
            ) => {
                input.insert(f, JsonValue::from(0_i64));
            }
            _ => {}
        }
    }
}

pub(super) fn slice_input_overrides(
    preconds: &[CoreProgram],
    input: &JsonObject,
) -> BTreeMap<String, Vec<(String, JsonValue)>> {
    let mut out: BTreeMap<String, Vec<(String, JsonValue)>> = BTreeMap::new();
    for (l, r) in precondition_equalities(preconds) {
        if let (PrecondOperand::InputField(f), PrecondOperand::SliceProp { slice, prop })
        | (PrecondOperand::SliceProp { slice, prop }, PrecondOperand::InputField(f)) = (l, r)
            && let Some(val) = input.get(&f)
        {
            out.entry(slice).or_default().push((prop, val.clone()));
        }
    }
    out
}

fn value_compatible(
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
        | PropertyType::DecimalBinding { .. } => {
            matches!(val, JsonValue::Number(_))
        }
        PropertyType::Boolean {} => matches!(val, JsonValue::Bool(_)),
        PropertyType::Record { .. } | PropertyType::JsonExt { .. } => false,
    }
}

pub(super) fn apply_safe_overrides(
    pack: &AdmittedPack,
    ty: &ObjectTypeDef,
    vals: &mut JsonObject,
    overrides: &[(String, JsonValue)],
) {
    if overrides.is_empty() {
        return;
    }
    let shared = pack.shared_props();
    let skip: BTreeSet<&str> = ty
        .identity
        .first()
        .into_iter()
        .flat_map(|s| s.properties.iter().map(PropertyId::as_str))
        .chain(ty.lifecycles.iter().map(|lc| lc.property.as_str()))
        .collect();
    let chain = super::object_type_ancestors(pack, ty);
    for (name, val) in overrides {
        if skip.contains(name.as_str()) {
            continue;
        }
        let found = chain
            .iter()
            .flat_map(|d| &d.properties)
            .find(|p| p.id.as_str() == name.as_str());
        if let Some(p) = found
            && !p.is_read_only()
            && value_compatible(&p.property_type, &shared, val)
        {
            vals.insert(name.clone(), val.clone());
        }
    }
}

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
            && matches!(&s.key, SliceKey::Property { from, property } if from == "input" && property.as_str() == object_id_field.as_str());
        if !is_self {
            return None;
        }
        let dep = admitted.root.slice.iter().any(|o| matches!(&o.key, SliceKey::Property { from, .. } if from == &s.name));
        Some((idx, !dep))
    })
}

fn create_only_candidates<'p>(
    pack: &'p AdmittedPack,
    target_ty: &str,
    input: &JsonObject,
) -> Vec<(usize, &'p AdmittedAction, &'p str)> {
    let mut cands: Vec<_> = pack
        .actions
        .iter()
        .filter_map(|a| {
            let Some(ActionEffectProgram::UpsertInputObject {
                object_kind,
                object_id_field,
                write_mode: UpsertWriteMode::CreateOnly,
                ..
            }) = &a.root.effect_program
            else {
                return None;
            };
            if object_kind != target_ty {
                return None;
            }
            let overlap = prop_map(&a.root.input_schema)
                .map_or(0, |p| p.keys().filter(|k| input.contains_key(*k)).count());
            Some((overlap, a, object_id_field.as_str()))
        })
        .collect();
    cands.sort_by_key(|c| std::cmp::Reverse(c.0));
    cands
}

fn commit_seeded_creator<H: PackHost>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    creator: &AdmittedAction,
    (ty_name, tid): (&str, &str),
    create_input: JsonObject,
) -> bool {
    let scope = creator
        .root
        .scope_required
        .iter()
        .map(|d| (d.clone(), format!("mbt-{d}")))
        .collect();
    let key = format!("seed-agg-{ty_name}-{tid}-{}", host.ledger_len());
    let call = action_call(
        creator,
        scope,
        "mbt-seed-creator".into(),
        create_input,
        (key.clone(), key),
        host.logical_now(),
    );
    matches!(
        commit_action(host, catalog, &call, &Seeder),
        Ok(ActionOutcome::Committed { .. })
    )
}

fn try_seed_via_creator<H: PackHost>(
    env: PackEnv<'_>,
    host: &mut H,
    (ty_name, tid): (&str, &str),
    overlay: &JsonObject,
    required: Option<&[(String, JsonValue)]>,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<bool, String> {
    let Some(ty) = env.pack.object_type(ty_name) else {
        return Ok(false);
    };
    let modes: &[bool] = if required.is_some() {
        &[false, true]
    } else {
        &[false]
    };
    for (_, creator, id_field) in create_only_candidates(env.pack, ty_name, overlay) {
        for &zero_dec in modes {
            let mut inp = synthesize_object(env.pack, ty, tid, seq);
            if zero_dec {
                for p in &ty.properties {
                    if matches!(p.property_type, PropertyType::Decimal { .. }) {
                        inp.insert(p.id.as_str().to_owned(), JsonValue::from(0_i64));
                    }
                }
            }
            inp.extend(overlay.iter().map(|(k, v)| (k.clone(), v.clone())));
            inp.insert(id_field.to_owned(), JsonValue::String(tid.into()));
            fill_missing_action_input_fields(&creator.root.input_schema, &mut inp, tid, seq);
            if let Err(err) =
                seed_create_links_and_slice_targets(env, creator, &mut inp, host, seq, visiting)
            {
                if err.starts_with(CYCLIC_SEED_PREFIX) {
                    return Err(err);
                }
                continue;
            }
            if let Some(req) = required
                && !req.iter().all(|(k, v)| inp.get(k) == Some(v))
            {
                break;
            }
            encode_action_wire_input(&creator.root.input_schema, &mut inp);
            strip_server_derived(&creator.root, &mut inp);
            if commit_seeded_creator(host, env.catalog, creator, (ty_name, tid), inp) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(super) fn seed_update_target_via_creator<H: PackHost>(
    env: PackEnv<'_>,
    host: &mut H,
    target: (&str, &str),
    input: &JsonObject,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<bool, String> {
    try_seed_via_creator(env, host, target, input, None, seq, visiting)
}

pub(super) fn should_seed_self_before_states(
    pack: &AdmittedPack,
    admitted: &AdmittedAction,
    self_slice: Option<(usize, bool)>,
    input: &JsonObject,
    desired: &BTreeMap<String, (String, String)>,
) -> bool {
    !desired.is_empty()
        && self_slice.is_some_and(|(idx, defer)| {
            defer
                && admitted.root.slice.get(idx).is_some_and(|spec| {
                    create_only_candidates(pack, spec.object_type.as_str(), input)
                        .into_iter()
                        .any(|(_, c, _)| {
                            parse_slice_precondition_states(&c.root.preconditions)
                                .iter()
                                .any(|(s, (p, cs))| {
                                    desired.get(s).is_some_and(|(dp, ds)| dp == p && ds != cs)
                                })
                        })
                })
        })
}

pub(super) fn walk_existing_object_to_state<H: PackHost>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    ty: &ObjectTypeDef,
    (lc_prop, tid, state): (&str, &str, &str),
    stored: Option<&JsonObject>,
) -> Result<(), String> {
    let Some(cur) = stored.and_then(|v| v.get(lc_prop)?.as_str()) else {
        return Ok(());
    };
    if cur == state {
        return Ok(());
    }
    let lcs = catalog.lifecycles(&ty.name);
    let Some(lc) = lcs.values().find(|l| l.property.as_str() == lc_prop) else {
        return Ok(());
    };
    let Some((_, path)) = bfs_from(lc, &[cur.to_owned()]).remove(state) else {
        return Ok(());
    };
    let ty_name = ty.name.as_str();
    for (idx, tr_id) in path.iter().enumerate() {
        let n = u64::try_from(idx).unwrap_or(0).saturating_add(1);
        super::fire_transition_decision(host, catalog, (ty_name, lc_prop, tid), tr_id, n)
            .map_err(|e| format!("advance {ty_name}/{tid} via {tr_id}: {e}"))?;
    }
    Ok(())
}

pub(super) fn seed_aggregate_members<H: PackHost>(
    env: PackEnv<'_>,
    admitted: &AdmittedAction,
    input: &JsonObject,
    host: &mut H,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    if admitted.root.aggregates.is_empty() {
        return Ok(());
    }
    for (op, l, r) in all_comparisons(&admitted.root.preconditions) {
        let ((BinOp::Le, PrecondOperand::InputField(f), PrecondOperand::Aggregate(agg_name))
        | (BinOp::Ge, PrecondOperand::Aggregate(agg_name), PrecondOperand::InputField(f))) =
            (op, l, r)
        else {
            continue;
        };
        let Some(agg) = admitted.root.aggregates.iter().find(|a| a.name == agg_name) else {
            continue;
        };
        let AggregateFunction::Sum { property: sum_prop } = &agg.aggregate else {
            continue;
        };
        let Some(bound) = input.get(&f).cloned() else {
            continue;
        };
        let mut req: Vec<_> = agg
            .filter
            .iter()
            .filter_map(|(fp, fi)| Some((fp.as_str().to_owned(), input.get(fi)?.clone())))
            .collect();
        req.push((sum_prop.as_str().to_owned(), bound));
        let mut seed_in: JsonObject = req.iter().cloned().collect();
        for k in ["unit", "currency"] {
            if let Some(v) = input.get(k).cloned() {
                seed_in.entry(k.to_owned()).or_insert(v);
            }
        }
        let mid = format!("mbt-agg-{agg_name}-{seq}");
        try_seed_via_creator(
            env,
            host,
            (agg.object_type.as_str(), &mid),
            &seed_in,
            Some(&req),
            seq,
            visiting,
        )?;
    }
    Ok(())
}
