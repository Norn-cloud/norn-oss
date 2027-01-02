use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::v2_ext::law_flow::{Writes, Written};
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::{CoreProgram, Op};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{IfcSummary, ImplicitRead, LabelExpr, LabelSet, WriteSite};
use norn_ir::v2::{ActionReversal, DerivedAggregateOp, ReversalOrder};
use norn_ir::{ObjectTypeName, PropertyId, RuntimeValue};

use crate::cell_host::{
    CellHost, FactKey, FactMutation, FactVersion, FactWrite, JsonObject, LinkKey, LinkMutation,
    LinkWrite,
};
use crate::commit::aggregate_guard::{
    compute_contribution, encode_scaled_int, extract_scaled_int, numeric_shape,
};
use crate::commit::{CanonicalKey, CommitModel};
use crate::decision_commit::TypeCatalog;
use crate::refusal::RefusalCategory;

use super::bind::{Linked, link_holder, read_target};
use super::rules::{LinkLog, V2Policy};
use super::{Bound, Refused, liveness_path, typed};

fn agg_refusal<X>(code: &str, message: &str) -> Refused<X> {
    typed(code, RefusalCategory::Precondition, message)
}

pub(super) struct KernelEffects {
    pub(super) active: bool,
    pub(super) write_sites: BTreeMap<(FactKey, PropertyId), Vec<LabelExpr>>,
    pub(super) decision_reads: Vec<LabelExpr>,
    pub(super) governed_bindings: BTreeSet<String>,
}

fn direct_program_reads(program: &CoreProgram) -> BTreeSet<String> {
    let mut props = BTreeSet::new();
    program.each_let(&mut |binding| {
        if let Op::Read { path } | Op::Exists { path } = &binding.op
            && path.hops.is_empty()
        {
            props.insert(path.property.as_str().to_owned());
        }
    });
    props
}

pub(super) fn kernel_links<'a>(
    catalog: &TypeCatalog<'a>,
    held: &ObjectTypeName,
) -> impl Iterator<Item = &'a str> + use<'a> {
    let on_event = catalog.reversals_for_event(held).into_iter();
    let on_event = on_event.flat_map(|spec| {
        let chain = spec.chain.iter();
        let chained = chain.flat_map(|chain| [&chain.previous_link, &chain.parent_link]);
        [&spec.link].into_iter().chain(chained)
    });
    let on_parent = catalog.reversals_for_parent(held).into_iter();
    let on_parent = on_parent.filter_map(|spec| Some(&spec.chain.as_ref()?.latest_link));
    on_event.chain(on_parent).map(norn_ir::LinkId::as_str)
}

fn join_expr(parts: Vec<LabelExpr>) -> LabelExpr {
    if parts.is_empty() {
        LabelExpr::Static {
            label: LabelSet::default(),
        }
    } else {
        LabelExpr::Join { parts }
    }
}

pub(super) fn check_catalog_consistency<X>(
    catalog: &TypeCatalog<'_>,
    policy: &V2Policy,
) -> Result<(), Refused<X>> {
    if catalog.derived_aggregates() != policy.derived_aggregates.as_slice()
        || catalog.reversals() != policy.reversals.as_slice()
    {
        return Err(agg_refusal(
            "core.model_mismatch",
            "installed catalog aggregate or reversal contracts do not match policy",
        ));
    }
    Ok(())
}

