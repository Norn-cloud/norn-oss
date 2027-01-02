use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;

use norn_checker::EffectiveKind;
use norn_core::fuel::V2_RULE_FUEL;
use norn_core::{CoreEnv, Dec, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, ReadSource};
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::{DerivedAggregate, DerivedAggregateOp};
use norn_ir::{ObjectTypeName, PropertyType, RuntimeObject, RuntimeValue};

use crate::cell_host::{
    CellCommit, CommitError, FactKey, FactMutation, FactVersion, FactWrite, LinkMutation,
};
use crate::commit::{CanonicalKey, CommitModel, CommitView, aggregate_core};
use crate::decision_commit::TypeCatalog;

#[derive(Debug)]
pub(crate) struct AggregateClosed<'tx> {
    _commit: PhantomData<&'tx ()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NumericShape {
    Int,
    Decimal { scale: u8 },
}

pub(crate) fn numeric_shape(
    catalog: &TypeCatalog<'_>,
    object_type: &ObjectTypeName,
    property: &str,
) -> Option<NumericShape> {
    let effective = catalog.effective_type(object_type)?;
    let prop = effective
        .properties
        .iter()
        .find(|p| p.id.as_str() == property)?;
    match &prop.kind {
        EffectiveKind::Base(PropertyType::Integer { .. }) => Some(NumericShape::Int),
        EffectiveKind::Base(PropertyType::Decimal { scale, .. }) => u8::try_from(scale.0)
            .ok()
            .map(|scale| NumericShape::Decimal { scale }),
        EffectiveKind::Registry(_)
        | EffectiveKind::Unresolved
        | EffectiveKind::Base(
            PropertyType::Boolean {}
            | PropertyType::Text { .. }
            | PropertyType::Enum { .. }
            | PropertyType::Timestamp { .. }
            | PropertyType::Date {}
            | PropertyType::Duration {}
            | PropertyType::JsonExt { .. }
            | PropertyType::Record { .. }
            | PropertyType::Ref { .. }
            | PropertyType::DecimalBinding { .. },
        ) => None,
    }
}

pub(crate) fn extract_scaled_int(
    shape: NumericShape,
    value: Option<&RuntimeValue>,
) -> Result<i128, String> {
    let Some(raw) = value else {
        return Err("missing numeric property value".to_owned());
    };
    match (shape, raw) {
        (NumericShape::Int, RuntimeValue::Number(num)) => num
            .to_i64()
            .map(i128::from)
            .ok_or_else(|| "integer property value out of range".to_owned()),
        (NumericShape::Decimal { scale }, RuntimeValue::Number(num)) => {
            let num_scale = u8::try_from(num.scale())
                .map_err(|_err| "decimal scale out of range".to_owned())?;
            let dec = Dec::new(num.mantissa(), num_scale)
                .ok_or_else(|| "decimal value out of core range".to_owned())?;
            norn_core::persisted::rescale(dec, scale)
                .map(Dec::mantissa)
                .ok_or_else(|| "decimal value cannot be rescaled exactly".to_owned())
        }
        (NumericShape::Decimal { scale }, RuntimeValue::String(text)) => {
            let dec = Dec::parse(text)
                .ok_or_else(|| "invalid decimal text in derived aggregate".to_owned())?;
            norn_core::persisted::rescale(dec, scale)
                .map(Dec::mantissa)
                .ok_or_else(|| "decimal text cannot be rescaled exactly".to_owned())
        }
        _ => Err("property value does not match declared numeric kind".to_owned()),
    }
}

pub(crate) fn encode_scaled_int(shape: NumericShape, value: i128) -> Result<RuntimeValue, String> {
    match shape {
        NumericShape::Int => {
            let n = i64::try_from(value)
                .map_err(|_err| "derived integer aggregate overflow".to_owned())?;
            Ok(RuntimeValue::from(n))
        }
        NumericShape::Decimal { scale } => {
            let dec = Dec::new(value, scale)
                .ok_or_else(|| "derived decimal aggregate out of core range".to_owned())?;
            Ok(RuntimeValue::String(dec.to_string()))
        }
    }
}

