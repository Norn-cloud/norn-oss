use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{InterfaceName, ObjectTypeName};

use super::{CanonicalKey, CommitModel, CommitView};
use crate::cell_host::{
    CellCommit, CommitError, FactKey, FactMutation, FactVersion, LinkKey, LinkMutation,
};

#[derive(Default)]
struct Changes {
    adds: bool,
    removed: BTreeSet<FactKey>,
}

struct Held<'c> {
    row: &'c FactKey,
    source: CanonicalKey,
    object_type: ObjectTypeName,
}

fn required<'a>(
    model: CommitModel<'_, 'a>,
    object_type: &ObjectTypeName,
) -> Result<BTreeSet<&'a str>, InterfaceName> {
    let types = model.catalog.ancestry(object_type).into_iter();
    let own = types.flat_map(|def| &def.links);
    let own = own.map(|link| (link.id.as_str(), link.cardinality.required));
    let interfaces = model.catalog.required_interfaces(object_type)?.into_iter();
    let shared = interfaces.flat_map(|def| &def.links);
    let shared = shared.map(|link| (link.id.as_str(), link.cardinality.required));
    let stated = own.chain(shared);
    Ok(stated
        .filter_map(|(link, needed)| needed.then_some(link))
        .collect())
}

fn changes<E, C, T>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
) -> BTreeMap<(FactKey, String), Changes> {
    let mut changes = BTreeMap::<(FactKey, String), Changes>::new();
    for link in &commit.links {
        let LinkKey {
            source,
            link: role,
            target,
        } = model.canonical_link(&link.key);
        let held = changes.entry((source, role)).or_default();
        match link.mutation {
            LinkMutation::Add { .. } => held.adds = true,
            LinkMutation::Remove => {
                held.removed.insert(target);
            }
        }
    }
    changes
}

pub(super) fn check<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
) -> Result<(), CommitError<V::Error>> {
    let changes = changes(commit, model);
    let mut gone = BTreeSet::new();
    let mut created = Vec::new();
    for write in &commit.writes {
        let source = model.canonical_key(&write.key);
        match write.mutation {
            FactMutation::Delete => {
                gone.insert(source);
            }
            FactMutation::Put { .. } if write.expected == FactVersion::ABSENT => {
                created.push(Held {
                    row: &write.key,
                    source,
                    object_type: write.key.object_type.clone(),
                });
            }
            FactMutation::Put { .. } => {}
        }
    }
    let ask = |held: &Held<'_>, link: &str| {
        let none = BTreeSet::new();
        let source = held.source.as_fact_key();
        let removed = match changes.get(&(source.clone(), link.to_owned())) {
            Some(change) if change.adds => return Ok(()),
            Some(change) => &change.removed,
            None => &none,
        };
        let kept = view.has_link_target(source, link, removed);
        match kept.map_err(CommitError::Host)? {
            Some(true) => Ok(()),
            Some(false) => Err(CommitError::LinkRequired {
                parent: held.row.clone(),
                link: link.to_owned(),
            }),
            None => Err(CommitError::TraversalLimitExceeded {
                key: held.row.clone(),
                reason: format!(
                    "link `{link}` is required, and its stored links can't all be read"
                ),
            }),
        }
    };
    let mut known = BTreeMap::<ObjectTypeName, BTreeSet<&str>>::new();
    let mut asked_of = |held: &Held<'_>| {
        if let Some(links) = known.get(&held.object_type) {
            return Ok(links.clone());
        }
        let links = required(model, &held.object_type);
        let links = links.map_err(|interface| CommitError::InvariantModel {
            key: held.row.clone(),
            interface: interface.0,
        })?;
        known.insert(held.object_type.clone(), links.clone());
        Ok(links)
    };
    let (mut new, mut judged) = (BTreeSet::new(), BTreeSet::new());
    for held in created {
        for link in asked_of(&held)? {
            ask(&held, link)?;
        }
        new.insert(held.source);
    }
    for link in &commit.links {
        let source = model.canonical_key(&link.key.source);
        if !matches!(link.mutation, LinkMutation::Remove)
            || gone.contains(&source)
            || new.contains(&source)
            || !judged.insert((source.clone(), link.key.link.as_str()))
        {
            continue;
        }
        let stored = view.concrete(source.as_fact_key());
        let Some(object_type) = stored.map_err(CommitError::Host)? else {
            continue;
        };
        let held = Held {
            row: &link.key.source,
            source,
            object_type,
        };
        if asked_of(&held)?.contains(link.key.link.as_str()) {
            ask(&held, &link.key.link)?;
        }
    }
    Ok(())
}
