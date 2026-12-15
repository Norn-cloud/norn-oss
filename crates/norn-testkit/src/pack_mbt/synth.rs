//! Deterministic IR-driven value, object, and required-link graph synthesizer.

use std::collections::{BTreeMap, BTreeSet};

use norn_kernel::cell_host::{
    FactKey, FactVersion, FactWrite, JsonObject, JsonValue, LinkKey, LinkMutation, LinkWrite,
};
use norn_kernel::pack_mbt_support::{
    CoreProgram, Decimal, IrJsonValue, Lifecycle, ObjectTypeDef, Property, PropertyId,
    PropertyType, PropertyTypeDef, lifecycle_guard,
};

use super::{
    AdmittedPack, EffectiveProp, Verdict, effective_invariants, effective_lifecycles,
    effective_properties, format_decimal, identity_props, object_type_ancestors,
    object_type_interfaces, put_fact, resolve_concrete_link_target, resolve_property_type_chain,
};

const MAX_RECORD_SYNTH_DEPTH: usize = 16;

const TEXT_HINTS: &[(&[&str], &str)] = &[
    (&["currency"], "USD"),
    (&["date", "valid_from"], "2026-01-15"),
    (&["valid_to"], "2026-12-31"),
    (&["start_local"], "09:00"),
    (&["end_local"], "17:00"),
    (&["timezone", "iana"], "UTC"),
    (&["tzdb"], "2025b"),
];

/// Three-valued guard evaluation outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardEval {
    True,
    False,
    Error(String),
}

/// Synthesized target objects and links required to satisfy `cardinality.required` links.
#[derive(Debug, Default)]
pub struct RequiredLinkGraph {
    pub setup_writes: Vec<FactWrite>,
    pub setup_links: Vec<LinkWrite>,
    pub direct_links: Vec<LinkWrite>,
}

fn dec_val(whole: i64, scale: u64, frac: bool) -> Option<JsonValue> {
    Decimal::parse_wire(&format_decimal(whole, scale, frac))
        .ok()
        .map(JsonValue::Number)
}

/// Collects synthesized target objects and link writes for every required link (cycle-safely).
///
/// # Errors
/// Returns an error if a required link targets a type with no concrete `ObjectTypeDef` in `pack`.
pub fn collect_required_link_graph(
    pack: &AdmittedPack,
    ty: &ObjectTypeDef,
    source_key: &FactKey,
    seed: u64,
) -> Result<RequiredLinkGraph, String> {
    let mut nodes = BTreeMap::from([(ty.name.as_str().to_owned(), source_key.clone())]);
    let (mut counter, mut graph) = (0u64, RequiredLinkGraph::default());
    let shared = pack.shared_props();
    collect_links_rec(
        (pack, &shared, source_key, seed),
        ty,
        source_key,
        true,
        (&mut counter, &mut nodes, &mut graph),
    )?;
    Ok(graph)
}

