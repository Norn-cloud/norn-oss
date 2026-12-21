use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{SliceDeclaration, SliceKey};
use serde_json::{Map, Value};

use super::super::{BindingMode, ResourceBinding, Result};
use super::{Link, check_edge, check_writes_read_only_peer, parse_slice};
use crate::DEFAULT_MAX_JOIN_HOPS;

#[derive(Debug, PartialEq, Eq)]
pub(in super::super) struct Site<'a> {
    pub(in super::super) primary: &'a ResourceBinding,
    pub(in super::super) aliases: BTreeMap<&'a str, &'a str>,
    pub(in super::super) slice: Vec<SliceDeclaration>,
}

struct Declared<'a> {
    by_name: BTreeMap<&'a str, Link<'a>>,
    target_counts: BTreeMap<&'a str, usize>,
}

pub(in super::super) fn bindings<'a>(
    name: &str,
    links: &'a [Link<'a>],
    action: &Value,
    bindings: &'a [ResourceBinding],
) -> Result<Site<'a>> {
    let declared = declared_links(name, links)?;
    let action_object = action.as_object().ok_or("missing action definition")?;
    let (primary, peers) = resolve(name, &declared, bindings)?;
    let slice = parse_slice(action_object)?;
    let aliases = match primary.mode {
        BindingMode::Produce => {
            validate_produce(name, &declared, action_object, primary, &peers, &slice)?
        }
        BindingMode::Pin => validate_pin(&declared, action_object, primary, &peers, &slice)?,
        BindingMode::Consume => {
            return Err("linked action primary cannot be consumed".to_owned());
        }
    };
    check_writes_read_only_peer(action_object, name, primary)?;
    Ok(Site {
        primary,
        aliases,
        slice,
    })
}

fn declared_links<'a>(name: &str, links: &[Link<'a>]) -> Result<Declared<'a>> {
    if !(2..=DEFAULT_MAX_JOIN_HOPS).contains(&links.len()) {
        return Err(format!(
            "multi-link action requires 2 to {DEFAULT_MAX_JOIN_HOPS} declared links"
        ));
    }
    if name.is_empty() {
        return Err("invalid linked object metadata".to_owned());
    }
    let mut by_name = BTreeMap::new();
    let mut target_counts = BTreeMap::new();
    for &link in links {
        if link.name.is_empty()
            || link.target.is_empty()
            || link.target == name
            || by_name.insert(link.name, link).is_some()
        {
            return Err("invalid linked object metadata".to_owned());
        }
        let count = target_counts.entry(link.target).or_insert(0_usize);
        *count = count.saturating_add(1);
    }
    Ok(Declared {
        by_name,
        target_counts,
    })
}

fn resolve<'a>(
    name: &str,
    declared: &Declared<'_>,
    bindings: &'a [ResourceBinding],
) -> Result<(&'a ResourceBinding, Vec<&'a ResourceBinding>)> {
    let mut seen_names = BTreeSet::new();
    let mut primary = None;
    let mut peers = Vec::new();
    let mut peer_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, binding) in bindings.iter().enumerate() {
        if binding.name.is_empty() || !seen_names.insert(binding.name.as_str()) {
            return Err("linked action requires distinct binding aliases".to_owned());
        }
        if binding.object_type.0 == name {
            if primary.is_some() {
                return Err("linked action requires exactly one primary binding".to_owned());
            }
            if binding.mode == BindingMode::Consume {
                return Err("linked action primary cannot be consumed".to_owned());
            }
            primary = Some((index, binding));
        } else if declared
            .target_counts
            .contains_key(binding.object_type.0.as_str())
        {
            if binding.mode != BindingMode::Pin {
                return Err("linked action peer must be pinned".to_owned());
            }
            let count = peer_counts
                .entry(binding.object_type.0.as_str())
                .or_insert(0);
            *count = count.saturating_add(1);
            peers.push(binding);
        } else {
            return Err("linked action must bind primary and target types".to_owned());
        }
    }
    let Some((primary_index, primary)) = primary else {
        return Err("linked action requires exactly one primary binding".to_owned());
    };
    match primary.mode {
        BindingMode::Produce => {
            if peers.len() != declared.by_name.len() {
                return Err("multi-link constructor requires one pinned peer per link".to_owned());
            }
            if peer_counts.len() != declared.target_counts.len()
                || peer_counts
                    .iter()
                    .any(|(&target, &count)| declared.target_counts.get(target) != Some(&count))
            {
                return Err("linked action must bind primary and target types".to_owned());
            }
        }
        BindingMode::Pin => {
            if primary_index != 0 {
                return Err("link source must be bound before the target".to_owned());
            }
            if !(1..=declared.by_name.len()).contains(&peers.len()) {
                return Err(
                    "multi-link edit requires one to declared pinned peer bindings".to_owned(),
                );
            }
            if peer_counts.iter().any(|(&target, &count)| {
                declared
                    .target_counts
                    .get(target)
                    .is_none_or(|&limit| count > limit)
            }) {
                return Err("linked action must bind primary and target types".to_owned());
            }
        }
        BindingMode::Consume => {
            return Err("linked action primary cannot be consumed".to_owned());
        }
    }
    Ok((primary, peers))
}