pub(super) fn register_kernel_writes(
    catalog: &TypeCatalog<'_>,
    policy: &V2Policy,
    labels: &LabelCatalog,
    reverses: Option<&ActionReversal>,
    bound: &[Bound],
    link_sources: &BTreeSet<&str>,
    action_writes: &mut Writes,
) -> KernelEffects {
    let mut effects = KernelEffects {
        active: reverses.is_some(),
        write_sites: BTreeMap::new(),
        decision_reads: Vec::new(),
        governed_bindings: BTreeSet::new(),
    };
    if catalog.derived_aggregates().is_empty() && catalog.reversals().is_empty() {
        return effects;
    }

    let mut agg_contrib_labels: BTreeMap<(ObjectTypeName, PropertyId), Vec<LabelExpr>> =
        BTreeMap::new();
    let mut rev_contrib_labels: BTreeMap<(ObjectTypeName, PropertyId), Vec<LabelExpr>> =
        BTreeMap::new();

    for row in bound {
        if catalog.is_kernel_active_type(&row.key.object_type) {
            effects.active = true;
        }
        let child_aggs = catalog.derived_aggregates_for_child(&row.key.object_type);
        for agg in child_aggs {
            let mut static_label = policy.object_label(labels, &row.key.object_type);
            let mut read_props = BTreeSet::new();
            if let Some(filter) = &agg.filter {
                read_props.extend(direct_program_reads(filter));
            }
            if let DerivedAggregateOp::Sum { field, negate_when } = &agg.op {
                read_props.insert(field.as_str().to_owned());
                if let Some(neg) = negate_when {
                    read_props.extend(direct_program_reads(neg));
                }
            }
            for prop in read_props {
                let p_lbl = policy.label(labels, &row.key.object_type, &prop);
                static_label = labels.join(&static_label, &p_lbl);
            }
            let mut parts = vec![LabelExpr::Static {
                label: static_label,
            }];
            if row.state.exists() {
                parts.push(LabelExpr::RowMarkings {
                    path: liveness_path(&row.name),
                });
            }
            let contrib = join_expr(parts);
            effects.decision_reads.push(contrib.clone());
            agg_contrib_labels
                .entry((agg.parent.clone(), agg.property.clone()))
                .or_default()
                .push(contrib);
        }

        let event_revs = catalog.reversals_for_event(&row.key.object_type);
        if !event_revs.is_empty() {
            let obj_label = policy.object_label(labels, &row.key.object_type);
            let mut parts = vec![LabelExpr::Static { label: obj_label }];
            if row.state.exists() {
                parts.push(LabelExpr::RowMarkings {
                    path: liveness_path(&row.name),
                });
            }
            let event_expr = join_expr(parts.clone());
            let is_target = reverses.is_some_and(|r| r.target == row.name);
            let is_produced = row.mode == BindingMode::Produce;
            let event_mutated = row.state.exists()
                && (is_target
                    || link_sources.contains(row.name.as_str())
                    || action_writes.keys().any(|(b, _)| b == &row.name));
            let mut decision_static = policy.object_label(labels, &row.key.object_type);
            if event_mutated {
                for spec in &event_revs {
                    let rev_lbl = policy.label(
                        labels,
                        &row.key.object_type,
                        spec.reversed_property.as_str(),
                    );
                    let is_rev_lbl = policy.label(
                        labels,
                        &row.key.object_type,
                        spec.is_reversal_property.as_str(),
                    );
                    decision_static = labels.join(&decision_static, &rev_lbl);
                    decision_static = labels.join(&decision_static, &is_rev_lbl);
                }
            }
            let mut decision_parts = vec![LabelExpr::Static {
                label: decision_static,
            }];
            if row.state.exists() {
                decision_parts.push(LabelExpr::RowMarkings {
                    path: liveness_path(&row.name),
                });
            }
            effects.decision_reads.push(join_expr(decision_parts));
            for spec in event_revs {
                if is_target || is_produced {
                    for prop in [&spec.reversed_property, &spec.is_reversal_property] {
                        action_writes.insert(
                            (row.name.clone(), prop.as_str().to_owned()),
                            Written {
                                label: LabelSet::default(),
                                program: None,
                                output: None,
                            },
                        );
                        effects
                            .write_sites
                            .entry((row.key.clone(), prop.clone()))
                            .or_default()
                            .push(event_expr.clone());
                    }
                    effects.governed_bindings.insert(row.name.clone());
                    if let Some(chain) = &spec.chain {
                        rev_contrib_labels
                            .entry((chain.parent.clone(), chain.revision_property.clone()))
                            .or_default()
                            .push(event_expr.clone());
                    }
                }
            }
        }
    }

    for row in bound {
        let parent_aggs = catalog.derived_aggregates_for_parent(&row.key.object_type);
        for agg in parent_aggs {
            let key = (agg.parent.clone(), agg.property.clone());
            let contribs = agg_contrib_labels.get(&key);
            if row.mode == BindingMode::Produce || contribs.is_some() {
                let mut parent_parts = vec![LabelExpr::Static {
                    label: policy.label(labels, &row.key.object_type, agg.property.as_str()),
                }];
                if row.state.exists() {
                    parent_parts.push(LabelExpr::RowMarkings {
                        path: liveness_path(&row.name),
                    });
                }
                effects.decision_reads.push(join_expr(parent_parts));
                action_writes.insert(
                    (row.name.clone(), agg.property.as_str().to_owned()),
                    Written {
                        label: LabelSet::default(),
                        program: None,
                        output: None,
                    },
                );
                let slot = effects
                    .write_sites
                    .entry((row.key.clone(), agg.property.clone()))
                    .or_default();
                if let Some(items) = contribs {
                    slot.extend(items.iter().cloned());
                }
                effects.governed_bindings.insert(row.name.clone());
            }
        }
        let parent_revs = catalog.reversals_for_parent(&row.key.object_type);
        for spec in parent_revs {
            let Some(chain) = &spec.chain else {
                continue;
            };
            let key = (chain.parent.clone(), chain.revision_property.clone());
            let contribs = rev_contrib_labels.get(&key);
            if row.mode == BindingMode::Produce || contribs.is_some() {
                let mut parent_parts = vec![LabelExpr::Static {
                    label: policy.label(
                        labels,
                        &row.key.object_type,
                        chain.revision_property.as_str(),
                    ),
                }];
                if row.state.exists() {
                    parent_parts.push(LabelExpr::RowMarkings {
                        path: liveness_path(&row.name),
                    });
                }
                effects.decision_reads.push(join_expr(parent_parts));
                action_writes.insert(
                    (
                        row.name.clone(),
                        chain.revision_property.as_str().to_owned(),
                    ),
                    Written {
                        label: LabelSet::default(),
                        program: None,
                        output: None,
                    },
                );
                let slot = effects
                    .write_sites
                    .entry((row.key.clone(), chain.revision_property.clone()))
                    .or_default();
                if let Some(items) = contribs {
                    slot.extend(items.iter().cloned());
                }
                effects.governed_bindings.insert(row.name.clone());
            }
        }
    }

    effects
}

pub(super) fn summarize_kernel_writes(
    effects: &KernelEffects,
    policy: &V2Policy,
    labels: &LabelCatalog,
    summary: &mut IfcSummary,
    sinks: &mut BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
) -> Vec<FactKey> {
    let guard = ValueId::from_raw(0);
    for label in &effects.decision_reads {
        summary.implicit_reads.push(ImplicitRead {
            guard,
            label: label.clone(),
        });
    }
    let mut targets = Vec::with_capacity(effects.write_sites.len());
    for ((key, property), parts) in &effects.write_sites {
        let sink = policy.label(labels, &key.object_type, property.as_str());
        sinks.insert((key.object_type.clone(), property.clone()), sink);
        summary.writes.push(WriteSite {
            object_type: key.object_type.clone(),
            property: property.clone(),
            value: guard,
            label: join_expr(parts.clone()),
        });
        targets.push(key.clone());
    }
    targets
}