fn collect_links_rec(
    (pack, shared, root, seed): (
        &AdmittedPack,
        &BTreeMap<&str, &PropertyTypeDef>,
        &FactKey,
        u64,
    ),
    ty: &ObjectTypeDef,
    src_key: &FactKey,
    is_root: bool,
    (counter, nodes, graph): (
        &mut u64,
        &mut BTreeMap<String, FactKey>,
        &mut RequiredLinkGraph,
    ),
) -> Result<(), String> {
    for (link_id, target_name, props) in effective_required_links(pack, ty) {
        let target_ty = resolve_concrete_link_target(pack, &target_name).ok_or_else(|| {
            format!(
                "required link '{}.{link_id}' targets '{target_name}', which has no concrete ObjectTypeDef in pack '{}'",
                ty.name.as_str(), pack.name
            )
        })?;
        let ty_key = target_ty.name.as_str().to_owned();
        let (tgt_key, recurse) = match nodes.get(&ty_key) {
            Some(existing) if existing != src_key => (existing.clone(), false),
            Some(_) | None => {
                *counter = counter.saturating_add(1);
                let tid = format!("req-{}-{link_id}-{seed}-{}", root.key, *counter);
                let key = FactKey::new(target_ty.name.as_str(), &tid);
                let values = synthesize_object(pack, target_ty, &tid, seed.wrapping_add(*counter));
                graph
                    .setup_writes
                    .push(put_fact(key.clone(), FactVersion::ABSENT, values));
                nodes.entry(ty_key).or_insert_with(|| key.clone());
                (key, true)
            }
        };
        let values = props
            .iter()
            .filter(|p| !p.is_read_only())
            .map(|p| {
                (
                    p.id.as_str().to_owned(),
                    synth_value(
                        &p.property_type,
                        p.id.as_str(),
                        shared,
                        &tgt_key.key,
                        seed,
                        0,
                    ),
                )
            })
            .collect();
        let lw = LinkWrite {
            key: LinkKey::new(src_key.clone(), link_id, tgt_key.clone()),
            expected: FactVersion::ABSENT,
            mutation: LinkMutation::Add { values },
        };
        if is_root {
            graph.direct_links.push(lw);
        } else {
            graph.setup_links.push(lw);
        }
        if recurse {
            collect_links_rec(
                (pack, shared, root, seed),
                target_ty,
                &tgt_key,
                false,
                (counter, nodes, graph),
            )?;
        }
    }
    Ok(())
}

fn effective_required_links(
    pack: &AdmittedPack,
    ty: &ObjectTypeDef,
) -> Vec<(String, String, Vec<Property>)> {
    let mut by_id: BTreeMap<String, (String, bool, Vec<Property>)> = BTreeMap::new();
    let chain = object_type_ancestors(pack, ty);
    for l in chain.iter().flat_map(|d| &d.links) {
        by_id
            .entry(l.id.as_str().to_owned())
            .and_modify(|e| {
                e.1 |= l.cardinality.required;
                for p in &l.properties {
                    if !e.2.iter().any(|x| x.id == p.id) {
                        e.2.push(p.clone());
                    }
                }
            })
            .or_insert_with(|| {
                (
                    l.target.as_str().to_owned(),
                    l.cardinality.required,
                    l.properties.clone(),
                )
            });
    }
    for l in object_type_interfaces(pack, &chain)
        .into_iter()
        .flat_map(|o| &o.links)
    {
        by_id
            .entry(l.id.as_str().to_owned())
            .and_modify(|e| e.1 |= l.cardinality.required)
            .or_insert_with(|| {
                (
                    l.target.as_str().to_owned(),
                    l.cardinality.required,
                    Vec::new(),
                )
            });
    }
    by_id
        .into_iter()
        .filter_map(|(id, (t, req, props))| req.then_some((id, t, props)))
        .collect()
}

fn positive_law_witness<'a>(
    pack: &'a AdmittedPack,
    ty_name: &str,
    seed: u64,
) -> Option<&'a JsonObject> {
    let ids: BTreeSet<&str> = pack
        .laws
        .iter()
        .filter(|l| l.subject == ty_name)
        .map(|l| l.id.as_str())
        .collect();
    if ids.is_empty() {
        return None;
    }
    let pos: Vec<_> = pack
        .law_examples
        .iter()
        .filter(|e| e.expected == Verdict::Holds && ids.contains(e.law_id.as_str()))
        .map(|e| &e.subject)
        .collect();
    let idx = usize::try_from(seed).unwrap_or(0).checked_rem(pos.len())?;
    pos.get(idx).copied()
}

