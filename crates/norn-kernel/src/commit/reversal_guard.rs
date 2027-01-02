use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;

use norn_ir::v2::{ReversalOrder, ReversalSpec};
use norn_ir::{ObjectTypeName, RuntimeObject, RuntimeValue};

use crate::cell_host::{
    CellCommit, CommitError, FactKey, FactMutation, FactVersion, FactWrite, LinkMutation,
};
use crate::commit::row_owners::RowOwners;
use crate::commit::{CanonicalKey, CommitModel, CommitView, reversal_core};

#[derive(Debug)]
pub(crate) struct ReversalClosed<'tx> {
    _commit: PhantomData<&'tx ()>,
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

fn read_bool(row: &RuntimeObject, property: &str) -> Result<bool, String> {
    match row.get(property) {
        Some(RuntimeValue::Bool(flag)) => Ok(*flag),
        _ => Err(format!("missing boolean reversal field `{property}`")),
    }
}

fn read_i64(row: &RuntimeObject, property: &str) -> Result<i64, String> {
    match row.get(property) {
        Some(RuntimeValue::Number(num)) => num
            .to_i64()
            .ok_or_else(|| format!("revision field `{property}` out of i64 range")),
        _ => Err(format!("missing integer revision field `{property}`")),
    }
}

type PendingLinksMap =
    BTreeMap<(CanonicalKey, String), (BTreeSet<CanonicalKey>, BTreeSet<CanonicalKey>)>;
type LinkPair = (Option<CanonicalKey>, Option<CanonicalKey>);

fn resolve_single_link<V: CommitView + ?Sized>(
    model: CommitModel<'_, '_>,
    view: &V,
    source_key: &FactKey,
    source_canon: &CanonicalKey,
    presence: (bool, bool),
    link: &str,
    pending_links: &PendingLinksMap,
) -> Result<LinkPair, CommitError<V::Error>> {
    let (existed_before, exists_after) = presence;
    let mut pre_targets = BTreeSet::new();
    if existed_before {
        let Some(targets) = view
            .link_targets(source_canon.as_fact_key(), link)
            .map_err(CommitError::Host)?
        else {
            return Err(CommitError::ReversalViolation {
                key: source_key.clone(),
                reason: format!("cannot read pre-state targets of link `{link}`"),
            });
        };
        for target in targets {
            pre_targets.insert(model.canonical_key(&target.key.target));
        }
    }
    if pre_targets.len() > 1 {
        return Err(CommitError::ReversalViolation {
            key: source_key.clone(),
            reason: format!("link `{link}` has multiple pre-state targets"),
        });
    }
    let before = pre_targets.iter().next().cloned();
    if !exists_after {
        return Ok((before, None));
    }
    let mut post_targets = pre_targets;
    if let Some((adds, removes)) = pending_links.get(&(source_canon.clone(), link.to_owned())) {
        for removed in removes {
            post_targets.remove(removed);
        }
        for added in adds {
            post_targets.insert(added.clone());
        }
    }
    if post_targets.len() > 1 {
        return Err(CommitError::ReversalViolation {
            key: source_key.clone(),
            reason: format!("link `{link}` has multiple post-state targets"),
        });
    }
    Ok((before, post_targets.into_iter().next()))
}

fn read_pre_single_link<V: CommitView + ?Sized>(
    model: CommitModel<'_, '_>,
    view: &V,
    source_key: &FactKey,
    link: &str,
) -> Result<Option<CanonicalKey>, CommitError<V::Error>> {
    let source_canon = model.canonical_key(source_key);
    let Some(targets) = view
        .link_targets(source_canon.as_fact_key(), link)
        .map_err(CommitError::Host)?
    else {
        return Err(CommitError::ReversalViolation {
            key: source_key.clone(),
            reason: format!("cannot read pre-state targets of link `{link}`"),
        });
    };
    if targets.len() > 1 {
        return Err(CommitError::ReversalViolation {
            key: source_key.clone(),
            reason: format!("link `{link}` has multiple pre-state targets"),
        });
    }
    Ok(targets
        .into_iter()
        .next()
        .map(|target| model.canonical_key(&target.key.target)))
}

fn stored_row<V: CommitView + ?Sized>(
    (model, view): (CommitModel<'_, '_>, &V),
    (stored_as, named): (&CanonicalKey, &FactKey),
    held: &ObjectTypeName,
    what: &str,
) -> Result<RuntimeObject, CommitError<V::Error>> {
    let stored = view
        .object_values(stored_as.as_fact_key())
        .map_err(CommitError::Host)?
        .ok_or_else(|| CommitError::ReversalViolation {
            key: named.clone(),
            reason: format!("cannot read {what}"),
        })?;
    let normal = model.catalog.normalized_object_values(held, &stored);
    normal
        .map(|(values, _)| values)
        .map_err(|error| CommitError::EffectiveValues {
            key: named.clone(),
            reason: error.to_string(),
        })
}