pub(super) fn seed_produced_kernel_fields<X>(
    catalog: &TypeCatalog<'_>,
    reverses: Option<&ActionReversal>,
    bound: &[Bound],
    pending: &mut BTreeMap<FactKey, JsonObject>,
    written_props: &mut BTreeMap<FactKey, BTreeSet<String>>,
) -> Result<(), Refused<X>> {
    if catalog.derived_aggregates().is_empty() && catalog.reversals().is_empty() {
        return Ok(());
    }
    let rev_produced = reverses.map(|r| r.produced.as_str());
    for row in bound.iter().filter(|b| b.mode == BindingMode::Produce) {
        let Some(vals) = pending.get_mut(&row.key) else {
            continue;
        };
        let props = written_props.entry(row.key.clone()).or_default();
        for agg in catalog.derived_aggregates_for_parent(&row.key.object_type) {
            if !vals.contains_key(agg.property.as_str()) {
                let shape = numeric_shape(catalog, &agg.parent, agg.property.as_str()).ok_or_else(
                    || {
                        agg_refusal(
                            "core.aggregate",
                            "derived aggregate property is not numeric",
                        )
                    },
                )?;
                let zero = encode_scaled_int(shape, 0)
                    .map_err(|msg| agg_refusal("core.aggregate", &msg))?;
                vals.insert(agg.property.as_str().to_owned(), zero);
                props.insert(agg.property.as_str().to_owned());
            }
        }
        for spec in catalog.reversals_for_parent(&row.key.object_type) {
            if let Some(chain) = &spec.chain
                && !vals.contains_key(chain.revision_property.as_str())
            {
                vals.insert(
                    chain.revision_property.as_str().to_owned(),
                    RuntimeValue::from(0_i64),
                );
                props.insert(chain.revision_property.as_str().to_owned());
            }
        }
        for spec in catalog.reversals_for_event(&row.key.object_type) {
            let is_rev = rev_produced == Some(row.name.as_str());
            vals.entry(spec.reversed_property.as_str().to_owned())
                .or_insert(RuntimeValue::Bool(false));
            vals.entry(spec.is_reversal_property.as_str().to_owned())
                .or_insert(RuntimeValue::Bool(is_rev));
            props.insert(spec.reversed_property.as_str().to_owned());
            props.insert(spec.is_reversal_property.as_str().to_owned());
        }
    }
    Ok(())
}

fn upsert_fact_write<X>(
    model: CommitModel<'_, '_>,
    fact_writes: &mut Vec<FactWrite>,
    key: &FactKey,
    expected: FactVersion,
    values: JsonObject,
) -> Result<(), Refused<X>> {
    let canon = model.canonical_key(key);
    if let Some(existing) = fact_writes
        .iter_mut()
        .find(|w| model.canonical_key(&w.key) == canon)
    {
        if matches!(existing.mutation, FactMutation::Delete) {
            return Err(agg_refusal(
                "core.deleted_parent",
                &format!("cannot update deleted record {key}"),
            ));
        }
        existing.mutation = FactMutation::Put { values };
    } else {
        fact_writes.push(FactWrite {
            key: key.clone(),
            expected,
            mutation: FactMutation::Put { values },
        });
    }
    Ok(())
}

fn remove_link_writes_for(
    model: CommitModel<'_, '_>,
    link_writes: &mut Vec<LinkWrite>,
    source: &FactKey,
    link: &str,
) {
    let src_canon = model.canonical_key(source);
    link_writes
        .retain(|w| !(model.canonical_key(&w.key.source) == src_canon && w.key.link == link));
}

fn pending_link_target(
    link_writes: &[LinkWrite],
    model: CommitModel<'_, '_>,
    source: &FactKey,
    link: &str,
) -> Option<FactKey> {
    let src_canon = model.canonical_key(source);
    let mut added: Option<FactKey> = None;
    for write in link_writes {
        if model.canonical_key(&write.key.source) == src_canon && write.key.link == link {
            match write.mutation {
                LinkMutation::Add { .. } => added = Some(write.key.target.clone()),
                LinkMutation::Remove => {
                    if added.as_ref().is_some_and(|a| {
                        model.canonical_key(a) == model.canonical_key(&write.key.target)
                    }) {
                        added = None;
                    }
                }
            }
        }
    }
    added
}

