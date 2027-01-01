use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ObjectTypeName;

use crate::cell_host::{
    CellCommit, CellHost, CommitError, FactKey, FactMutation, FactWrite, LinkKey, LinkWrite,
};
use crate::commit::{CanonicalKey, CommitModel};
use crate::decision_commit::{DecisionRefusal, TypeCatalog};
use crate::naming_series::NAMING_SERIES_COUNTER_TYPE;

use super::super::super::types::{ACTION_CALL_TYPE, ActionRefusal, OWNED_ROWS_TYPE};
use super::super::{Refused, unwired};
use super::{MAX_KEY_BYTES, protected};

type Proposed<'c> = BTreeMap<CanonicalKey, Vec<&'c ObjectTypeName>>;

pub(super) fn foreign<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    commit: &CellCommit<H::Event, H::Command, H::Input>,
    (writes, links): (&[FactWrite], &[LinkWrite]),
) -> Result<(), Refused<H::Error>> {
    let model = CommitModel::new(catalog);
    let staged: BTreeSet<&FactKey> = writes.iter().map(|write| &write.key).collect();
    let linked: BTreeSet<&LinkKey> = links.iter().map(|link| &link.key).collect();
    let mut proposed = Proposed::new();
    for write in &commit.writes {
        let types = proposed.entry(model.canonical_key(&write.key)).or_default();
        types.push(&write.key.object_type);
    }
    for write in &commit.writes {
        fact(host, catalog, write, &staged)?;
    }
    for write in &commit.links {
        link(host, catalog, model, write, (&linked, &proposed))?;
    }
    Ok(())
}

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

fn link<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    model: CommitModel<'_, '_>,
    write: &LinkWrite,
    (linked, proposed): (&BTreeSet<&LinkKey>, &Proposed<'_>),
) -> Result<(), Refused<H::Error>> {
    if linked.contains(&write.key) {
        return Ok(());
    }
    for endpoint in [&write.key.source, &write.key.target] {
        let mut tys = types(host, endpoint)?;
        let at = proposed
            .get(&model.canonical_key(endpoint))
            .into_iter()
            .flatten();
        tys.extend(at.map(|ty| (*ty).clone()));
        let collection = (endpoint == &write.key.source).then_some(write.key.link.as_str());
        if touches(catalog, &tys, collection) {
            return Err(refused(&write.key.source));
        }
    }
    Ok(())
}

fn touches(catalog: &TypeCatalog<'_>, tys: &[ObjectTypeName], collection: Option<&str>) -> bool {
    tys.iter().any(|ty| {
        catalog.is_owned_child_type(ty)
            || collection.is_some_and(|id| {
                let owned = catalog.owned_collections(ty);
                owned.iter().any(|declared| declared.id.as_str() == id)
            })
    })
}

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
