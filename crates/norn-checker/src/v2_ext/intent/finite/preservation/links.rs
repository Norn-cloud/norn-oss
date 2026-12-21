use norn_ir::SliceKey;
use serde_json::Value;

use super::super::{dependency, linked, stored_fields};
use super::{
    BTreeSet, BindingMode, EXT, FUEL_ERROR, MAX_RULES, ResourceBinding, Result, Shape, Shapes,
    Subject, TurnFuel, aliases::Targets, at, induction,
};
use super::{Group, peer_shapes, proposal_inputs};

pub(super) struct Target<'a> {
    link: linked::Link<'a>,
    stable: Shape,
    binding: [u8; 32],
}

fn single<'a>(name: &str, targets: &'a Targets) -> Result<&'a ResourceBinding> {
    let mut matching = targets
        .bindings
        .iter()
        .filter(|b| b.object_type.as_str() == name);
    let primary = matching.next().ok_or("missing writer binding")?;
    if matching.next().is_some() || primary.name.is_empty() || primary.mode == BindingMode::Consume
    {
        return Err("linked preservation needs a single constructor or update binding".into());
    }
    Ok(primary)
}

fn public_fields(declaration: &super::Declaration<'_>) -> Result<Shape> {
    let subject = declaration.subject;
    let effective = declaration.effective;
    if effective.is_some_and(|ty| ty.name.as_str() != subject.name || !ty.markings.is_empty())
        || std::iter::once(subject.payload)
            .chain(subject.ancestors.iter().copied())
            .any(|payload| {
                at(payload, "/objectType").get("markings").is_some()
                    || at(at(payload, EXT), "/object").get("markings").is_some()
            })
    {
        return Err("linked preservation requires an unmarked target".into());
    }
    let typed = at(at(subject.payload, EXT), "/object/properties");
    let mut stable = Shape::new();
    for field in stored_fields(at(subject.payload, "/objectType"))? {
        let key = at(field, "/id").as_str().ok_or("missing stored field id")?;
        if let Some(ty) = declaration.fields.get(key)
            && field.get("markings").is_none()
            && typed
                .get(key)
                .is_some_and(|prop| prop.get("markings").is_none())
            && effective.is_none_or(|entity| {
                entity.property(key).is_some_and(|p| {
                    !p.protected()
                        && p.markings.is_empty()
                        && matches!(
                            p.property_kind,
                            crate::entity_instance::PropertyKind::Stored { default: None }
                        )
                })
            })
        {
            stable.insert(key.to_owned(), ty.clone());
        }
    }
    Ok(stable)
}

impl<'a> Target<'a> {
    pub(super) fn resolve(
        source: &Subject<'a>,
        shapes: &Shapes<'a>,
        fuel: &mut TurnFuel,
    ) -> Result<Self> {
        let link = linked::inspect(source)?.ok_or("no required reference")?;
        let declaration = shapes
            .get(link.target)
            .ok_or("missing closed target declaration")?;
        let parent = declaration.subject;
        if !dependency::independent(source, parent)
            || parent.writers.len() > MAX_RULES
            || !parent.writers.values().any(|w| w.creates)
        {
            return Err("linked preservation needs an independent target with bounded writers and a constructor".into());
        }
        let mut stable = public_fields(declaration)?;
        for site in parent.writers.values() {
            fuel.charge(u64::from(super::super::condition::MAX_BINDINGS))
                .map_err(|_err| FUEL_ERROR)?;
            let action = at(site.extension, "/action");
            if action.get("acceptReceipt").is_some() {
                return Err("target receipt writes are outside linked preservation".into());
            }
            let targets = Targets::load(parent.name, site, action)?;
            let binding = single(parent.name, &targets)?;
            let inputs = proposal_inputs(action)?;
            let peers = peer_shapes(&targets, shapes);
            let group = Group {
                members: std::slice::from_ref(binding),
                slice: &targets.slice,
                peers: &peers,
                inputs: &inputs,
                action,
                linked_alias: None,
            };
            let mut fields = BTreeSet::new();
            for entry in super::array(at(action, "/writes")) {
                if at(entry, "/binding").as_str() != Some(binding.name.as_str()) {
                    continue;
                }
                let key = at(entry, "/property")
                    .as_str()
                    .ok_or("missing target field")?;
                if !fields.insert(key) {
                    return Err("repeated target assignment".into());
                }
                if binding.mode == BindingMode::Pin {
                    stable.remove(key);
                } else if stable.contains_key(key) {
                    fuel.charge(u64::from(super::super::condition::MAX_BINDINGS))
                        .map_err(|_err| FUEL_ERROR)?;
                    let stored = group.assignment(entry, key, &stable).and_then(|rule| {
                        rule.total_program()?;
                        rule.needs_output_check()
                    });
                    if !matches!(stored, Ok(false)) {
                        stable.remove(key);
                    }
                }
            }
            if binding.mode == BindingMode::Produce {
                stable.retain(|key, _| fields.contains(key.as_str()));
            }
        }
        Ok(Self {
            link,
            stable,
            binding: induction::binding(parent)?,
        })
    }

    pub(super) fn law_target(&self) -> (&str, &Shape) {
        (self.link.name, &self.stable)
    }

    pub(super) fn bind(&self, local: [u8; 32]) -> [u8; 32] {
        dependency::pinned_binding(local, self.binding)
    }

    pub(super) fn evidence(&self) -> Result<Value> {
        dependency::pinned_evidence(self.link, &self.binding)
    }

    pub(super) fn alias<'t>(
        &self,
        name: &str,
        targets: &'t Targets,
        action: &Value,
    ) -> Result<Option<&'t str>> {
        if action.get("acceptReceipt").is_some() {
            return Err("receipt writes are outside linked preservation".into());
        }
        let primary = single(name, targets)?;
        let mut links = action
            .get("linkWrites")
            .map(|list| list.as_array().ok_or("invalid link writes"))
            .transpose()?
            .into_iter()
            .flatten()
            .filter(|edge| at(edge, "/alias").as_str() == Some(primary.name.as_str()));
        let peer = if primary.mode == BindingMode::Produce {
            let edge = links
                .next()
                .ok_or("missing explicit reference on constructor")?;
            let alias = at(edge, "/targetBinding")
                .as_str()
                .ok_or("expected a direct reference binding")?;
            let binding = targets
                .bindings
                .iter()
                .find(|b| b.name == alias)
                .ok_or("missing reference binding")?;
            linked::check_edge(edge, name, self.link, primary, binding)?;
            Some(binding.name.as_str())
        } else {
            let mut matching = targets.slice.iter().filter_map(|s| match &s.key {
                SliceKey::Link { from, link }
                    if *from == primary.name && link == self.link.name =>
                {
                    Some(s.name.as_str())
                }
                _ => None,
            });
            let alias = matching.next();
            if matching.next().is_some() {
                return Err("ambiguous linked reference on edit".into());
            }
            alias
        };
        if links.next().is_some() {
            return Err("a required link cannot be replaced".into());
        }
        if let Some(alias) = peer
            && (alias.is_empty()
                || !targets
                    .bindings
                    .iter()
                    .any(|b| b.name == alias && b.mode == BindingMode::Pin)
                || targets.peers.get(alias).map(String::as_str) != Some(self.link.target))
        {
            return Err("expected a required pin to the declared target".into());
        }
        Ok(peer)
    }
}
