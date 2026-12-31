#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum FactMutationKind {
    Put,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum LinkEndpointRole {
    Source,
    Target,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct FactWriteRecord {
    pub(crate) staged_id: u64,
    pub(crate) declared_type: u64,
    pub(crate) live_type: u64,
    pub(crate) mutation: FactMutationKind,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct LinkWriteRecord {
    pub(crate) staged_id: u64,
    pub(crate) link_id: u64,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct LinkEndpointRecord {
    pub(crate) link_index: usize,
    pub(crate) role: LinkEndpointRole,
    pub(crate) object_type: u64,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct OwnershipCatalog<'a> {
    pub(crate) action_call_type: u64,
    pub(crate) naming_counter_type: u64,
    pub(crate) owned_meta_type: u64,
    pub(crate) owned_child_types: &'a [u64],
    pub(crate) owned_parent_types: &'a [u64],
    pub(crate) owning_links: &'a [(u64, u64)],
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn seq_contains_u64(ids: Seq<u64>, target: u64) -> bool {
        exists|j: int| 0 <= j < ids.len() && ids[j] == target
    }

    pub(crate) closed spec fn seq_contains_pair(pairs: Seq<(u64, u64)>, a: u64, b: u64) -> bool {
        exists|j: int| 0 <= j < pairs.len() && pairs[j].0 == a && pairs[j].1 == b
    }

    pub(crate) closed spec fn type_is_in(ty: u64, table: Seq<u64>) -> bool {
        ty != 0u64 && seq_contains_u64(table, ty)
    }

    pub(crate) closed spec fn fact_is_protected_spec(
        write: FactWriteRecord,
        action_call_type: u64,
        naming_counter_type: u64,
        owned_meta_type: u64,
        owned_child_types: Seq<u64>,
        owned_parent_types: Seq<u64>,
    ) -> bool {
        if write.declared_type == action_call_type {
            false
        } else if write.mutation == FactMutationKind::Put
            && write.declared_type == naming_counter_type
        {
            false
        } else {
            let touches_meta = (write.declared_type == owned_meta_type && owned_meta_type != 0u64)
                || (write.live_type == owned_meta_type && owned_meta_type != 0u64);
            let touches_child = type_is_in(write.declared_type, owned_child_types)
                || type_is_in(write.live_type, owned_child_types);
            let touches_parent = type_is_in(write.declared_type, owned_parent_types)
                || type_is_in(write.live_type, owned_parent_types);
            touches_meta
                || touches_child
                || (write.mutation == FactMutationKind::Delete && touches_parent)
        }
    }

    pub(crate) closed spec fn fact_is_approved_spec(staged_id: u64, staged_ids: Seq<u64>) -> bool {
        staged_id != 0u64 && seq_contains_u64(staged_ids, staged_id)
    }

    pub(crate) closed spec fn endpoint_is_protected_spec(
        ep: LinkEndpointRecord,
        link_id: u64,
        owned_child_types: Seq<u64>,
        owning_links: Seq<(u64, u64)>,
    ) -> bool {
        type_is_in(ep.object_type, owned_child_types)
            || (ep.role == LinkEndpointRole::Source
                && ep.object_type != 0u64
                && link_id != 0u64
                && seq_contains_pair(owning_links, ep.object_type, link_id))
    }

    pub(crate) closed spec fn all_facts_authorized_spec(
        writes: Seq<FactWriteRecord>,
        staged_ids: Seq<u64>,
        action_call_type: u64,
        naming_counter_type: u64,
        owned_meta_type: u64,
        owned_child_types: Seq<u64>,
        owned_parent_types: Seq<u64>,
    ) -> bool {
        forall|i: int|
            0 <= i < writes.len() ==> (
                !fact_is_protected_spec(
                    writes[i],
                    action_call_type,
                    naming_counter_type,
                    owned_meta_type,
                    owned_child_types,
                    owned_parent_types,
                )
                    || fact_is_approved_spec(writes[i].staged_id, staged_ids)
            )
    }

    pub(crate) closed spec fn all_links_authorized_spec(
        links: Seq<LinkWriteRecord>,
        endpoints: Seq<LinkEndpointRecord>,
        staged_ids: Seq<u64>,
        owned_child_types: Seq<u64>,
        owning_links: Seq<(u64, u64)>,
    ) -> bool {
        forall|i: int|
            0 <= i < endpoints.len() ==> (
                endpoints[i].link_index < links.len() ==> (
                    !endpoint_is_protected_spec(
                        endpoints[i],
                        links[endpoints[i].link_index as int].link_id,
                        owned_child_types,
                        owning_links,
                    )
                        || fact_is_approved_spec(
                            links[endpoints[i].link_index as int].staged_id,
                            staged_ids,
                        )
                )
            )
    }

    pub(crate) closed spec fn all_staged_present_spec(
        staged_ids: Seq<u64>,
        present_ids: Seq<u64>,
    ) -> bool {
        forall|i: int|
            0 <= i < staged_ids.len() ==> (
                staged_ids[i] != 0u64 && seq_contains_u64(present_ids, staged_ids[i])
            )
    }

    pub(crate) proof fn lemma_unproved_protected_fact_refused(
        writes: Seq<FactWriteRecord>,
        idx: int,
        action_call_type: u64,
        naming_counter_type: u64,
        owned_meta_type: u64,
        owned_child_types: Seq<u64>,
        owned_parent_types: Seq<u64>,
    )
        requires
            0 <= idx < writes.len(),
            fact_is_protected_spec(
                writes[idx],
                action_call_type,
                naming_counter_type,
                owned_meta_type,
                owned_child_types,
                owned_parent_types,
            ),
        ensures
            !all_facts_authorized_spec(
                writes,
                Seq::empty(),
                action_call_type,
                naming_counter_type,
                owned_meta_type,
                owned_child_types,
                owned_parent_types,
            ),
    {
        assert(!seq_contains_u64(Seq::empty(), writes[idx].staged_id));
    }

    pub(crate) proof fn lemma_unproved_protected_link_refused(
        links: Seq<LinkWriteRecord>,
        endpoints: Seq<LinkEndpointRecord>,
        ep_idx: int,
        owned_child_types: Seq<u64>,
        owning_links: Seq<(u64, u64)>,
    )
        requires
            0 <= ep_idx < endpoints.len(),
            endpoints[ep_idx].link_index < links.len(),
            endpoint_is_protected_spec(
                endpoints[ep_idx],
                links[endpoints[ep_idx].link_index as int].link_id,
                owned_child_types,
                owning_links,
            ),
        ensures
            !all_links_authorized_spec(
                links,
                endpoints,
                Seq::empty(),
                owned_child_types,
                owning_links,
            ),
    {
        let li = endpoints[ep_idx].link_index as int;
        assert(!seq_contains_u64(Seq::empty(), links[li].staged_id));
    }

    pub(crate) proof fn lemma_omitted_staged_write_refused(
        staged_ids: Seq<u64>,
        present_ids: Seq<u64>,
        idx: int,
    )
        requires
            0 <= idx < staged_ids.len(),
            !seq_contains_u64(present_ids, staged_ids[idx]),
        ensures
            !all_staged_present_spec(staged_ids, present_ids),
    {
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(found => ensures
    found == seq_contains_u64(ids@, target),
))]
fn contains_u64(ids: &[u64], target: u64) -> bool {
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= ids.len(),
            forall|j: int| 0 <= j < i ==> ids@[j] != target,
        decreases ids.len() - i,
    ))]
    while i < ids.len() {
        match ids.get(i) {
            Some(&val) if val == target => return true,
            Some(_) | None => {}
        }
        i = i.saturating_add(1);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(found => ensures
    found == seq_contains_pair(pairs@, a, b),
))]
fn contains_pair(pairs: &[(u64, u64)], a: u64, b: u64) -> bool {
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= pairs.len(),
            forall|j: int| 0 <= j < i ==> !(pairs@[j].0 == a && pairs@[j].1 == b),
        decreases pairs.len() - i,
    ))]
    while i < pairs.len() {
        match pairs.get(i) {
            Some(&(x, y)) if x == a && y == b => return true,
            Some(_) | None => {}
        }
        i = i.saturating_add(1);
    }
    false
}