fn validate_produce<'a>(
    name: &str,
    declared: &Declared<'a>,
    action: &Map<String, Value>,
    primary: &ResourceBinding,
    peers: &[&'a ResourceBinding],
    slice: &[SliceDeclaration],
) -> Result<BTreeMap<&'a str, &'a str>> {
    let expected: Vec<SliceDeclaration> = peers
        .iter()
        .map(|peer| SliceDeclaration {
            name: peer.name.clone(),
            object_type: peer.object_type.clone(),
            key: SliceKey::TriggerObject,
            optional: false,
        })
        .collect();
    if slice != expected.as_slice() {
        return Err("linked action requires a complete matching slice".to_owned());
    }
    let link_writes = action
        .get("linkWrites")
        .and_then(Value::as_array)
        .ok_or("multi-link constructor requires explicit linkWrites")?;
    if link_writes.len() != declared.by_name.len() {
        return Err("multi-link constructor requires one link write per declared link".to_owned());
    }
    let mut aliases = BTreeMap::new();
    let mut seen_links = BTreeSet::new();
    for edge in link_writes {
        let link_name = edge
            .get("link")
            .and_then(Value::as_str)
            .ok_or("missing constructor link name")?;
        let declared_link = declared
            .by_name
            .get(link_name)
            .copied()
            .ok_or("undeclared constructor link write")?;
        let target_binding = edge
            .get("targetBinding")
            .and_then(Value::as_str)
            .ok_or("missing constructor link target binding")?;
        let peer = peers
            .iter()
            .copied()
            .find(|peer| peer.name == target_binding)
            .ok_or("constructor link write must bind a declared peer")?;
        if peer.object_type.0 != declared_link.target {
            return Err(
                "constructor link write target binding type must match declared link target"
                    .to_owned(),
            );
        }
        check_edge(edge, name, declared_link, primary, peer)?;
        if !seen_links.insert(declared_link.name) {
            return Err("duplicate constructor link write".to_owned());
        }
        if aliases
            .insert(peer.name.as_str(), declared_link.name)
            .is_some()
        {
            return Err("constructor links must bind distinct peer aliases".to_owned());
        }
    }
    if seen_links.len() != declared.by_name.len() || aliases.len() != peers.len() {
        return Err("constructor link writes must cover every declared link and peer".to_owned());
    }
    Ok(aliases)
}

fn validate_pin<'a>(
    declared: &Declared<'a>,
    action: &Map<String, Value>,
    primary: &ResourceBinding,
    peers: &[&'a ResourceBinding],
    slice: &[SliceDeclaration],
) -> Result<BTreeMap<&'a str, &'a str>> {
    if let Some(raw) = action.get("linkWrites") {
        let link_writes = raw.as_array().ok_or("malformed action linkWrites")?;
        if !link_writes.is_empty() {
            return Err("linked edits cannot relink".to_owned());
        }
    }
    let Some((first_slice, peer_slices)) = slice.split_first() else {
        return Err("linked action requires a complete matching slice".to_owned());
    };
    if peer_slices.len() != peers.len() {
        return Err("linked action requires a complete matching slice".to_owned());
    }
    let expected_primary = SliceDeclaration {
        name: primary.name.clone(),
        object_type: primary.object_type.clone(),
        key: SliceKey::TriggerObject,
        optional: false,
    };
    if *first_slice != expected_primary {
        return Err("linked edit requires primary trigger slice first".to_owned());
    }
    let mut aliases = BTreeMap::new();
    let mut seen_links = BTreeSet::new();
    for entry in peer_slices {
        let peer = peers
            .iter()
            .copied()
            .find(|peer| peer.name == entry.name)
            .ok_or("linked edit contains an unknown peer alias")?;
        if entry.object_type != peer.object_type || entry.optional {
            return Err("linked edit requires matching required peer link slices".to_owned());
        }
        let SliceKey::Link { from, link } = &entry.key else {
            return Err("linked edit peers must be bound via primary links".to_owned());
        };
        if *from != primary.name {
            return Err("linked edit peer slice must traverse from primary".to_owned());
        }
        let declared_link = declared
            .by_name
            .get(link.as_str())
            .copied()
            .ok_or("linked edit slice references an undeclared link")?;
        if peer.object_type.0 != declared_link.target {
            return Err("linked edit peer slice type must match declared link target".to_owned());
        }
        if !seen_links.insert(declared_link.name) {
            return Err("linked edit cannot bind the same link twice".to_owned());
        }
        if aliases
            .insert(peer.name.as_str(), declared_link.name)
            .is_some()
        {
            return Err("linked action requires distinct binding aliases".to_owned());
        }
    }
    Ok(aliases)
}

#[cfg(test)]
mod tests;
