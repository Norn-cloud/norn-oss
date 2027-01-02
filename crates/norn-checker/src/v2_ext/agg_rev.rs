use std::collections::{BTreeMap, BTreeSet};

use norn_core::fuel::V2_RULE_FUEL;
use norn_core::{CoreEnv, Totality, admit_core};
use norn_ir::metric::DimensionPath;
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::core::{CoreProgram, Op, ReadPath, ReadSource};
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::{
    ActionReversal, DerivedAggregate, DerivedAggregateOp, ReversalOrder, ReversalSpec,
};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, LinkCardinality, Multiplicity, ObjectTypeDef, ObjectTypeName,
    Property, PropertyAdditivity, PropertyType, PropertyTypeDef, UnitRef,
};
use serde_json::Value;

use super::{EXT, SLOT, array, at, codes, payload_json};
use crate::Diagnostic;

const MAX_REF_DEPTH: usize = 16;

fn diag(
    artifact: &ArtifactEnvelope,
    path: String,
    code: &'static str,
    message: String,
) -> Diagnostic {
    Diagnostic::artifact_error(code, message, artifact, path)
}

fn ancestry<'a>(
    name: &ObjectTypeName,
    objects: &'a BTreeMap<ObjectTypeName, ObjectTypeDef>,
) -> Vec<&'a ObjectTypeDef> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut cur = Some(name);
    while let Some(next) = cur {
        if !seen.insert(next.clone()) {
            break;
        }
        let Some(def) = objects.get(next) else {
            break;
        };
        out.push(def);
        cur = def.extends.as_ref();
    }
    out
}

fn is_a(
    concrete: &ObjectTypeName,
    expected: &ObjectTypeName,
    objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
) -> bool {
    concrete == expected
        || ancestry(concrete, objects)
            .iter()
            .any(|def| &def.name == expected)
}

fn descendants(
    base: &ObjectTypeName,
    objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
) -> Vec<ObjectTypeName> {
    objects
        .keys()
        .filter(|candidate| is_a(candidate, base, objects))
        .cloned()
        .collect()
}

fn find_property<'a>(
    name: &ObjectTypeName,
    prop_id: &str,
    objects: &'a BTreeMap<ObjectTypeName, ObjectTypeDef>,
) -> Option<&'a Property> {
    ancestry(name, objects)
        .into_iter()
        .find_map(|def| def.properties.iter().find(|p| p.id.as_str() == prop_id))
}

fn find_link<'a>(
    name: &ObjectTypeName,
    link_id: &str,
    objects: &'a BTreeMap<ObjectTypeName, ObjectTypeDef>,
) -> Option<(&'a ObjectTypeName, LinkCardinality)> {
    ancestry(name, objects).into_iter().find_map(|def| {
        def.links
            .iter()
            .find(|l| l.id.as_str() == link_id)
            .map(|l| (&l.target, l.cardinality))
    })
}

fn object_markings(
    name: &ObjectTypeName,
    objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
) -> BTreeSet<String> {
    ancestry(name, objects)
        .into_iter()
        .flat_map(|def| def.markings.iter().map(|m| m.as_str().to_owned()))
        .collect()
}

fn lineage_object_markings(
    base: &ObjectTypeName,
    objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for desc in descendants(base, objects) {
        out.extend(object_markings(&desc, objects));
    }
    out
}

fn property_markings(
    name: &ObjectTypeName,
    prop_id: &str,
    objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
    prop_types: &BTreeMap<String, PropertyTypeDef>,
) -> BTreeSet<String> {
    let mut out = object_markings(name, objects);
    for def in ancestry(name, objects) {
        if let Some(prop) = def.properties.iter().find(|p| p.id.as_str() == prop_id) {
            out.extend(prop.markings.iter().map(|m| m.as_str().to_owned()));
            collect_ref_markings(&prop.property_type, prop_types, &mut out);
        }
    }
    out
}

fn lineage_property_markings(
    base: &ObjectTypeName,
    prop_id: &str,
    objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
    prop_types: &BTreeMap<String, PropertyTypeDef>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for desc in descendants(base, objects) {
        out.extend(property_markings(&desc, prop_id, objects, prop_types));
    }
    out
}

fn collect_ref_markings(
    ty: &PropertyType,
    prop_types: &BTreeMap<String, PropertyTypeDef>,
    out: &mut BTreeSet<String>,
) {
    let mut cur = ty;
    let mut seen = BTreeSet::new();
    while let PropertyType::Ref { name, .. } = cur {
        if seen.len() >= MAX_REF_DEPTH || !seen.insert(name.as_str().to_owned()) {
            break;
        }
        let Some(def) = prop_types.get(name.as_str()) else {
            break;
        };
        out.extend(def.markings.iter().map(|m| m.as_str().to_owned()));
        cur = &def.property_type;
    }
}

struct ResolvedPropType {
    terminal: PropertyType,
    additivity: PropertyAdditivity,
    nullable: bool,
    has_unit_source: bool,
}

fn resolve_property_type(
    prop: &Property,
    prop_types: &BTreeMap<String, PropertyTypeDef>,
) -> Option<ResolvedPropType> {
    let mut cur = prop.property_type.clone();
    let mut additivity = cur.additivity().clone();
    let mut nullable = prop.constraints.nullable;
    let mut has_unit_source = matches!(
        &cur,
        PropertyType::Ref { unit_source, .. } | PropertyType::Decimal { unit_source, .. }
            if !unit_source.is_empty()
    );
    let mut seen = BTreeSet::new();
    while let PropertyType::Ref { name, .. } = &cur {
        if seen.len() >= MAX_REF_DEPTH || !seen.insert(name.as_str().to_owned()) {
            return None;
        }
        let def = prop_types.get(name.as_str())?;
        if additivity.is_undeclared() {
            additivity = def.property_type.additivity().clone();
        }
        nullable |= def.constraints.nullable;
        if matches!(
            &def.property_type,
            PropertyType::Ref { unit_source, .. } | PropertyType::Decimal { unit_source, .. }
                if !unit_source.is_empty()
        ) {
            has_unit_source = true;
        }
        cur = def.property_type.clone();
    }
    Some(ResolvedPropType {
        terminal: cur,
        additivity,
        nullable,
        has_unit_source,
    })
}

struct NumericInfo {
    is_int: bool,
    scale: Option<u64>,
    additivity: PropertyAdditivity,
    nullable: bool,
    unit: Option<UnitRef>,
    per_unit: Option<UnitRef>,
    currency_source: Option<DimensionPath>,
    has_unit_source: bool,
}

