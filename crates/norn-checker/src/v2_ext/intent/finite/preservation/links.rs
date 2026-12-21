use std::cell::OnceCell;
use std::collections::BTreeMap;

use crate::v2_ext::{decode, each_op};
use norn_ir::SliceKey;
use norn_ir::v2::core::{Op, RulePayloadV3};
use serde_json::Value;

use super::super::{dependency, linked, stored_fields};
use super::{
    BTreeSet, BindingMode, EXT, FUEL_ERROR, MAX_RULES, ResourceBinding, Result, Shape, Shapes,
    Subject, TurnFuel, aliases::Targets, at, induction,
};
use super::{Group, peer_shapes, proposal_inputs};

struct Reference<'a> {
    link: linked::Link<'a>,
    target: OnceCell<Result<Target<'a>>>,
}

pub(super) struct References<'a>(BTreeMap<&'a str, Reference<'a>>);

impl<'a> References<'a> {
    pub(super) fn new(subject: &Subject<'a>) -> Result<Self> {
        Ok(Self(
            linked::declarations(subject)?
                .into_iter()
                .map(|(key, link)| {
                    (
                        key,
                        Reference {
                            link,
                            target: OnceCell::new(),
                        },
                    )
                })
                .collect(),
        ))
    }

    pub(super) fn select(
        &self,
        raw: &Value,
        source: &Subject<'a>,
        shapes: &Shapes<'a>,
        fuel: &mut TurnFuel,
    ) -> Result<&Target<'a>> {
        let rule: RulePayloadV3 = decode(raw)?;
        let mut selected = None;
        each_op(&rule.program, &mut |op| {
            if let Op::Read { path } = op
                && let [link] = path.hops.as_slice()
                && selected.is_none()
            {
                selected = self.0.get(link.as_str());
            }
        });
        let field = selected.ok_or("no direct declared reference")?;
        field
            .target
            .get_or_init(|| Target::resolve(source, shapes, field.link, fuel))
            .as_ref()
            .map_err(Clone::clone)
    }
}

pub(super) struct Target<'a> {
    link: linked::Link<'a>,
    stable: Shape,
    binding: [u8; 32],
}

#[derive(Clone, Copy)]
pub(super) enum Selection<'a> {
    Retained(Option<&'a str>),
    Assigned(&'a str),
}

impl<'a> Selection<'a> {
    pub(super) fn alias(self) -> Option<&'a str> {
        match self {
            Self::Retained(alias) => alias,
            Self::Assigned(alias) => Some(alias),
        }
    }
}

fn written_row<'a>(name: &str, targets: &'a Targets) -> Result<&'a ResourceBinding> {
    let [group] = targets.groups.as_slice() else {
        return Err("linked preservation requires a single written row binding".into());
    };
    let [primary] = group.as_slice() else {
        return Err("cannot identify an aliased link update".into());
    };
    if targets.bindings.iter().any(|b| {
        b.object_type.as_str() == name && b.name != primary.name && b.mode != BindingMode::Pin
    }) {
        return Err("other bindings of the same type must be read-only pins".into());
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
    fn resolve(
        source: &Subject<'a>,
        shapes: &Shapes<'a>,
        link: linked::Link<'a>,
        fuel: &mut TurnFuel,
    ) -> Result<Self> {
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
            let binding = written_row(parent.name, &targets)?;
            let inputs = proposal_inputs(action)?;
            let peers = peer_shapes(&targets, shapes);
            let group = Group {
                members: std::slice::from_ref(binding),
                slice: &targets.slice,
                peers: &peers,
                inputs: &inputs,
                action,
                reference: Selection::Retained(None),
                settings: super::settings::Mode::Closed,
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

    pub(super) fn law_target(&self) -> Vec<(&str, &Shape)> {
        vec![(self.link.name, &self.stable)]
    }

    pub(super) fn bind(&self, local: [u8; 32]) -> [u8; 32] {
        dependency::pinned_binding(local, self.binding)
    }

    pub(super) fn evidence(&self) -> Result<Value> {
        dependency::pinned_evidence(self.link, &self.binding)
    }

    pub(super) fn selection<'t>(
        &self,
        name: &str,
        targets: &'t Targets,
        action: &Value,
        references: &References<'_>,
    ) -> Result<Selection<'t>> {
        if action.get("acceptReceipt").is_some() {
            return Err("receipt writes are outside linked preservation".into());
        }
        let primary = written_row(name, targets)?;
        let mut writes = BTreeMap::new();
        for edge in super::array(at(action, "/linkWrites")) {
            if at(edge, "/alias").as_str() != Some(primary.name.as_str()) {
                continue;
            }
            let key = at(edge, "/link").as_str().ok_or("missing link name")?;
            let reference = references.0.get(key).ok_or("undeclared reference")?;
            let alias = at(edge, "/targetBinding")
                .as_str()
                .ok_or("expected a direct reference binding")?;
            let binding = targets
                .bindings
                .iter()
                .find(|b| b.name == alias)
                .ok_or("missing reference binding")?;
            linked::check_edge(edge, name, reference.link, primary, binding)?;
            if binding.mode != BindingMode::Pin
                || targets.peers.get(alias).map(String::as_str) != Some(reference.link.target)
                || writes.insert(key, binding.name.as_str()).is_some()
            {
                return Err("expected distinct links to declared pins".into());
            }
        }
        if primary.mode == BindingMode::Produce && writes.len() != references.0.len() {
            return Err("each mandatory reference needs a constructor binding".into());
        }
        if let Some(&alias) = writes.get(self.link.name) {
            if primary.mode != BindingMode::Produce
                && !targets
                    .slice
                    .iter()
                    .any(|s| s.name == alias && s.key == SliceKey::TriggerObject && !s.optional)
            {
                return Err("a replacement needs a directly selected target".into());
            }
            return Ok(Selection::Assigned(alias));
        }
        let mut matching = targets
            .slice
            .iter()
            .filter(|s| {
                matches!(&s.key, SliceKey::Link { from, link }
                if *from == primary.name && link == self.link.name)
            })
            .map(|s| s.name.as_str());
        let peer = matching.next();
        if matching.next().is_some() {
            return Err("ambiguous linked reference on edit".into());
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
        Ok(Selection::Retained(peer))
    }
}
