use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ObjectTypeName, OwnedChildCollection};

use super::{CanonicalKey, CommitModel, CommitView};
use crate::cell_host::{CellCommit, CommitError, FactKey, FactVersion};
use crate::decision_commit::TypeCatalog;

fn can_be_closed(catalog: &TypeCatalog<'_>, holder: &ObjectTypeName) -> bool {
    let Some(held) = catalog.types_within(holder) else {
        return true;
    };
    held.iter().any(|object| {
        !catalog.reversals_for_event(&object.name).is_empty()
            || catalog.change_rules(&object.name).map_or(true, |rules| {
                rules.is_none_or(|rules| rules.append_only() || rules.freezing().next().is_some())
            })
    })
}

type Holder<'c> = (&'c ObjectTypeName, &'c OwnedChildCollection);

pub(super) type RowOwners = BTreeMap<CanonicalKey, FactKey>;

fn is_row_of(catalog: &TypeCatalog<'_>, object: &ObjectTypeName, (_, rows): &Holder<'_>) -> bool {
    let lineage = catalog.ancestry(object);
    lineage.iter().any(|held| held.name == rows.child_type)
}

fn closing_holders<'c>(catalog: &TypeCatalog<'c>) -> Vec<Holder<'c>> {
    let (mut closing, mut others): (Vec<Holder<'c>>, Vec<Holder<'c>>) = catalog
        .row_holders()
        .partition(|(holder, _)| can_be_closed(catalog, holder));
    let is_held = |(holder, _): &Holder<'c>, closing: &[Holder<'c>]| {
        closing.iter().any(|above| {
            catalog.types_within(holder).is_none_or(|held| {
                held.iter()
                    .any(|object| is_row_of(catalog, &object.name, above))
            })
        })
    };
    while let Some(next) = others.iter().position(|held| is_held(held, &closing)) {
        closing.push(others.swap_remove(next));
    }
    closing
}

pub(super) fn owners_of_changed_rows<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
) -> Result<RowOwners, CommitError<V::Error>> {
    let holders = closing_holders(model.catalog);
    let mut owners = RowOwners::new();
    if holders.is_empty() {
        return Ok(owners);
    }
    let changed = commit.writes.iter();
    let changed = changed.filter(|write| write.expected != FactVersion::ABSENT);
    let relinked = commit.links.iter().map(|link| &link.key.source);
    let mut waiting: Vec<FactKey> = changed
        .map(|write| &write.key)
        .chain(relinked)
        .cloned()
        .collect();
    let mut seen = BTreeSet::new();
    while let Some(key) = waiting.pop() {
        let row = model.canonical_key(&key);
        if !seen.insert(row.clone()) {
            continue;
        }
        let stored = view
            .concrete(row.as_fact_key())
            .map_err(CommitError::Host)?;
        let object_type = stored.as_ref().unwrap_or(&key.object_type);
        for held in &holders {
            if !is_row_of(model.catalog, object_type, held) {
                continue;
            }
            let (holder, collection) = held;
            let link = collection.id.as_str();
            let stated_by = model.link_owner(holder, link);
            let found = view
                .link_sources(
                    row.as_fact_key(),
                    (stated_by.as_ref().unwrap_or(holder), link),
                )
                .map_err(CommitError::Host)?
                .ok_or_else(|| CommitError::EffectiveValues {
                    key: key.clone(),
                    reason: "the record this row belongs to cannot be read".to_owned(),
                })?;
            for link in found {
                let owner = link.key.source;
                waiting.push(owner.clone());
                owners.insert(model.canonical_key(&owner), owner);
            }
        }
    }
    Ok(owners)
}
