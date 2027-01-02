use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::{ActionReversal, DerivedAggregate, ReversalOrder, ReversalSpec};
use norn_ir::{ObjectTypeName, RuntimeValue};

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

use super::bind::{Linked, read_target};
use super::rules::{LinkLog, V2Policy};
use super::stored::Stored;
use super::{Bound, Refused, typed};

fn agg_refusal<X>(code: &str, message: &str) -> Refused<X> {
    typed(code, RefusalCategory::Precondition, message)
}

fn upsert_fact_write(
    fact_writes: &mut Vec<FactWrite>,
    key: &FactKey,
    expected: FactVersion,
    values: JsonObject,
) {
    if let Some(existing) = fact_writes.iter_mut().find(|w| w.key == *key) {
        existing.mutation = FactMutation::Put { values };
    } else {
        fact_writes.push(FactWrite {
            key: key.clone(),
            expected,
            mutation: FactMutation::Put { values },
        });
    }
}

fn remove_link_writes_for(link_writes: &mut Vec<LinkWrite>, source: &FactKey, link: &str) {
    link_writes.retain(|w| !(w.key.source == *source && w.key.link == link));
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

fn ensure_loaded_row<H: CellHost + ?Sized>(
    host: &H,
    key: &FactKey,
    bound: &[Bound],
    pending: &mut BTreeMap<FactKey, JsonObject>,
    extra_bounds: &mut Vec<Bound>,
    fact_writes: &mut Vec<FactWrite>,
) -> Result<FactVersion, Refused<H::Error>> {
    if let Some(existing) = fact_writes.iter().find(|w| w.key == *key) {
        return Ok(existing.expected);
    }
    if let Some(row) = bound.iter().find(|b| b.key == *key) {
        if !row.state.exists() {
            return Err(agg_refusal(
                "core.missing_parent",
                &format!("referenced record {key} does not exist"),
            ));
        }
        let values = pending
            .entry(key.clone())
            .or_insert_with(|| row.state.carried().cloned().unwrap_or_default())
            .clone();
        upsert_fact_write(fact_writes, key, row.state.version, values);
        return Ok(row.state.version);
    }
    if let Some(row) = extra_bounds.iter().find(|b| b.key == *key) {
        return Ok(row.state.version);
    }
    let state = host.load(key).map_err(super::super::host_failure)?;
    if !state.exists() {
        return Err(agg_refusal(
            "core.missing_parent",
            &format!("referenced record {key} does not exist"),
        ));
    }
    let version = state.version;
    let values = state.values.clone().unwrap_or_default();
    let idx = extra_bounds.len();
    extra_bounds.push(Bound {
        name: format!("__kernel_{idx}"),
        mode: BindingMode::Pin,
        key: key.clone(),
        state: Stored::from(state),
    });
    pending.insert(key.clone(), values.clone());
    upsert_fact_write(fact_writes, key, version, values);
    Ok(version)
}

fn read_single_pre_link<H: CellHost + ?Sized>(
    host: &H,
    source: &FactKey,
    link: &str,
    log: &LinkLog,
) -> Result<Option<FactKey>, Refused<H::Error>> {
    match read_target(host, source, link, log)? {
        Linked::To(target) => Ok(Some(target)),
        Linked::Empty => Ok(None),
        Linked::Unknown => Err(agg_refusal(
            "core.read",
            &format!("cannot read link `{link}` from {source}"),
        )),
    }
}

fn read_bool_field(values: &JsonObject, property: &str) -> bool {
    matches!(values.get(property), Some(RuntimeValue::Bool(true)))
}

fn read_rev_field(values: &JsonObject, property: &str) -> i64 {
    match values.get(property) {
        Some(RuntimeValue::Number(num)) => num.to_i64().unwrap_or(0),
        _ => 0,
    }
}

pub(super) struct StageState<'a> {
    pub(super) pending: &'a mut BTreeMap<FactKey, JsonObject>,
    pub(super) written_props: &'a mut BTreeMap<FactKey, BTreeSet<String>>,
    pub(super) fact_writes: &'a mut Vec<FactWrite>,
    pub(super) link_writes: &'a mut Vec<LinkWrite>,
    pub(super) extra_bounds: &'a mut Vec<Bound>,
    pub(super) touched_parents: &'a mut BTreeSet<FactKey>,
}

