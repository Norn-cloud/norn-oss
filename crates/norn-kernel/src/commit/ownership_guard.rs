use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ObjectTypeName;

use crate::action_commit::{ACTION_CALL_TYPE, OWNED_ROWS_TYPE};
use crate::cell_host::{
    CellCommit, CommitError, FactKey, FactMutation, FactVersion, FactWrite, LinkKey, LinkMutation,
    LinkWrite, OwnedRowsCommitProof,
};
use crate::commit::{CanonicalKey, CommitModel, CommitView, ownership_core};
use crate::naming_series::NAMING_SERIES_COUNTER_TYPE;

struct Interner {
    types: BTreeMap<String, u64>,
    links: BTreeMap<String, u64>,
    next_type: u64,
    next_link: u64,
}

impl Interner {
    fn new() -> Self {
        Self {
            types: BTreeMap::new(),
            links: BTreeMap::new(),
            next_type: 1,
            next_link: 1,
        }
    }

    fn intern_type(&mut self, name: &str) -> u64 {
        if let Some(&id) = self.types.get(name) {
            return id;
        }
        let id = self.next_type;
        self.next_type = self.next_type.saturating_add(1);
        self.types.insert(name.to_owned(), id);
        id
    }

    fn intern_link(&mut self, name: &str) -> u64 {
        if let Some(&id) = self.links.get(name) {
            return id;
        }
        let id = self.next_link;
        self.next_link = self.next_link.saturating_add(1);
        self.links.insert(name.to_owned(), id);
        id
    }
}

struct MembershipSets {
    child: BTreeSet<u64>,
    parent: BTreeSet<u64>,
    owning: BTreeSet<(u64, u64)>,
}

impl MembershipSets {
    fn new() -> Self {
        Self {
            child: BTreeSet::new(),
            parent: BTreeSet::new(),
            owning: BTreeSet::new(),
        }
    }

    fn register(
        &mut self,
        model: CommitModel<'_, '_>,
        interner: &mut Interner,
        ty: &ObjectTypeName,
    ) -> u64 {
        let ty_id = interner.intern_type(ty.as_str());
        if model.catalog.is_owned_child_type(ty) {
            self.child.insert(ty_id);
        }
        let collections = model.catalog.owned_collections(ty);
        if !collections.is_empty() {
            self.parent.insert(ty_id);
            for col in collections {
                let link_id = interner.intern_link(col.id.as_str());
                self.owning.insert((ty_id, link_id));
            }
        }
        ty_id
    }
}

struct PreparedFacts<'c> {
    staged_ids: Vec<u64>,
    present_ids: Vec<u64>,
    records: Vec<ownership_core::FactWriteRecord>,
    proposed_types: BTreeMap<CanonicalKey, Vec<&'c ObjectTypeName>>,
}

struct PreparedLinks {
    staged_ids: Vec<u64>,
    present_ids: Vec<u64>,
    records: Vec<ownership_core::LinkWriteRecord>,
    endpoints: Vec<ownership_core::LinkEndpointRecord>,
}

fn normalized_mutation<X>(
    model: CommitModel<'_, '_>,
    write: &FactWrite,
) -> Result<FactMutation, CommitError<X>> {
    match &write.mutation {
        FactMutation::Put { values } => model
            .catalog
            .normalized_object_values(&write.key.object_type, values)
            .map(|(normalized, _)| FactMutation::Put { values: normalized })
            .map_err(|error| CommitError::EffectiveValues {
                key: write.key.clone(),
                reason: error.to_string(),
            }),
        FactMutation::Delete => Ok(FactMutation::Delete),
    }
}