fn witness_matches(
    value: &JsonValue,
    ty: &PropertyType,
    shared: &BTreeMap<&str, &PropertyTypeDef>,
) -> bool {
    if value.is_null() {
        return false;
    }
    match resolve_property_type_chain(ty, shared) {
        PropertyType::Boolean {} => matches!(value, JsonValue::Bool(_)),
        PropertyType::Integer { .. } => {
            matches!(value, JsonValue::Number(d) if d.to_string().parse::<i64>().is_ok())
        }
        PropertyType::Decimal { .. } => matches!(value, JsonValue::Number(_)),
        PropertyType::Text { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::Timestamp { .. } => {
            matches!(value, JsonValue::String(_))
        }
        PropertyType::Enum { values } => {
            matches!(value, JsonValue::String(s) if values.iter().any(|v| v.value == *s))
        }
        PropertyType::Record { .. } => matches!(value, JsonValue::Object(_)),
        PropertyType::JsonExt { .. } => true,
        PropertyType::DecimalBinding { .. } | PropertyType::Ref { .. } => false,
    }
}

/// Synthesizes a valid object instance for `object_type` with identity `key`.
#[must_use]
pub fn synthesize_object(
    pack: &AdmittedPack,
    ty: &ObjectTypeDef,
    key: &str,
    seed: u64,
) -> JsonObject {
    let shared = pack.shared_props();
    let initial: BTreeMap<&str, &str> = effective_lifecycles(pack, ty)
        .into_iter()
        .filter_map(|lc| Some((lc.property.as_str(), lc.initial.first()?.as_str())))
        .collect();
    let primary: BTreeSet<&str> = ty
        .identity
        .first()
        .map_or_default(|s| s.properties.iter().map(PropertyId::as_str).collect());
    let all_keys = identity_props(ty);
    let witness = positive_law_witness(pack, ty.name.as_str(), seed);
    let props = effective_properties(pack, ty);
    let mut values = JsonObject::new();
    for p in &props {
        if p.is_read_only() {
            continue;
        }
        let id = p.id.as_str();
        let val = if let Some(init) = initial.get(id) {
            JsonValue::String((*init).to_owned())
        } else if primary.contains(id) {
            JsonValue::String(key.to_owned())
        } else if !all_keys.contains(id)
            && let Some(wv) = witness.and_then(|w| w.get(id))
            && witness_matches(wv, p.property_type, &shared)
        {
            wv.clone()
        } else if let Some(def) = p
            .default
            .and_then(|d| json_default_to_runtime(d, p.property_type, &shared))
        {
            def
        } else {
            synth_value(p.property_type, id, &shared, key, seed, 0)
        };
        values.insert(id.to_owned(), val);
    }
    satisfy_invariants(pack, ty, &props, &initial, &all_keys, &mut values);
    values
}

fn search_bitmask(
    base: &JsonObject,
    names: &[&str],
    by_popcount: bool,
    mut apply: impl FnMut(&mut JsonObject, &str, bool),
    eval: &impl Fn(&JsonObject) -> GuardEval,
) -> Option<JsonObject> {
    let n = names.len().min(6);
    let combos = 1usize
        .checked_shl(u32::try_from(n).unwrap_or(0))
        .unwrap_or(1);
    let mut try_mask = |mask: usize| {
        let mut cand = base.clone();
        for (idx, &id) in names.iter().take(n).enumerate() {
            apply(&mut cand, id, (mask >> idx) & 1 == 1);
        }
        (eval(&cand) == GuardEval::True).then_some(cand)
    };
    if by_popcount {
        for count in 1..=n {
            for mask in 1..combos {
                if usize::try_from(mask.count_ones()).unwrap_or(usize::MAX) == count
                    && let Some(c) = try_mask(mask)
                {
                    return Some(c);
                }
            }
        }
        None
    } else {
        (0..combos).find_map(try_mask)
    }
}

fn satisfy_invariants(
    pack: &AdmittedPack,
    ty: &ObjectTypeDef,
    props: &[EffectiveProp<'_>],
    initial: &BTreeMap<&str, &str>,
    keys: &BTreeSet<&str>,
    values: &mut JsonObject,
) {
    let invariants = effective_invariants(pack, ty);
    if invariants.is_empty() {
        return;
    }
    let eval = prepare_guards(&invariants);
    if eval(values) == GuardEval::True {
        return;
    }
    let nulls: Vec<&str> = props
        .iter()
        .filter(|p| {
            p.constraints.nullable
                && !p.is_read_only()
                && !initial.contains_key(p.id.as_str())
                && !keys.contains(p.id.as_str())
        })
        .map(|p| p.id.as_str())
        .take(6)
        .collect();
    let apply = |cand: &mut JsonObject, id: &str, bit: bool| {
        if bit {
            cand.insert(id.to_owned(), JsonValue::Null);
        }
    };
    if let Some(found) = search_bitmask(values, &nulls, true, apply, &eval) {
        *values = found;
    }
}

/// Synthesizes an object that satisfies all declared `guards` for `lifecycle` when possible.
#[must_use]
pub fn synthesize_guard_satisfying(
    pack: &AdmittedPack,
    ty: &ObjectTypeDef,
    lc: &Lifecycle,
    guards: &[CoreProgram],
    key: &str,
    seed: u64,
) -> JsonObject {
    let mut base = synthesize_object(pack, ty, key, seed);
    if guards.is_empty() {
        return base;
    }
    let eval = prepare_guards(guards);
    if eval(&base) == GuardEval::True {
        return base;
    }
    apply_guard_heuristics(pack, &mut base, ty, lc, guards);
    if eval(&base) == GuardEval::True {
        return base;
    }
    let bools = non_lifecycle_bools(pack, ty, lc);
    let refs: Vec<&str> = bools.iter().map(String::as_str).collect();
    let apply = |cand: &mut JsonObject, id: &str, bit: bool| {
        cand.insert(id.to_owned(), JsonValue::Bool(bit));
    };
    search_bitmask(&base, &refs, false, apply, &eval).unwrap_or(base)
}

/// Attempts to produce a valuation at `source_state` where at least one guard cleanly evaluates to `False`.
#[must_use]
pub fn synthesize_guard_violating_at_state(
    pack: &AdmittedPack,
    ty: &ObjectTypeDef,
    lc: &Lifecycle,
    source_state: &str,
    guards: &[CoreProgram],
    key: &str,
    seed: u64,
) -> Option<(JsonObject, Option<(String, JsonValue)>)> {
    if guards.is_empty() {
        return None;
    }
    let shared = pack.shared_props();
    let eval = prepare_guards(guards);
    let mut base = synthesize_guard_satisfying(pack, ty, lc, guards, key, seed);
    base.insert(
        lc.property.as_str().to_owned(),
        JsonValue::String(source_state.into()),
    );
    if eval(&base) == GuardEval::False {
        return Some((base, None));
    }
    let lc_props = lifecycle_prop_names(pack, ty, lc);
    for p in effective_properties(pack, ty) {
        let id = p.id.as_str();
        if p.is_read_only() || lc_props.contains(id) {
            continue;
        }
        for val in violating_candidates(
            resolve_property_type_chain(p.property_type, &shared),
            base.get(id),
            id,
        ) {
            let mut cand = base.clone();
            cand.insert(id.to_owned(), val.clone());
            if eval(&cand) == GuardEval::False {
                return Some((cand, Some((id.to_owned(), val))));
            }
        }
    }
    let mut all_false = base;
    for id in non_lifecycle_bools(pack, ty, lc) {
        all_false.insert(id, JsonValue::Bool(false));
    }
    (eval(&all_false) == GuardEval::False).then_some((all_false, None))
}

fn violating_candidates(ty: &PropertyType, cur: Option<&JsonValue>, id: &str) -> Vec<JsonValue> {
    if matches!(ty, PropertyType::Boolean {}) {
        vec![JsonValue::Bool(!matches!(cur, Some(JsonValue::Bool(true))))]
    } else if matches!(ty, PropertyType::Integer { .. }) {
        vec![JsonValue::from(0_i64), JsonValue::from(-1_i64)]
    } else if let PropertyType::Decimal { scale, .. } = ty {
        [0, -1]
            .into_iter()
            .filter_map(|w| dec_val(w, scale.0, false))
            .collect()
    } else if matches!(ty, PropertyType::Text { .. }) {
        vec![
            JsonValue::String(String::new()),
            JsonValue::String(format!("mismatch-{id}")),
        ]
    } else if let PropertyType::Enum { values } = ty {
        values
            .iter()
            .filter(|v| cur.and_then(JsonValue::as_str) != Some(v.value.as_str()))
            .map(|v| JsonValue::String(v.value.clone()))
            .collect()
    } else {
        Vec::new()
    }
}

/// Picks a writable, non-lifecycle, non-key property and produces a distinct valid value.
#[must_use]
pub fn pick_non_lifecycle_mutation(
    pack: &AdmittedPack,
    ty: &ObjectTypeDef,
    current: &JsonObject,
    nonce: u64,
) -> Option<(String, JsonValue)> {
    let shared = pack.shared_props();
    let lc_props: BTreeSet<&str> = effective_lifecycles(pack, ty)
        .into_iter()
        .map(|lc| lc.property.as_str())
        .collect();
    let keys = identity_props(ty);
    for p in effective_properties(pack, ty) {
        let id = p.id.as_str();
        if p.is_read_only()
            || p.declared.is_some_and(|d| d.protected)
            || lc_props.contains(id)
            || keys.contains(id)
        {
            continue;
        }
        let resolved = resolve_property_type_chain(p.property_type, &shared);
        if let Some(v) = alternate_value(resolved, &shared, current.get(id), id, nonce)
            && current.get(id) != Some(&v)
        {
            return Some((id.to_owned(), v));
        }
    }
    None
}

/// Evaluate typed guards against the exact runtime row, preserving errors.
#[must_use]
pub fn evaluate_guards(guards: &[CoreProgram], values: &JsonObject) -> GuardEval {
    prepare_guards(guards)(values)
}

fn prepare_guards(guards: &[CoreProgram]) -> impl Fn(&JsonObject) -> GuardEval {
    let admitted: Result<Vec<_>, _> = guards.iter().map(lifecycle_guard::admit).collect();
    move |values| {
        let Ok(gs) = &admitted else {
            return GuardEval::Error(admitted.as_ref().err().cloned().unwrap_or_default());
        };
        for g in gs {
            let mut work = g.report().cost_bound;
            match lifecycle_guard::evaluate_admitted_runtime_row(g, values, &mut work) {
                Ok(true) => {}
                Ok(false) => return GuardEval::False,
                Err(error) => return GuardEval::Error(error),
            }
        }
        GuardEval::True
    }
}

/// Evaluates whether all `guards` cleanly return `true` on `values`.
#[must_use]
pub fn guards_hold(guards: &[CoreProgram], values: &JsonObject) -> bool {
    evaluate_guards(guards, values) == GuardEval::True
}

fn apply_guard_heuristics(
    pack: &AdmittedPack,
    values: &mut JsonObject,
    ty: &ObjectTypeDef,
    lc: &Lifecycle,
    guards: &[CoreProgram],
) {
    let shared = pack.shared_props();
    let lc_props = lifecycle_prop_names(pack, ty, lc);
    for p in effective_properties(pack, ty) {
        let id = p.id.as_str();
        if p.is_read_only() || lc_props.contains(id) {
            continue;
        }
        let val = match resolve_property_type_chain(p.property_type, &shared) {
            PropertyType::Boolean {} => Some(JsonValue::Bool(true)),
            PropertyType::Integer { .. } => Some(JsonValue::from(100_i64)),
            PropertyType::Decimal { scale, .. } => dec_val(100, scale.0, false),
            PropertyType::Text { .. }
                if matches!(values.get(id), None | Some(JsonValue::Null))
                    || matches!(values.get(id), Some(JsonValue::String(s)) if s.is_empty()) =>
            {
                Some(JsonValue::String(format!("nonempty-{id}")))
            }
            PropertyType::Text { .. }
            | PropertyType::Enum { .. }
            | PropertyType::Date {}
            | PropertyType::Duration {}
            | PropertyType::Timestamp { .. }
            | PropertyType::DecimalBinding { .. }
            | PropertyType::Record { .. }
            | PropertyType::JsonExt { .. }
            | PropertyType::Ref { .. } => None,
        };
        if let Some(v) = val {
            values.insert(id.into(), v);
        }
    }
    for guard in guards {
        use lifecycle_guard::Predicate as P;
        let mut todo: Vec<_> = lifecycle_guard::predicate(guard).into_iter().collect();
        while let Some(node) = todo.pop() {
            if let P::And(a, b) = node {
                todo.extend([*a, *b]);
            } else if let P::Eq(a, b) = node
                && let (P::Read(l), P::Read(r)) = (*a, *b)
                && l.alias == "self"
                && r.alias == "self"
                && l.hops.is_empty()
                && r.hops.is_empty()
                && !lc_props.contains(l.property.as_str())
                && !lc_props.contains(r.property.as_str())
                && let Some(v) = values.get(l.property.as_str()).cloned()
            {
                values.insert(r.property.as_str().to_owned(), v);
            }
        }
    }
}

fn lifecycle_prop_names<'a>(
    pack: &'a AdmittedPack,
    ty: &'a ObjectTypeDef,
    lc: &'a Lifecycle,
) -> BTreeSet<&'a str> {
    effective_lifecycles(pack, ty)
        .into_iter()
        .map(|l| l.property.as_str())
        .chain([lc.property.as_str()])
        .collect()
}