pub(super) fn stage_reversals<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    policy: &V2Policy,
    reverses: Option<&ActionReversal>,
    bound: &[Bound],
    log: &LinkLog,
    state: &mut StageState<'_>,
) -> Result<(), Refused<H::Error>> {
    let StageState {
        pending,
        written_props,
        fact_writes,
        link_writes,
        extra_bounds,
        touched_parents,
    } = state;
    let all_specs = if !catalog.reversals().is_empty() {
        catalog.reversals()
    } else {
        policy.reversals.as_slice()
    };
    if all_specs.is_empty() {
        return Ok(());
    }
    let model = CommitModel::new(catalog);

    let specs_for_event = |ty: &ObjectTypeName| -> Vec<&ReversalSpec> {
        let lineage: BTreeSet<&ObjectTypeName> =
            catalog.ancestry(ty).into_iter().map(|d| &d.name).collect();
        all_specs
            .iter()
            .filter(|s| &s.event == ty || lineage.contains(&s.event))
            .collect()
    };
    let specs_for_parent = |ty: &ObjectTypeName| -> Vec<&ReversalSpec> {
        let lineage: BTreeSet<&ObjectTypeName> =
            catalog.ancestry(ty).into_iter().map(|d| &d.name).collect();
        all_specs
            .iter()
            .filter(|s| {
                s.chain
                    .as_ref()
                    .is_some_and(|c| &c.parent == ty || lineage.contains(&c.parent))
            })
            .collect()
    };

    for row in bound.iter().filter(|b| b.mode == BindingMode::Produce) {
        for spec in specs_for_parent(&row.key.object_type) {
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
                upsert_fact_write(fact_writes, &row.key, FactVersion::ABSENT, updated);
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
        let specs = specs_for_event(&target.key.object_type);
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
            if read_bool_field(target_pre, spec.reversed_property.as_str()) {
                return Err(agg_refusal(
                    "core.already_reversed",
                    "event has already been reversed",
                ));
            }
            if read_bool_field(target_pre, spec.is_reversal_property.as_str()) {
                return Err(agg_refusal(
                    "core.reversing_a_reversal",
                    "a reversal event cannot itself be reversed",
                ));
            }

            let target_ver =
                ensure_loaded_row(host, &target.key, bound, pending, extra_bounds, fact_writes)?;
            if let Some(t_vals) = pending.get_mut(&target.key) {
                t_vals.insert(
                    spec.reversed_property.as_str().to_owned(),
                    RuntimeValue::Bool(true),
                );
                written_props
                    .entry(target.key.clone())
                    .or_default()
                    .insert(spec.reversed_property.as_str().to_owned());
                let cloned = t_vals.clone();
                upsert_fact_write(fact_writes, &target.key, target_ver, cloned);
                touched_parents.insert(target.key.clone());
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
                upsert_fact_write(fact_writes, &produced.key, FactVersion::ABSENT, cloned);
            }

            remove_link_writes_for(link_writes, &produced.key, spec.link.as_str());
            link_writes.push(LinkWrite {
                key: LinkKey::new(produced.key.clone(), spec.link.as_str(), target.key.clone()),
                expected: FactVersion::ABSENT,
                mutation: LinkMutation::Add {
                    values: JsonObject::new(),
                },
            });

            if spec.order == ReversalOrder::LatestFirst
                && let Some(chain) = &spec.chain
            {
                let Some(parent_key) =
                    read_single_pre_link(host, &target.key, chain.parent_link.as_str(), log)?
                else {
                    return Err(agg_refusal(
                        "core.reversal_parent",
                        "reversal target has no parent link for latest_first chain",
                    ));
                };
                if let Some(written_parent) = pending_link_target(
                    link_writes,
                    model,
                    &produced.key,
                    chain.parent_link.as_str(),
                ) {
                    if model.canonical_key(&written_parent) != model.canonical_key(&parent_key) {
                        return Err(agg_refusal(
                            "core.reversal_parent_mismatch",
                            "reversal event parent does not match target parent",
                        ));
                    }
                } else {
                    link_writes.push(LinkWrite {
                        key: LinkKey::new(
                            produced.key.clone(),
                            chain.parent_link.as_str(),
                            parent_key.clone(),
                        ),
                        expected: FactVersion::ABSENT,
                        mutation: LinkMutation::Add {
                            values: JsonObject::new(),
                        },
                    });
                }

                let target_prev =
                    read_single_pre_link(host, &target.key, chain.previous_link.as_str(), log)?;
                let parent_canon = model.canonical_key(&parent_key);
                let head_key = (parent_canon.clone(), chain.latest_link.as_str().to_owned());
                let cur_head = if let Some(cached) = current_chain_head.get(&head_key) {
                    cached.clone()
                } else {
                    let loaded =
                        read_single_pre_link(host, &parent_key, chain.latest_link.as_str(), log)?;
                    pre_existing_chain_head.insert(head_key.clone(), loaded.clone());
                    loaded
                };
                let Some(head_fk) = cur_head else {
                    return Err(agg_refusal(
                        "core.not_latest_head",
                        "latest_first reversal target is not the current chain head",
                    ));
                };
                if model.canonical_key(&head_fk) != model.canonical_key(&target.key) {
                    return Err(agg_refusal(
                        "core.not_latest_head",
                        "latest_first reversal must target the latest unreversed event",
                    ));
                }

                let parent_ver = ensure_loaded_row(
                    host,
                    &parent_key,
                    bound,
                    pending,
                    extra_bounds,
                    fact_writes,
                )?;
                if let Some(par_vals) = pending.get_mut(&parent_key) {
                    let cur_rev = read_rev_field(par_vals, chain.revision_property.as_str());
                    let next_rev = cur_rev.checked_add(1).ok_or_else(|| {
                        agg_refusal("core.out_of_range", "reversal chain revision overflow")
                    })?;
                    par_vals.insert(
                        chain.revision_property.as_str().to_owned(),
                        RuntimeValue::from(next_rev),
                    );
                    written_props
                        .entry(parent_key.clone())
                        .or_default()
                        .insert(chain.revision_property.as_str().to_owned());
                    let cloned = par_vals.clone();
                    upsert_fact_write(fact_writes, &parent_key, parent_ver, cloned);
                    touched_parents.insert(parent_key.clone());
                }
                current_chain_head.insert(head_key, target_prev);
            }
        }
    }

    for row in bound.iter().filter(|b| {
        b.mode == BindingMode::Produce && !reversal_produced_names.contains(b.name.as_str())
    }) {
        let specs = specs_for_event(&row.key.object_type);
        if specs.is_empty() {
            continue;
        }
        for spec in specs {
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
                upsert_fact_write(fact_writes, &row.key, FactVersion::ABSENT, cloned);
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
                let parent_canon = model.canonical_key(&parent_key);
                let head_key = (parent_canon.clone(), chain.latest_link.as_str().to_owned());
                let parent_is_new = fact_writes
                    .iter()
                    .any(|w| w.key == parent_key && w.expected == FactVersion::ABSENT);
                let cur_head = if let Some(cached) = current_chain_head.get(&head_key) {
                    cached.clone()
                } else if parent_is_new {
                    pre_existing_chain_head.insert(head_key.clone(), None);
                    None
                } else {
                    let loaded =
                        read_single_pre_link(host, &parent_key, chain.latest_link.as_str(), log)?;
                    pre_existing_chain_head.insert(head_key.clone(), loaded.clone());
                    loaded
                };

                remove_link_writes_for(link_writes, &row.key, chain.previous_link.as_str());
                if let Some(prev_fk) = cur_head {
                    link_writes.push(LinkWrite {
                        key: LinkKey::new(row.key.clone(), chain.previous_link.as_str(), prev_fk),
                        expected: FactVersion::ABSENT,
                        mutation: LinkMutation::Add {
                            values: JsonObject::new(),
                        },
                    });
                }

                let parent_ver = ensure_loaded_row(
                    host,
                    &parent_key,
                    bound,
                    pending,
                    extra_bounds,
                    fact_writes,
                )?;
                if let Some(par_vals) = pending.get_mut(&parent_key) {
                    let cur_rev = read_rev_field(par_vals, chain.revision_property.as_str());
                    let next_rev = cur_rev.checked_add(1).ok_or_else(|| {
                        agg_refusal("core.out_of_range", "reversal chain revision overflow")
                    })?;
                    par_vals.insert(
                        chain.revision_property.as_str().to_owned(),
                        RuntimeValue::from(next_rev),
                    );
                    written_props
                        .entry(parent_key.clone())
                        .or_default()
                        .insert(chain.revision_property.as_str().to_owned());
                    let cloned = par_vals.clone();
                    upsert_fact_write(fact_writes, &parent_key, parent_ver, cloned);
                    touched_parents.insert(parent_key.clone());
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
        let parent_fk = fact_writes
            .iter()
            .find(|w| model.canonical_key(&w.key) == parent_canon)
            .map_or_else(|| parent_canon.as_fact_key().clone(), |w| w.key.clone());
        remove_link_writes_for(link_writes, &parent_fk, &latest_link);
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
        }
        if let Some(new_fk) = final_head
            && pre_head
                .as_ref()
                .is_none_or(|old_fk| model.canonical_key(old_fk) != model.canonical_key(&new_fk))
        {
            link_writes.push(LinkWrite {
                key: LinkKey::new(parent_fk, latest_link, new_fk),
                expected: FactVersion::ABSENT,
                mutation: LinkMutation::Add {
                    values: JsonObject::new(),
                },
            });
        }
    }

    Ok(())
}

pub(super) fn stage_derived_aggregates<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    policy: &V2Policy,
    bound: &[Bound],
    log: &LinkLog,
    state: &mut StageState<'_>,
) -> Result<(), Refused<H::Error>> {
    let StageState {
        pending,
        written_props,
        fact_writes,
        link_writes,
        extra_bounds,
        touched_parents,
    } = state;
    let all_aggs = if !catalog.derived_aggregates().is_empty() {
        catalog.derived_aggregates()
    } else {
        policy.derived_aggregates.as_slice()
    };
    if all_aggs.is_empty() {
        return Ok(());
    }
    let model = CommitModel::new(catalog);

    let aggs_for_parent = |ty: &ObjectTypeName| -> Vec<&DerivedAggregate> {
        let lineage: BTreeSet<&ObjectTypeName> =
            catalog.ancestry(ty).into_iter().map(|d| &d.name).collect();
        all_aggs
            .iter()
            .filter(|a| &a.parent == ty || lineage.contains(&a.parent))
            .collect()
    };
    let aggs_for_child = |ty: &ObjectTypeName| -> Vec<&DerivedAggregate> {
        let lineage: BTreeSet<&ObjectTypeName> =
            catalog.ancestry(ty).into_iter().map(|d| &d.name).collect();
        all_aggs
            .iter()
            .filter(|a| &a.from == ty || lineage.contains(&a.from))
            .collect()
    };

    let new_parents: Vec<FactKey> = fact_writes
        .iter()
        .filter(|w| {
            w.expected == FactVersion::ABSENT && matches!(w.mutation, FactMutation::Put { .. })
        })
        .map(|w| w.key.clone())
        .collect();
    for parent_key in new_parents {
        let aggs = aggs_for_parent(&parent_key.object_type);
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
            upsert_fact_write(fact_writes, &parent_key, FactVersion::ABSENT, cloned);
        }
    }

    let mut touched_children: BTreeMap<CanonicalKey, FactKey> = BTreeMap::new();
    for write in fact_writes.iter() {
        if !aggs_for_child(&write.key.object_type).is_empty() {
            touched_children.insert(model.canonical_key(&write.key), write.key.clone());
        }
    }
    for link in link_writes.iter() {
        let src_canon = model.canonical_key(&link.key.source);
        if touched_children.contains_key(&src_canon) {
            continue;
        }
        let relevant = aggs_for_child(&link.key.source.object_type)
            .into_iter()
            .any(|agg| agg.via.as_str() == link.key.link);
        if relevant {
            touched_children.insert(src_canon, link.key.source.clone());
        }
    }

    let mut deltas: BTreeMap<(FactKey, ObjectTypeName, String), i128> = BTreeMap::new();
    for (child_canon, child_key) in touched_children {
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
                .chain(extra_bounds.iter())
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
            pending.get(&child_key).cloned().or_else(|| pre_row.clone())
        } else {
            None
        };

        for agg in aggs_for_child(&child_key.object_type) {
            let before_parent = if existed_before {
                read_single_pre_link(host, &child_key, agg.via.as_str(), log)?
            } else {
                None
            };
            let after_parent = if !exists_after {
                None
            } else {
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
                let entry = deltas
                    .entry((bp, agg.parent.clone(), agg.property.as_str().to_owned()))
                    .or_insert(0);
                *entry = entry.checked_sub(before_val).ok_or_else(|| {
                    agg_refusal("core.out_of_range", "derived aggregate overflow")
                })?;
            }
            if let Some(ap) = after_parent
                && after_val != 0
            {
                let entry = deltas
                    .entry((ap, agg.parent.clone(), agg.property.as_str().to_owned()))
                    .or_insert(0);
                *entry = entry.checked_add(after_val).ok_or_else(|| {
                    agg_refusal("core.out_of_range", "derived aggregate overflow")
                })?;
            }
        }
    }

    for ((parent_key, agg_parent, prop_name), delta) in deltas {
        if delta == 0 {
            continue;
        }
        let parent_ver =
            ensure_loaded_row(host, &parent_key, bound, pending, extra_bounds, fact_writes)?;
        let shape = numeric_shape(catalog, &agg_parent, &prop_name).ok_or_else(|| {
            agg_refusal(
                "core.aggregate",
                "derived aggregate property is not numeric",
            )
        })?;
        if let Some(vals) = pending.get_mut(&parent_key) {
            let cur = extract_scaled_int(shape, vals.get(&prop_name))
                .map_err(|msg| agg_refusal("core.aggregate", &msg))?;
            let next = cur
                .checked_add(delta)
                .ok_or_else(|| agg_refusal("core.out_of_range", "derived aggregate overflow"))?;
            let encoded = encode_scaled_int(shape, next)
                .map_err(|msg| agg_refusal("core.out_of_range", &msg))?;
            vals.insert(prop_name.clone(), encoded);
            written_props
                .entry(parent_key.clone())
                .or_default()
                .insert(prop_name);
            let cloned = vals.clone();
            upsert_fact_write(fact_writes, &parent_key, parent_ver, cloned);
            touched_parents.insert(parent_key);
        }
    }

    Ok(())
}