fn prepare_facts<'c, E, C, T, V: CommitView + ?Sized>(
    commit: &'c CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
    owned_rows: Option<&OwnedRowsCommitProof>,
    interner: &mut Interner,
    sets: &mut MembershipSets,
) -> Result<PreparedFacts<'c>, CommitError<V::Error>> {
    let mut staged_by_key: BTreeMap<&FactKey, Vec<(FactVersion, FactMutation, u64)>> =
        BTreeMap::new();
    let mut staged_ids = Vec::new();
    let mut next_staged = 1_u64;
    if let Some(proof) = owned_rows {
        for staged in proof.staged_writes() {
            let id = next_staged;
            next_staged = next_staged.saturating_add(1);
            let normalized = normalized_mutation(model, staged)?;
            staged_by_key
                .entry(&staged.key)
                .or_default()
                .push((staged.expected, normalized, id));
            staged_ids.push(id);
        }
    }

    let mut proposed_types: BTreeMap<CanonicalKey, Vec<&'c ObjectTypeName>> = BTreeMap::new();
    let mut records = Vec::with_capacity(commit.writes.len());
    let mut present_ids = Vec::new();
    for write in &commit.writes {
        let canonical = model.canonical_key(&write.key);
        proposed_types
            .entry(canonical.clone())
            .or_default()
            .push(&write.key.object_type);
        let stored_type = view
            .concrete(canonical.as_fact_key())
            .map_err(CommitError::Host)?;
        let declared_type = sets.register(model, interner, &write.key.object_type);
        let live_type = match stored_type.as_ref() {
            Some(ty) => sets.register(model, interner, ty),
            None => 0,
        };
        let staged_id = match staged_by_key.get(&write.key) {
            Some(entries) => {
                let normalized = normalized_mutation(model, write)?;
                entries
                    .iter()
                    .find_map(|(expected, mutation, id)| {
                        (*expected == write.expected && *mutation == normalized).then_some(*id)
                    })
                    .unwrap_or(0)
            }
            None => 0,
        };
        if staged_id != 0 {
            present_ids.push(staged_id);
        }
        let mutation = match write.mutation {
            FactMutation::Put { .. } => ownership_core::FactMutationKind::Put,
            FactMutation::Delete => ownership_core::FactMutationKind::Delete,
        };
        records.push(ownership_core::FactWriteRecord {
            staged_id,
            declared_type,
            live_type,
            mutation,
        });
    }

    Ok(PreparedFacts {
        staged_ids,
        present_ids,
        records,
        proposed_types,
    })
}

fn prepare_links<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
    owned_rows: Option<&OwnedRowsCommitProof>,
    proposed_types: &BTreeMap<CanonicalKey, Vec<&ObjectTypeName>>,
    interner: &mut Interner,
    sets: &mut MembershipSets,
) -> Result<PreparedLinks, CommitError<V::Error>> {
    let mut staged_by_key: BTreeMap<&LinkKey, Vec<(FactVersion, &LinkMutation, u64)>> =
        BTreeMap::new();
    let mut staged_ids = Vec::new();
    let mut next_staged = 1_u64;
    if let Some(proof) = owned_rows {
        for staged in proof.staged_links() {
            let id = next_staged;
            next_staged = next_staged.saturating_add(1);
            staged_by_key.entry(&staged.key).or_default().push((
                staged.expected,
                &staged.mutation,
                id,
            ));
            staged_ids.push(id);
        }
    }

    let mut records = Vec::with_capacity(commit.links.len());
    let mut endpoints = Vec::new();
    let mut present_ids = Vec::new();
    for (link_index, link) in commit.links.iter().enumerate() {
        let staged_id = staged_by_key
            .get(&link.key)
            .and_then(|entries| {
                entries.iter().find_map(|(expected, mutation, id)| {
                    (*expected == link.expected && **mutation == link.mutation).then_some(*id)
                })
            })
            .unwrap_or(0);
        if staged_id != 0 {
            present_ids.push(staged_id);
        }
        let link_id = interner.intern_link(link.key.link.as_str());
        records.push(ownership_core::LinkWriteRecord { staged_id, link_id });

        for (role, endpoint) in [
            (ownership_core::LinkEndpointRole::Source, &link.key.source),
            (ownership_core::LinkEndpointRole::Target, &link.key.target),
        ] {
            let mut tys = vec![endpoint.object_type.clone()];
            let canonical_ep = model.canonical_key(endpoint);
            if let Some(stored) = view
                .concrete(canonical_ep.as_fact_key())
                .map_err(CommitError::Host)?
            {
                tys.push(stored);
            }
            if let Some(proposed) = proposed_types.get(&canonical_ep) {
                for ty in proposed {
                    tys.push((*ty).clone());
                }
            }
            for ty in &tys {
                let object_type = sets.register(model, interner, ty);
                endpoints.push(ownership_core::LinkEndpointRecord {
                    link_index,
                    role,
                    object_type,
                });
            }
        }
    }

    Ok(PreparedLinks {
        staged_ids,
        present_ids,
        records,
        endpoints,
    })
}