pub(crate) fn check<'tx, E, C, T, V: CommitView + ?Sized>(
    commit: &'tx CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
    changed_owners: &RowOwners,
) -> Result<ReversalClosed<'tx>, CommitError<V::Error>> {
    let all_specs = model.catalog.reversals();
    if all_specs.is_empty() {
        return Ok(ReversalClosed {
            _commit: PhantomData,
        });
    }

    let spec_ids: BTreeMap<ObjectTypeName, u64> = all_specs
        .iter()
        .enumerate()
        .map(|(idx, spec)| {
            (
                spec.event.clone(),
                u64::try_from(idx).unwrap_or(u64::MAX).saturating_add(1),
            )
        })
        .collect();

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

    let mut touched_events: BTreeMap<CanonicalKey, FactKey> = BTreeMap::new();
    let mut touched_parents: BTreeMap<CanonicalKey, FactKey> = BTreeMap::new();

    for (canon, write) in &writes_by_canon {
        let canon_fk = canon.as_fact_key();
        let pre_version = view.version(canon_fk).map_err(CommitError::Host)?;
        let existed_before = pre_version != FactVersion::ABSENT;
        let pre_type = if existed_before {
            Some(
                view.concrete(canon_fk)
                    .map_err(CommitError::Host)?
                    .unwrap_or_else(|| write.key.object_type.clone()),
            )
        } else {
            None
        };
        let post_type = matches!(write.mutation, FactMutation::Put { .. })
            .then(|| write.key.object_type.clone());

        let is_event = pre_type
            .as_ref()
            .is_some_and(|ty| !model.catalog.reversals_for_event(ty).is_empty())
            || post_type
                .as_ref()
                .is_some_and(|ty| !model.catalog.reversals_for_event(ty).is_empty());
        if is_event {
            touched_events.insert(canon.clone(), write.key.clone());
        }

        let is_parent = pre_type
            .as_ref()
            .is_some_and(|ty| !model.catalog.reversals_for_parent(ty).is_empty())
            || post_type
                .as_ref()
                .is_some_and(|ty| !model.catalog.reversals_for_parent(ty).is_empty());
        if is_parent {
            touched_parents.insert(canon.clone(), write.key.clone());
        }
    }

    for link in &commit.links {
        let src_canon = model.canonical_key(&link.key.source);
        let pre_version = view
            .version(src_canon.as_fact_key())
            .map_err(CommitError::Host)?;
        let src_type = if pre_version == FactVersion::ABSENT {
            link.key.source.object_type.clone()
        } else {
            view.concrete(src_canon.as_fact_key())
                .map_err(CommitError::Host)?
                .unwrap_or_else(|| link.key.source.object_type.clone())
        };
        if !model.catalog.reversals_for_event(&src_type).is_empty() {
            touched_events
                .entry(src_canon.clone())
                .or_insert_with(|| link.key.source.clone());
        }
        for spec in model.catalog.reversals_for_parent(&src_type) {
            if spec
                .chain
                .as_ref()
                .is_some_and(|chain| chain.latest_link.as_str() == link.key.link)
            {
                touched_parents
                    .entry(src_canon.clone())
                    .or_insert_with(|| link.key.source.clone());
            }
        }
    }

    for (owner, key) in changed_owners {
        let held = view
            .concrete(owner.as_fact_key())
            .map_err(CommitError::Host)?
            .unwrap_or_else(|| key.object_type.clone());
        if !model.catalog.reversals_for_event(&held).is_empty() {
            touched_events
                .entry(owner.clone())
                .or_insert_with(|| key.clone());
        }
    }

    let mut event_ops = Vec::new();
    for (event_canon, event_key) in touched_events {
        let event_fk = event_canon.as_fact_key();
        let pre_version = view.version(event_fk).map_err(CommitError::Host)?;
        let existed_before = pre_version != FactVersion::ABSENT;
        let pre_type = if existed_before {
            Some(
                view.concrete(event_fk)
                    .map_err(CommitError::Host)?
                    .unwrap_or_else(|| event_key.object_type.clone()),
            )
        } else {
            None
        };
        let write = writes_by_canon.get(&event_canon).copied();
        let (exists_after, post_type) = match write {
            Some(w) => match &w.mutation {
                FactMutation::Put { .. } => (true, Some(w.key.object_type.clone())),
                FactMutation::Delete => (false, None),
            },
            None => (existed_before, pre_type.clone()),
        };

        let pre_row = pre_type
            .as_ref()
            .map(|held| {
                let what = "pre-state event values";
                stored_row((model, view), (&event_canon, &event_key), held, what)
            })
            .transpose()?;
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

        let mut specs: BTreeMap<ObjectTypeName, &ReversalSpec> = BTreeMap::new();
        if let Some(ty) = &pre_type {
            for spec in model.catalog.reversals_for_event(ty) {
                specs.insert(spec.event.clone(), spec);
            }
        }
        if let Some(ty) = &post_type {
            for spec in model.catalog.reversals_for_event(ty) {
                specs.insert(spec.event.clone(), spec);
            }
        }

        let event_id = interner.intern(event_canon.clone());
        for (spec_name, spec) in specs {
            let Some(&spec_id) = spec_ids.get(&spec_name) else {
                continue;
            };
            let is_latest_first = spec.order == ReversalOrder::LatestFirst && spec.chain.is_some();
            let (before_reversed, before_is_reversal) = if let Some(row) = &pre_row {
                (
                    read_bool(row, spec.reversed_property.as_str()).map_err(|reason| {
                        CommitError::ReversalViolation {
                            key: event_key.clone(),
                            reason,
                        }
                    })?,
                    read_bool(row, spec.is_reversal_property.as_str()).map_err(|reason| {
                        CommitError::ReversalViolation {
                            key: event_key.clone(),
                            reason,
                        }
                    })?,
                )
            } else {
                (false, false)
            };
            let (after_reversed, after_is_reversal) = if let Some(row) = &post_row {
                (
                    read_bool(row, spec.reversed_property.as_str()).map_err(|reason| {
                        CommitError::ReversalViolation {
                            key: event_key.clone(),
                            reason,
                        }
                    })?,
                    read_bool(row, spec.is_reversal_property.as_str()).map_err(|reason| {
                        CommitError::ReversalViolation {
                            key: event_key.clone(),
                            reason,
                        }
                    })?,
                )
            } else {
                (false, false)
            };

            let (before_target_key, after_target_key) = resolve_single_link(
                model,
                view,
                &event_key,
                &event_canon,
                (existed_before, exists_after),
                spec.link.as_str(),
                &pending_links,
            )?;
            let before_reverses_target = before_target_key
                .as_ref()
                .map_or(0, |k| interner.intern(k.clone()));
            let after_reverses_target = after_target_key
                .as_ref()
                .map_or(0, |k| interner.intern(k.clone()));

            let (before_parent, after_parent, before_prev, after_prev) =
                if let Some(chain) = &spec.chain {
                    let (bp, ap) = resolve_single_link(
                        model,
                        view,
                        &event_key,
                        &event_canon,
                        (existed_before, exists_after),
                        chain.parent_link.as_str(),
                        &pending_links,
                    )?;
                    let (bprev, aprev) = resolve_single_link(
                        model,
                        view,
                        &event_key,
                        &event_canon,
                        (existed_before, exists_after),
                        chain.previous_link.as_str(),
                        &pending_links,
                    )?;
                    (
                        bp.map_or(0, |k| interner.intern(k)),
                        ap.map_or(0, |k| interner.intern(k)),
                        bprev.map_or(0, |k| interner.intern(k)),
                        aprev.map_or(0, |k| interner.intern(k)),
                    )
                } else {
                    (0, 0, 0, 0)
                };

            let (
                target_before_reversed,
                target_before_is_reversal,
                target_before_parent,
                target_before_prev,
            ) = if !existed_before
                && exists_after
                && after_is_reversal
                && let Some(target_canon) = &after_target_key
            {
                let target_fk = target_canon.as_fact_key();
                let target_version = view.version(target_fk).map_err(CommitError::Host)?;
                if target_version == FactVersion::ABSENT {
                    return Err(CommitError::ReversalViolation {
                        key: event_key,
                        reason: "reversal target does not exist before commit".to_owned(),
                    });
                }
                let target_type = view.concrete(target_fk).map_err(CommitError::Host)?;
                let target_row = stored_row(
                    (model, view),
                    (target_canon, target_fk),
                    target_type.as_ref().unwrap_or(&target_fk.object_type),
                    "pre-state values of reversal target",
                )?;
                let tr =
                    read_bool(&target_row, spec.reversed_property.as_str()).map_err(|reason| {
                        CommitError::ReversalViolation {
                            key: target_fk.clone(),
                            reason,
                        }
                    })?;
                let tis = read_bool(&target_row, spec.is_reversal_property.as_str()).map_err(
                    |reason| CommitError::ReversalViolation {
                        key: target_fk.clone(),
                        reason,
                    },
                )?;
                let (tp, tprev) = if let Some(chain) = &spec.chain {
                    let tp =
                        read_pre_single_link(model, view, target_fk, chain.parent_link.as_str())?
                            .map_or(0, |k| interner.intern(k));
                    let tprev =
                        read_pre_single_link(model, view, target_fk, chain.previous_link.as_str())?
                            .map_or(0, |k| interner.intern(k));
                    (tp, tprev)
                } else {
                    (0, 0)
                };
                (tr, tis, tp, tprev)
            } else {
                (false, false, 0, 0)
            };

            let property_changed = match (&pre_row, &post_row) {
                (Some(pre), Some(post)) => {
                    let keys: BTreeSet<&String> = pre.keys().chain(post.keys()).collect();
                    keys.into_iter().any(|k| {
                        k.as_str() != spec.reversed_property.as_str() && pre.get(k) != post.get(k)
                    })
                }
                _ => false,
            };
            let outgoing_link_changed =
                pending_links
                    .iter()
                    .any(|((src, link_name), (adds, removes))| {
                        if *src != event_canon {
                            return false;
                        }
                        let is_reversal_link = link_name == spec.link.as_str()
                            || spec.chain.as_ref().is_some_and(|chain| {
                                link_name == chain.parent_link.as_str()
                                    || link_name == chain.previous_link.as_str()
                            });
                        !is_reversal_link && (!adds.is_empty() || !removes.is_empty())
                    });
            let reversal_link_rewritten = existed_before
                && pending_links
                    .iter()
                    .any(|((src, link_name), (adds, removes))| {
                        *src == event_canon
                            && (link_name == spec.link.as_str()
                                || spec.chain.as_ref().is_some_and(|chain| {
                                    link_name == chain.parent_link.as_str()
                                        || link_name == chain.previous_link.as_str()
                                }))
                            && (!adds.is_empty() || !removes.is_empty())
                    });
            let payload_changed = property_changed
                || outgoing_link_changed
                || reversal_link_rewritten
                || changed_owners.contains_key(&event_canon);

            event_ops.push(reversal_core::EventReversalOp {
                event_id,
                spec_id,
                is_latest_first,
                payload_changed,
                before: reversal_core::EventStateFlags {
                    existed: existed_before,
                    reversed: before_reversed,
                    is_reversal: before_is_reversal,
                },
                after: reversal_core::EventStateFlags {
                    existed: exists_after,
                    reversed: after_reversed,
                    is_reversal: after_is_reversal,
                },
                target_before: reversal_core::TargetStateFlags {
                    reversed: target_before_reversed,
                    is_reversal: target_before_is_reversal,
                },
                before_reverses_target,
                after_reverses_target,
                before_parent,
                after_parent,
                before_prev,
                after_prev,
                target_before_parent,
                target_before_prev,
            });
        }
    }

    let mut parent_ops = Vec::new();
    for (parent_canon, parent_key) in touched_parents {
        let parent_fk = parent_canon.as_fact_key();
        let pre_version = view.version(parent_fk).map_err(CommitError::Host)?;
        let existed_before = pre_version != FactVersion::ABSENT;
        let pre_type = if existed_before {
            Some(
                view.concrete(parent_fk)
                    .map_err(CommitError::Host)?
                    .unwrap_or_else(|| parent_key.object_type.clone()),
            )
        } else {
            None
        };
        let write = writes_by_canon.get(&parent_canon).copied();
        let (exists_after, post_type) = match write {
            Some(w) => match &w.mutation {
                FactMutation::Put { .. } => (true, Some(w.key.object_type.clone())),
                FactMutation::Delete => (false, None),
            },
            None => (existed_before, pre_type.clone()),
        };

        let pre_row = pre_type
            .as_ref()
            .map(|held| {
                let what = "pre-state parent values";
                stored_row((model, view), (&parent_canon, &parent_key), held, what)
            })
            .transpose()?;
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

        let mut specs: BTreeMap<ObjectTypeName, &ReversalSpec> = BTreeMap::new();
        if let Some(ty) = &pre_type {
            for spec in model.catalog.reversals_for_parent(ty) {
                specs.insert(spec.event.clone(), spec);
            }
        }
        if let Some(ty) = &post_type {
            for spec in model.catalog.reversals_for_parent(ty) {
                specs.insert(spec.event.clone(), spec);
            }
        }

        let parent_id = interner.intern(parent_canon.clone());
        for (spec_name, spec) in specs {
            let Some(&spec_id) = spec_ids.get(&spec_name) else {
                continue;
            };
            let Some(chain) = &spec.chain else {
                continue;
            };
            let (before_latest_key, after_latest_key) = resolve_single_link(
                model,
                view,
                &parent_key,
                &parent_canon,
                (existed_before, exists_after),
                chain.latest_link.as_str(),
                &pending_links,
            )?;
            let before_rev = if let Some(row) = &pre_row {
                read_i64(row, chain.revision_property.as_str()).map_err(|reason| {
                    CommitError::ReversalViolation {
                        key: parent_key.clone(),
                        reason,
                    }
                })?
            } else {
                0
            };
            let after_rev = if let Some(row) = &post_row {
                read_i64(row, chain.revision_property.as_str()).map_err(|reason| {
                    CommitError::ReversalViolation {
                        key: parent_key.clone(),
                        reason,
                    }
                })?
            } else {
                0
            };
            parent_ops.push(reversal_core::ParentChainOp {
                parent_id,
                spec_id,
                existed_before,
                exists_after,
                before_latest: before_latest_key.map_or(0, |k| interner.intern(k)),
                after_latest: after_latest_key.map_or(0, |k| interner.intern(k)),
                before_rev,
                after_rev,
            });
        }
    }

    if let Err(violation) = reversal_core::check_reversal_transitions(&event_ops, &parent_ops) {
        let (key, reason) = match violation {
            reversal_core::ReversalViolation::DoubleReversal { target_id, .. } => (
                interner.key_of(target_id),
                "event has already been reversed".to_owned(),
            ),
            reversal_core::ReversalViolation::ReversingAReversal { target_id, .. } => (
                interner.key_of(target_id),
                "a reversal event cannot itself be reversed".to_owned(),
            ),
            reversal_core::ReversalViolation::NotLatestHead { parent_id, .. } => (
                interner.key_of(parent_id),
                "latest_first reversal must target the current chain head".to_owned(),
            ),
            reversal_core::ReversalViolation::BrokenChain { parent_id, .. }
            | reversal_core::ReversalViolation::ParentChainMismatch { parent_id, .. }
            | reversal_core::ReversalViolation::MissingParentChainOp { parent_id, .. } => (
                interner.key_of(parent_id),
                "reversal chain head or monotonic revision fence does not match commit".to_owned(),
            ),
            reversal_core::ReversalViolation::RevisionOverflow { parent_id, .. } => (
                interner.key_of(parent_id),
                "reversal chain revision counter overflow".to_owned(),
            ),
            reversal_core::ReversalViolation::EventDeleted { event_id, .. }
            | reversal_core::ReversalViolation::CreatedAlreadyReversed { event_id, .. }
            | reversal_core::ReversalViolation::InvalidTarget { event_id, .. }
            | reversal_core::ReversalViolation::FlagTampered { event_id, .. }
            | reversal_core::ReversalViolation::PayloadFrozen { event_id, .. }
            | reversal_core::ReversalViolation::LinkTampered { event_id, .. }
            | reversal_core::ReversalViolation::ChainLinkTampered { event_id, .. }
            | reversal_core::ReversalViolation::Unreversed { event_id, .. }
            | reversal_core::ReversalViolation::ReversalInChain { event_id, .. }
            | reversal_core::ReversalViolation::ParentMismatch { event_id, .. }
            | reversal_core::ReversalViolation::MissingParent { event_id, .. } => (
                interner.key_of(event_id),
                format!("reversal invariant violation: {violation:?}"),
            ),
            reversal_core::ReversalViolation::TargetNotMarkedReversed { target_id, .. }
            | reversal_core::ReversalViolation::MissingReversalEvent { target_id, .. } => (
                interner.key_of(target_id),
                format!("reversal invariant violation: {violation:?}"),
            ),
            reversal_core::ReversalViolation::InvalidId { .. }
            | reversal_core::ReversalViolation::DuplicateEventOp { .. }
            | reversal_core::ReversalViolation::DuplicateParentOp { .. } => (
                FactKey::new("core.Reversal", "commit"),
                format!("reversal invariant violation: {violation:?}"),
            ),
        };
        return Err(CommitError::ReversalViolation { key, reason });
    }

    Ok(ReversalClosed {
        _commit: PhantomData,
    })
}