fn numeric_info(
    prop: &Property,
    prop_types: &BTreeMap<String, PropertyTypeDef>,
) -> Option<NumericInfo> {
    let resolved = resolve_property_type(prop, prop_types)?;
    match resolved.terminal {
        PropertyType::Integer { .. } => Some(NumericInfo {
            is_int: true,
            scale: None,
            additivity: resolved.additivity,
            nullable: resolved.nullable,
            unit: None,
            per_unit: None,
            currency_source: None,
            has_unit_source: false,
        }),
        PropertyType::Decimal {
            scale,
            unit,
            currency_source,
            per_unit,
            ..
        } => Some(NumericInfo {
            is_int: false,
            scale: Some(scale.0),
            additivity: resolved.additivity,
            nullable: resolved.nullable,
            unit,
            per_unit,
            currency_source,
            has_unit_source: resolved.has_unit_source,
        }),
        PropertyType::Text { .. }
        | PropertyType::Boolean {}
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::Enum { .. }
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::Ref { .. }
        | PropertyType::DecimalBinding { .. } => None,
    }
}

fn read_type_matches_property(
    read_ty: &CoreType,
    prop: &Property,
    prop_types: &BTreeMap<String, PropertyTypeDef>,
) -> bool {
    if prop.computed.is_some() {
        return false;
    }
    let Some(resolved) = resolve_property_type(prop, prop_types) else {
        return false;
    };
    let inner = match (resolved.nullable, read_ty) {
        (true, CoreType::Option { inner }) => inner.as_ref(),
        (false, CoreType::Option { .. }) | (true, _) => return false,
        (false, other) => other,
    };
    match (&resolved.terminal, inner) {
        (PropertyType::Boolean {}, CoreType::Bool)
        | (PropertyType::Date {}, CoreType::Date)
        | (PropertyType::Timestamp { .. }, CoreType::Instant)
        | (PropertyType::Duration {}, CoreType::Duration)
        | (PropertyType::Record { .. }, CoreType::Record { .. })
        | (PropertyType::JsonExt { .. }, CoreType::JsonExt | CoreType::List { .. }) => true,
        (PropertyType::Integer { .. }, CoreType::Int(range)) => {
            let min_ok = prop
                .constraints
                .min
                .as_ref()
                .and_then(|v| v.as_str().parse::<i64>().ok())
                .is_some_and(|lo| range.lo <= lo);
            let max_ok = prop
                .constraints
                .max
                .as_ref()
                .and_then(|v| v.as_str().parse::<i64>().ok())
                .is_some_and(|hi| range.hi >= hi);
            let unbounded_ok = (prop.constraints.min.is_none() && range.lo == i64::MIN) || min_ok;
            let unbounded_hi_ok =
                (prop.constraints.max.is_none() && range.hi == i64::MAX) || max_ok;
            unbounded_ok && unbounded_hi_ok
        }
        (PropertyType::Text { .. }, CoreType::Text { max_bytes }) => {
            prop.constraints
                .max_length
                .is_some_and(|max_len| u64::from(*max_bytes) >= max_len.0.saturating_mul(4))
                || (prop.constraints.max_length.is_none() && *max_bytes == u32::MAX)
        }
        (PropertyType::Text { .. }, CoreType::Currency) => true,
        (
            PropertyType::Decimal {
                scale, unit: None, ..
            },
            CoreType::Decimal(dec),
        ) => {
            if u64::from(dec.scale) != scale.0 {
                return false;
            }
            let min_ok = prop
                .constraints
                .min
                .as_ref()
                .and_then(|v| norn_core::Dec::parse(v.as_str()))
                .zip(norn_core::Dec::parse(dec.lo.as_str()))
                .is_some_and(|(prop_min, read_lo)| {
                    norn_core::persisted::rescale(prop_min, dec.scale)
                        .zip(norn_core::persisted::rescale(read_lo, dec.scale))
                        .is_some_and(|(pm, rl)| rl.mantissa() <= pm.mantissa())
                });
            let max_ok = prop
                .constraints
                .max
                .as_ref()
                .and_then(|v| norn_core::Dec::parse(v.as_str()))
                .zip(norn_core::Dec::parse(dec.hi.as_str()))
                .is_some_and(|(prop_max, read_hi)| {
                    norn_core::persisted::rescale(prop_max, dec.scale)
                        .zip(norn_core::persisted::rescale(read_hi, dec.scale))
                        .is_some_and(|(pm, rh)| rh.mantissa() >= pm.mantissa())
                });
            min_ok && max_ok
        }
        (
            PropertyType::Decimal {
                scale,
                unit: Some(_),
                ..
            },
            CoreType::Quantity(qty),
        ) => {
            if u64::from(qty.amount.scale) != scale.0 {
                return false;
            }
            let min_ok = prop
                .constraints
                .min
                .as_ref()
                .and_then(|v| norn_core::Dec::parse(v.as_str()))
                .zip(norn_core::Dec::parse(qty.amount.lo.as_str()))
                .is_some_and(|(prop_min, read_lo)| {
                    norn_core::persisted::rescale(prop_min, qty.amount.scale)
                        .zip(norn_core::persisted::rescale(read_lo, qty.amount.scale))
                        .is_some_and(|(pm, rl)| rl.mantissa() <= pm.mantissa())
                });
            let max_ok = prop
                .constraints
                .max
                .as_ref()
                .and_then(|v| norn_core::Dec::parse(v.as_str()))
                .zip(norn_core::Dec::parse(qty.amount.hi.as_str()))
                .is_some_and(|(prop_max, read_hi)| {
                    norn_core::persisted::rescale(prop_max, qty.amount.scale)
                        .zip(norn_core::persisted::rescale(read_hi, qty.amount.scale))
                        .is_some_and(|(pm, rh)| rh.mantissa() >= pm.mantissa())
                });
            min_ok && max_ok
        }
        (PropertyType::Enum { values }, CoreType::Enum { values: read_vals }) => {
            values.iter().all(|v| read_vals.contains(&v.value))
        }
        _ => false,
    }
}