fn collect_reads(
    block: &Block,
    program: &CoreProgram,
    reads: &mut BTreeMap<ReadPath, Option<CoreType>>,
) {
    for binding in &block.lets {
        match &binding.op {
            Op::Read { path } => {
                reads.insert(path.clone(), Some(binding.ty.clone()));
            }
            Op::Exists { path } => {
                reads.entry(path.clone()).or_insert(None);
            }
            Op::If {
                then, otherwise, ..
            } => {
                collect_reads(then, program, reads);
                collect_reads(otherwise, program, reads);
            }
            Op::Fold { step, .. } | Op::AgreeBy { step, .. } => {
                collect_reads(step, program, reads);
            }
            Op::Match { table, .. } => {
                if let Some(table) = program.tables.get(*table) {
                    for arm in table.arms.iter() {
                        if let Some(guard) = &arm.guard {
                            collect_reads(guard, program, reads);
                        }
                        collect_reads(&arm.body, program, reads);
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

pub(crate) fn eval_local_bool(program: &CoreProgram, row: &RuntimeObject) -> Result<bool, String> {
    if !program.params.is_empty() {
        return Err("derived aggregate predicate cannot take parameters".to_owned());
    }
    let mut read_types = BTreeMap::new();
    collect_reads(&program.body, program, &mut read_types);
    let mut aliases = BTreeMap::new();
    for path in read_types.keys() {
        if !path.hops.is_empty() {
            return Err(
                "derived aggregate predicate must read direct child fields only".to_owned(),
            );
        }
        aliases.insert(path.alias.clone(), ReadSource::Snapshot);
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
    let mut reads = Vec::with_capacity(read_types.len());
    for (path, ty) in &read_types {
        let raw = row
            .get(path.property.as_str())
            .filter(|value| **value != RuntimeValue::Null);
        let Some(raw) = raw else {
            continue;
        };
        let value = match ty {
            Some(CoreType::Option { inner }) => norn_core::persisted::core(inner, raw)
                .ok_or_else(|| format!("cannot decode optional read {}", path.property.as_str()))?,
            Some(ty) => norn_core::persisted::core(ty, raw)
                .ok_or_else(|| format!("cannot decode read {}", path.property.as_str()))?,
            None => Value::Bool(true),
        };
        reads.push((path, value));
    }
    let validated = ValidatedInputs::from_ordered_reads(&admitted, Vec::new(), reads)
        .map_err(|err| format!("derived aggregate predicate input error: {err:?}"))?;
    let report = eval(&admitted, &validated)
        .map_err(|err| format!("derived aggregate predicate eval error: {err:?}"))?;
    match report.exit {
        EvalExit::Value(Value::Bool(flag)) => Ok(flag),
        EvalExit::Value(_) => Err("derived aggregate predicate must return bool".to_owned()),
        EvalExit::Trap(site) => Err(format!("derived aggregate predicate trapped: {site:?}")),
        EvalExit::OutOfFuel => Err("derived aggregate predicate exceeded fuel budget".to_owned()),
    }
}

pub(crate) fn compute_contribution(
    catalog: &TypeCatalog<'_>,
    agg: &DerivedAggregate,
    row: &RuntimeObject,
) -> Result<i128, String> {
    if let Some(filter) = &agg.filter
        && !eval_local_bool(filter, row)?
    {
        return Ok(0);
    }
    match &agg.op {
        DerivedAggregateOp::Count {} => Ok(1),
        DerivedAggregateOp::Sum { field, negate_when } => {
            let shape = numeric_shape(catalog, &agg.from, field.as_str()).ok_or_else(|| {
                format!(
                    "derived aggregate source {}.{} is not numeric",
                    agg.from.as_str(),
                    field.as_str()
                )
            })?;
            let value = extract_scaled_int(shape, row.get(field.as_str()))?;
            if let Some(negate) = negate_when
                && eval_local_bool(negate, row)?
            {
                value
                    .checked_neg()
                    .ok_or_else(|| "derived aggregate negation overflow".to_owned())
            } else {
                Ok(value)
            }
        }
    }
}

struct KeyInterner {
    keys: BTreeMap<CanonicalKey, u64>,
    rev: BTreeMap<u64, FactKey>,
    next: u64,
}

impl KeyInterner {
    fn new() -> Self {
        Self {
            keys: BTreeMap::new(),
            rev: BTreeMap::new(),
            next: 1,
        }
    }

    fn intern(&mut self, key: CanonicalKey) -> u64 {
        if let Some(&id) = self.keys.get(&key) {
            return id;
        }
        let id = self.next;
        self.next = self.next.saturating_add(1);
        self.rev.insert(id, key.as_fact_key().clone());
        self.keys.insert(key, id);
        id
    }

    fn key_of(&self, id: u64) -> FactKey {
        self.rev
            .get(&id)
            .cloned()
            .unwrap_or_else(|| FactKey::new("core.Unknown", id.to_string()))
    }
}

fn agg_id_map(aggregates: &[DerivedAggregate]) -> BTreeMap<(ObjectTypeName, String), u64> {
    let mut map = BTreeMap::new();
    for (idx, agg) in aggregates.iter().enumerate() {
        let id = u64::try_from(idx).unwrap_or(u64::MAX).saturating_add(1);
        map.insert((agg.parent.clone(), agg.property.as_str().to_owned()), id);
    }
    map
}

type PendingLinksMap =
    BTreeMap<(CanonicalKey, String), (BTreeSet<CanonicalKey>, BTreeSet<CanonicalKey>)>;
type LinkPair = (Option<CanonicalKey>, Option<CanonicalKey>);

fn resolve_via_parents<V: CommitView + ?Sized>(
    model: CommitModel<'_, '_>,
    view: &V,
    child_key: &FactKey,
    child_canon: &CanonicalKey,
    presence: (bool, bool),
    via: &str,
    pending_links: &PendingLinksMap,
) -> Result<LinkPair, CommitError<V::Error>> {
    let (existed_before, exists_after) = presence;
    let mut pre_targets = BTreeSet::new();
    if existed_before {
        let Some(targets) = view
            .link_targets(child_canon.as_fact_key(), via)
            .map_err(CommitError::Host)?
        else {
            return Err(CommitError::DerivedAggregateViolation {
                key: child_key.clone(),
                reason: format!("cannot read pre-state targets of link `{via}`"),
            });
        };
        for target in targets {
            pre_targets.insert(model.canonical_key(&target.key.target));
        }
    }
    if pre_targets.len() > 1 {
        return Err(CommitError::DerivedAggregateViolation {
            key: child_key.clone(),
            reason: format!("link `{via}` has multiple pre-state parent targets"),
        });
    }
    let before_parent = pre_targets.iter().next().cloned();
    if !exists_after {
        return Ok((before_parent, None));
    }
    let mut post_targets = pre_targets;
    if let Some((adds, removes)) = pending_links.get(&(child_canon.clone(), via.to_owned())) {
        for removed in removes {
            post_targets.remove(removed);
        }
        for added in adds {
            post_targets.insert(added.clone());
        }
    }
    if post_targets.len() > 1 {
        return Err(CommitError::DerivedAggregateViolation {
            key: child_key.clone(),
            reason: format!("link `{via}` has multiple post-state parent targets"),
        });
    }
    let after_parent = post_targets.into_iter().next();
    Ok((before_parent, after_parent))
}

pub(crate) fn check<'tx, E, C, T, V: CommitView + ?Sized>(
    commit: &'tx CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
) -> Result<AggregateClosed<'tx>, CommitError<V::Error>> {
    let all_aggs = model.catalog.derived_aggregates();
    if all_aggs.is_empty() {
        return Ok(AggregateClosed {
            _commit: PhantomData,
        });
    }

    let agg_ids = agg_id_map(all_aggs);
    let mut interner = KeyInterner::new();
    let mut writes_by_canon: BTreeMap<CanonicalKey, &FactWrite> = BTreeMap::new();
    for write in &commit.writes {
        writes_by_canon.insert(model.canonical_key(&write.key), write);
    }

    let mut pending_links: BTreeMap<
        (CanonicalKey, String),
        (BTreeSet<CanonicalKey>, BTreeSet<CanonicalKey>),
    > = BTreeMap::new();
    for link in &commit.links {
        let src = model.canonical_key(&link.key.source);
        let dst = model.canonical_key(&link.key.target);
        let entry = pending_links
            .entry((src, link.key.link.clone()))
            .or_default();
        match link.mutation {
            LinkMutation::Add { .. } => {
                entry.0.insert(dst);
            }
            LinkMutation::Remove => {
                entry.1.insert(dst);
            }
        }
    }

    let mut parent_updates = Vec::new();
    let mut touched_children: BTreeMap<CanonicalKey, FactKey> = BTreeMap::new();

    for (canon, write) in &writes_by_canon {
        let canon_fk = canon.as_fact_key();
        let pre_version = view.version(canon_fk).map_err(CommitError::Host)?;
        let existed_before = pre_version != FactVersion::ABSENT;
        let pre_type = if existed_before {
            view.concrete(canon_fk)
                .map_err(CommitError::Host)?
                .unwrap_or_else(|| write.key.object_type.clone())
        } else {
            write.key.object_type.clone()
        };
        let exists_after = matches!(write.mutation, FactMutation::Put { .. });

        let mut parent_aggs: BTreeMap<(ObjectTypeName, String), &DerivedAggregate> =
            BTreeMap::new();
        if existed_before {
            for agg in model.catalog.derived_aggregates_for_parent(&pre_type) {
                parent_aggs.insert((agg.parent.clone(), agg.property.as_str().to_owned()), agg);
            }
        }
        if exists_after {
            for agg in model
                .catalog
                .derived_aggregates_for_parent(&write.key.object_type)
            {
                parent_aggs.insert((agg.parent.clone(), agg.property.as_str().to_owned()), agg);
            }
        }

        if !parent_aggs.is_empty() {
            let pre_values = if existed_before {
                view.object_values(canon_fk)
                    .map_err(CommitError::Host)?
                    .ok_or_else(|| CommitError::DerivedAggregateViolation {
                        key: write.key.clone(),
                        reason: "cannot read pre-state parent values".to_owned(),
                    })?
            } else {
                RuntimeObject::new()
            };
            let post_values = match &write.mutation {
                FactMutation::Put { values } => {
                    let (normalized, _) = model
                        .catalog
                        .normalized_object_values(&write.key.object_type, values)
                        .map_err(|err| CommitError::EffectiveValues {
                            key: write.key.clone(),
                            reason: err.to_string(),
                        })?;
                    normalized
                }
                FactMutation::Delete => RuntimeObject::new(),
            };
            let parent_id = interner.intern(canon.clone());
            for (agg_key, agg) in parent_aggs {
                let Some(&agg_id) = agg_ids.get(&agg_key) else {
                    continue;
                };
                let shape = numeric_shape(model.catalog, &agg.parent, agg.property.as_str())
                    .ok_or_else(|| CommitError::DerivedAggregateViolation {
                        key: write.key.clone(),
                        reason: format!(
                            "derived property {}.{} is not numeric",
                            agg.parent.as_str(),
                            agg.property.as_str()
                        ),
                    })?;
                let before_value = if existed_before {
                    extract_scaled_int(shape, pre_values.get(agg.property.as_str())).map_err(
                        |reason| CommitError::DerivedAggregateViolation {
                            key: write.key.clone(),
                            reason,
                        },
                    )?
                } else {
                    0
                };
                let after_value = if exists_after {
                    extract_scaled_int(shape, post_values.get(agg.property.as_str())).map_err(
                        |reason| CommitError::DerivedAggregateViolation {
                            key: write.key.clone(),
                            reason,
                        },
                    )?
                } else {
                    0
                };
                parent_updates.push(aggregate_core::ParentAggregateUpdate {
                    parent_id,
                    agg_id,
                    is_count: matches!(agg.op, DerivedAggregateOp::Count {}),
                    existed_before,
                    exists_after,
                    before_value,
                    after_value,
                });
            }
        }

        let is_child = (existed_before
            && !model
                .catalog
                .derived_aggregates_for_child(&pre_type)
                .is_empty())
            || (exists_after
                && !model
                    .catalog
                    .derived_aggregates_for_child(&write.key.object_type)
                    .is_empty());
        if is_child {
            touched_children.insert(canon.clone(), write.key.clone());
        }
    }

    for link in &commit.links {
        let src_canon = model.canonical_key(&link.key.source);
        if touched_children.contains_key(&src_canon) {
            continue;
        }
        let pre_version = view
            .version(src_canon.as_fact_key())
            .map_err(CommitError::Host)?;
        let src_type = if pre_version != FactVersion::ABSENT {
            view.concrete(src_canon.as_fact_key())
                .map_err(CommitError::Host)?
                .unwrap_or_else(|| link.key.source.object_type.clone())
        } else {
            link.key.source.object_type.clone()
        };
        let relevant = model
            .catalog
            .derived_aggregates_for_child(&src_type)
            .into_iter()
            .any(|agg| agg.via.as_str() == link.key.link);
        if relevant {
            touched_children.insert(src_canon, link.key.source.clone());
        }
    }

    let mut child_contribs = Vec::new();
    for (child_canon, child_key) in touched_children {
        let child_fk = child_canon.as_fact_key();
        let pre_version = view.version(child_fk).map_err(CommitError::Host)?;
        let existed_before = pre_version != FactVersion::ABSENT;
        let pre_type = if existed_before {
            Some(
                view.concrete(child_fk)
                    .map_err(CommitError::Host)?
                    .unwrap_or_else(|| child_key.object_type.clone()),
            )
        } else {
            None
        };
        let write = writes_by_canon.get(&child_canon).copied();
        let (exists_after, post_type) = match write {
            Some(w) => match &w.mutation {
                FactMutation::Put { .. } => (true, Some(w.key.object_type.clone())),
                FactMutation::Delete => (false, None),
            },
            None => (existed_before, pre_type.clone()),
        };

        let pre_row = if existed_before {
            Some(
                view.object_values(child_fk)
                    .map_err(CommitError::Host)?
                    .ok_or_else(|| CommitError::DerivedAggregateViolation {
                        key: child_key.clone(),
                        reason: "cannot read pre-state child values".to_owned(),
                    })?,
            )
        } else {
            None
        };
        let post_row = match write {
            Some(w) => match &w.mutation {
                FactMutation::Put { values } => {
                    let (normalized, _) = model
                        .catalog
                        .normalized_object_values(&w.key.object_type, values)
                        .map_err(|err| CommitError::EffectiveValues {
                            key: w.key.clone(),
                            reason: err.to_string(),
                        })?;
                    Some(normalized)
                }
                FactMutation::Delete => None,
            },
            None => pre_row.clone(),
        };

        let mut child_aggs: BTreeMap<(ObjectTypeName, String), &DerivedAggregate> = BTreeMap::new();
        if let Some(ty) = &pre_type {
            for agg in model.catalog.derived_aggregates_for_child(ty) {
                child_aggs.insert((agg.parent.clone(), agg.property.as_str().to_owned()), agg);
            }
        }
        if let Some(ty) = &post_type {
            for agg in model.catalog.derived_aggregates_for_child(ty) {
                child_aggs.insert((agg.parent.clone(), agg.property.as_str().to_owned()), agg);
            }
        }

        for (agg_key, agg) in child_aggs {
            let Some(&agg_id) = agg_ids.get(&agg_key) else {
                continue;
            };
            let pre_matches = pre_type
                .as_ref()
                .is_some_and(|ty| model.is_a(ty, &agg.from));
            let post_matches = post_type
                .as_ref()
                .is_some_and(|ty| model.is_a(ty, &agg.from));
            let (before_parent_key, after_parent_key) = resolve_via_parents(
                model,
                view,
                &child_key,
                &child_canon,
                (existed_before && pre_matches, exists_after && post_matches),
                agg.via.as_str(),
                &pending_links,
            )?;
            let before_parent = before_parent_key.map(|k| interner.intern(k)).unwrap_or(0);
            let after_parent = after_parent_key.map(|k| interner.intern(k)).unwrap_or(0);
            let before_value = if before_parent != 0
                && let Some(row) = &pre_row
            {
                compute_contribution(model.catalog, agg, row).map_err(|reason| {
                    CommitError::DerivedAggregateViolation {
                        key: child_key.clone(),
                        reason,
                    }
                })?
            } else {
                0
            };
            let after_value = if after_parent != 0
                && let Some(row) = &post_row
            {
                compute_contribution(model.catalog, agg, row).map_err(|reason| {
                    CommitError::DerivedAggregateViolation {
                        key: child_key.clone(),
                        reason,
                    }
                })?
            } else {
                0
            };
            child_contribs.push(aggregate_core::ChildContribution {
                agg_id,
                before_parent,
                after_parent,
                before_value,
                after_value,
            });
        }
    }

    if let Err(violation) = aggregate_core::check_aggregate_deltas(&parent_updates, &child_contribs)
    {
        let (key, reason) = match violation {
            aggregate_core::AggregateViolation::DeltaMismatch { parent_id, .. } => (
                interner.key_of(parent_id),
                "derived aggregate value does not match child deltas".to_owned(),
            ),
            aggregate_core::AggregateViolation::NegativeCount { parent_id, .. } => (
                interner.key_of(parent_id),
                "derived count aggregate cannot be negative".to_owned(),
            ),
            aggregate_core::AggregateViolation::MissingParentUpdate { parent_id, .. } => (
                interner.key_of(parent_id),
                "parent derived aggregate was not updated for child delta".to_owned(),
            ),
            aggregate_core::AggregateViolation::Overflow { parent_id, .. } => (
                interner.key_of(parent_id),
                "derived aggregate arithmetic overflow".to_owned(),
            ),
            aggregate_core::AggregateViolation::DuplicateParentUpdate { .. }
            | aggregate_core::AggregateViolation::InvalidId { .. }
            | aggregate_core::AggregateViolation::InvalidChildContribution { .. } => (
                FactKey::new("core.Aggregate", "commit"),
                format!("derived aggregate invariant violation: {violation:?}"),
            ),
        };
        return Err(CommitError::DerivedAggregateViolation { key, reason });
    }

    Ok(AggregateClosed {
        _commit: PhantomData,
    })
}