fn ensure_bound_row<H: CellHost + ?Sized>(
    host: &H,
    model: CommitModel<'_, '_>,
    key: &FactKey,
    bound: &[Bound],
    pending: &mut BTreeMap<FactKey, JsonObject>,
    fact_writes: &mut Vec<FactWrite>,
) -> Result<(FactKey, FactVersion), Refused<H::Error>> {
    let canon = model.canonical_key(key);
    let row = bound
        .iter()
        .find(|b| model.canonical_key(&b.key) == canon)
        .ok_or_else(|| {
            agg_refusal(
                "core.parent_not_bound",
                &format!(
                    "action must pin or produce parent `{}` to update its derived or chain fields",
                    key.object_type.as_str()
                ),
            )
        })?;
    if row.mode != BindingMode::Produce && !row.state.exists() {
        return Err(agg_refusal(
            "core.missing_parent",
            "referenced parent record does not exist",
        ));
    }
    if let Some(existing) = fact_writes
        .iter()
        .find(|w| model.canonical_key(&w.key) == canon)
    {
        let existing_key = existing.key.clone();
        let expected = existing.expected;
        pending
            .entry(existing_key.clone())
            .or_insert_with(|| row.state.carried().cloned().unwrap_or_default());
        return Ok((existing_key, expected));
    }
    if let Some(existing_key) = pending
        .keys()
        .find(|k| model.canonical_key(k) == canon)
        .cloned()
    {
        let values = pending
            .get(&existing_key)
            .cloned()
            .unwrap_or_else(|| row.state.carried().cloned().unwrap_or_default());
        upsert_fact_write(model, fact_writes, &existing_key, row.state.version, values)?;
        return Ok((existing_key, row.state.version));
    }
    let target_key = if row.mode == BindingMode::Produce {
        row.key.clone()
    } else {
        let concrete = host
            .load_bounded(canon.as_fact_key(), u64::MAX)
            .map_err(super::super::host_failure)?
            .and_then(|bounded| bounded.concrete_type)
            .unwrap_or_else(|| row.key.object_type.clone());
        FactKey::new(concrete.as_str(), row.key.key.clone())
    };
    let values = pending
        .entry(target_key.clone())
        .or_insert_with(|| row.state.carried().cloned().unwrap_or_default())
        .clone();
    upsert_fact_write(model, fact_writes, &target_key, row.state.version, values)?;
    Ok((target_key, row.state.version))
}

fn read_single_pre_link<H: CellHost + ?Sized>(
    host: &H,
    policy: &V2Policy,
    source: &FactKey,
    link: &str,
    log: &LinkLog,
) -> Result<Option<FactKey>, Refused<H::Error>> {
    let Some(holder) = link_holder(host, policy, source, link)? else {
        return Err(agg_refusal(
            "core.read",
            &format!("cannot resolve link holder for `{link}` on {source}"),
        ));
    };
    match read_target(host, &holder, link, log)? {
        Linked::To(target) => Ok(Some(target)),
        Linked::Empty => Ok(None),
        Linked::Unknown => Err(agg_refusal(
            "core.read",
            &format!("cannot read link `{link}` from {source}"),
        )),
    }
}

fn read_bool_field<X>(values: &JsonObject, property: &str) -> Result<bool, Refused<X>> {
    match values.get(property) {
        Some(RuntimeValue::Bool(flag)) => Ok(*flag),
        _ => Err(agg_refusal(
            "core.reversal",
            &format!("malformed or missing boolean reversal field `{property}`"),
        )),
    }
}

fn read_rev_field<X>(values: &JsonObject, property: &str) -> Result<i64, Refused<X>> {
    match values.get(property) {
        Some(RuntimeValue::Number(num)) => num.to_i64().ok_or_else(|| {
            agg_refusal(
                "core.reversal",
                &format!("revision field `{property}` out of i64 range"),
            )
        }),
        _ => Err(agg_refusal(
            "core.reversal",
            &format!("malformed or missing integer revision field `{property}`"),
        )),
    }
}

pub(super) struct StageState<'a> {
    pub(super) pending: &'a mut BTreeMap<FactKey, JsonObject>,
    pub(super) written_props: &'a mut BTreeMap<FactKey, BTreeSet<String>>,
    pub(super) fact_writes: &'a mut Vec<FactWrite>,
    pub(super) link_writes: &'a mut Vec<LinkWrite>,
    pub(super) touched_rows: &'a mut BTreeSet<FactKey>,
}