fn validate_local_bool_program(
    program: &CoreProgram,
    child_type: &ObjectTypeName,
    objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
    prop_types: &BTreeMap<String, PropertyTypeDef>,
    derived_fields: &BTreeSet<(ObjectTypeName, String)>,
) -> Result<BTreeSet<String>, String> {
    if !program.params.is_empty() {
        return Err("derived aggregate predicate cannot take parameters".to_owned());
    }
    let mut aliases = BTreeMap::new();
    let mut prop_names = BTreeSet::new();
    let mut first_err: Option<String> = None;

    program.each_let(&mut |binding| {
        if first_err.is_some() {
            return;
        }
        let path: &ReadPath = match &binding.op {
            Op::Read { path } | Op::Exists { path } => path,
            Op::ReadSetting { .. } => {
                first_err = Some("derived aggregate predicate cannot read settings".to_owned());
                return;
            }
            _ => return,
        };
        if !path.hops.is_empty() {
            first_err =
                Some("derived aggregate predicate must read direct child fields only".to_owned());
            return;
        }
        aliases.insert(path.alias.clone(), ReadSource::Snapshot);
        let prop_name = path.property.as_str().to_owned();
        let Some(prop) = find_property(child_type, &prop_name, objects) else {
            first_err = Some(format!(
                "derived aggregate predicate reads unknown property `{prop_name}` on {}",
                child_type.as_str()
            ));
            return;
        };
        if ancestry(child_type, objects)
            .iter()
            .any(|def| derived_fields.contains(&(def.name.clone(), prop_name.clone())))
        {
            first_err = Some(format!(
                "derived aggregate predicate cannot read another derived aggregate `{prop_name}`"
            ));
            return;
        }
        if matches!(&binding.op, Op::Read { .. })
            && !read_type_matches_property(&binding.ty, prop, prop_types)
        {
            first_err = Some(format!(
                "derived aggregate predicate read type for `{prop_name}` does not match schema on {}",
                child_type.as_str()
            ));
            return;
        }
        prop_names.insert(prop_name);
    });

    if let Some(err) = first_err {
        return Err(err);
    }
    if aliases.len() > 1 {
        return Err("derived aggregate predicate must use a single row alias".to_owned());
    }
    let env = CoreEnv {
        aliases,
        budget: V2_RULE_FUEL,
    };
    let admitted = admit_core(program.clone(), &env)
        .map_err(|err| format!("derived aggregate predicate invalid: {err}"))?;
    if !admitted.settings().is_empty() {
        return Err("derived aggregate predicate cannot read settings".to_owned());
    }
    if !matches!(admitted.totality(), Totality::Total) {
        return Err("derived aggregate predicate must be total and within fuel budget".to_owned());
    }
    if !matches!(admitted.range(), norn_core::Abs::Bool) {
        return Err("derived aggregate predicate must return bool".to_owned());
    }
    Ok(prop_names)
}

fn has_cycle(edges: &BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>) -> Option<ObjectTypeName> {
    fn visit(
        node: &ObjectTypeName,
        edges: &BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
        visiting: &mut BTreeSet<ObjectTypeName>,
        visited: &mut BTreeSet<ObjectTypeName>,
    ) -> bool {
        if !visiting.insert(node.clone()) {
            return true;
        }
        if let Some(nexts) = edges.get(node) {
            for next in nexts {
                if !visited.contains(next) && visit(next, edges, visiting, visited) {
                    return true;
                }
            }
        }
        visiting.remove(node);
        visited.insert(node.clone());
        false
    }
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    for node in edges.keys() {
        if !visited.contains(node) && visit(node, edges, &mut visiting, &mut visited) {
            return Some(node.clone());
        }
    }
    None
}

fn currency_paths_compatible(
    agg: &DerivedAggregate,
    child_cs: Option<&DimensionPath>,
    parent_cs: Option<&DimensionPath>,
) -> bool {
    match (child_cs, parent_cs) {
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
        (Some(child), Some(parent)) => {
            let mut expected_links = Vec::with_capacity(parent.links.len().saturating_add(1));
            expected_links.push(agg.via.clone());
            expected_links.extend(parent.links.iter().cloned());
            child.links == expected_links && child.property == parent.property
        }
    }
}

pub(super) fn check_with_candidates(
    candidates: &[(&ArtifactEnvelope, Value)],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let mut declared: Vec<(&ArtifactEnvelope, Value)> =
        Vec::with_capacity(base.len().saturating_add(candidates.len()));
    for artifact in base {
        declared.push((artifact, payload_json(artifact)));
    }
    let candidate_start = declared.len();
    declared.extend(candidates.iter().map(|(a, p)| (*a, p.clone())));
    check_declared(&declared, candidate_start)
}