fn non_lifecycle_bools(pack: &AdmittedPack, ty: &ObjectTypeDef, lc: &Lifecycle) -> Vec<String> {
    let shared = pack.shared_props();
    effective_properties(pack, ty)
        .into_iter()
        .filter(|p| {
            !p.is_read_only()
                && p.id.as_str() != lc.property.as_str()
                && matches!(
                    resolve_property_type_chain(p.property_type, &shared),
                    PropertyType::Boolean {}
                )
        })
        .map(|p| p.id.as_str().to_owned())
        .collect()
}

fn json_default_to_runtime(
    raw: &IrJsonValue,
    ty: &PropertyType,
    shared: &BTreeMap<&str, &PropertyTypeDef>,
) -> Option<JsonValue> {
    match (resolve_property_type_chain(ty, shared), raw) {
        (PropertyType::Integer { .. } | PropertyType::Decimal { .. }, IrJsonValue::String(t)) => {
            Decimal::parse_wire(t).ok().map(JsonValue::Number)
        }
        (_, IrJsonValue::Bool(b)) => Some(JsonValue::Bool(*b)),
        (_, IrJsonValue::String(s)) => Some(JsonValue::String(s.clone())),
        (_, IrJsonValue::Number(n)) => Decimal::parse_wire(&n.to_string())
            .ok()
            .map(JsonValue::Number),
        (_, IrJsonValue::Null | IrJsonValue::Array(_) | IrJsonValue::Object(_)) => None,
    }
}