#[cfg_attr(verus_keep_ghost, verus_spec(protected => ensures
    protected == fact_is_protected_spec(
        *write,
        catalog.action_call_type,
        catalog.naming_counter_type,
        catalog.owned_meta_type,
        catalog.owned_child_types@,
        catalog.owned_parent_types@,
    ),
))]
fn is_protected_fact(write: &FactWriteRecord, catalog: &OwnershipCatalog<'_>) -> bool {
    if write.declared_type == catalog.action_call_type {
        return false;
    }
    if matches!(write.mutation, FactMutationKind::Put)
        && write.declared_type == catalog.naming_counter_type
    {
        return false;
    }
    let touches_meta = (write.declared_type == catalog.owned_meta_type
        && catalog.owned_meta_type != 0_u64)
        || (write.live_type == catalog.owned_meta_type && catalog.owned_meta_type != 0_u64);
    let touches_child = (write.declared_type != 0_u64
        && contains_u64(catalog.owned_child_types, write.declared_type))
        || (write.live_type != 0_u64 && contains_u64(catalog.owned_child_types, write.live_type));
    let touches_parent = (write.declared_type != 0_u64
        && contains_u64(catalog.owned_parent_types, write.declared_type))
        || (write.live_type != 0_u64 && contains_u64(catalog.owned_parent_types, write.live_type));
    touches_meta
        || touches_child
        || (matches!(write.mutation, FactMutationKind::Delete) && touches_parent)
}