pub(super) fn check_declared(
    declared: &[(&ArtifactEnvelope, Value)],
    candidate_start: usize,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut objects: BTreeMap<ObjectTypeName, ObjectTypeDef> = BTreeMap::new();
    let mut object_artifacts: BTreeMap<ObjectTypeName, &ArtifactEnvelope> = BTreeMap::new();
    let mut candidate_objects: BTreeSet<ObjectTypeName> = BTreeSet::new();
    let mut prop_types: BTreeMap<String, PropertyTypeDef> = BTreeMap::new();
    let mut ledgers: BTreeMap<String, (ObjectTypeName, String)> = BTreeMap::new();
    let mut all_aggs: Vec<(&ArtifactEnvelope, usize, DerivedAggregate)> = Vec::new();
    let mut all_revs: Vec<(&ArtifactEnvelope, ReversalSpec)> = Vec::new();

    for (idx, (artifact, payload)) in declared.iter().enumerate() {
        let is_candidate = idx >= candidate_start;
        if artifact.kind() == ArtifactKind::Entity {
            for pt_val in array(at(payload, "/propertyTypes")) {
                if let Ok(def) = serde_json::from_value::<PropertyTypeDef>(pt_val.clone()) {
                    prop_types.insert(def.name.as_str().to_owned(), def);
                }
            }
            let ext = at(payload, EXT);
            for ledger in array(at(ext, "/ledgers")) {
                if let (Some(id), Some(obj), Some(prop)) = (
                    ledger.get("id").and_then(Value::as_str),
                    ledger.get("objectType").and_then(Value::as_str),
                    ledger.get("property").and_then(Value::as_str),
                ) {
                    ledgers.insert(
                        id.to_owned(),
                        (ObjectTypeName(obj.to_owned()), prop.to_owned()),
                    );
                }
            }
            let obj_val = at(payload, "/objectType");
            let Ok(def) = serde_json::from_value::<ObjectTypeDef>(obj_val.clone()) else {
                continue;
            };
            let obj_name = def.name.clone();
            if is_candidate {
                candidate_objects.insert(obj_name.clone());
            }
            object_artifacts.insert(obj_name.clone(), artifact);
            objects.insert(obj_name.clone(), def);

            let aggs_val = at(ext, "/derivedAggregates");
            if !aggs_val.is_null() {
                match serde_json::from_value::<Vec<DerivedAggregate>>(aggs_val.clone()) {
                    Ok(parsed) => {
                        for (pos, agg) in parsed.into_iter().enumerate() {
                            if is_candidate && agg.parent != obj_name {
                                out.push(diag(
                                    artifact,
                                    format!("{SLOT}/derivedAggregates/{pos}/parent"),
                                    codes::CORE_ADMIT,
                                    format!(
                                        "derivedAggregate parent {} does not match declaring object {}",
                                        agg.parent.as_str(),
                                        obj_name.as_str()
                                    ),
                                ));
                            }
                            all_aggs.push((artifact, pos, agg));
                        }
                    }
                    Err(err) => {
                        if is_candidate {
                            out.push(diag(
                                artifact,
                                format!("{SLOT}/derivedAggregates"),
                                codes::CORE_ADMIT,
                                format!("invalid derivedAggregates declaration: {err}"),
                            ));
                        }
                    }
                }
            }
            let rev_val = at(ext, "/reversal");
            if !rev_val.is_null() {
                match serde_json::from_value::<ReversalSpec>(rev_val.clone()) {
                    Ok(spec) => {
                        if is_candidate && spec.event != obj_name {
                            out.push(diag(
                                artifact,
                                format!("{SLOT}/reversal/event"),
                                codes::CORE_ADMIT,
                                format!(
                                    "reversal event {} does not match declaring object {}",
                                    spec.event.as_str(),
                                    obj_name.as_str()
                                ),
                            ));
                        }
                        all_revs.push((artifact, spec));
                    }
                    Err(err) => {
                        if is_candidate {
                            out.push(diag(
                                artifact,
                                format!("{SLOT}/reversal"),
                                codes::CORE_ADMIT,
                                format!("invalid reversal declaration: {err}"),
                            ));
                        }
                    }
                }
            }
        }
    }

    let mut derived_fields: BTreeSet<(ObjectTypeName, String)> = BTreeSet::new();
    let mut sealed_fields: BTreeSet<(ObjectTypeName, String)> = BTreeSet::new();
    let mut sealed_links: BTreeSet<(ObjectTypeName, String)> = BTreeSet::new();
    let mut kernel_active_types: BTreeSet<ObjectTypeName> = BTreeSet::new();
    let mut dep_edges: BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>> = BTreeMap::new();

    for (artifact, pos, agg) in &all_aggs {
        let key = (agg.parent.clone(), agg.property.as_str().to_owned());
        if !derived_fields.insert(key.clone()) {
            out.push(diag(
                artifact,
                format!("{SLOT}/derivedAggregates/{pos}"),
                codes::CORE_ADMIT,
                format!(
                    "duplicate derived aggregate on {}.{}",
                    agg.parent.as_str(),
                    agg.property.as_str()
                ),
            ));
        }
        sealed_fields.insert(key);
        for d in descendants(&agg.parent, &objects) {
            kernel_active_types.insert(d);
        }
        for d in descendants(&agg.from, &objects) {
            kernel_active_types.insert(d);
        }
        dep_edges
            .entry(agg.from.clone())
            .or_default()
            .insert(agg.parent.clone());
    }

    let mut revision_fields: BTreeSet<(ObjectTypeName, String)> = BTreeSet::new();
    for (_, spec) in &all_revs {
        sealed_fields.insert((
            spec.event.clone(),
            spec.reversed_property.as_str().to_owned(),
        ));
        sealed_fields.insert((
            spec.event.clone(),
            spec.is_reversal_property.as_str().to_owned(),
        ));
        sealed_links.insert((spec.event.clone(), spec.link.as_str().to_owned()));
        for d in descendants(&spec.event, &objects) {
            kernel_active_types.insert(d);
        }
        if let Some(chain) = &spec.chain {
            sealed_links.insert((spec.event.clone(), chain.previous_link.as_str().to_owned()));
            sealed_links.insert((chain.parent.clone(), chain.latest_link.as_str().to_owned()));
            sealed_fields.insert((
                chain.parent.clone(),
                chain.revision_property.as_str().to_owned(),
            ));
            for d in descendants(&chain.parent, &objects) {
                revision_fields.insert((d.clone(), chain.revision_property.as_str().to_owned()));
                kernel_active_types.insert(d);
            }
        }
    }

    if let Some(cyclic) = has_cycle(&dep_edges)
        && let Some((artifact, pos, _)) = all_aggs
            .iter()
            .find(|(_, _, a)| a.parent == cyclic || a.from == cyclic)
    {
        out.push(diag(
            artifact,
            format!("{SLOT}/derivedAggregates/{pos}"),
            codes::CORE_ADMIT,
            format!(
                "derived aggregate dependency graph contains a cycle involving {}",
                cyclic.as_str()
            ),
        ));
    }

    for (artifact, pos, agg) in &all_aggs {
        let path = format!("{SLOT}/derivedAggregates/{pos}");
        let parent_is_cand = candidate_objects.contains(&agg.parent);
        let child_descs = descendants(&agg.from, &objects);
        let parent_descs = descendants(&agg.parent, &objects);
        let touching_cand = if parent_is_cand {
            Some(*artifact)
        } else {
            child_descs
                .iter()
                .chain(parent_descs.iter())
                .find(|d| candidate_objects.contains(*d))
                .and_then(|d| object_artifacts.get(d).copied())
        };
        let Some(report_artifact) = touching_cand else {
            continue;
        };

        if !objects.contains_key(&agg.from)
            || (parent_is_cand && !candidate_objects.contains(&agg.from))
        {
            out.push(diag(
                report_artifact,
                format!("{path}/from"),
                codes::CORE_ADMIT,
                format!(
                    "derived aggregate child {} must be declared in the same artifact set",
                    agg.from.as_str()
                ),
            ));
            continue;
        }
        let Some(parent_prop) = find_property(&agg.parent, agg.property.as_str(), &objects) else {
            out.push(diag(
                report_artifact,
                format!("{path}/property"),
                codes::CORE_ADMIT,
                format!(
                    "derived aggregate property `{}` does not exist on {}",
                    agg.property.as_str(),
                    agg.parent.as_str()
                ),
            ));
            continue;
        };
        if parent_prop.computed.is_some() {
            out.push(diag(
                report_artifact,
                format!("{path}/property"),
                codes::CORE_ADMIT,
                "derived aggregate property cannot also be a computed property".to_owned(),
            ));
            continue;
        }
        if parent_descs
            .iter()
            .any(|d| revision_fields.contains(&(d.clone(), agg.property.as_str().to_owned())))
            || ancestry(&agg.parent, &objects).iter().any(|def| {
                revision_fields.contains(&(def.name.clone(), agg.property.as_str().to_owned()))
            })
        {
            out.push(diag(
                report_artifact,
                format!("{path}/property"),
                codes::CORE_ADMIT,
                format!(
                    "derived aggregate target property `{}` on {} cannot also serve as a reversal chain revision property",
                    agg.property.as_str(),
                    agg.parent.as_str()
                ),
            ));
            continue;
        }
        let Some(parent_num) = numeric_info(parent_prop, &prop_types) else {
            out.push(diag(
                report_artifact,
                format!("{path}/property"),
                codes::CORE_ADMIT,
                "derived aggregate property must be integer or decimal".to_owned(),
            ));
            continue;
        };
        if parent_num.nullable {
            out.push(diag(
                report_artifact,
                format!("{path}/property"),
                codes::CORE_ADMIT,
                "derived aggregate property cannot be nullable".to_owned(),
            ));
        }
        let Some((target_ty, card)) = find_link(&agg.from, agg.via.as_str(), &objects) else {
            out.push(diag(
                report_artifact,
                format!("{path}/via"),
                codes::CORE_ADMIT,
                format!(
                    "derived aggregate link `{}` does not exist on {}",
                    agg.via.as_str(),
                    agg.from.as_str()
                ),
            ));
            continue;
        };
        if card.to != Multiplicity::One || !is_a(target_ty, &agg.parent, &objects) {
            out.push(diag(
                report_artifact,
                format!("{path}/via"),
                codes::CORE_ADMIT,
                format!(
                    "derived aggregate link `{}` on {} must target {} (or a subtype) with to=one cardinality",
                    agg.via.as_str(),
                    agg.from.as_str(),
                    agg.parent.as_str()
                ),
            ));
        }

        let mut required_markings = lineage_object_markings(&agg.from, &objects);
        if let Some(filter) = &agg.filter {
            match validate_local_bool_program(
                filter,
                &agg.from,
                &objects,
                &prop_types,
                &derived_fields,
            ) {
                Ok(props) => {
                    for prop in props {
                        required_markings.extend(lineage_property_markings(
                            &agg.from,
                            &prop,
                            &objects,
                            &prop_types,
                        ));
                    }
                }
                Err(msg) => out.push(diag(
                    report_artifact,
                    format!("{path}/filter"),
                    codes::CORE_ADMIT,
                    msg,
                )),
            }
        }
        match &agg.op {
            DerivedAggregateOp::Count {} => {
                if !parent_num.is_int {
                    out.push(diag(
                        report_artifact,
                        format!("{path}/property"),
                        codes::CORE_ADMIT,
                        "derivedCount target property must be integer".to_owned(),
                    ));
                }
            }
            DerivedAggregateOp::Sum { field, negate_when } => {
                if ancestry(&agg.from, &objects).iter().any(|def| {
                    derived_fields.contains(&(def.name.clone(), field.as_str().to_owned()))
                }) {
                    out.push(diag(
                        report_artifact,
                        format!("{path}/op/field"),
                        codes::CORE_ADMIT,
                        "derivedSum cannot sum another derived aggregate".to_owned(),
                    ));
                }
                match find_property(&agg.from, field.as_str(), &objects) {
                    None => out.push(diag(
                        report_artifact,
                        format!("{path}/op/field"),
                        codes::CORE_ADMIT,
                        format!(
                            "derivedSum field `{}` does not exist on {}",
                            field.as_str(),
                            agg.from.as_str()
                        ),
                    )),
                    Some(child_prop) => {
                        if child_prop.computed.is_some() {
                            out.push(diag(
                                report_artifact,
                                format!("{path}/op/field"),
                                codes::CORE_ADMIT,
                                format!(
                                    "derivedSum field `{}` on {} cannot be a computed property",
                                    field.as_str(),
                                    agg.from.as_str()
                                ),
                            ));
                        }
                        required_markings.extend(lineage_property_markings(
                            &agg.from,
                            field.as_str(),
                            &objects,
                            &prop_types,
                        ));
                        match numeric_info(child_prop, &prop_types) {
                            None => out.push(diag(
                                report_artifact,
                                format!("{path}/op/field"),
                                codes::CORE_ADMIT,
                                "derivedSum field must be integer or decimal".to_owned(),
                            )),
                            Some(child_num) => {
                                if child_num.nullable {
                                    out.push(diag(
                                        report_artifact,
                                        format!("{path}/op/field"),
                                        codes::CORE_ADMIT,
                                        "derivedSum field must be non-nullable".to_owned(),
                                    ));
                                }
                                let additivity_ok = match &child_num.additivity {
                                    PropertyAdditivity::Additive {} => true,
                                    PropertyAdditivity::Undeclared {} => {
                                        child_num.currency_source.is_none()
                                    }
                                    PropertyAdditivity::SemiAdditive {}
                                    | PropertyAdditivity::NonAdditive {}
                                    | PropertyAdditivity::Ratio { .. } => false,
                                };
                                if !additivity_ok {
                                    out.push(diag(
                                        report_artifact,
                                        format!("{path}/op/field"),
                                        codes::CORE_ADMIT,
                                        "derivedSum requires an additive child property (currency-bearing decimals must declare additivity: additive)".to_owned(),
                                    ));
                                }
                                if child_num.is_int != parent_num.is_int
                                    || child_num.scale != parent_num.scale
                                {
                                    out.push(diag(
                                        report_artifact,
                                        format!("{path}/op/field"),
                                        codes::CORE_ADMIT,
                                        "derivedSum target property must match child field numeric kind and exact scale".to_owned(),
                                    ));
                                }
                                if child_num.unit != parent_num.unit
                                    || child_num.per_unit != parent_num.per_unit
                                    || child_num.has_unit_source
                                    || parent_num.has_unit_source
                                {
                                    out.push(diag(
                                        report_artifact,
                                        format!("{path}/property"),
                                        codes::CORE_ADMIT,
                                        "derivedSum target and child properties must have matching static units and no dynamic unitSource".to_owned(),
                                    ));
                                }
                                if !currency_paths_compatible(
                                    agg,
                                    child_num.currency_source.as_ref(),
                                    parent_num.currency_source.as_ref(),
                                ) {
                                    out.push(diag(
                                        report_artifact,
                                        format!("{path}/property"),
                                        codes::CORE_ADMIT,
                                        "derivedSum over currency-bearing decimals requires matching currencySource on parent and child".to_owned(),
                                    ));
                                }
                            }
                        }
                    }
                }
                if let Some(negate) = negate_when {
                    match validate_local_bool_program(
                        negate,
                        &agg.from,
                        &objects,
                        &prop_types,
                        &derived_fields,
                    ) {
                        Ok(props) => {
                            for prop in props {
                                required_markings.extend(lineage_property_markings(
                                    &agg.from,
                                    &prop,
                                    &objects,
                                    &prop_types,
                                ));
                            }
                        }
                        Err(msg) => out.push(diag(
                            report_artifact,
                            format!("{path}/op/negateWhen"),
                            codes::CORE_ADMIT,
                            msg,
                        )),
                    }
                }
            }
        }

        let parent_marks =
            property_markings(&agg.parent, agg.property.as_str(), &objects, &prop_types);
        let missing: Vec<String> = required_markings
            .difference(&parent_marks)
            .cloned()
            .collect();
        if !missing.is_empty() {
            out.push(diag(
                report_artifact,
                format!("{path}/property"),
                codes::IFC_FLOW,
                format!(
                    "derived aggregate {}.{} is missing child markings: {}",
                    agg.parent.as_str(),
                    agg.property.as_str(),
                    missing.join(", ")
                ),
            ));
        }
    }

    for (artifact, spec) in &all_revs {
        let event_is_cand = candidate_objects.contains(&spec.event);
        let event_descs = descendants(&spec.event, &objects);
        let chain_parent_descs = spec
            .chain
            .as_ref()
            .map(|c| descendants(&c.parent, &objects))
            .unwrap_or_default();
        let touching_cand = if event_is_cand {
            Some(*artifact)
        } else {
            event_descs
                .iter()
                .chain(chain_parent_descs.iter())
                .find(|d| candidate_objects.contains(*d))
                .and_then(|d| object_artifacts.get(d).copied())
        };
        let Some(report_artifact) = touching_cand else {
            continue;
        };

        let path = format!("{SLOT}/reversal");
        if spec.reversed_property == spec.is_reversal_property {
            out.push(diag(
                report_artifact,
                path.clone(),
                codes::CORE_ADMIT,
                "reversal reversedProperty and isReversalProperty must be distinct".to_owned(),
            ));
        }
        let event_marks = lineage_object_markings(&spec.event, &objects);
        for prop_id in [
            spec.reversed_property.as_str(),
            spec.is_reversal_property.as_str(),
        ] {
            let valid = find_property(&spec.event, prop_id, &objects)
                .is_some_and(|p| matches!(p.property_type, PropertyType::Boolean {}));
            if !valid {
                out.push(diag(
                    report_artifact,
                    path.clone(),
                    codes::CORE_ADMIT,
                    format!(
                        "reversal property `{prop_id}` must be a boolean property on {}",
                        spec.event.as_str()
                    ),
                ));
            } else {
                let prop_marks = property_markings(&spec.event, prop_id, &objects, &prop_types);
                let missing: Vec<String> = event_marks.difference(&prop_marks).cloned().collect();
                if !missing.is_empty() {
                    out.push(diag(
                        report_artifact,
                        path.clone(),
                        codes::IFC_FLOW,
                        format!(
                            "reversal property {}.{} is missing event lineage markings: {}",
                            spec.event.as_str(),
                            prop_id,
                            missing.join(", ")
                        ),
                    ));
                }
            }
        }
        let valid_link =
            find_link(&spec.event, spec.link.as_str(), &objects).is_some_and(|(target, card)| {
                target == &spec.event
                    && card.to == Multiplicity::One
                    && card.from == Multiplicity::One
                    && !card.required
            });
        if !valid_link {
            out.push(diag(
                report_artifact,
                format!("{path}/link"),
                codes::CORE_ADMIT,
                format!(
                    "reversal link `{}` on {} must be an optional one-to-one self-link",
                    spec.link.as_str(),
                    spec.event.as_str()
                ),
            ));
        }
        match (spec.order, &spec.chain) {
            (ReversalOrder::Any, Some(_)) => out.push(diag(
                report_artifact,
                format!("{path}/chain"),
                codes::CORE_ADMIT,
                "reversal chain is only valid when order is latest_first".to_owned(),
            )),
            (ReversalOrder::LatestFirst, None) => out.push(diag(
                report_artifact,
                format!("{path}/chain"),
                codes::CORE_ADMIT,
                "latest_first reversal requires a chain specification".to_owned(),
            )),
            (ReversalOrder::Any, None) => {}
            (ReversalOrder::LatestFirst, Some(chain)) => {
                if !objects.contains_key(&chain.parent)
                    || (event_is_cand && !candidate_objects.contains(&chain.parent))
                {
                    out.push(diag(
                        report_artifact,
                        format!("{path}/chain/parent"),
                        codes::CORE_ADMIT,
                        format!(
                            "latest_first reversal parent {} must be declared in the same artifact set",
                            chain.parent.as_str()
                        ),
                    ));
                }
                let ok_parent = find_link(&spec.event, chain.parent_link.as_str(), &objects)
                    .is_some_and(|(t, c)| {
                        is_a(t, &chain.parent, &objects) && c.to == Multiplicity::One
                    });
                if !ok_parent {
                    out.push(diag(
                        report_artifact,
                        format!("{path}/chain/parentLink"),
                        codes::CORE_ADMIT,
                        "latest_first parentLink must target the parent (or a subtype) with to=one cardinality".to_owned(),
                    ));
                }
                let ok_prev = find_link(&spec.event, chain.previous_link.as_str(), &objects)
                    .is_some_and(|(t, c)| {
                        t == &spec.event && c.to == Multiplicity::One && !c.required
                    });
                if !ok_prev {
                    out.push(diag(
                        report_artifact,
                        format!("{path}/chain/previousLink"),
                        codes::CORE_ADMIT,
                        "latest_first previousLink must be an optional self-link with to=one cardinality".to_owned(),
                    ));
                }
                let ok_latest = find_link(&chain.parent, chain.latest_link.as_str(), &objects)
                    .is_some_and(|(t, c)| {
                        t == &spec.event && c.to == Multiplicity::One && !c.required
                    });
                if !ok_latest {
                    out.push(diag(
                        report_artifact,
                        format!("{path}/chain/latestLink"),
                        codes::CORE_ADMIT,
                        "latest_first latestLink on parent must be an optional link to the event with to=one cardinality".to_owned(),
                    ));
                }
                let ok_rev =
                    find_property(&chain.parent, chain.revision_property.as_str(), &objects)
                        .is_some_and(|p| matches!(p.property_type, PropertyType::Integer { .. }));
                if !ok_rev {
                    out.push(diag(
                        report_artifact,
                        format!("{path}/chain/revisionProperty"),
                        codes::CORE_ADMIT,
                        "latest_first revisionProperty on parent must be an integer property"
                            .to_owned(),
                    ));
                } else {
                    let rev_marks = property_markings(
                        &chain.parent,
                        chain.revision_property.as_str(),
                        &objects,
                        &prop_types,
                    );
                    let missing: Vec<String> =
                        event_marks.difference(&rev_marks).cloned().collect();
                    if !missing.is_empty() {
                        out.push(diag(
                            report_artifact,
                            format!("{path}/chain/revisionProperty"),
                            codes::IFC_FLOW,
                            format!(
                                "reversal revision property {}.{} is missing event lineage markings: {}",
                                chain.parent.as_str(),
                                chain.revision_property.as_str(),
                                missing.join(", ")
                            ),
                        ));
                    }
                }
            }
        }
    }

    for (idx, (artifact, payload)) in declared.iter().enumerate() {
        if artifact.kind() != ArtifactKind::Entity {
            continue;
        }
        let is_cand = idx >= candidate_start;
        let ext = at(payload, EXT);
        if let Some(rows_map) = at(ext, "/object/ownedRows").as_object() {
            for (coll, row_spec) in rows_map {
                let Some(child_name) = row_spec
                    .get("childType")
                    .or_else(|| row_spec.get("child"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                let child_ty = ObjectTypeName(child_name.to_owned());
                if kernel_active_types.contains(&child_ty)
                    && (is_cand || candidate_objects.contains(&child_ty))
                {
                    let report_artifact = if is_cand {
                        *artifact
                    } else {
                        object_artifacts
                            .get(&child_ty)
                            .copied()
                            .unwrap_or(*artifact)
                    };
                    out.push(diag(
                        report_artifact,
                        format!("{SLOT}/object/ownedRows/{coll}"),
                        codes::CORE_ADMIT,
                        format!(
                            "ownedRows child {} cannot participate in derived aggregates or reversal",
                            child_ty.as_str()
                        ),
                    ));
                }
            }
        }
    }

    let rev_by_event: BTreeMap<ObjectTypeName, &ReversalSpec> =
        all_revs.iter().map(|(_, s)| (s.event.clone(), s)).collect();

    for (idx, (artifact, payload)) in declared.iter().enumerate() {
        if artifact.kind() != ArtifactKind::Action {
            continue;
        }
        let is_cand = idx >= candidate_start;
        let action = at(payload, &format!("{EXT}/action"));
        if action.is_null() {
            continue;
        }
        let Ok(contract) =
            serde_json::from_value::<ActionContractV2>(at(action, "/contract").clone())
        else {
            continue;
        };
        let bindings: BTreeMap<&str, (&ObjectTypeName, BindingMode)> = contract
            .bindings
            .iter()
            .map(|b| (b.name.as_str(), (&b.object_type, b.mode)))
            .collect();

        let touches_kernel_type = contract
            .bindings
            .iter()
            .any(|b| kernel_active_types.contains(&b.object_type))
            || !at(action, "/reverses").is_null();

        let touches_candidate_kernel = contract.bindings.iter().any(|b| {
            kernel_active_types.contains(&b.object_type)
                && candidate_objects.contains(&b.object_type)
        }) || array(at(action, "/ownedRows")).iter().any(|owned| {
            owned
                .get("childType")
                .and_then(Value::as_str)
                .is_some_and(|c| {
                    let ty = ObjectTypeName(c.to_owned());
                    kernel_active_types.contains(&ty) && candidate_objects.contains(&ty)
                })
        });
        if !is_cand && !touches_candidate_kernel {
            continue;
        }

        if touches_kernel_type {
            if !array(at(action, "/confidentialOutcome")).is_empty() {
                out.push(diag(
                    artifact,
                    format!("{SLOT}/action/confidentialOutcome"),
                    codes::IFC_FLOW,
                    "confidentialOutcome cannot be used on actions touching derived aggregates or reversible events".to_owned(),
                ));
            }
            let db = at(action, "/decisionBasis");
            let is_count_basis = !db.is_null()
                && serde_json::from_value::<norn_ir::v2::decision::DecisionBasis>(db.clone())
                    .is_ok_and(|basis| basis.is_count());
            if is_count_basis {
                out.push(diag(
                    artifact,
                    format!("{SLOT}/action/decisionBasis"),
                    codes::CORE_ADMIT,
                    "count decisionBasis cannot be used on actions touching derived aggregates or reversible events".to_owned(),
                ));
            }
        }

        let is_sealed_field = |ty: &ObjectTypeName, prop: &str| {
            ancestry(ty, &objects)
                .iter()
                .any(|def| sealed_fields.contains(&(def.name.clone(), prop.to_owned())))
        };
        let is_sealed_link = |ty: &ObjectTypeName, link: &str| {
            ancestry(ty, &objects)
                .iter()
                .any(|def| sealed_links.contains(&(def.name.clone(), link.to_owned())))
        };

        for (w_idx, write) in array(at(action, "/writes")).iter().enumerate() {
            let Some(binding) = write.get("binding").and_then(Value::as_str) else {
                continue;
            };
            let Some(prop) = write.get("property").and_then(Value::as_str) else {
                continue;
            };
            let Some((ty, _)) = bindings.get(binding) else {
                continue;
            };
            if is_sealed_field(ty, prop) {
                out.push(diag(
                    artifact,
                    format!("{SLOT}/action/writes/{w_idx}"),
                    codes::CORE_ADMIT,
                    format!(
                        "action cannot directly write kernel-managed property `{prop}` on {}",
                        ty.as_str()
                    ),
                ));
            }
        }

        for (l_idx, lw) in array(at(action, "/linkWrites")).iter().enumerate() {
            let Some(binding) = lw
                .get("alias")
                .or_else(|| lw.get("binding"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let Some(link) = lw.get("link").and_then(Value::as_str) else {
                continue;
            };
            let Some((ty, _)) = bindings.get(binding) else {
                continue;
            };
            if is_sealed_link(ty, link) {
                out.push(diag(
                    artifact,
                    format!("{SLOT}/action/linkWrites/{l_idx}"),
                    codes::CORE_ADMIT,
                    format!(
                        "action cannot directly write kernel-managed link `{link}` on {}",
                        ty.as_str()
                    ),
                ));
            }
        }

        let receipt = at(action, "/acceptReceipt");
        if !receipt.is_null() {
            let binding_name = receipt.get("binding").and_then(Value::as_str);
            let target_ty = binding_name
                .and_then(|name| bindings.get(name).map(|(ty, _)| *ty))
                .or_else(|| {
                    contract
                        .bindings
                        .iter()
                        .find(|b| b.mode == BindingMode::Consume)
                        .or_else(|| {
                            contract
                                .bindings
                                .iter()
                                .find(|b| b.mode == BindingMode::Pin)
                        })
                        .map(|b| &b.object_type)
                });
            if let Some(ty) = target_ty {
                if let Some(digest_prop) = receipt.get("digestProperty").and_then(Value::as_str)
                    && is_sealed_field(ty, digest_prop)
                {
                    out.push(diag(
                        artifact,
                        format!("{SLOT}/action/acceptReceipt/digestProperty"),
                        codes::CORE_ADMIT,
                        format!(
                            "acceptReceipt cannot write kernel-managed property `{digest_prop}` on {}",
                            ty.as_str()
                        ),
                    ));
                }
                if let Some(res_map) = receipt.get("resultBindings").and_then(Value::as_object) {
                    for prop_val in res_map.values() {
                        if let Some(prop) = prop_val.as_str()
                            && is_sealed_field(ty, prop)
                        {
                            out.push(diag(
                                artifact,
                                format!("{SLOT}/action/acceptReceipt/resultBindings"),
                                codes::CORE_ADMIT,
                                format!(
                                    "acceptReceipt cannot write kernel-managed property `{prop}` on {}",
                                    ty.as_str()
                                ),
                            ));
                        }
                    }
                }
            }
        }

        for (t_idx, transfer) in array(at(action, "/transfers")).iter().enumerate() {
            let ledger_prop = transfer
                .get("ledger")
                .and_then(Value::as_str)
                .and_then(|id| ledgers.get(id));
            let explicit_prop = transfer.get("property").and_then(Value::as_str);
            for side in ["from", "to"] {
                let Some(b_name) = transfer.get(side).and_then(Value::as_str) else {
                    continue;
                };
                let Some((ty, _)) = bindings.get(b_name) else {
                    continue;
                };
                if let Some(prop) = explicit_prop.or_else(|| ledger_prop.map(|(_, p)| p.as_str()))
                    && is_sealed_field(ty, prop)
                {
                    out.push(diag(
                        artifact,
                        format!("{SLOT}/action/transfers/{t_idx}"),
                        codes::CORE_ADMIT,
                        format!(
                            "transfer cannot mutate kernel-managed property `{prop}` on {}",
                            ty.as_str()
                        ),
                    ));
                }
            }
        }

        for (r_idx, owned) in array(at(action, "/ownedRows")).iter().enumerate() {
            if let Some(child_name) = owned.get("childType").and_then(Value::as_str) {
                let child_ty = ObjectTypeName(child_name.to_owned());
                if kernel_active_types.contains(&child_ty) {
                    out.push(diag(
                        artifact,
                        format!("{SLOT}/action/ownedRows/{r_idx}"),
                        codes::CORE_ADMIT,
                        format!(
                            "ownedRows write cannot target {} participating in derived aggregates or reversal",
                            child_ty.as_str()
                        ),
                    ));
                }
            }
        }

        let reverses_val = at(action, "/reverses");
        if !reverses_val.is_null() {
            match serde_json::from_value::<ActionReversal>(reverses_val.clone()) {
                Err(err) => out.push(diag(
                    artifact,
                    format!("{SLOT}/action/reverses"),
                    codes::CORE_ADMIT,
                    format!("invalid action reverses declaration: {err}"),
                )),
                Ok(rev) => {
                    let target = bindings.get(rev.target.as_str());
                    let produced = bindings.get(rev.produced.as_str());
                    match (target, produced) {
                        (
                            Some((t_ty, BindingMode::Pin)),
                            Some((p_ty, BindingMode::Produce)),
                        ) => {
                            let target_spec = ancestry(t_ty, &objects)
                                .into_iter()
                                .find_map(|def| rev_by_event.get(&def.name).copied());
                            match target_spec {
                                None => out.push(diag(
                                    artifact,
                                    format!("{SLOT}/action/reverses/target"),
                                    codes::CORE_ADMIT,
                                    format!(
                                        "reverses target binding `{}` has type {} which does not declare reversible",
                                        rev.target,
                                        t_ty.as_str()
                                    ),
                                )),
                                Some(spec) => {
                                    if !is_a(p_ty, &spec.event, &objects) {
                                        out.push(diag(
                                            artifact,
                                            format!("{SLOT}/action/reverses/produced"),
                                            codes::CORE_ADMIT,
                                            format!(
                                                "reverses produced binding `{}` must be a {}",
                                                rev.produced,
                                                spec.event.as_str()
                                            ),
                                        ));
                                    }
                                    if let Some(chain) = &spec.chain {
                                        let has_parent_binding = contract
                                            .bindings
                                            .iter()
                                            .any(|b| is_a(&b.object_type, &chain.parent, &objects));
                                        if !has_parent_binding {
                                            out.push(diag(
                                                artifact,
                                                format!("{SLOT}/action/reverses"),
                                                codes::CORE_ADMIT,
                                                format!(
                                                    "latest_first reversal action must bind parent {}",
                                                    chain.parent.as_str()
                                                ),
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        _ => out.push(diag(
                            artifact,
                            format!("{SLOT}/action/reverses"),
                            codes::CORE_ADMIT,
                            "action reverses must name a pinned target binding and a produced binding".to_owned(),
                        )),
                    }
                }
            }
        }
    }

    out
}
