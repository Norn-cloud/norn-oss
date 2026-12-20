use super::{
    BTreeMap, BTreeSet, CommitError, CommitModel, CommitView, FactKey, LinkKey, ObjectTypeName,
};

#[derive(Default)]
pub(super) struct AcyclicRoles(BTreeMap<(ObjectTypeName, String), BTreeSet<FactKey>>);

enum Visit {
    Enter(FactKey),
    Leave(FactKey),
}

impl AcyclicRoles {
    pub(super) fn include(&mut self, owner: ObjectTypeName, key: &LinkKey) {
        self.0
            .entry((owner, key.link.clone()))
            .or_default()
            .insert(key.source.clone());
    }

    pub(super) fn check<V: CommitView + ?Sized>(
        self,
        model: CommitModel<'_, '_>,
        view: &V,
        changes: &[(LinkKey, bool)],
        resolve: impl Fn(&FactKey) -> Result<Option<ObjectTypeName>, CommitError<V::Error>>,
    ) -> Result<(), CommitError<V::Error>> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut edits = BTreeMap::new();
        for (edge, add) in changes {
            edits
                .entry((&edge.source, edge.link.as_str()))
                .or_insert_with(Vec::new)
                .push((&edge.target, *add));
        }
        let limits = norn_ir::ResourceLimitProfile::norn_limits_v1().slice;
        let mut records = usize::try_from(limits.max_records).unwrap_or(usize::MAX);
        let mut bytes = limits.max_canonical_bytes;
        for ((owner, link), roots) in self.0 {
            let mut active = BTreeSet::new();
            let mut done = BTreeSet::new();
            for root in roots {
                let limit = || CommitError::TraversalLimitExceeded {
                    key: root.clone(),
                    reason: format!(
                        "acyclic link `{link}` requires complete adjacency within the slice limits"
                    ),
                };
                let mut pending = vec![Visit::Enter(root.clone())];
                while let Some(visit) = pending.pop() {
                    let node = match visit {
                        Visit::Leave(node) => {
                            active.remove(&node);
                            done.insert(node);
                            continue;
                        }
                        Visit::Enter(node) => node,
                    };
                    if done.contains(&node) {
                        continue;
                    }
                    if !active.insert(node.clone()) {
                        return Err(CommitError::EffectiveValues {
                            key: root,
                            reason: format!("acyclic link `{link}` would create a cycle"),
                        });
                    }
                    pending.push(Visit::Leave(node.clone()));
                    if resolve(&node)?
                        .is_none_or(|ty| model.link_owner(&ty, &link).as_ref() != Some(&owner))
                    {
                        continue;
                    }
                    let reads = view
                        .link_targets(&node, &link)
                        .map_err(CommitError::Host)?
                        .ok_or_else(limit)?;
                    let mut targets: BTreeSet<_> = reads
                        .into_iter()
                        .map(|r| model.canonical(&r.key.target))
                        .collect();
                    if let Some(changes) = edits.get(&(&node, link.as_str())) {
                        for &(target, add) in changes {
                            match super::overlay_core::edge_delta(
                                super::overlay_core::EdgePresence::from_live(
                                    targets.contains(target),
                                ),
                                super::overlay_core::EdgeMutation::from_add(add),
                            ) {
                                super::overlay_core::EdgeDelta::Insert => {
                                    targets.insert(target.clone());
                                }
                                super::overlay_core::EdgeDelta::Remove => {
                                    targets.remove(target);
                                }
                                super::overlay_core::EdgeDelta::Keep => {}
                            }
                        }
                    }
                    records = records.checked_sub(targets.len()).ok_or_else(limit)?;
                    for target in targets {
                        let len = u64::try_from(target.key.len()).map_err(|_overflow| limit())?;
                        bytes = bytes.checked_sub(len).ok_or_else(limit)?;
                        pending.push(Visit::Enter(target));
                    }
                }
            }
        }
        Ok(())
    }
}