pub(super) fn stage_reversals<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    policy: &V2Policy,
    reverses: Option<&ActionReversal>,
    bound: &[Bound],
    log: &LinkLog,
    state: &mut StageState<'_>,
) -> Result<bool, Refused<H::Error>> {
    let all_specs = catalog.reversals();
    if all_specs.is_empty() {
        if reverses.is_some() {
            return Err(agg_refusal(
                "core.not_reversible",
                "reversal action targets a model with no declared reversal contracts",
            ));
        }
        return Ok(false);
    }
    let StageState {
        pending,
        written_props,
        fact_writes,
        link_writes,
        touched_rows,
    } = state;
    let model = CommitModel::new(catalog);
    let mut staged_links = false;

    for row in bound.iter().filter(|b| b.mode == BindingMode::Produce) {
        for spec in catalog.reversals_for_parent(&row.key.object_type) {
            if let Some(chain) = &spec.chain
                && let Some(values) = pending.get_mut(&row.key)
            {
                values.insert(
                    chain.revision_property.as_str().to_owned(),
                    RuntimeValue::from(0_i64),
                );
                written_props
                    .entry(row.key.clone())
                    .or_default()
                    .insert(chain.revision_property.as_str().to_owned());
                let updated = values.clone();
                upsert_fact_write(model, fact_writes, &row.key, FactVersion::ABSENT, updated)?;
                touched_rows.insert(row.key.clone());
            }
        }
    }

    let mut reversal_produced_names: BTreeSet<&str> = BTreeSet::new();
    let mut current_chain_head: BTreeMap<(CanonicalKey, String), Option<FactKey>> = BTreeMap::new();
    let mut pre_existing_chain_head: BTreeMap<(CanonicalKey, String), Option<FactKey>> =
        BTreeMap::new();

    if let Some(rev) = reverses {
        let target = bound
            .iter()
            .find(|b| b.name == rev.target && b.mode == BindingMode::Pin)
            .ok_or_else(|| {
                agg_refusal(
                    "core.reversal_target",
                    "reversal action must pin its target event",
                )
            })?;
        let produced = bound
            .iter()
            .find(|b| b.name == rev.produced && b.mode == BindingMode::Produce)
            .ok_or_else(|| {
                agg_refusal(
                    "core.reversal_produced",
                    "reversal action must produce a compensating event",
                )
            })?;
        reversal_produced_names.insert(produced.name.as_str());
        let specs = catalog.reversals_for_event(&target.key.object_type);
        if specs.is_empty() {
            return Err(agg_refusal(
                "core.not_reversible",
                "reversal target type does not declare reversible semantics",
            ));
        }
        let target_pre = target
            .state
            .carried()
            .ok_or_else(|| agg_refusal("core.reversal_target", "reversal target does not exist"))?;
        for spec in specs {
            if read_bool_field(target_pre, spec.reversed_property.as_str())? {
                return Err(agg_refusal(
                    "core.already_reversed",
                    "event has already been reversed",
                ));
            }
            if read_bool_field(target_pre, spec.is_reversal_property.as_str())? {
                return Err(agg_refusal(
                    "core.reversing_a_reversal",
                    "a reversal event cannot itself be reversed",
                ));
            }

            let (target_fk, target_ver) =
                ensure_bound_row(host, model, &target.key, bound, pending, fact_writes)?;
            if let Some(t_vals) = pending.get_mut(&target_fk) {
                t_vals.insert(
                    spec.reversed_property.as_str().to_owned(),
                    RuntimeValue::Bool(true),
                );
                written_props
                    .entry(target_fk.clone())
                    .or_default()
                    .insert(spec.reversed_property.as_str().to_owned());
                let cloned = t_vals.clone();
                upsert_fact_write(model, fact_writes, &target_fk, target_ver, cloned)?;
                touched_rows.insert(target_fk.clone());
            }

            if let Some(p_vals) = pending.get_mut(&produced.key) {
                p_vals.insert(
                    spec.is_reversal_property.as_str().to_owned(),
                    RuntimeValue::Bool(true),
                );
                p_vals.insert(
                    spec.reversed_property.as_str().to_owned(),
                    RuntimeValue::Bool(false),
                );
                let props = written_props.entry(produced.key.clone()).or_default();
                props.insert(spec.is_reversal_property.as_str().to_owned());
                props.insert(spec.reversed_property.as_str().to_owned());
                let cloned = p_vals.clone();
                upsert_fact_write(
                    model,
                    fact_writes,
                    &produced.key,
                    FactVersion::ABSENT,
                    cloned,
                )?;
                touched_rows.insert(produced.key.clone());
            }

            remove_link_writes_for(model, link_writes, &produced.key, spec.link.as_str());
            let rev_link_key =
                LinkKey::new(produced.key.clone(), spec.link.as_str(), target_fk.clone());
            let rev_link_expected = host
                .load_link(&rev_link_key)
                .map_err(super::super::host_failure)?
                .version;
            link_writes.push(LinkWrite {
                key: rev_link_key,
                expected: rev_link_expected,
                mutation: LinkMutation::Add {
                    values: JsonObject::new(),
                },
            });
            staged_links = true;

            if spec.order == ReversalOrder::LatestFirst
                && let Some(chain) = &spec.chain
            {
                remove_link_writes_for(
                    model,
                    link_writes,
                    &produced.key,
                    chain.previous_link.as_str(),
                );
                let Some(parent_key) = read_single_pre_link(
                    host,
                    policy,
                    &target_fk,
                    chain.parent_link.as_str(),
                    log,
                )?
                else {
                    return Err(agg_refusal(
                        "core.reversal_parent",
                        "reversal target has no parent link for latest_first chain",
                    ));
                };
                let (parent_fk, parent_ver) =
                    ensure_bound_row(host, model, &parent_key, bound, pending, fact_writes)?;

                if let Some(written_parent) = pending_link_target(
                    link_writes,
                    model,
                    &produced.key,
                    chain.parent_link.as_str(),
                ) {
                    if model.canonical_key(&written_parent) != model.canonical_key(&parent_fk) {
                        return Err(agg_refusal(
                            "core.reversal_parent_mismatch",
                            "reversal event parent does not match target parent",
                        ));
                    }
                } else {
                    let parent_link_key = LinkKey::new(
                        produced.key.clone(),
                        chain.parent_link.as_str(),
                        parent_fk.clone(),
                    );
                    let parent_link_expected = host
                        .load_link(&parent_link_key)
                        .map_err(super::super::host_failure)?
                        .version;
                    link_writes.push(LinkWrite {
                        key: parent_link_key,
                        expected: parent_link_expected,
                        mutation: LinkMutation::Add {
                            values: JsonObject::new(),
                        },
                    });
                }

                let target_prev = read_single_pre_link(
                    host,
                    policy,
                    &target_fk,
                    chain.previous_link.as_str(),
                    log,
                )?;
                let parent_canon = model.canonical_key(&parent_fk);
                let head_key = (parent_canon, chain.latest_link.as_str().to_owned());
                let cur_head = if let Some(cached) = current_chain_head.get(&head_key) {
                    cached.clone()
                } else {
                    let loaded = read_single_pre_link(
                        host,
                        policy,
                        &parent_fk,
                        chain.latest_link.as_str(),
                        log,
                    )?;
                    pre_existing_chain_head.insert(head_key.clone(), loaded.clone());
                    loaded
                };
                let Some(head_fk) = cur_head else {
                    return Err(agg_refusal(
                        "core.not_latest_head",
                        "latest_first reversal target is not the current chain head",
                    ));
                };
                if model.canonical_key(&head_fk) != model.canonical_key(&target_fk) {
                    return Err(agg_refusal(
                        "core.not_latest_head",
                        "latest_first reversal must target the latest unreversed event",
                    ));
                }

                if let Some(par_vals) = pending.get_mut(&parent_fk) {
                    let cur_rev = read_rev_field(par_vals, chain.revision_property.as_str())?;
                    let next_rev = cur_rev.checked_add(1).ok_or_else(|| {
                        agg_refusal("core.out_of_range", "reversal chain revision overflow")
                    })?;
                    par_vals.insert(
                        chain.revision_property.as_str().to_owned(),
                        RuntimeValue::from(next_rev),
                    );
                    written_props
                        .entry(parent_fk.clone())
                        .or_default()
                        .insert(chain.revision_property.as_str().to_owned());
                    let cloned = par_vals.clone();
                    upsert_fact_write(model, fact_writes, &parent_fk, parent_ver, cloned)?;
                    touched_rows.insert(parent_fk);
                }
                current_chain_head.insert(head_key, target_prev);
            }
        }
    }

    for row in bound.iter().filter(|b| {
        b.mode == BindingMode::Produce && !reversal_produced_names.contains(b.name.as_str())
    }) {
        let specs = catalog.reversals_for_event(&row.key.object_type);
        if specs.is_empty() {
            continue;
        }
        for spec in specs {
            remove_link_writes_for(model, link_writes, &row.key, spec.link.as_str());
            if let Some(e_vals) = pending.get_mut(&row.key) {
                e_vals.insert(
                    spec.is_reversal_property.as_str().to_owned(),
                    RuntimeValue::Bool(false),
                );
                e_vals.insert(
                    spec.reversed_property.as_str().to_owned(),
                    RuntimeValue::Bool(false),
                );
                let props = written_props.entry(row.key.clone()).or_default();
                props.insert(spec.is_reversal_property.as_str().to_owned());
                props.insert(spec.reversed_property.as_str().to_owned());
                let cloned = e_vals.clone();
                upsert_fact_write(model, fact_writes, &row.key, FactVersion::ABSENT, cloned)?;
                touched_rows.insert(row.key.clone());
            }

            if spec.order == ReversalOrder::LatestFirst
                && let Some(chain) = &spec.chain
            {
                let Some(parent_key) =
                    pending_link_target(link_writes, model, &row.key, chain.parent_link.as_str())
                else {
                    return Err(agg_refusal(
                        "core.reversal_parent",
                        "latest_first event must link to its parent on creation",
                    ));
                };
                let (parent_fk, parent_ver) =
                    ensure_bound_row(host, model, &parent_key, bound, pending, fact_writes)?;
                let parent_canon = model.canonical_key(&parent_fk);
                let head_key = (parent_canon, chain.latest_link.as_str().to_owned());
                let parent_is_new = parent_ver == FactVersion::ABSENT;
                let cur_head = if let Some(cached) = current_chain_head.get(&head_key) {
                    cached.clone()
                } else if parent_is_new {
                    pre_existing_chain_head.insert(head_key.clone(), None);
                    None
                } else {
                    let loaded = read_single_pre_link(
                        host,
                        policy,
                        &parent_fk,
                        chain.latest_link.as_str(),
                        log,
                    )?;
                    pre_existing_chain_head.insert(head_key.clone(), loaded.clone());
                    loaded
                };

                remove_link_writes_for(model, link_writes, &row.key, chain.previous_link.as_str());
                if let Some(prev_fk) = cur_head {
                    let prev_link_key =
                        LinkKey::new(row.key.clone(), chain.previous_link.as_str(), prev_fk);
                    let prev_expected = host
                        .load_link(&prev_link_key)
                        .map_err(super::super::host_failure)?
                        .version;
                    link_writes.push(LinkWrite {
                        key: prev_link_key,
                        expected: prev_expected,
                        mutation: LinkMutation::Add {
                            values: JsonObject::new(),
                        },
                    });
                    staged_links = true;
                }

                if let Some(par_vals) = pending.get_mut(&parent_fk) {
                    let cur_rev = read_rev_field(par_vals, chain.revision_property.as_str())?;
                    let next_rev = cur_rev.checked_add(1).ok_or_else(|| {
                        agg_refusal("core.out_of_range", "reversal chain revision overflow")
                    })?;
                    par_vals.insert(
                        chain.revision_property.as_str().to_owned(),
                        RuntimeValue::from(next_rev),
                    );
                    written_props
                        .entry(parent_fk.clone())
                        .or_default()
                        .insert(chain.revision_property.as_str().to_owned());
                    let cloned = par_vals.clone();
                    upsert_fact_write(model, fact_writes, &parent_fk, parent_ver, cloned)?;
                    touched_rows.insert(parent_fk);
                }
                current_chain_head.insert(head_key, Some(row.key.clone()));
            }
        }
    }

    for ((parent_canon, latest_link), final_head) in current_chain_head {
        let pre_head = pre_existing_chain_head
            .get(&(parent_canon.clone(), latest_link.clone()))
            .cloned()
            .flatten();
        let parent_fk = bound
            .iter()
            .find(|b| model.canonical_key(&b.key) == parent_canon)
            .map_or_else(|| parent_canon.as_fact_key().clone(), |b| b.key.clone());
        remove_link_writes_for(model, link_writes, &parent_fk, &latest_link);
        if let Some(old_fk) = &pre_head
            && final_head
                .as_ref()
                .is_none_or(|new_fk| model.canonical_key(new_fk) != model.canonical_key(old_fk))
        {
            let link_key = LinkKey::new(parent_fk.clone(), latest_link.as_str(), old_fk.clone());
            let expected = host
                .load_link(&link_key)
                .map_err(super::super::host_failure)?
                .version;
            link_writes.push(LinkWrite {
                key: link_key,
                expected,
                mutation: LinkMutation::Remove,
            });
            staged_links = true;
        }
        if let Some(new_fk) = final_head
            && pre_head
                .as_ref()
                .is_none_or(|old_fk| model.canonical_key(old_fk) != model.canonical_key(&new_fk))
        {
            let link_key = LinkKey::new(parent_fk, latest_link, new_fk);
            let expected = host
                .load_link(&link_key)
                .map_err(super::super::host_failure)?
                .version;
            link_writes.push(LinkWrite {
                key: link_key,
                expected,
                mutation: LinkMutation::Add {
                    values: JsonObject::new(),
                },
            });
            staged_links = true;
        }
    }

    Ok(staged_links)
}

