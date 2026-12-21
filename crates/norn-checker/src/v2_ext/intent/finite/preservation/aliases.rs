use norn_ir::{SliceDeclaration, SliceKey};
use serde_json::{Value, json};

use super::{
    BTreeMap, BTreeSet, BindingMode, ResourceBinding, Result, Writer, array, at, exact_commitment,
};
use crate::v2_ext::law_flow;

const SLOT_LIMIT: usize = 4;

pub(super) struct Targets {
    pub(super) bindings: Vec<ResourceBinding>,
    pub(super) slice: Vec<SliceDeclaration>,
    pub(super) groups: Vec<Vec<ResourceBinding>>,
    pub(super) peers: BTreeMap<String, String>,
}

impl Targets {
    pub(super) fn load(name: &str, site: &Writer<'_>, action: &Value) -> Result<Self> {
        let bindings: Vec<ResourceBinding> =
            serde_json::from_value(at(action, "/contract/bindings").clone())
                .map_err(|why| why.to_string())?;
        let slice: Vec<SliceDeclaration> = action
            .get("slice")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|why| why.to_string())?
            .unwrap_or_default();
        let mut names = BTreeSet::new();
        let mut aliases = BTreeSet::new();
        if !bindings
            .iter()
            .all(|b| !b.name.is_empty() && names.insert(&b.name))
            || !slice
                .iter()
                .all(|s| !s.name.is_empty() && aliases.insert(&s.name))
            || !law_flow::consistent_write_bindings(action)
            || ["writes", "ownedRows", "linkWrites"]
                .iter()
                .any(|key| action.get(*key).is_some_and(|value| !value.is_array()))
            || array(at(action, "/ownedRows")).iter().any(|entry| {
                at(entry, "/childType")
                    .as_str()
                    .is_none_or(|child| child.is_empty() || child == name)
            })
        {
            return Err("need distinct bindings without implicit child writes".into());
        }
        let written = law_flow::written(action);
        let mut peers = BTreeMap::new();
        let mut updates = Vec::new();
        let mut groups = Vec::new();
        for (index, binding) in bindings.iter().enumerate() {
            if matches!(binding.mode, BindingMode::Pin | BindingMode::Consume)
                && slice.iter().any(|s| s.name == binding.name)
                && check_source(&bindings, index, binding, &slice).is_ok()
            {
                peers.insert(binding.name.clone(), binding.object_type.0.clone());
            }
            if binding.object_type.0 != name || !written.contains(&(binding.name.as_str(), name)) {
                continue;
            }
            if groups.len().saturating_add(updates.len()) >= SLOT_LIMIT
                || at(action, "/acceptReceipt/binding").as_str() == Some(binding.name.as_str())
                || (binding.mode == BindingMode::Consume && !peers.contains_key(&binding.name))
            {
                return Err("need bounded explicit constructors or existing row bindings".into());
            }
            check_source(&bindings, index, binding, &slice)?;
            if binding.mode == BindingMode::Produce {
                groups.push(vec![binding.clone()]);
            } else {
                updates.push(binding);
            }
        }
        if groups.is_empty() == site.creates || updates.is_empty() == site.updates {
            return Err("inconsistent action effects on this type".into());
        }
        groups.extend(possible_updates(&updates, action)?);
        if groups.is_empty() {
            return Err("no direct row binding".into());
        }
        Ok(Self {
            bindings,
            slice,
            groups,
            peers,
        })
    }
}

fn possible_updates(
    updates: &[&ResourceBinding],
    action: &Value,
) -> Result<Vec<Vec<ResourceBinding>>> {
    let mut fields = BTreeMap::<&str, BTreeSet<&str>>::new();
    for assignment in array(at(action, "/writes")) {
        let name = at(assignment, "/binding")
            .as_str()
            .ok_or("unnamed assignment target")?;
        let key = at(assignment, "/property")
            .as_str()
            .ok_or("unnamed property")?;
        if !fields.entry(name).or_default().insert(key) {
            return Err("duplicate property assignment".into());
        }
    }
    let mut groups: Vec<Vec<ResourceBinding>> = Vec::new();
    for &update in updates {
        let mut next = vec![vec![update.clone()]];
        for members in &groups {
            if update.mode != BindingMode::Pin || members.iter().any(|b| b.mode != BindingMode::Pin)
            {
                continue;
            }
            if let Some(keys) = fields.get(update.name.as_str())
                && members.iter().any(|other| {
                    fields
                        .get(other.name.as_str())
                        .is_some_and(|assigned| !keys.is_disjoint(assigned))
                })
            {
                continue;
            }
            let mut merged = members.clone();
            merged.push(update.clone());
            next.push(merged);
        }
        groups.extend(next);
    }
    Ok(groups)
}

fn check_source(
    bindings: &[ResourceBinding],
    index: usize,
    binding: &ResourceBinding,
    slice: &[SliceDeclaration],
) -> Result<()> {
    if let Some((pos, entry)) = slice
        .iter()
        .enumerate()
        .find(|(_, e)| e.name == binding.name)
    {
        if entry.object_type != binding.object_type
            || entry.optional
            || binding.mode == BindingMode::Produce
        {
            return Err("expected an existing, non-optional input of the declared type".into());
        }
        if let SliceKey::Link { from, link } = &entry.key {
            let origin = bindings
                .iter()
                .take(index)
                .find(|b| b.name == *from && b.mode != BindingMode::Produce)
                .ok_or("link source must be bound before the target")?;
            if from.is_empty()
                || link.is_empty()
                || !slice.iter().take(pos).any(|s| {
                    s.name == *from
                        && s.object_type == origin.object_type
                        && s.key == SliceKey::TriggerObject
                        && !s.optional
                })
            {
                return Err("expected a direct link from a non-optional trigger".into());
            }
        } else if entry.key != SliceKey::TriggerObject {
            return Err("expected a direct or linked input".into());
        }
    }
    Ok(())
}

pub(super) fn bundle(mut proofs: Vec<Value>) -> Result<Value> {
    if proofs.len() == 1 {
        return proofs.pop().ok_or_else(|| "missing row case".into());
    }
    if proofs.is_empty() {
        return Err("no writer certificates".into());
    }
    let branches = proofs
        .iter()
        .try_fold(0_u64, |sum, proof| {
            sum.checked_add(at(proof, "/branches").as_u64()?)
        })
        .ok_or("invalid writer branch count")?;
    let bytes = norn_canonical::canonical_json_exact_of(&proofs).map_err(|err| err.to_string())?;
    let certificate =
        exact_commitment(b"norn.typed-row-aliases/1", &[&bytes]).map_err(|err| err.to_string())?;
    Ok(json!({"certificate":certificate, "branches":branches, "aliasCases":proofs}))
}