fn synth_record(
    members: &[norn_kernel::pack_mbt_support::RecordMember],
    shared: &BTreeMap<&str, &PropertyTypeDef>,
    key: &str,
    seed: u64,
    depth: usize,
) -> JsonValue {
    let map = members
        .iter()
        .map(|m| {
            (
                m.id.as_str().to_owned(),
                synth_value(&m.property_type, m.id.as_str(), shared, key, seed, depth),
            )
        })
        .collect();
    JsonValue::Object(map)
}

fn synth_value(
    ty: &PropertyType,
    id: &str,
    shared: &BTreeMap<&str, &PropertyTypeDef>,
    key: &str,
    seed: u64,
    depth: usize,
) -> JsonValue {
    let whole = i64::try_from(seed % 100).unwrap_or(0).saturating_add(10);
    let is_end = id.contains("end") || id.contains("to");
    match resolve_property_type_chain(ty, shared) {
        PropertyType::Text { .. } | PropertyType::Ref { .. } => {
            if let Some((_, val)) = TEXT_HINTS
                .iter()
                .find(|(pats, _)| pats.iter().any(|p| id.contains(p)))
            {
                JsonValue::String((*val).to_owned())
            } else if id.contains("sha256") {
                JsonValue::String("a".repeat(64))
            } else {
                JsonValue::String(format!("{id}-{key}-{seed}"))
            }
        }
        PropertyType::Integer { .. } => JsonValue::from(whole),
        PropertyType::Decimal { scale, .. } => {
            dec_val(whole, scale.0, true).unwrap_or_else(|| JsonValue::from(whole))
        }
        PropertyType::DecimalBinding { .. } => Decimal::parse_wire(&whole.to_string())
            .map_or_else(|_| JsonValue::from(whole), JsonValue::Number),
        PropertyType::Boolean {} => JsonValue::Bool(true),
        PropertyType::Enum { values } => JsonValue::String(
            values
                .first()
                .map_or_else(|| "default".into(), |v| v.value.clone()),
        ),
        PropertyType::Date {} => {
            JsonValue::String(if is_end { "2026-12-31" } else { "2026-01-15" }.into())
        }
        PropertyType::Duration {} => JsonValue::String("PT1H".into()),
        PropertyType::Timestamp { .. } => JsonValue::String(
            if is_end {
                "2026-12-31T12:00:00Z"
            } else {
                "2026-01-15T12:00:00Z"
            }
            .into(),
        ),
        PropertyType::Record { .. } if depth >= MAX_RECORD_SYNTH_DEPTH => {
            JsonValue::Object(JsonObject::new())
        }
        PropertyType::Record { members } => {
            synth_record(members, shared, key, seed, depth.saturating_add(1))
        }
        PropertyType::JsonExt { .. } => JsonValue::Object(JsonObject::new()),
    }
}