#[cfg_attr(verus_keep_ghost, verus_spec(protected => ensures
    protected == endpoint_is_protected_spec(
        *ep,
        link_id,
        catalog.owned_child_types@,
        catalog.owning_links@,
    ),
))]
fn is_protected_endpoint(
    ep: &LinkEndpointRecord,
    link_id: u64,
    catalog: &OwnershipCatalog<'_>,
) -> bool {
    let is_child =
        ep.object_type != 0_u64 && contains_u64(catalog.owned_child_types, ep.object_type);
    let is_owning = matches!(ep.role, LinkEndpointRole::Source)
        && ep.object_type != 0_u64
        && link_id != 0_u64
        && contains_pair(catalog.owning_links, ep.object_type, link_id);
    is_child || is_owning
}

#[cfg_attr(verus_keep_ghost, verus_spec(violation => ensures
    violation.is_none() <==> all_facts_authorized_spec(
        writes@,
        staged_ids@,
        catalog.action_call_type,
        catalog.naming_counter_type,
        catalog.owned_meta_type,
        catalog.owned_child_types@,
        catalog.owned_parent_types@,
    ),
    match violation {
        Some(idx) => {
            idx < writes.len()
                && fact_is_protected_spec(
                    writes@[idx as int],
                    catalog.action_call_type,
                    catalog.naming_counter_type,
                    catalog.owned_meta_type,
                    catalog.owned_child_types@,
                    catalog.owned_parent_types@,
                )
                && !fact_is_approved_spec(writes@[idx as int].staged_id, staged_ids@)
        }
        None => true,
    },
))]
pub(crate) fn check_fact_writes_ownership(
    writes: &[FactWriteRecord],
    staged_ids: &[u64],
    catalog: &OwnershipCatalog<'_>,
) -> Option<usize> {
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= writes.len(),
            forall|k: int|
                0 <= k < i ==> (
                    !fact_is_protected_spec(
                        writes@[k],
                        catalog.action_call_type,
                        catalog.naming_counter_type,
                        catalog.owned_meta_type,
                        catalog.owned_child_types@,
                        catalog.owned_parent_types@,
                    )
                        || fact_is_approved_spec(writes@[k].staged_id, staged_ids@)
                ),
        decreases writes.len() - i,
    ))]
    while i < writes.len() {
        if let Some(write) = writes.get(i) {
            let protected = is_protected_fact(write, catalog);
            let approved = write.staged_id != 0_u64 && contains_u64(staged_ids, write.staged_id);
            if protected && !approved {
                return Some(i);
            }
        }
        i = i.saturating_add(1);
    }
    None
}

