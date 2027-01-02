use std::collections::{BTreeMap, BTreeSet};

use norn_core::fuel::V2_RULE_FUEL;
use norn_core::{CoreEnv, Totality, admit_core};
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, ReadSource};
use norn_ir::v2::{
    ActionReversal, DerivedAggregate, DerivedAggregateOp, ReversalOrder, ReversalSpec,
};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, LinkCardinality, Multiplicity, ObjectTypeDef, ObjectTypeName,
    Property, PropertyType,
};
use serde_json::Value;

use super::{EXT, SLOT, array, at, codes};
use crate::Diagnostic;

fn diag(
    artifact: &ArtifactEnvelope,
    path: String,
    code: &'static str,
    message: String,
) -> Diagnostic {
    Diagnostic::artifact_error(code, message, artifact, path)
}

fn collect_reads(block: &Block, program: &CoreProgram, out: &mut BTreeSet<ReadPath>) {
    for binding in &block.lets {
        match &binding.op {
            Op::Read { path } | Op::Exists { path } => {
                out.insert(path.clone());
            }
            Op::If {
                then, otherwise, ..
            } => {
                collect_reads(then, program, out);
                collect_reads(otherwise, program, out);
            }
            Op::Fold { step, .. } | Op::AgreeBy { step, .. } => {
                collect_reads(step, program, out);
            }
            Op::Match { table, .. } => {
                if let Some(table) = program.tables.get(*table) {
                    for arm in table.arms.iter() {
                        if let Some(guard) = &arm.guard {
                            collect_reads(guard, program, out);
                        }
                        collect_reads(&arm.body, program, out);
                    }
                }
            }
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
            | Op::ListConcat { .. }
            | Op::Tally { .. }
            | Op::ListQuery { .. }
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

fn property_markings(
    name: &ObjectTypeName,
    prop_id: &str,
    objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
) -> BTreeSet<String> {
    let mut out = object_markings(name, objects);
    for def in ancestry(name, objects) {
        if let Some(prop) = def.properties.iter().find(|p| p.id.as_str() == prop_id) {
            out.extend(prop.markings.iter().map(|m| m.as_str().to_owned()));
        }
    }
    out
}

fn numeric_tag(prop: &Property) -> Option<(bool, Option<u64>, bool)> {
    match &prop.property_type {
        PropertyType::Integer { .. } => Some((true, None, false)),
        PropertyType::Decimal {
            scale,
            currency_source,
            ..
        } => Some((false, Some(scale.0), currency_source.is_some())),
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

fn validate_local_bool_program(
    program: &CoreProgram,
    child_type: &ObjectTypeName,
    objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
    derived_fields: &BTreeSet<(ObjectTypeName, String)>,
) -> Result<BTreeSet<String>, String> {
    if !program.params.is_empty() {
        return Err("derived aggregate predicate cannot take parameters".to_owned());
    }
    let mut reads = BTreeSet::new();
    collect_reads(&program.body, program, &mut reads);
    let mut aliases = BTreeMap::new();
    let mut prop_names = BTreeSet::new();
    for path in &reads {
        if !path.hops.is_empty() {
            return Err(
                "derived aggregate predicate must read direct child fields only".to_owned(),
            );
        }
        aliases.insert(path.alias.clone(), ReadSource::Snapshot);
        let prop_name = path.property.as_str().to_owned();
        if find_property(child_type, &prop_name, objects).is_none() {
            return Err(format!(
                "derived aggregate predicate reads unknown property `{prop_name}` on {}",
                child_type.as_str()
            ));
        }
        if ancestry(child_type, objects)
            .iter()
            .any(|def| derived_fields.contains(&(def.name.clone(), prop_name.clone())))
        {
            return Err(format!(
                "derived aggregate predicate cannot read another derived aggregate `{prop_name}`"
            ));
        }
        prop_names.insert(prop_name);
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

pub(super) fn check_declared(
    declared: &[(&ArtifactEnvelope, Value)],
    candidate_start: usize,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut objects: BTreeMap<ObjectTypeName, ObjectTypeDef> = BTreeMap::new();
    let mut candidate_objects: BTreeSet<ObjectTypeName> = BTreeSet::new();
    let mut all_aggs: Vec<(&ArtifactEnvelope, usize, DerivedAggregate)> = Vec::new();
    let mut all_revs: Vec<(&ArtifactEnvelope, ReversalSpec)> = Vec::new();

    for (idx, (artifact, payload)) in declared.iter().enumerate() {
        if artifact.kind() != ArtifactKind::Entity {
            continue;
        }
        let is_candidate = idx >= candidate_start;
        let obj_val = at(payload, "/objectType");
        let Ok(def) = serde_json::from_value::<ObjectTypeDef>(obj_val.clone()) else {
            continue;
        };
        let obj_name = def.name.clone();
        if is_candidate {
            candidate_objects.insert(obj_name.clone());
        }
        objects.insert(obj_name.clone(), def);

        let ext = at(payload, EXT);
        let aggs_val = at(ext, "/derivedAggregates");
        if !aggs_val.is_null() {
            match serde_json::from_value::<Vec<DerivedAggregate>>(aggs_val.clone()) {
                Ok(parsed) => {
                    for (pos, agg) in parsed.into_iter().enumerate() {
                        if is_candidate {
                            if agg.parent != obj_name {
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
                        } else {
                            all_aggs.push((artifact, pos, agg));
                        }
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

    if all_aggs.is_empty() && all_revs.is_empty() {
        return out;
    }

    let mut derived_fields: BTreeSet<(ObjectTypeName, String)> = BTreeSet::new();
    let mut sealed_fields: BTreeSet<(ObjectTypeName, String)> = BTreeSet::new();
    let mut sealed_links: BTreeSet<(ObjectTypeName, String)> = BTreeSet::new();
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
        dep_edges
            .entry(agg.from.clone())
            .or_default()
            .insert(agg.parent.clone());
    }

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
        if let Some(chain) = &spec.chain {
            sealed_links.insert((spec.event.clone(), chain.previous_link.as_str().to_owned()));
            sealed_links.insert((chain.parent.clone(), chain.latest_link.as_str().to_owned()));
            sealed_fields.insert((
                chain.parent.clone(),
                chain.revision_property.as_str().to_owned(),
            ));
        }
    }

    if let Some(cyclic) = has_cycle(&dep_edges) {
        if let Some((artifact, pos, _)) = all_aggs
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
    }

    for (artifact, pos, agg) in &all_aggs {
        let path = format!("{SLOT}/derivedAggregates/{pos}");
        let is_candidate = candidate_objects.contains(&agg.parent);
        if !is_candidate {
            continue;
        }
        if !candidate_objects.contains(&agg.from) {
            out.push(diag(
                artifact,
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
                artifact,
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
                artifact,
                format!("{path}/property"),
                codes::CORE_ADMIT,
                "derived aggregate property cannot also be a computed property".to_owned(),
            ));
            continue;
        }
        let Some(parent_num) = numeric_tag(parent_prop) else {
            out.push(diag(
                artifact,
                format!("{path}/property"),
                codes::CORE_ADMIT,
                "derived aggregate property must be integer or decimal".to_owned(),
            ));
            continue;
        };
        let Some((target_ty, card)) = find_link(&agg.from, agg.via.as_str(), &objects) else {
            out.push(diag(
                artifact,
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
        if card.to != Multiplicity::One || !is_a(&agg.parent, target_ty, &objects) {
            out.push(diag(
                artifact,
                format!("{path}/via"),
                codes::CORE_ADMIT,
                format!(
                    "derived aggregate link `{}` on {} must target {} with to=one cardinality",
                    agg.via.as_str(),
                    agg.from.as_str(),
                    agg.parent.as_str()
                ),
            ));
        }

        let mut required_markings = object_markings(&agg.from, &objects);
        if let Some(filter) = &agg.filter {
            match validate_local_bool_program(filter, &agg.from, &objects, &derived_fields) {
                Ok(props) => {
                    for prop in props {
                        required_markings.extend(property_markings(&agg.from, &prop, &objects));
                    }
                }
                Err(msg) => out.push(diag(
                    artifact,
                    format!("{path}/filter"),
                    codes::CORE_ADMIT,
                    msg,
                )),
            }
        }
        match &agg.op {
            DerivedAggregateOp::Count {} => {
                if !parent_num.0 {
                    out.push(diag(
                        artifact,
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
                        artifact,
                        format!("{path}/op/field"),
                        codes::CORE_ADMIT,
                        "derivedSum cannot sum another derived aggregate".to_owned(),
                    ));
                }
                match find_property(&agg.from, field.as_str(), &objects) {
                    None => out.push(diag(
                        artifact,
                        format!("{path}/op/field"),
                        codes::CORE_ADMIT,
                        format!(
                            "derivedSum field `{}` does not exist on {}",
                            field.as_str(),
                            agg.from.as_str()
                        ),
                    )),
                    Some(child_prop) => {
                        required_markings.extend(property_markings(
                            &agg.from,
                            field.as_str(),
                            &objects,
                        ));
                        match numeric_tag(child_prop) {
                            None => out.push(diag(
                                artifact,
                                format!("{path}/op/field"),
                                codes::CORE_ADMIT,
                                "derivedSum field must be integer or decimal".to_owned(),
                            )),
                            Some(child_num) => {
                                if child_num.0 != parent_num.0 || child_num.1 != parent_num.1 {
                                    out.push(diag(
                                        artifact,
                                        format!("{path}/op/field"),
                                        codes::CORE_ADMIT,
                                        "derivedSum target property must match child field numeric kind and exact scale".to_owned(),
                                    ));
                                }
                                if child_num.2 && !parent_num.2 {
                                    out.push(diag(
                                        artifact,
                                        format!("{path}/property"),
                                        codes::CORE_ADMIT,
                                        "derivedSum over a currency-bearing field requires currencySource on the parent property".to_owned(),
                                    ));
                                }
                            }
                        }
                    }
                }
                if let Some(negate) = negate_when {
                    match validate_local_bool_program(negate, &agg.from, &objects, &derived_fields)
                    {
                        Ok(props) => {
                            for prop in props {
                                required_markings
                                    .extend(property_markings(&agg.from, &prop, &objects));
                            }
                        }
                        Err(msg) => out.push(diag(
                            artifact,
                            format!("{path}/op/negateWhen"),
                            codes::CORE_ADMIT,
                            msg,
                        )),
                    }
                }
            }
        }

        let parent_marks = property_markings(&agg.parent, agg.property.as_str(), &objects);
        let missing: Vec<String> = required_markings
            .difference(&parent_marks)
            .cloned()
            .collect();
        if !missing.is_empty() {
            out.push(diag(
                artifact,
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
        if !candidate_objects.contains(&spec.event) {
            continue;
        }
        let path = format!("{SLOT}/reversal");
        if spec.reversed_property == spec.is_reversal_property {
            out.push(diag(
                artifact,
                path.clone(),
                codes::CORE_ADMIT,
                "reversal reversedProperty and isReversalProperty must be distinct".to_owned(),
            ));
        }
        for prop_id in [
            spec.reversed_property.as_str(),
            spec.is_reversal_property.as_str(),
        ] {
            let valid = find_property(&spec.event, prop_id, &objects)
                .is_some_and(|p| matches!(p.property_type, PropertyType::Boolean {}));
            if !valid {
                out.push(diag(
                    artifact,
                    path.clone(),
                    codes::CORE_ADMIT,
                    format!(
                        "reversal property `{prop_id}` must be a boolean property on {}",
                        spec.event.as_str()
                    ),
                ));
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
                artifact,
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
                artifact,
                format!("{path}/chain"),
                codes::CORE_ADMIT,
                "reversal chain is only valid when order is latest_first".to_owned(),
            )),
            (ReversalOrder::LatestFirst, None) => out.push(diag(
                artifact,
                format!("{path}/chain"),
                codes::CORE_ADMIT,
                "latest_first reversal requires a chain specification".to_owned(),
            )),
            (ReversalOrder::Any, None) => {}
            (ReversalOrder::LatestFirst, Some(chain)) => {
                if !candidate_objects.contains(&chain.parent) {
                    out.push(diag(
                        artifact,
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
                        is_a(&chain.parent, t, &objects) && c.to == Multiplicity::One
                    });
                if !ok_parent {
                    out.push(diag(
                        artifact,
                        format!("{path}/chain/parentLink"),
                        codes::CORE_ADMIT,
                        "latest_first parentLink must target the parent with to=one cardinality"
                            .to_owned(),
                    ));
                }
                let ok_prev = find_link(&spec.event, chain.previous_link.as_str(), &objects)
                    .is_some_and(|(t, c)| {
                        t == &spec.event && c.to == Multiplicity::One && !c.required
                    });
                if !ok_prev {
                    out.push(diag(
                        artifact,
                        format!("{path}/chain/previousLink"),
                        codes::CORE_ADMIT,
                        "latest_first previousLink must be an optional self-link with to=one cardinality"
                            .to_owned(),
                    ));
                }
                let ok_latest = find_link(&chain.parent, chain.latest_link.as_str(), &objects)
                    .is_some_and(|(t, c)| {
                        t == &spec.event && c.to == Multiplicity::One && !c.required
                    });
                if !ok_latest {
                    out.push(diag(
                        artifact,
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
                        artifact,
                        format!("{path}/chain/revisionProperty"),
                        codes::CORE_ADMIT,
                        "latest_first revisionProperty on parent must be an integer property"
                            .to_owned(),
                    ));
                }
            }
        }
    }

    let rev_by_event: BTreeMap<ObjectTypeName, &ReversalSpec> =
        all_revs.iter().map(|(_, s)| (s.event.clone(), s)).collect();

    for (artifact, payload) in declared.iter().skip(candidate_start) {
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
        let bindings: BTreeMap<&str, (&ObjectTypeName, BindingMode)> = contract
            .bindings
            .iter()
            .map(|b| (b.name.as_str(), (&b.object_type, b.mode)))
            .collect();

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
            let is_sealed = ancestry(ty, &objects)
                .iter()
                .any(|def| sealed_fields.contains(&(def.name.clone(), prop.to_owned())));
            if is_sealed {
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
            let Some(binding) = lw.get("binding").and_then(Value::as_str) else {
                continue;
            };
            let Some(link) = lw.get("link").and_then(Value::as_str) else {
                continue;
            };
            let Some((ty, _)) = bindings.get(binding) else {
                continue;
            };
            let is_sealed = ancestry(ty, &objects)
                .iter()
                .any(|def| sealed_links.contains(&(def.name.clone(), link.to_owned())));
            if is_sealed {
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