fn alternate_value(
    ty: &PropertyType,
    shared: &BTreeMap<&str, &PropertyTypeDef>,
    cur: Option<&JsonValue>,
    id: &str,
    nonce: u64,
) -> Option<JsonValue> {
    let whole = i64::try_from(nonce % 10_000)
        .unwrap_or(0)
        .saturating_add(101);
    match ty {
        PropertyType::Text { .. } | PropertyType::Ref { .. } => {
            Some(JsonValue::String(format!("mut-{id}-{nonce}")))
        }
        PropertyType::Integer { .. } => Some(JsonValue::from(whole)),
        PropertyType::Decimal { scale, .. } => dec_val(whole, scale.0, true),
        PropertyType::DecimalBinding { .. } => Decimal::parse_wire(&whole.to_string())
            .ok()
            .map(JsonValue::Number),
        PropertyType::Boolean {} => {
            Some(JsonValue::Bool(!matches!(cur, Some(JsonValue::Bool(true)))))
        }
        PropertyType::Enum { values } => values
            .iter()
            .find(|v| cur.and_then(JsonValue::as_str) != Some(v.value.as_str()))
            .map(|v| JsonValue::String(v.value.clone())),
        PropertyType::Date {} => Some(JsonValue::String("2026-06-20".into())),
        PropertyType::Duration {} => Some(JsonValue::String("PT2H".into())),
        PropertyType::Timestamp { .. } => Some(JsonValue::String("2026-06-20T15:30:00Z".into())),
        PropertyType::Record { members } => Some(synth_record(
            members,
            shared,
            "mut",
            nonce.saturating_add(7),
            0,
        )),
        PropertyType::JsonExt { .. } => Some(JsonValue::Object(JsonObject::from([(
            "nonce".into(),
            JsonValue::from(i64::try_from(nonce).unwrap_or(1)),
        )]))),
    }
}
