#![doc = " The writes and links of an owned-row commit that the owned-row stage did"]
#![doc = " not prepare. The one-use owned-row proof waives the host's owned-row and"]
#![doc = " protected-write checks for the whole commit, so each of them is held here"]
#![doc = " to those checks first, by its declared, live and proposed types: no write"]
#![doc = " of the owned-row manifest, of an owned child type or of a type with"]
#![doc = " protected properties, no deletion of a type that owns rows, and no link"]
#![doc = " that touches an owned collection or a child row."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ObjectTypeName;

use crate::cell_host::{
    CellCommit, CellHost, CommitError, FactKey, FactMutation, FactWrite, LinkKey, LinkWrite,
};
use crate::decision_commit::{DecisionRefusal, TypeCatalog};
use crate::naming_series::NAMING_SERIES_COUNTER_TYPE;

use super::super::super::types::{ACTION_CALL_TYPE, ActionRefusal, OWNED_ROWS_TYPE};
use super::super::{Refused, unwired};
use super::{MAX_KEY_BYTES, protected};

#[doc = " The types each key of a commit's writes is proposed at."]
type Proposed<'c> = BTreeMap<&'c str, Vec<&'c ObjectTypeName>>;

#[doc = " Refuse any write or link of `commit` outside `staged` that the host's"]
#[doc = " owned-row or protected-write check would refuse without the proof."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Such a write or link, or a host that cannot name a row's live type."]
pub(super) fn foreign<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    commit: &CellCommit<H::Event, H::Command, H::Input>,
    (writes, links): (&[FactWrite], &[LinkWrite]),
) -> Result<(), Refused<H::Error>> {
    let staged: BTreeSet<&FactKey> = writes.iter().map(|write| &write.key).collect();
    let linked: BTreeSet<&LinkKey> = links.iter().map(|link| &link.key).collect();
    let mut proposed = Proposed::new();
    for write in &commit.writes {
        let types = proposed.entry(write.key.key.as_str()).or_default();
        types.push(&write.key.object_type);
    }
    for write in &commit.writes {
        fact(host, catalog, write, &staged)?;
    }
    for write in &commit.links {
        link(host, catalog, write, (&linked, &proposed))?;
    }
    Ok(())
}

#[doc = " Refuse `write`, unless staged or the call record, when any of its types"]
#[doc = " is the manifest, an owned child type or protected, or it deletes a row of"]
#[doc = " a type that owns rows."]
fn fact<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    write: &FactWrite,
    staged: &BTreeSet<&FactKey>,
) -> Result<(), Refused<H::Error>> {
    if write.key.object_type.as_str() == ACTION_CALL_TYPE
        || (!matches!(write.mutation, FactMutation::Delete)
            && write.key.object_type.as_str() == NAMING_SERIES_COUNTER_TYPE)
        || staged.contains(&write.key)
    {
        return Ok(());
    }
    let deleted = matches!(write.mutation, FactMutation::Delete);
    for ty in types(host, &write.key)? {
        if ty.as_str() == OWNED_ROWS_TYPE
            || catalog.is_owned_child_type(&ty)
            || (deleted && !catalog.owned_collections(&ty).is_empty())
        {
            return Err(refused(&write.key));
        }
        protected(catalog, &ty)?;
    }
    Ok(())
}

#[doc = " Refuse `write`, unless staged, when either endpoint is a child row or its"]
#[doc = " source owns a collection of its name."]
fn link<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    write: &LinkWrite,
    (linked, proposed): (&BTreeSet<&LinkKey>, &Proposed<'_>),
) -> Result<(), Refused<H::Error>> {
    if linked.contains(&write.key) {
        return Ok(());
    }
    for endpoint in [&write.key.source, &write.key.target] {
        let mut tys = types(host, endpoint)?;
        let at = proposed.get(endpoint.key.as_str()).into_iter().flatten();
        tys.extend(at.map(|ty| (*ty).clone()));
        let collection = (endpoint == &write.key.source).then_some(write.key.link.as_str());
        if touches(catalog, &tys, collection) {
            return Err(refused(&write.key.source));
        }
    }
    Ok(())
}

#[doc = " Whether any of `tys` is an owned child type or owns `collection`."]
fn touches(catalog: &TypeCatalog<'_>, tys: &[ObjectTypeName], collection: Option<&str>) -> bool {
    tys.iter().any(|ty| {
        catalog.is_owned_child_type(ty)
            || collection.is_some_and(|id| {
                let owned = catalog.owned_collections(ty);
                owned.iter().any(|declared| declared.id.as_str() == id)
            })
    })
}

#[doc = " The declared type of `key` and the live type of its row, if any."]
fn types<H: CellHost + ?Sized>(
    host: &H,
    key: &FactKey,
) -> Result<Vec<ObjectTypeName>, Refused<H::Error>> {
    let fact = host
        .load_projected(key, &[], MAX_KEY_BYTES)
        .map_err(super::super::super::host_failure)?
        .ok_or_else(|| {
            unwired(&format!(
                "the host cannot read the live type of a {} row",
                key.object_type.as_str()
            ))
        })?;
    Ok(std::iter::once(key.object_type.clone())
        .chain(fact.concrete_type)
        .collect())
}

fn refused<X>(key: &FactKey) -> Refused<X> {
    ActionRefusal::Decision(DecisionRefusal::from_commit(
        CommitError::OwnedRowsProtected { key: key.clone() },
    ))
}
