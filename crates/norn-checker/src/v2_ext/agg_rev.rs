use std::collections::{BTreeMap, BTreeSet};

use norn_core::fuel::V2_RULE_FUEL;
use norn_core::{CoreEnv, Totality, admit_core};
use norn_ir::metric::DimensionPath;
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::core::{CoreProgram, Op, ReadPath, ReadSource};
use norn_ir::v2::decision::DecisionBasis;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::{
    ActionReversal, DerivedAggregate, DerivedAggregateOp, ReversalChainSpec, ReversalOrder,
    ReversalSpec,
};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, LinkCardinality, Multiplicity, ObjectTypeDef, ObjectTypeName,
    Property, PropertyAdditivity, PropertyType, PropertyTypeDef, UnitRef,
};
use serde_json::Value;

use super::{EXT, SLOT, array, at, codes, payload_json};
use crate::Diagnostic;

const MAX_REF_DEPTH: usize = 16;

fn escape_pointer_segment(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}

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

fn decimal_bounds_cover(prop: &Property, scale: u64, read_scale: u8, lo: &str, hi: &str) -> bool {
    if u64::from(read_scale) != scale {
        return false;
    }
    let min_ok = prop
        .constraints
        .min
        .as_ref()
        .and_then(|v| norn_core::Dec::parse(v.as_str()))
        .zip(norn_core::Dec::parse(lo))
        .is_some_and(|(prop_min, read_lo)| {
            norn_core::persisted::rescale(prop_min, read_scale)
                .zip(norn_core::persisted::rescale(read_lo, read_scale))
                .is_some_and(|(pm, rl)| rl.mantissa() <= pm.mantissa())
        });
    let max_ok = prop
        .constraints
        .max
        .as_ref()
        .and_then(|v| norn_core::Dec::parse(v.as_str()))
        .zip(norn_core::Dec::parse(hi))
        .is_some_and(|(prop_max, read_hi)| {
            norn_core::persisted::rescale(prop_max, read_scale)
                .zip(norn_core::persisted::rescale(read_hi, read_scale))
                .is_some_and(|(pm, rh)| rh.mantissa() >= pm.mantissa())
        });
    min_ok && max_ok
}

fn declared_text_max_bytes(ty: Option<&CoreType>) -> Option<u32> {
    let ty = ty?;
    let inner = if let CoreType::Option { inner } = ty {
        inner.as_ref()
    } else {
        ty
    };
    if let CoreType::Text { max_bytes } = inner {
        Some(*max_bytes)
    } else {
        None
    }
}

fn read_type_matches_property(
    read_ty: &CoreType,
    prop: &Property,
    prop_types: &BTreeMap<String, PropertyTypeDef>,
    declared_v2_ty: Option<&CoreType>,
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
        | (PropertyType::JsonExt { .. }, CoreType::JsonExt | CoreType::List { .. })
        | (PropertyType::Text { .. }, CoreType::Currency) => true,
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
            if let Some(declared) = declared_text_max_bytes(declared_v2_ty) {
                *max_bytes >= declared
            } else {
                prop.constraints
                    .max_length
                    .is_some_and(|max_len| u64::from(*max_bytes) >= max_len.0.saturating_mul(4))
                    || (prop.constraints.max_length.is_none() && *max_bytes == u32::MAX)
            }
        }
        (
            PropertyType::Decimal {
                scale, unit: None, ..
            },
            CoreType::Decimal(dec),
        ) => decimal_bounds_cover(prop, scale.0, dec.scale, dec.lo.as_str(), dec.hi.as_str()),
        (
            PropertyType::Decimal {
                scale,
                unit: Some(_),
                ..
            },
            CoreType::Quantity(qty),
        ) => decimal_bounds_cover(
            prop,
            scale.0,
            qty.amount.scale,
            qty.amount.lo.as_str(),
            qty.amount.hi.as_str(),
        ),
        (PropertyType::Enum { values }, CoreType::Enum { values: read_vals }) => {
            values.iter().all(|v| read_vals.contains(&v.value))
        }
        (PropertyType::Enum { values }, CoreType::Currency) => {
            !values.is_empty()
                && values
                    .iter()
                    .all(|v| norn_ir::ISO_4217.contains(&v.value.as_str()))
        }
        _ => false,
    }
}

fn local_read_path(op: &Op) -> Result<Option<&ReadPath>, &'static str> {
    match op {
        Op::Read { path } | Op::Exists { path } => Ok(Some(path)),
        Op::ReadSetting { .. } => Err("derived aggregate predicate cannot read settings"),
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::ScaledBinary { .. }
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
        | Op::Tally { .. }
        | Op::ListQuery { .. }
        | Op::If { .. }
        | Op::Fold { .. }
        | Op::AgreeBy { .. }
        | Op::Match { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::ListConcat { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. } => Ok(None),
    }
}