pub(super) fn stage_derived_aggregates<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    policy: &V2Policy,
    bound: &[Bound],
    log: &LinkLog,
    state: &mut StageState<'_>,
) -> Result<(), Refused<H::Error>> {
    if catalog.derived_aggregates().is_empty() {
        return Ok(());
    }
    let StageState {
        pending,
        written_props,
        fact_writes,
        link_writes,
        touched_rows,
    } = state;
    let model = CommitModel::new(catalog);

    let new_parents: Vec<FactKey> = fact_writes
        .iter()
        .filter(|w| {
            w.expected == FactVersion::ABSENT && matches!(w.mutation, FactMutation::Put { .. })
        })
        .map(|w| w.key.clone())
        .collect();
    for parent_key in new_parents {
        let aggs = catalog.derived_aggregates_for_parent(&parent_key.object_type);
        if aggs.is_empty() {
            continue;
        }
        if let Some(vals) = pending.get_mut(&parent_key) {
            for agg in aggs {
                let shape = numeric_shape(catalog, &agg.parent, agg.property.as_str()).ok_or_else(
                    || {
                        agg_refusal(
                            "core.aggregate",
                            "derived aggregate property is not numeric",
                        )
                    },
                )?;
                let zero = encode_scaled_int(shape, 0)
                    .map_err(|msg| agg_refusal("core.aggregate", &msg))?;
                vals.insert(agg.property.as_str().to_owned(), zero);
                written_props
                    .entry(parent_key.clone())
                    .or_default()
                    .insert(agg.property.as_str().to_owned());
            }
            let cloned = vals.clone();
            upsert_fact_write(model, fact_writes, &parent_key, FactVersion::ABSENT, cloned)?;
            touched_rows.insert(parent_key);
        }
    }

    let mut touched_children: BTreeMap<CanonicalKey, (FactKey, ObjectTypeName)> = BTreeMap::new();
    let resolve_concrete =
        |key: &FactKey, existed: bool| -> Result<ObjectTypeName, Refused<H::Error>> {
            if existed {
                let canon = model.canonical_key(key);
                if let Some(bounded) = host
                    .load_bounded(canon.as_fact_key(), u64::MAX)
                    .map_err(super::super::host_failure)?
                    && let Some(concrete) = bounded.concrete_type
                {
                    return Ok(concrete);
                }
            }
            Ok(key.object_type.clone())
        };
    for write in fact_writes.iter() {
        let existed = write.expected != FactVersion::ABSENT;
        let concrete = resolve_concrete(&write.key, existed)?;
        if !catalog.derived_aggregates_for_child(&concrete).is_empty() {
            touched_children.insert(
                model.canonical_key(&write.key),
                (write.key.clone(), concrete),
            );
        }
    }
    for link in link_writes.iter() {
        let src_canon = model.canonical_key(&link.key.source);
        if touched_children.contains_key(&src_canon) {
            continue;
        }
        let concrete = resolve_concrete(&link.key.source, true)?;
        let relevant = catalog
            .derived_aggregates_for_child(&concrete)
            .into_iter()
            .any(|agg| agg.via.as_str() == link.key.link);
        if relevant {
            touched_children.insert(src_canon, (link.key.source.clone(), concrete));
        }
    }

    let mut deltas: BTreeMap<(CanonicalKey, ObjectTypeName, String), (FactKey, i128)> =
        BTreeMap::new();
    for (child_canon, (child_key, child_concrete)) in touched_children {
        let write = fact_writes
            .iter()
            .find(|w| model.canonical_key(&w.key) == child_canon);
        let existed_before = match write {
            Some(w) => w.expected != FactVersion::ABSENT,
            None => true,
        };
        let exists_after = match write {
            Some(w) => matches!(w.mutation, FactMutation::Put { .. }),
            None => true,
        };

        let pre_row = if existed_before {
            if let Some(row) = bound
                .iter()
                .find(|b| model.canonical_key(&b.key) == child_canon)
            {
                row.state.carried().cloned()
            } else {
                host.load(&child_key)
                    .map_err(super::super::host_failure)?
                    .values
            }
        } else {
            None
        };
        let post_row = if exists_after {
            let raw = pending
                .iter()
                .find(|(k, _)| model.canonical_key(k) == child_canon)
                .map(|(_, v)| v.clone())
                .or_else(|| pre_row.clone());
            match raw {
                Some(vals) => {
                    let (normalized, _) = catalog
                        .normalized_object_values(&child_concrete, &vals)
                        .map_err(|err| agg_refusal("core.aggregate", &err.to_string()))?;
                    Some(normalized)
                }
                None => None,
            }
        } else {
            None
        };

        for agg in catalog.derived_aggregates_for_child(&child_concrete) {
            let before_parent = if existed_before {
                read_single_pre_link(host, policy, &child_key, agg.via.as_str(), log)?
            } else {
                None
            };
            let after_parent = if exists_after {
                let mut cur = before_parent.clone();
                for lw in link_writes.iter() {
                    if model.canonical_key(&lw.key.source) == child_canon
                        && lw.key.link == agg.via.as_str()
                    {
                        match lw.mutation {
                            LinkMutation::Remove => {
                                if cur.as_ref().is_some_and(|p| {
                                    model.canonical_key(p) == model.canonical_key(&lw.key.target)
                                }) {
                                    cur = None;
                                }
                            }
                            LinkMutation::Add { .. } => {
                                cur = Some(lw.key.target.clone());
                            }
                        }
                    }
                }
                cur
            } else {
                None
            };

            let before_val = if before_parent.is_some()
                && let Some(row) = &pre_row
            {
                compute_contribution(catalog, agg, row)
                    .map_err(|msg| agg_refusal("core.aggregate", &msg))?
            } else {
                0
            };
            let after_val = if after_parent.is_some()
                && let Some(row) = &post_row
            {
                compute_contribution(catalog, agg, row)
                    .map_err(|msg| agg_refusal("core.aggregate", &msg))?
            } else {
                0
            };

            if let Some(bp) = before_parent
                && before_val != 0
            {
                let bp_canon = model.canonical_key(&bp);
                let entry = deltas
                    .entry((
                        bp_canon,
                        agg.parent.clone(),
                        agg.property.as_str().to_owned(),
                    ))
                    .or_insert_with(|| (bp, 0));
                entry.1 = entry.1.checked_sub(before_val).ok_or_else(|| {
                    agg_refusal("core.out_of_range", "derived aggregate overflow")
                })?;
            }
            if let Some(ap) = after_parent
                && after_val != 0
            {
                let ap_canon = model.canonical_key(&ap);
                let entry = deltas
                    .entry((
                        ap_canon,
                        agg.parent.clone(),
                        agg.property.as_str().to_owned(),
                    ))
                    .or_insert_with(|| (ap, 0));
                entry.1 = entry.1.checked_add(after_val).ok_or_else(|| {
                    agg_refusal("core.out_of_range", "derived aggregate overflow")
                })?;
            }
        }
    }

    for ((_, agg_parent, prop_name), (parent_key, delta)) in deltas {
        if delta == 0 {
            continue;
        }
        let (parent_fk, parent_ver) =
            ensure_bound_row(host, model, &parent_key, bound, pending, fact_writes)?;
        let shape = numeric_shape(catalog, &agg_parent, &prop_name).ok_or_else(|| {
            agg_refusal(
                "core.aggregate",
                "derived aggregate property is not numeric",
            )
        })?;
        if let Some(vals) = pending.get_mut(&parent_fk) {
            let cur = extract_scaled_int(shape, vals.get(&prop_name))
                .map_err(|msg| agg_refusal("core.aggregate", &msg))?;
            let next = cur
                .checked_add(delta)
                .ok_or_else(|| agg_refusal("core.out_of_range", "derived aggregate overflow"))?;
            let encoded = encode_scaled_int(shape, next)
                .map_err(|msg| agg_refusal("core.out_of_range", &msg))?;
            vals.insert(prop_name.clone(), encoded);
            written_props
                .entry(parent_fk.clone())
                .or_default()
                .insert(prop_name);
            let cloned = vals.clone();
            upsert_fact_write(model, fact_writes, &parent_fk, parent_ver, cloned)?;
            touched_rows.insert(parent_fk);
        }
    }

    Ok(())
}