fn missing_fact_key(writes: &[FactWrite], idx: usize) -> FactKey {
    writes
        .get(idx)
        .map_or_else(|| FactKey::new(OWNED_ROWS_TYPE, ""), |w| w.key.clone())
}

fn missing_link_key(links: &[LinkWrite], idx: usize) -> FactKey {
    links.get(idx).map_or_else(
        || FactKey::new(OWNED_ROWS_TYPE, ""),
        |l| l.key.source.clone(),
    )
}

pub(crate) fn check<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
    owned_rows: Option<&OwnedRowsCommitProof>,
) -> Result<(), CommitError<V::Error>> {
    let mut interner = Interner::new();
    let action_call_type = interner.intern_type(ACTION_CALL_TYPE);
    let naming_counter_type = interner.intern_type(NAMING_SERIES_COUNTER_TYPE);
    let owned_meta_type = interner.intern_type(OWNED_ROWS_TYPE);
    let mut sets = MembershipSets::new();

    let facts = prepare_facts(commit, model, view, owned_rows, &mut interner, &mut sets)?;
    let links = prepare_links(
        commit,
        model,
        view,
        owned_rows,
        &facts.proposed_types,
        &mut interner,
        &mut sets,
    )?;

    let owned_child_types: Vec<u64> = sets.child.into_iter().collect();
    let owned_parent_types: Vec<u64> = sets.parent.into_iter().collect();
    let owning_links: Vec<(u64, u64)> = sets.owning.into_iter().collect();
    let catalog = ownership_core::OwnershipCatalog {
        action_call_type,
        naming_counter_type,
        owned_meta_type,
        owned_child_types: &owned_child_types,
        owned_parent_types: &owned_parent_types,
        owning_links: &owning_links,
    };

    if let Some(idx) =
        ownership_core::check_fact_writes_ownership(&facts.records, &facts.staged_ids, &catalog)
    {
        return Err(CommitError::OwnedRowsProtected {
            key: missing_fact_key(&commit.writes, idx),
        });
    }
    if let Some(idx) = ownership_core::check_link_writes_ownership(
        &links.records,
        &links.endpoints,
        &links.staged_ids,
        &catalog,
    ) {
        return Err(CommitError::OwnedRowsProtected {
            key: missing_link_key(&commit.links, idx),
        });
    }
    if let Some(idx) =
        ownership_core::check_all_staged_present(&facts.staged_ids, &facts.present_ids)
    {
        let staged: &[FactWrite] = owned_rows.map_or(&[], OwnedRowsCommitProof::staged_writes);
        return Err(CommitError::OwnedRowsProtected {
            key: missing_fact_key(staged, idx),
        });
    }
    if let Some(idx) =
        ownership_core::check_all_staged_present(&links.staged_ids, &links.present_ids)
    {
        let staged: &[LinkWrite] = owned_rows.map_or(&[], OwnedRowsCommitProof::staged_links);
        return Err(CommitError::OwnedRowsProtected {
            key: missing_link_key(staged, idx),
        });
    }
    Ok(())
}