#[cfg_attr(verus_keep_ghost, verus_spec(violation => ensures
    violation.is_none() <==> all_links_authorized_spec(
        links@,
        endpoints@,
        staged_ids@,
        catalog.owned_child_types@,
        catalog.owning_links@,
    ),
    match violation {
        Some(link_idx) => {
            link_idx < links.len()
                && !fact_is_approved_spec(links@[link_idx as int].staged_id, staged_ids@)
                && exists|e: int|
                    0 <= e < endpoints.len()
                        && endpoints@[e].link_index == link_idx
                        && endpoint_is_protected_spec(
                            endpoints@[e],
                            links@[link_idx as int].link_id,
                            catalog.owned_child_types@,
                            catalog.owning_links@,
                        )
        }
        None => true,
    },
))]
pub(crate) fn check_link_writes_ownership(
    links: &[LinkWriteRecord],
    endpoints: &[LinkEndpointRecord],
    staged_ids: &[u64],
    catalog: &OwnershipCatalog<'_>,
) -> Option<usize> {
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= endpoints.len(),
            forall|k: int|
                0 <= k < i ==> (
                    endpoints@[k].link_index < links.len() ==> (
                        !endpoint_is_protected_spec(
                            endpoints@[k],
                            links@[endpoints@[k].link_index as int].link_id,
                            catalog.owned_child_types@,
                            catalog.owning_links@,
                        )
                            || fact_is_approved_spec(
                                links@[endpoints@[k].link_index as int].staged_id,
                                staged_ids@,
                            )
                    )
                ),
        decreases endpoints.len() - i,
    ))]
    while i < endpoints.len() {
        if let Some(ep) = endpoints.get(i) {
            let target_link = links.get(ep.link_index);
            if let Some(link) = target_link {
                let protected = is_protected_endpoint(ep, link.link_id, catalog);
                let approved = link.staged_id != 0_u64 && contains_u64(staged_ids, link.staged_id);
                if protected && !approved {
                    return Some(ep.link_index);
                }
            }
        }
        i = i.saturating_add(1);
    }
    None
}

#[cfg_attr(verus_keep_ghost, verus_spec(missing => ensures
    missing.is_none() <==> all_staged_present_spec(staged_ids@, present_ids@),
    match missing {
        Some(idx) => {
            idx < staged_ids.len()
                && (staged_ids@[idx as int] == 0u64
                    || !seq_contains_u64(present_ids@, staged_ids@[idx as int]))
        }
        None => true,
    },
))]
pub(crate) fn check_all_staged_present(staged_ids: &[u64], present_ids: &[u64]) -> Option<usize> {
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= staged_ids.len(),
            forall|k: int|
                0 <= k < i ==> (
                    staged_ids@[k] != 0u64 && seq_contains_u64(present_ids@, staged_ids@[k])
                ),
        decreases staged_ids.len() - i,
    ))]
    while i < staged_ids.len() {
        match staged_ids.get(i) {
            Some(&staged_id) if staged_id == 0_u64 || !contains_u64(present_ids, staged_id) => {
                return Some(i);
            }
            Some(_) | None => {}
        }
        i = i.saturating_add(1);
    }
    None
}
