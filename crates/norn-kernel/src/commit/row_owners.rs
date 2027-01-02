use std::collections::BTreeMap;

use norn_ir::ObjectTypeName;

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

pub(super) fn owners_of_changed_rows<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
) -> Result<BTreeMap<CanonicalKey, FactKey>, CommitError<V::Error>> {
    let mut owners = BTreeMap::new();
    for write in &commit.writes {
        if write.expected == FactVersion::ABSENT {
            continue;
        }
        let row = model.canonical_key(&write.key);
        let stored = view
            .concrete(row.as_fact_key())
            .map_err(CommitError::Host)?;
        let object_type = stored.as_ref().unwrap_or(&write.key.object_type);
        for (holder, collection) in model.catalog.row_holders(object_type) {
            if !can_be_closed(model.catalog, holder) {
                continue;
            }
            let found = view
                .link_sources(row.as_fact_key(), (holder, collection.id.as_str()))
                .map_err(CommitError::Host)?
                .ok_or_else(|| CommitError::EffectiveValues {
                    key: write.key.clone(),
                    reason: "the record this row belongs to cannot be read".to_owned(),
                })?;
            for link in found {
                owners.insert(model.canonical_key(&link.key.source), link.key.source);
            }
        }
    }
    Ok(owners)
}