#[cfg(test)]
#[test]
fn every_link_the_kernel_writes_is_named_for_the_type_that_holds_it() {
    use serde_json::json;
    let types: Vec<norn_ir::ObjectTypeDef> = serde_json::from_value(json!([
        {"name": "demo.Entry", "properties": []},
        {"name": "demo.Special", "extends": "demo.Entry", "properties": []},
        {"name": "demo.Account", "properties": []},
        {"name": "demo.Other", "properties": []}
    ]))
    .unwrap_or_default();
    assert_eq!(types.len(), 4);
    let domain = ["demo.Entry", "demo.Special", "demo.Account", "demo.Other"]
        .into_iter()
        .flat_map(|held| [(held, false), (held, true)]);
    norn_testkit::finite::check_property(domain, |(held, chained)| {
        let mut spec = json!({"event": "demo.Entry", "link": "undoes",
            "reversedProperty": "undone", "isReversalProperty": "undoing"});
        if chained && let Some(spec) = spec.as_object_mut() {
            let chain = json!({"parent": "demo.Account", "parentLink": "account",
                "previousLink": "before", "latestLink": "latest", "revisionProperty": "revision"});
            spec.insert("order".to_owned(), json!("latest_first"));
            spec.insert("chain".to_owned(), chain);
        }
        let specs: Vec<norn_ir::v2::ReversalSpec> =
            serde_json::from_value(json!([spec])).unwrap_or_default();
        let catalog = TypeCatalog::new(&types).with_reversals(&specs);
        let found: BTreeSet<_> = kernel_links(&catalog, &ObjectTypeName(held.to_owned())).collect();
        let expected: &[&str] = match (held, chained) {
            ("demo.Entry" | "demo.Special", false) => &["undoes"],
            ("demo.Entry" | "demo.Special", true) => &["undoes", "before", "account"],
            ("demo.Account", true) => &["latest"],
            _ => &[],
        };
        assert_eq!(
            found,
            expected.iter().copied().collect(),
            "{held} {chained}"
        );
    });
}