fn validate_local_bool_program(
    program: &CoreProgram,
    child_type: &ObjectTypeName,
    objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
    prop_types: &BTreeMap<String, PropertyTypeDef>,
    v2_field_types: &BTreeMap<(ObjectTypeName, String), CoreType>,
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
        let path = match local_read_path(&binding.op) {
            Ok(Some(path)) => path,
            Ok(None) => return,
            Err(msg) => {
                first_err = Some(msg.to_owned());
                return;
            }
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
            || descendants(child_type, objects)
                .into_iter()
                .any(|desc| derived_fields.contains(&(desc, prop_name.clone())))
        {
            first_err = Some(format!(
                "derived aggregate predicate cannot read another derived aggregate `{prop_name}`"
            ));
            return;
        }
        let declared_v2_ty = ancestry(child_type, objects)
            .into_iter()
            .find_map(|def| v2_field_types.get(&(def.name.clone(), prop_name.clone())));
        if matches!(&binding.op, Op::Read { .. })
            && !read_type_matches_property(&binding.ty, prop, prop_types, declared_v2_ty)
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

fn find_cycle(
    edges: &BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
) -> Option<BTreeSet<ObjectTypeName>> {
    fn visit(
        node: &ObjectTypeName,
        edges: &BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
        stack: &mut Vec<ObjectTypeName>,
        visiting: &mut BTreeSet<ObjectTypeName>,
        visited: &mut BTreeSet<ObjectTypeName>,
    ) -> Option<BTreeSet<ObjectTypeName>> {
        if !visiting.insert(node.clone()) {
            let pos = stack.iter().position(|n| n == node).unwrap_or(0);
            return Some(stack.iter().skip(pos).cloned().collect());
        }
        stack.push(node.clone());
        if let Some(nexts) = edges.get(node) {
            for next in nexts {
                if !visited.contains(next)
                    && let Some(cycle) = visit(next, edges, stack, visiting, visited)
                {
                    return Some(cycle);
                }
            }
        }
        stack.pop();
        visiting.remove(node);
        visited.insert(node.clone());
        None
    }
    let mut stack = Vec::new();
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    for node in edges.keys() {
        if !visited.contains(node)
            && let Some(cycle) = visit(node, edges, &mut stack, &mut visiting, &mut visited)
        {
            return Some(cycle);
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

struct CheckIndex<'a> {
    objects: BTreeMap<ObjectTypeName, ObjectTypeDef>,
    object_artifacts: BTreeMap<ObjectTypeName, &'a ArtifactEnvelope>,
    candidate_objects: BTreeSet<ObjectTypeName>,
    interface_extends: BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
    v2_implements: BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
    prop_types: BTreeMap<String, PropertyTypeDef>,
    v2_field_types: BTreeMap<(ObjectTypeName, String), CoreType>,
    ledgers: BTreeMap<String, (ObjectTypeName, String)>,
    all_aggs: Vec<(&'a ArtifactEnvelope, bool, usize, DerivedAggregate)>,
    all_revs: Vec<(&'a ArtifactEnvelope, bool, ReversalSpec)>,
    derived_fields: BTreeSet<(ObjectTypeName, String)>,
    rev_events: BTreeSet<ObjectTypeName>,
    revision_fields: BTreeSet<(ObjectTypeName, String)>,
    sealed_fields: BTreeSet<(ObjectTypeName, String)>,
    sealed_field_supertypes: BTreeSet<(ObjectTypeName, String)>,
    sealed_links: BTreeSet<(ObjectTypeName, String)>,
    sealed_link_supertypes: BTreeSet<(ObjectTypeName, String)>,
    kernel_active_types: BTreeSet<ObjectTypeName>,
    kernel_active_supertypes: BTreeSet<ObjectTypeName>,
    candidate_kernel_reach: BTreeSet<ObjectTypeName>,
}

impl<'a> CheckIndex<'a> {
    fn build(
        declared: &[(&'a ArtifactEnvelope, Value)],
        candidate_start: usize,
        out: &mut Vec<Diagnostic>,
    ) -> Self {
        let mut idx = Self {
            objects: BTreeMap::new(),
            object_artifacts: BTreeMap::new(),
            candidate_objects: BTreeSet::new(),
            interface_extends: BTreeMap::new(),
            v2_implements: BTreeMap::new(),
            prop_types: BTreeMap::new(),
            v2_field_types: BTreeMap::new(),
            ledgers: BTreeMap::new(),
            all_aggs: Vec::new(),
            all_revs: Vec::new(),
            derived_fields: BTreeSet::new(),
            rev_events: BTreeSet::new(),
            revision_fields: BTreeSet::new(),
            sealed_fields: BTreeSet::new(),
            sealed_field_supertypes: BTreeSet::new(),
            sealed_links: BTreeSet::new(),
            sealed_link_supertypes: BTreeSet::new(),
            kernel_active_types: BTreeSet::new(),
            kernel_active_supertypes: BTreeSet::new(),
            candidate_kernel_reach: BTreeSet::new(),
        };
        idx.collect_entities(declared, candidate_start, out);
        idx.index_specs(out);
        idx
    }

    fn collect_entities(
        &mut self,
        declared: &[(&'a ArtifactEnvelope, Value)],
        candidate_start: usize,
        out: &mut Vec<Diagnostic>,
    ) {
        for (idx, (artifact, payload)) in declared.iter().enumerate() {
            if artifact.kind() != ArtifactKind::Entity {
                continue;
            }
            let is_candidate = idx >= candidate_start;
            if let Some(iface_name) = at(payload, "/interface/name").as_str() {
                let parents = self
                    .interface_extends
                    .entry(ObjectTypeName(iface_name.to_owned()))
                    .or_default();
                for parent in array(at(payload, "/interface/extends")) {
                    if let Some(parent_name) = parent.as_str() {
                        parents.insert(ObjectTypeName(parent_name.to_owned()));
                    }
                }
            }
            for pt_val in array(at(payload, "/propertyTypes")) {
                if let Ok(def) = serde_json::from_value::<PropertyTypeDef>(pt_val.clone()) {
                    self.prop_types.insert(def.name.as_str().to_owned(), def);
                }
            }
            let ext = at(payload, EXT);
            for ledger in array(at(ext, "/ledgers")) {
                if let (Some(id), Some(obj), Some(prop)) = (
                    ledger.get("id").and_then(Value::as_str),
                    ledger.get("objectType").and_then(Value::as_str),
                    ledger.get("property").and_then(Value::as_str),
                ) {
                    self.ledgers.insert(
                        id.to_owned(),
                        (ObjectTypeName(obj.to_owned()), prop.to_owned()),
                    );
                }
            }
            let Ok(def) =
                serde_json::from_value::<ObjectTypeDef>(at(payload, "/objectType").clone())
            else {
                continue;
            };
            let obj_name = def.name.clone();
            if is_candidate {
                self.candidate_objects.insert(obj_name.clone());
            }
            self.object_artifacts.insert(obj_name.clone(), artifact);
            self.objects.insert(obj_name.clone(), def);
            for iface in array(at(ext, "/object/implements")) {
                if let Some(iface_name) = iface.as_str() {
                    self.v2_implements
                        .entry(obj_name.clone())
                        .or_default()
                        .insert(ObjectTypeName(iface_name.to_owned()));
                }
            }
            if let Some(props) = at(ext, "/object/properties").as_object() {
                for (prop_id, prop_val) in props {
                    if let Some(ty_val) = prop_val.get("type")
                        && let Ok(core_ty) = serde_json::from_value::<CoreType>(ty_val.clone())
                    {
                        self.v2_field_types
                            .insert((obj_name.clone(), prop_id.clone()), core_ty);
                    }
                }
            }
            self.collect_entity_specs(artifact, ext, &obj_name, is_candidate, out);
        }
    }

    fn collect_entity_specs(
        &mut self,
        artifact: &'a ArtifactEnvelope,
        ext: &Value,
        obj_name: &ObjectTypeName,
        is_candidate: bool,
        out: &mut Vec<Diagnostic>,
    ) {
        let aggs_val = at(ext, "/derivedAggregates");
        if !aggs_val.is_null() {
            match serde_json::from_value::<Vec<DerivedAggregate>>(aggs_val.clone()) {
                Ok(parsed) => {
                    for (pos, agg) in parsed.into_iter().enumerate() {
                        if is_candidate && &agg.parent != obj_name {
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
                        self.all_aggs.push((artifact, is_candidate, pos, agg));
                    }
                }
                Err(err) if is_candidate => out.push(diag(
                    artifact,
                    format!("{SLOT}/derivedAggregates"),
                    codes::CORE_ADMIT,
                    format!("invalid derivedAggregates declaration: {err}"),
                )),
                Err(_) => {}
            }
        }
        let rev_val = at(ext, "/reversal");
        if !rev_val.is_null() {
            match serde_json::from_value::<ReversalSpec>(rev_val.clone()) {
                Ok(spec) => {
                    if is_candidate && &spec.event != obj_name {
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
                    self.all_revs.push((artifact, is_candidate, spec));
                }
                Err(err) if is_candidate => out.push(diag(
                    artifact,
                    format!("{SLOT}/reversal"),
                    codes::CORE_ADMIT,
                    format!("invalid reversal declaration: {err}"),
                )),
                Err(_) => {}
            }
        }
    }

    fn supertypes_of(&self, ty: &ObjectTypeName) -> BTreeSet<ObjectTypeName> {
        let mut out = BTreeSet::new();
        let mut pending_ifaces = Vec::new();
        for (idx, def) in ancestry(ty, &self.objects).into_iter().enumerate() {
            if idx > 0 {
                out.insert(def.name.clone());
            }
            for iface in &def.implements {
                pending_ifaces.push(ObjectTypeName(iface.as_str().to_owned()));
            }
            if let Some(extra) = self.v2_implements.get(&def.name) {
                pending_ifaces.extend(extra.iter().cloned());
            }
        }
        while let Some(iface) = pending_ifaces.pop() {
            if out.insert(iface.clone())
                && let Some(parents) = self.interface_extends.get(&iface)
            {
                pending_ifaces.extend(parents.iter().cloned());
            }
        }
        out
    }

    fn index_specs(&mut self, out: &mut Vec<Diagnostic>) {
        let mut dep_edges: BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>> = BTreeMap::new();
        for (_, _, _, agg) in &self.all_aggs {
            let key = (agg.parent.clone(), agg.property.as_str().to_owned());
            self.derived_fields.insert(key.clone());
            self.sealed_fields.insert(key);
            let mut parent_descs = descendants(&agg.parent, &self.objects);
            if !parent_descs.contains(&agg.parent) {
                parent_descs.push(agg.parent.clone());
            }
            let mut child_descs = descendants(&agg.from, &self.objects);
            if !child_descs.contains(&agg.from) {
                child_descs.push(agg.from.clone());
            }
            for d in &parent_descs {
                self.kernel_active_types.insert(d.clone());
            }
            for d in &child_descs {
                self.kernel_active_types.insert(d.clone());
                let entry = dep_edges.entry(d.clone()).or_default();
                entry.extend(parent_descs.iter().cloned());
            }
        }
        for (_, _, spec) in &self.all_revs {
            self.rev_events.insert(spec.event.clone());
            self.sealed_fields.insert((
                spec.event.clone(),
                spec.reversed_property.as_str().to_owned(),
            ));
            self.sealed_fields.insert((
                spec.event.clone(),
                spec.is_reversal_property.as_str().to_owned(),
            ));
            self.sealed_links
                .insert((spec.event.clone(), spec.link.as_str().to_owned()));
            self.kernel_active_types.insert(spec.event.clone());
            for d in descendants(&spec.event, &self.objects) {
                self.kernel_active_types.insert(d);
            }
            if let Some(chain) = &spec.chain {
                self.sealed_links
                    .insert((spec.event.clone(), chain.previous_link.as_str().to_owned()));
                self.sealed_links
                    .insert((chain.parent.clone(), chain.latest_link.as_str().to_owned()));
                self.sealed_fields.insert((
                    chain.parent.clone(),
                    chain.revision_property.as_str().to_owned(),
                ));
                self.revision_fields.insert((
                    chain.parent.clone(),
                    chain.revision_property.as_str().to_owned(),
                ));
                self.kernel_active_types.insert(chain.parent.clone());
                for d in descendants(&chain.parent, &self.objects) {
                    self.revision_fields
                        .insert((d.clone(), chain.revision_property.as_str().to_owned()));
                    self.kernel_active_types.insert(d);
                }
            }
        }
        self.index_supertypes_and_reach();
        self.check_dep_cycles(&dep_edges, out);
    }

    fn agg_in_cycle(&self, agg: &DerivedAggregate, cycle: &BTreeSet<ObjectTypeName>) -> bool {
        let from_hit = cycle.contains(&agg.from)
            || descendants(&agg.from, &self.objects)
                .iter()
                .any(|d| cycle.contains(d));
        let parent_hit = cycle.contains(&agg.parent)
            || descendants(&agg.parent, &self.objects)
                .iter()
                .any(|d| cycle.contains(d));
        from_hit && parent_hit
    }

    fn check_dep_cycles(
        &self,
        dep_edges: &BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
        out: &mut Vec<Diagnostic>,
    ) {
        if let Some(cycle) = find_cycle(dep_edges)
            && let Some((artifact, _, pos, agg)) = self
                .all_aggs
                .iter()
                .find(|(_, is_cand, _, a)| *is_cand && self.agg_in_cycle(a, &cycle))
                .or_else(|| {
                    self.all_aggs
                        .iter()
                        .find(|(_, _, _, a)| self.agg_in_cycle(a, &cycle))
                })
        {
            let named = cycle
                .iter()
                .find(|c| is_a(c, &agg.parent, &self.objects) || is_a(c, &agg.from, &self.objects))
                .or_else(|| cycle.iter().next())
                .map_or(agg.parent.as_str(), ObjectTypeName::as_str);
            out.push(diag(
                artifact,
                format!("{SLOT}/derivedAggregates/{pos}"),
                codes::CORE_ADMIT,
                format!("derived aggregate dependency graph contains a cycle involving {named}"),
            ));
        }
    }

    fn index_supertypes_and_reach(&mut self) {
        let active: Vec<ObjectTypeName> = self.kernel_active_types.iter().cloned().collect();
        for ty in &active {
            for sup in self.supertypes_of(ty) {
                if !self.kernel_active_types.contains(&sup) {
                    self.kernel_active_supertypes.insert(sup);
                }
            }
        }
        let sealed_fields: Vec<(ObjectTypeName, String)> =
            self.sealed_fields.iter().cloned().collect();
        for (owner, prop) in sealed_fields {
            let descs = descendants(&owner, &self.objects);
            for ty in std::iter::once(&owner).chain(&descs) {
                for sup in self.supertypes_of(ty) {
                    self.sealed_field_supertypes.insert((sup, prop.clone()));
                }
            }
        }
        let sealed_links: Vec<(ObjectTypeName, String)> =
            self.sealed_links.iter().cloned().collect();
        for (owner, link) in sealed_links {
            let descs = descendants(&owner, &self.objects);
            for ty in std::iter::once(&owner).chain(&descs) {
                for sup in self.supertypes_of(ty) {
                    self.sealed_link_supertypes.insert((sup, link.clone()));
                }
            }
        }
        let mut seeds: BTreeSet<ObjectTypeName> = self
            .kernel_active_types
            .iter()
            .filter(|ty| self.candidate_objects.contains(*ty))
            .cloned()
            .collect();
        for (_, is_cand, _, agg) in &self.all_aggs {
            if *is_cand {
                seeds.insert(agg.parent.clone());
                seeds.insert(agg.from.clone());
                seeds.extend(descendants(&agg.parent, &self.objects));
                seeds.extend(descendants(&agg.from, &self.objects));
            }
        }
        for (_, is_cand, spec) in &self.all_revs {
            if *is_cand {
                seeds.insert(spec.event.clone());
                seeds.extend(descendants(&spec.event, &self.objects));
                if let Some(chain) = &spec.chain {
                    seeds.insert(chain.parent.clone());
                    seeds.extend(descendants(&chain.parent, &self.objects));
                }
            }
        }
        for seed in seeds {
            self.candidate_kernel_reach.insert(seed.clone());
            self.candidate_kernel_reach
                .extend(descendants(&seed, &self.objects));
            self.candidate_kernel_reach
                .extend(self.supertypes_of(&seed));
        }
    }

    fn may_match_kernel_active(&self, ty: &ObjectTypeName) -> bool {
        self.kernel_active_types.contains(ty) || self.kernel_active_supertypes.contains(ty)
    }

    fn candidate_artifact_for_type(&self, ty: &ObjectTypeName) -> Option<&'a ArtifactEnvelope> {
        if self.candidate_objects.contains(ty)
            && let Some(artifact) = self.object_artifacts.get(ty).copied()
        {
            return Some(artifact);
        }
        self.kernel_active_types
            .iter()
            .find(|active| {
                self.candidate_objects.contains(*active)
                    && (is_a(active, ty, &self.objects) || self.supertypes_of(active).contains(ty))
            })
            .and_then(|active| self.object_artifacts.get(active).copied())
            .or_else(|| {
                self.all_aggs
                    .iter()
                    .find_map(|(artifact, is_cand, _, agg)| {
                        (*is_cand
                            && (is_a(ty, &agg.parent, &self.objects)
                                || is_a(&agg.parent, ty, &self.objects)
                                || is_a(ty, &agg.from, &self.objects)
                                || is_a(&agg.from, ty, &self.objects)
                                || self.supertypes_of(&agg.parent).contains(ty)
                                || self.supertypes_of(&agg.from).contains(ty)))
                        .then_some(*artifact)
                    })
            })
            .or_else(|| {
                self.all_revs.iter().find_map(|(artifact, is_cand, spec)| {
                    (*is_cand
                        && (is_a(ty, &spec.event, &self.objects)
                            || is_a(&spec.event, ty, &self.objects)
                            || self.supertypes_of(&spec.event).contains(ty)
                            || spec.chain.as_ref().is_some_and(|c| {
                                is_a(ty, &c.parent, &self.objects)
                                    || is_a(&c.parent, ty, &self.objects)
                                    || self.supertypes_of(&c.parent).contains(ty)
                            })))
                    .then_some(*artifact)
                })
            })
    }

    fn is_sealed_field_on_object(&self, ty: &ObjectTypeName, prop: &str) -> bool {
        ancestry(ty, &self.objects).iter().any(|def| {
            self.sealed_fields
                .contains(&(def.name.clone(), prop.to_owned()))
        })
    }

    fn is_sealed_link_on_object(&self, ty: &ObjectTypeName, link: &str) -> bool {
        ancestry(ty, &self.objects).iter().any(|def| {
            self.sealed_links
                .contains(&(def.name.clone(), link.to_owned()))
        })
    }

    fn is_sealed_field(&self, ty: &ObjectTypeName, prop: &str) -> bool {
        self.is_sealed_field_on_object(ty, prop)
            || self
                .sealed_field_supertypes
                .contains(&(ty.clone(), prop.to_owned()))
    }

    fn is_sealed_link(&self, ty: &ObjectTypeName, link: &str) -> bool {
        self.is_sealed_link_on_object(ty, link)
            || self
                .sealed_link_supertypes
                .contains(&(ty.clone(), link.to_owned()))
    }

    fn check_aggregates(&self, out: &mut Vec<Diagnostic>) {
        let mut seen_aggs = BTreeSet::new();
        for (artifact, is_cand, pos, agg) in &self.all_aggs {
            let duplicate =
                !seen_aggs.insert((agg.parent.clone(), agg.property.as_str().to_owned()));
            self.check_one_aggregate(artifact, *is_cand, *pos, agg, duplicate, out);
        }
    }

    fn check_aggregate_lineage(
        &self,
        report_artifact: &ArtifactEnvelope,
        path: &str,
        agg: &DerivedAggregate,
        parent_descs: &[ObjectTypeName],
        (check_descendants, duplicate): (bool, bool),
        out: &mut Vec<Diagnostic>,
    ) {
        if duplicate {
            out.push(diag(
                report_artifact,
                path.to_owned(),
                codes::CORE_ADMIT,
                format!(
                    "duplicate derived aggregate on {}.{}",
                    agg.parent.as_str(),
                    agg.property.as_str()
                ),
            ));
        }
        let collides_ancestor = ancestry(&agg.parent, &self.objects)
            .into_iter()
            .skip(1)
            .any(|anc| {
                self.derived_fields
                    .contains(&(anc.name.clone(), agg.property.as_str().to_owned()))
            });
        if collides_ancestor {
            out.push(diag(
                report_artifact,
                path.to_owned(),
                codes::CORE_ADMIT,
                format!(
                    "derived aggregate on {}.{} collides with an ancestor derived aggregate",
                    agg.parent.as_str(),
                    agg.property.as_str()
                ),
            ));
        }
        if check_descendants
            && parent_descs.iter().any(|desc| {
                desc != &agg.parent
                    && self
                        .derived_fields
                        .contains(&(desc.clone(), agg.property.as_str().to_owned()))
            })
        {
            out.push(diag(
                report_artifact,
                path.to_owned(),
                codes::CORE_ADMIT,
                format!(
                    "derived aggregate on {}.{} collides with a descendant derived aggregate",
                    agg.parent.as_str(),
                    agg.property.as_str()
                ),
            ));
        }
    }

    fn check_one_aggregate(
        &self,
        artifact: &'a ArtifactEnvelope,
        is_cand: bool,
        pos: usize,
        agg: &DerivedAggregate,
        duplicate: bool,
        out: &mut Vec<Diagnostic>,
    ) {
        let path = format!("{SLOT}/derivedAggregates/{pos}");
        let parent_is_cand = self.candidate_objects.contains(&agg.parent);
        let child_descs = descendants(&agg.from, &self.objects);
        let parent_descs = descendants(&agg.parent, &self.objects);
        let Some(report_artifact) = (if parent_is_cand || is_cand {
            Some(artifact)
        } else {
            child_descs
                .iter()
                .chain(parent_descs.iter())
                .find(|d| self.candidate_objects.contains(*d))
                .and_then(|d| self.object_artifacts.get(d).copied())
        }) else {
            return;
        };

        self.check_aggregate_lineage(
            report_artifact,
            &path,
            agg,
            &parent_descs,
            (parent_is_cand || is_cand, duplicate),
            out,
        );

        let Some(parent_num) = self.validate_aggregate_header(
            report_artifact,
            &path,
            agg,
            parent_is_cand,
            &parent_descs,
            out,
        ) else {
            return;
        };

        let mut required_markings = lineage_object_markings(&agg.from, &self.objects);
        if let Some(filter) = &agg.filter {
            self.validate_aggregate_predicate(
                report_artifact,
                format!("{path}/filter"),
                filter,
                &agg.from,
                &mut required_markings,
                out,
            );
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
            DerivedAggregateOp::Sum { .. } => {
                self.validate_aggregate_sum(
                    report_artifact,
                    &path,
                    agg,
                    &parent_num,
                    &mut required_markings,
                    out,
                );
            }
        }

        let parent_marks = property_markings(
            &agg.parent,
            agg.property.as_str(),
            &self.objects,
            &self.prop_types,
        );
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

    fn validate_aggregate_header(
        &self,
        report_artifact: &ArtifactEnvelope,
        path: &str,
        agg: &DerivedAggregate,
        parent_is_cand: bool,
        parent_descs: &[ObjectTypeName],
        out: &mut Vec<Diagnostic>,
    ) -> Option<NumericInfo> {
        if !self.objects.contains_key(&agg.from)
            || (parent_is_cand && !self.candidate_objects.contains(&agg.from))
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
            return None;
        }
        let Some(parent_prop) = find_property(&agg.parent, agg.property.as_str(), &self.objects)
        else {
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
            return None;
        };
        if parent_prop.computed.is_some() {
            out.push(diag(
                report_artifact,
                format!("{path}/property"),
                codes::CORE_ADMIT,
                "derived aggregate property cannot also be a computed property".to_owned(),
            ));
            return None;
        }
        let collides_rev = parent_descs.iter().any(|d| {
            self.revision_fields
                .contains(&(d.clone(), agg.property.as_str().to_owned()))
        }) || ancestry(&agg.parent, &self.objects).iter().any(|def| {
            self.revision_fields
                .contains(&(def.name.clone(), agg.property.as_str().to_owned()))
        });
        if collides_rev {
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
            return None;
        }
        let Some(parent_num) = numeric_info(parent_prop, &self.prop_types) else {
            out.push(diag(
                report_artifact,
                format!("{path}/property"),
                codes::CORE_ADMIT,
                "derived aggregate property must be integer or decimal".to_owned(),
            ));
            return None;
        };
        if parent_num.nullable {
            out.push(diag(
                report_artifact,
                format!("{path}/property"),
                codes::CORE_ADMIT,
                "derived aggregate property cannot be nullable".to_owned(),
            ));
        }
        if !self.validate_aggregate_via(report_artifact, path, agg, out) {
            return None;
        }
        Some(parent_num)
    }

    fn validate_aggregate_via(
        &self,
        report_artifact: &ArtifactEnvelope,
        path: &str,
        agg: &DerivedAggregate,
        out: &mut Vec<Diagnostic>,
    ) -> bool {
        let Some((target_ty, card)) = find_link(&agg.from, agg.via.as_str(), &self.objects) else {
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
            return false;
        };
        if card.to != Multiplicity::One || !is_a(target_ty, &agg.parent, &self.objects) {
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
        true
    }

    fn validate_aggregate_predicate(
        &self,
        report_artifact: &ArtifactEnvelope,
        diag_path: String,
        program: &CoreProgram,
        child_type: &ObjectTypeName,
        required_markings: &mut BTreeSet<String>,
        out: &mut Vec<Diagnostic>,
    ) {
        match validate_local_bool_program(
            program,
            child_type,
            &self.objects,
            &self.prop_types,
            &self.v2_field_types,
            &self.derived_fields,
        ) {
            Ok(props) => {
                for prop in props {
                    required_markings.extend(lineage_property_markings(
                        child_type,
                        &prop,
                        &self.objects,
                        &self.prop_types,
                    ));
                }
            }
            Err(msg) => out.push(diag(report_artifact, diag_path, codes::CORE_ADMIT, msg)),
        }
    }

    fn validate_aggregate_sum(
        &self,
        report_artifact: &ArtifactEnvelope,
        path: &str,
        agg: &DerivedAggregate,
        parent_num: &NumericInfo,
        required_markings: &mut BTreeSet<String>,
        out: &mut Vec<Diagnostic>,
    ) {
        let DerivedAggregateOp::Sum { field, negate_when } = &agg.op else {
            return;
        };
        let field = field.as_str();
        if ancestry(&agg.from, &self.objects).iter().any(|def| {
            self.derived_fields
                .contains(&(def.name.clone(), field.to_owned()))
        }) || descendants(&agg.from, &self.objects)
            .into_iter()
            .any(|desc| self.derived_fields.contains(&(desc, field.to_owned())))
        {
            out.push(diag(
                report_artifact,
                format!("{path}/op/field"),
                codes::CORE_ADMIT,
                "derivedSum cannot sum another derived aggregate".to_owned(),
            ));
        }
        if let Some(child_prop) = find_property(&agg.from, field, &self.objects) {
            if child_prop.computed.is_some() {
                out.push(diag(
                    report_artifact,
                    format!("{path}/op/field"),
                    codes::CORE_ADMIT,
                    format!(
                        "derivedSum field `{field}` on {} cannot be a computed property",
                        agg.from.as_str()
                    ),
                ));
            }
            required_markings.extend(lineage_property_markings(
                &agg.from,
                field,
                &self.objects,
                &self.prop_types,
            ));
            self.validate_sum_numeric(report_artifact, path, agg, child_prop, parent_num, out);
        } else {
            out.push(diag(
                report_artifact,
                format!("{path}/op/field"),
                codes::CORE_ADMIT,
                format!(
                    "derivedSum field `{field}` does not exist on {}",
                    agg.from.as_str()
                ),
            ));
        }
        if let Some(negate) = negate_when {
            self.validate_aggregate_predicate(
                report_artifact,
                format!("{path}/op/negateWhen"),
                negate,
                &agg.from,
                required_markings,
                out,
            );
        }
    }

    fn validate_sum_numeric(
        &self,
        report_artifact: &ArtifactEnvelope,
        path: &str,
        agg: &DerivedAggregate,
        child_prop: &Property,
        parent_num: &NumericInfo,
        out: &mut Vec<Diagnostic>,
    ) {
        let Some(child_num) = numeric_info(child_prop, &self.prop_types) else {
            out.push(diag(
                report_artifact,
                format!("{path}/op/field"),
                codes::CORE_ADMIT,
                "derivedSum field must be integer or decimal".to_owned(),
            ));
            return;
        };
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
            PropertyAdditivity::Undeclared {} => child_num.currency_source.is_none(),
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
        if child_num.is_int != parent_num.is_int || child_num.scale != parent_num.scale {
            out.push(diag(
                report_artifact,
                format!("{path}/op/field"),
                codes::CORE_ADMIT,
                "derivedSum target property must match child field numeric kind and exact scale"
                    .to_owned(),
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

    fn check_reversals(&self, out: &mut Vec<Diagnostic>) {
        let mut seen_revs = BTreeSet::new();
        for (artifact, is_cand, spec) in &self.all_revs {
            let duplicate = !seen_revs.insert(spec.event.clone());
            self.check_one_reversal(artifact, *is_cand, spec, duplicate, out);
        }
    }

    fn check_reversal_lineage(
        &self,
        report_artifact: &ArtifactEnvelope,
        path: &str,
        spec: &ReversalSpec,
        event_descs: &[ObjectTypeName],
        (event_is_cand, duplicate): (bool, bool),
        out: &mut Vec<Diagnostic>,
    ) {
        if duplicate {
            out.push(diag(
                report_artifact,
                path.to_owned(),
                codes::CORE_ADMIT,
                format!("duplicate reversal declaration on {}", spec.event.as_str()),
            ));
        }
        if let Some(anc) = ancestry(&spec.event, &self.objects)
            .into_iter()
            .skip(1)
            .find(|anc| self.rev_events.contains(&anc.name))
        {
            out.push(diag(
                report_artifact,
                path.to_owned(),
                codes::CORE_ADMIT,
                format!(
                    "reversal on {} collides with ancestor reversal on {}",
                    spec.event.as_str(),
                    anc.name.as_str()
                ),
            ));
        }
        if event_is_cand
            && let Some(desc) = event_descs
                .iter()
                .find(|d| *d != &spec.event && self.rev_events.contains(*d))
        {
            out.push(diag(
                report_artifact,
                path.to_owned(),
                codes::CORE_ADMIT,
                format!(
                    "reversal on {} collides with descendant reversal on {}",
                    spec.event.as_str(),
                    desc.as_str()
                ),
            ));
        }
    }

    fn check_reversal_properties(
        &self,
        report_artifact: &ArtifactEnvelope,
        path: &str,
        spec: &ReversalSpec,
        event_marks: &BTreeSet<String>,
        out: &mut Vec<Diagnostic>,
    ) {
        if spec.reversed_property == spec.is_reversal_property {
            out.push(diag(
                report_artifact,
                path.to_owned(),
                codes::CORE_ADMIT,
                "reversal reversedProperty and isReversalProperty must be distinct".to_owned(),
            ));
        }
        for prop_id in [
            spec.reversed_property.as_str(),
            spec.is_reversal_property.as_str(),
        ] {
            let valid = find_property(&spec.event, prop_id, &self.objects)
                .is_some_and(|p| matches!(p.property_type, PropertyType::Boolean {}));
            if valid {
                let prop_marks =
                    property_markings(&spec.event, prop_id, &self.objects, &self.prop_types);
                let missing: Vec<String> = event_marks.difference(&prop_marks).cloned().collect();
                if !missing.is_empty() {
                    out.push(diag(
                        report_artifact,
                        path.to_owned(),
                        codes::IFC_FLOW,
                        format!(
                            "reversal property {}.{} is missing event lineage markings: {}",
                            spec.event.as_str(),
                            prop_id,
                            missing.join(", ")
                        ),
                    ));
                }
            } else {
                out.push(diag(
                    report_artifact,
                    path.to_owned(),
                    codes::CORE_ADMIT,
                    format!(
                        "reversal property `{prop_id}` must be a boolean property on {}",
                        spec.event.as_str()
                    ),
                ));
            }
        }
    }

    fn check_one_reversal(
        &self,
        artifact: &'a ArtifactEnvelope,
        is_cand: bool,
        spec: &ReversalSpec,
        duplicate: bool,
        out: &mut Vec<Diagnostic>,
    ) {
        let event_is_cand = self.candidate_objects.contains(&spec.event) || is_cand;
        let event_descs = descendants(&spec.event, &self.objects);
        let chain_parent_descs = spec
            .chain
            .as_ref()
            .map_or_default(|c| descendants(&c.parent, &self.objects));
        let Some(report_artifact) = (if event_is_cand {
            Some(artifact)
        } else {
            event_descs
                .iter()
                .chain(chain_parent_descs.iter())
                .find(|d| self.candidate_objects.contains(*d))
                .and_then(|d| self.object_artifacts.get(d).copied())
        }) else {
            return;
        };

        let path = format!("{SLOT}/reversal");
        self.check_reversal_lineage(
            report_artifact,
            &path,
            spec,
            &event_descs,
            (event_is_cand, duplicate),
            out,
        );
        let event_marks = lineage_object_markings(&spec.event, &self.objects);
        self.check_reversal_properties(report_artifact, &path, spec, &event_marks, out);
        let valid_link = find_link(&spec.event, spec.link.as_str(), &self.objects).is_some_and(
            |(target, card)| {
                target == &spec.event
                    && card.to == Multiplicity::One
                    && card.from == Multiplicity::One
                    && !card.required
            },
        );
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
                self.check_reversal_chain(report_artifact, &path, spec, chain, &event_marks, out);
            }
        }
    }

    fn check_chain_collisions(
        &self,
        report_artifact: &ArtifactEnvelope,
        path: &str,
        spec: &ReversalSpec,
        chain: &ReversalChainSpec,
        out: &mut Vec<Diagnostic>,
    ) {
        let parent_descs = descendants(&chain.parent, &self.objects);
        let rev_prop = chain.revision_property.as_str().to_owned();
        let collides_derived = parent_descs
            .iter()
            .any(|d| self.derived_fields.contains(&(d.clone(), rev_prop.clone())))
            || ancestry(&chain.parent, &self.objects).iter().any(|def| {
                self.derived_fields
                    .contains(&(def.name.clone(), rev_prop.clone()))
            });
        if collides_derived {
            out.push(diag(
                report_artifact,
                format!("{path}/chain/revisionProperty"),
                codes::CORE_ADMIT,
                format!(
                    "latest_first revisionProperty `{}` on {} cannot also serve as a derived aggregate property",
                    chain.revision_property.as_str(),
                    chain.parent.as_str()
                ),
            ));
        }
        let collides_chain_rev = self.all_revs.iter().any(|(_, _, other)| {
            other.event != spec.event
                && other.chain.as_ref().is_some_and(|oc| {
                    oc.revision_property == chain.revision_property
                        && (is_a(&chain.parent, &oc.parent, &self.objects)
                            || is_a(&oc.parent, &chain.parent, &self.objects))
                })
        });
        if collides_chain_rev {
            out.push(diag(
                report_artifact,
                format!("{path}/chain/revisionProperty"),
                codes::CORE_ADMIT,
                format!(
                    "latest_first revisionProperty `{}` on {} collides with another reversal chain on the same lineage",
                    chain.revision_property.as_str(),
                    chain.parent.as_str()
                ),
            ));
        }
        let collides_chain_latest = self.all_revs.iter().any(|(_, _, other)| {
            other.event != spec.event
                && other.chain.as_ref().is_some_and(|oc| {
                    oc.latest_link == chain.latest_link
                        && (is_a(&chain.parent, &oc.parent, &self.objects)
                            || is_a(&oc.parent, &chain.parent, &self.objects))
                })
        });
        if collides_chain_latest {
            out.push(diag(
                report_artifact,
                format!("{path}/chain/latestLink"),
                codes::CORE_ADMIT,
                format!(
                    "latest_first latestLink `{}` on {} collides with another reversal chain on the same lineage",
                    chain.latest_link.as_str(),
                    chain.parent.as_str()
                ),
            ));
        }
    }

    fn check_reversal_chain(
        &self,
        report_artifact: &ArtifactEnvelope,
        path: &str,
        spec: &ReversalSpec,
        chain: &ReversalChainSpec,
        event_marks: &BTreeSet<String>,
        out: &mut Vec<Diagnostic>,
    ) {
        let event_is_cand = self.candidate_objects.contains(&spec.event);
        if !self.objects.contains_key(&chain.parent)
            || (event_is_cand && !self.candidate_objects.contains(&chain.parent))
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
        let ok_parent = find_link(&spec.event, chain.parent_link.as_str(), &self.objects)
            .is_some_and(|(t, c)| {
                is_a(t, &chain.parent, &self.objects) && c.to == Multiplicity::One
            });
        if !ok_parent {
            out.push(diag(
                report_artifact,
                format!("{path}/chain/parentLink"),
                codes::CORE_ADMIT,
                "latest_first parentLink must target the parent (or a subtype) with to=one cardinality".to_owned(),
            ));
        }
        let ok_prev = find_link(&spec.event, chain.previous_link.as_str(), &self.objects)
            .is_some_and(|(t, c)| {
                t == &spec.event
                    && c.from == Multiplicity::Many
                    && c.to == Multiplicity::One
                    && !c.required
            });
        if !ok_prev {
            out.push(diag(
                report_artifact,
                format!("{path}/chain/previousLink"),
                codes::CORE_ADMIT,
                "latest_first previousLink must be an optional self-link with from=many, to=one cardinality"
                    .to_owned(),
            ));
        }
        let ok_latest = find_link(&chain.parent, chain.latest_link.as_str(), &self.objects)
            .is_some_and(|(t, c)| t == &spec.event && c.to == Multiplicity::One && !c.required);
        if !ok_latest {
            out.push(diag(
                report_artifact,
                format!("{path}/chain/latestLink"),
                codes::CORE_ADMIT,
                "latest_first latestLink on parent must be an optional link to the event with to=one cardinality".to_owned(),
            ));
        }
        self.check_chain_collisions(report_artifact, path, spec, chain, out);
        let rev_is_int = find_property(
            &chain.parent,
            chain.revision_property.as_str(),
            &self.objects,
        )
        .is_some_and(|p| matches!(p.property_type, PropertyType::Integer { .. }));
        if rev_is_int {
            let rev_marks = property_markings(
                &chain.parent,
                chain.revision_property.as_str(),
                &self.objects,
                &self.prop_types,
            );
            let missing: Vec<String> = event_marks.difference(&rev_marks).cloned().collect();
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
        } else {
            out.push(diag(
                report_artifact,
                format!("{path}/chain/revisionProperty"),
                codes::CORE_ADMIT,
                "latest_first revisionProperty on parent must be an integer property".to_owned(),
            ));
        }
    }

    fn check_owned_rows(
        &self,
        declared: &[(&'a ArtifactEnvelope, Value)],
        candidate_start: usize,
        out: &mut Vec<Diagnostic>,
    ) {
        for (idx, (artifact, payload)) in declared.iter().enumerate() {
            if artifact.kind() != ArtifactKind::Entity {
                continue;
            }
            let is_cand = idx >= candidate_start;
            let ext = at(payload, EXT);
            let mut seen_colls: BTreeSet<(&str, &str)> = BTreeSet::new();
            if let Some(rows_map) = at(ext, "/object/ownedRows").as_object() {
                for (coll, row_spec) in rows_map {
                    let Some(child_name) = row_spec
                        .get("childType")
                        .or_else(|| row_spec.get("child"))
                        .and_then(Value::as_str)
                    else {
                        continue;
                    };
                    seen_colls.insert((coll.as_str(), child_name));
                    let child_ty = ObjectTypeName(child_name.to_owned());
                    if self.may_match_kernel_active(&child_ty)
                        && (is_cand || self.candidate_kernel_reach.contains(&child_ty))
                    {
                        let report_artifact = if is_cand {
                            *artifact
                        } else {
                            self.candidate_artifact_for_type(&child_ty)
                                .unwrap_or(*artifact)
                        };
                        out.push(diag(
                            report_artifact,
                            format!("{SLOT}/object/ownedRows/{}", escape_pointer_segment(coll)),
                            codes::CORE_ADMIT,
                            format!(
                                "ownedRows child {} cannot participate in derived aggregates or reversal",
                                child_ty.as_str()
                            ),
                        ));
                    }
                }
            }
            for (coll_idx, coll_val) in array(at(payload, "/objectType/ownedCollections"))
                .iter()
                .enumerate()
            {
                let coll_id = coll_val.get("id").and_then(Value::as_str).unwrap_or("");
                let Some(child_name) = coll_val.get("childType").and_then(Value::as_str) else {
                    continue;
                };
                if !coll_id.is_empty() && seen_colls.contains(&(coll_id, child_name)) {
                    continue;
                }
                let child_ty = ObjectTypeName(child_name.to_owned());
                if self.may_match_kernel_active(&child_ty)
                    && (is_cand || self.candidate_kernel_reach.contains(&child_ty))
                {
                    let report_artifact = if is_cand {
                        *artifact
                    } else {
                        self.candidate_artifact_for_type(&child_ty)
                            .unwrap_or(*artifact)
                    };
                    out.push(diag(
                        report_artifact,
                        format!("/payload/objectType/ownedCollections/{coll_idx}"),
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

    fn check_catalog_rows(
        &self,
        declared: &[(&'a ArtifactEnvelope, Value)],
        candidate_start: usize,
        out: &mut Vec<Diagnostic>,
    ) {
        for (idx, (artifact, payload)) in declared.iter().enumerate() {
            if artifact.kind() != ArtifactKind::Entity {
                continue;
            }
            let is_cand = idx >= candidate_start;
            let ext = at(payload, EXT);
            let Some(obj_name_str) = at(payload, "/objectType/name")
                .as_str()
                .or_else(|| at(ext, "/object/name").as_str())
            else {
                continue;
            };
            let obj_name = ObjectTypeName(obj_name_str.to_owned());
            if !is_cand && !self.candidate_kernel_reach.contains(&obj_name) {
                continue;
            }
            let Some(catalog_map) = at(ext, "/object/catalog").as_object() else {
                continue;
            };
            let report_artifact = if is_cand {
                *artifact
            } else {
                self.candidate_artifact_for_type(&obj_name)
                    .unwrap_or(*artifact)
            };
            for (row_key, row_val) in catalog_map {
                let Some(fields) = row_val.get("fields").and_then(Value::as_object) else {
                    continue;
                };
                for prop in fields.keys() {
                    if self.is_sealed_field_on_object(&obj_name, prop)
                        || self.is_sealed_link_on_object(&obj_name, prop)
                    {
                        out.push(diag(
                            report_artifact,
                            format!(
                                "{SLOT}/object/catalog/{}/fields/{}",
                                escape_pointer_segment(row_key),
                                escape_pointer_segment(prop)
                            ),
                            codes::CORE_ADMIT,
                            format!(
                                "catalog row `{row_key}` cannot set kernel-managed property `{prop}` on {}",
                                obj_name.as_str()
                            ),
                        ));
                    }
                }
            }
        }
    }

    fn check_actions(
        &self,
        declared: &[(&'a ArtifactEnvelope, Value)],
        candidate_start: usize,
        out: &mut Vec<Diagnostic>,
    ) {
        let rev_by_event: BTreeMap<ObjectTypeName, &ReversalSpec> = self
            .all_revs
            .iter()
            .map(|(_, _, s)| (s.event.clone(), s))
            .collect();
        for (idx, (artifact, payload)) in declared.iter().enumerate() {
            if artifact.kind() != ArtifactKind::Action {
                continue;
            }
            let action = at(payload, &format!("{EXT}/action"));
            if action.is_null() {
                continue;
            }
            let Ok(contract) =
                serde_json::from_value::<ActionContractV2>(at(action, "/contract").clone())
            else {
                continue;
            };
            self.check_one_action(
                artifact,
                action,
                &contract,
                idx >= candidate_start,
                &rev_by_event,
                out,
            );
        }
    }

    fn check_one_action(
        &self,
        artifact: &ArtifactEnvelope,
        action: &Value,
        contract: &ActionContractV2,
        is_cand: bool,
        rev_by_event: &BTreeMap<ObjectTypeName, &ReversalSpec>,
        out: &mut Vec<Diagnostic>,
    ) {
        let bindings: BTreeMap<&str, (&ObjectTypeName, BindingMode)> = contract
            .bindings
            .iter()
            .map(|b| (b.name.as_str(), (&b.object_type, b.mode)))
            .collect();
        let touches_kernel_type = contract
            .bindings
            .iter()
            .any(|b| self.may_match_kernel_active(&b.object_type))
            || !at(action, "/reverses").is_null();
        let touches_candidate_kernel = contract
            .bindings
            .iter()
            .any(|b| self.candidate_kernel_reach.contains(&b.object_type))
            || array(at(action, "/ownedRows")).iter().any(|owned| {
                owned
                    .get("childType")
                    .and_then(Value::as_str)
                    .is_some_and(|c| {
                        let ty = ObjectTypeName(c.to_owned());
                        self.candidate_kernel_reach.contains(&ty)
                    })
            });
        if !is_cand && !touches_candidate_kernel {
            return;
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
                && serde_json::from_value::<DecisionBasis>(db.clone())
                    .is_ok_and(DecisionBasis::is_count);
            if is_count_basis {
                out.push(diag(
                    artifact,
                    format!("{SLOT}/action/decisionBasis"),
                    codes::CORE_ADMIT,
                    "count decisionBasis cannot be used on actions touching derived aggregates or reversible events".to_owned(),
                ));
            }
        }
        self.check_action_sealed_writes(artifact, action, contract, &bindings, out);
        self.check_action_reverses(artifact, action, contract, &bindings, rev_by_event, out);
    }

    fn check_action_sealed_writes(
        &self,
        artifact: &ArtifactEnvelope,
        action: &Value,
        contract: &ActionContractV2,
        bindings: &BTreeMap<&str, (&ObjectTypeName, BindingMode)>,
        out: &mut Vec<Diagnostic>,
    ) {
        for (w_idx, write) in array(at(action, "/writes")).iter().enumerate() {
            if let (Some(binding), Some(prop)) = (
                write.get("binding").and_then(Value::as_str),
                write.get("property").and_then(Value::as_str),
            ) && let Some((ty, _)) = bindings.get(binding)
                && self.is_sealed_field(ty, prop)
            {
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
            if let (Some(binding), Some(link)) = (
                lw.get("alias")
                    .or_else(|| lw.get("binding"))
                    .and_then(Value::as_str),
                lw.get("link").and_then(Value::as_str),
            ) && let Some((ty, _)) = bindings.get(binding)
                && self.is_sealed_link(ty, link)
            {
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
        self.check_action_receipt_and_transfers(artifact, action, contract, bindings, out);
    }

    fn check_action_receipt_and_transfers(
        &self,
        artifact: &ArtifactEnvelope,
        action: &Value,
        contract: &ActionContractV2,
        bindings: &BTreeMap<&str, (&ObjectTypeName, BindingMode)>,
        out: &mut Vec<Diagnostic>,
    ) {
        let receipt = at(action, "/acceptReceipt");
        if !receipt.is_null() {
            let target_ty = receipt
                .get("binding")
                .and_then(Value::as_str)
                .and_then(|name| bindings.get(name).map(|(ty, _)| *ty))
                .or_else(|| {
                    BindingMode::PRIMARY_ORDER
                        .into_iter()
                        .find_map(|mode| contract.bindings.iter().find(|b| b.mode == mode))
                        .map(|b| &b.object_type)
                });
            if let Some(ty) = target_ty {
                if let Some(digest_prop) = receipt.get("digestProperty").and_then(Value::as_str)
                    && self.is_sealed_field(ty, digest_prop)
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
                    for prop in res_map.keys() {
                        if self.is_sealed_field(ty, prop) {
                            out.push(diag(
                                artifact,
                                format!(
                                    "{SLOT}/action/acceptReceipt/resultBindings/{}",
                                    escape_pointer_segment(prop)
                                ),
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
                .and_then(|id| self.ledgers.get(id));
            let explicit_prop = transfer.get("property").and_then(Value::as_str);
            for side in ["from", "to"] {
                if let Some(b_name) = transfer.get(side).and_then(Value::as_str)
                    && let Some((ty, _)) = bindings.get(b_name)
                    && let Some(prop) =
                        explicit_prop.or_else(|| ledger_prop.map(|(_, p)| p.as_str()))
                    && self.is_sealed_field(ty, prop)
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
                if self.may_match_kernel_active(&child_ty) {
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
    }

    fn check_action_reverses(
        &self,
        artifact: &ArtifactEnvelope,
        action: &Value,
        contract: &ActionContractV2,
        bindings: &BTreeMap<&str, (&ObjectTypeName, BindingMode)>,
        rev_by_event: &BTreeMap<ObjectTypeName, &ReversalSpec>,
        out: &mut Vec<Diagnostic>,
    ) {
        let reverses_val = at(action, "/reverses");
        if reverses_val.is_null() {
            return;
        }
        let rev = match serde_json::from_value::<ActionReversal>(reverses_val.clone()) {
            Ok(rev) => rev,
            Err(err) => {
                out.push(diag(
                    artifact,
                    format!("{SLOT}/action/reverses"),
                    codes::CORE_ADMIT,
                    format!("invalid action reverses declaration: {err}"),
                ));
                return;
            }
        };
        let target = bindings.get(rev.target.as_str());
        let produced = bindings.get(rev.produced.as_str());
        let (Some((t_ty, BindingMode::Pin)), Some((p_ty, BindingMode::Produce))) =
            (target, produced)
        else {
            out.push(diag(
                artifact,
                format!("{SLOT}/action/reverses"),
                codes::CORE_ADMIT,
                "action reverses must name a pinned target binding and a produced binding"
                    .to_owned(),
            ));
            return;
        };
        let Some(spec) = ancestry(t_ty, &self.objects)
            .into_iter()
            .find_map(|def| rev_by_event.get(&def.name).copied())
        else {
            out.push(diag(
                artifact,
                format!("{SLOT}/action/reverses/target"),
                codes::CORE_ADMIT,
                format!(
                    "reverses target binding `{}` has type {} which does not declare reversible",
                    rev.target,
                    t_ty.as_str()
                ),
            ));
            return;
        };
        if !is_a(p_ty, &spec.event, &self.objects) {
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
        if let Some(chain) = &spec.chain
            && !contract
                .bindings
                .iter()
                .any(|b| is_a(&b.object_type, &chain.parent, &self.objects))
        {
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
    let index = CheckIndex::build(declared, candidate_start, &mut out);
    index.check_aggregates(&mut out);
    index.check_reversals(&mut out);
    index.check_owned_rows(declared, candidate_start, &mut out);
    index.check_catalog_rows(declared, candidate_start, &mut out);
    index.check_actions(declared, candidate_start, &mut out);
    out
}
