mod product;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::SliceDeclaration;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::Graph;
use super::{
    BindingMode, CoreType, Program, ResourceBinding, Result, Row, Shape, Subject, array, at, linked,
};
use crate::obligations::exact_commitment;
use crate::v2_ext::decode;

pub(super) struct Immutable(Shape);

impl Immutable {
    pub(super) fn from_writers(shape: &Shape, actions: &BTreeMap<String, super::Action>) -> Self {
        let mut fields = shape.clone();
        for action in actions
            .values()
            .filter(|action| action.binding.mode != BindingMode::Produce)
        {
            for property in action.writes.keys() {
                fields.remove(property);
            }
        }
        Self(fields)
    }
}

pub(super) struct Target {
    pub(super) immutable: Immutable,
    pub(super) shape: Shape,
    pub(super) samples: Vec<Vec<Row>>,
    pub(super) binding: [u8; 32],
}

#[derive(Clone, Copy)]
pub(super) enum Pinned<'a> {
    Single(linked::Link<'a>, &'a Target),
    Pair(&'a [linked::Link<'a>; 2], [&'a Target; 2]),
}

pub(super) struct Dependency<'a> {
    pub(super) pinned: Pinned<'a>,
    samples: Cow<'a, [Vec<Row>]>,
}

pub(super) fn independent(left: &Subject<'_>, right: &Subject<'_>) -> bool {
    left.name != right.name
        && [(left, right), (right, left)]
            .into_iter()
            .all(|(row, other)| {
                !row.ancestors
                    .iter()
                    .any(|a| at(a, "/objectType/name") == other.name)
            })
}

pub(super) fn independent_target<'a, 'g>(
    subject: &Subject<'_>,
    link: linked::Link<'_>,
    graph: &'g Graph<'a>,
) -> Result<&'g Subject<'a>> {
    let target = graph
        .subjects
        .get(link.target)
        .ok_or("missing link target")?;
    if !independent(subject, target) || linked::inspect(target)?.is_some() {
        return Err("required links need an independent single-record target".into());
    }
    Ok(target)
}

pub(super) fn pinned_binding(local: [u8; 32], target: [u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"norn.typed-pinned-writer/1")
        .chain_update(local)
        .chain_update(target)
        .finalize()
        .into()
}

pub(super) fn pinned_evidence(link: linked::Link<'_>, binding: &[u8; 32]) -> Result<Value> {
    Ok(json!({"objectType":link.target,"link":link.name,"bindingDigest":pin_digest(binding)?}))
}

fn pin_digest(binding: &[u8; 32]) -> Result<String> {
    exact_commitment(b"norn.typed-pinned-record/1", &[binding]).map_err(|why| why.to_string())
}

impl<'a> Dependency<'a> {
    pub(super) fn new(
        group: &'a linked::Group<'a>,
        graph: &Graph<'_>,
        lookup: impl Fn(&str) -> super::Analysis<&'a Target>,
        fuel: &mut TurnFuel,
    ) -> super::Analysis<Self> {
        match group {
            linked::Group::Single(link) => {
                let target = lookup(link.target)?;
                Ok(Self {
                    pinned: Pinned::Single(*link, target),
                    samples: Cow::Borrowed(target.samples.as_slice()),
                })
            }
            linked::Group::Pair(links @ [a, b]) => {
                let left = lookup(a.target)?;
                let (right, rows) = if a.target == b.target {
                    let parent = graph.subjects.get(a.target).ok_or("missing link target")?;
                    (left, product::samples(links, left, parent, fuel)?)
                } else {
                    let right = lookup(b.target)?;
                    let rows = product::disjoint(links, &left.samples, &right.samples, fuel)?;
                    (right, rows)
                };
                Ok(Self {
                    pinned: Pinned::Pair(links, [left, right]),
                    samples: Cow::Owned(vec![rows]),
                })
            }
        }
    }

    pub(super) fn rows(&self) -> &[Vec<Row>] {
        &self.samples
    }

    pub(super) fn bind(&self, local: [u8; 32]) -> [u8; 32] {
        match self.pinned {
            Pinned::Pair([a, b], [left, right]) if a.target != b.target => {
                pinned_binding(pinned_binding(local, left.binding), right.binding)
            }
            Pinned::Single(_, target) | Pinned::Pair(_, [target, _]) => {
                pinned_binding(local, target.binding)
            }
        }
    }

    pub(super) fn evidence(&self) -> Result<Value> {
        match self.pinned {
            Pinned::Single(link, target) => pinned_evidence(link, &target.binding),
            Pinned::Pair([a, b], [left, right]) if a.target != b.target => Ok(json!({
                "targets": [
                    pinned_evidence(*a, &left.binding)?,
                    pinned_evidence(*b, &right.binding)?,
                ],
            })),
            Pinned::Pair([a, b], [target, _]) => Ok(json!({
                "objectType": a.target, "links": [a.name, b.name],
                "bindingDigest": pin_digest(&target.binding)?
            })),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Scope<'a> {
    Direct,
    Pinned(Pinned<'a>),
    Coupled {
        source: &'a str,
        link: linked::Link<'a>,
        other: &'a Shape,
        joint: &'a BTreeSet<&'a str>,
        immutable: Option<&'a Immutable>,
    },
}

impl<'a> Scope<'a> {
    pub(super) fn law_target(self, name: &str) -> Option<Vec<(&'a str, &'a Shape)>> {
        match self {
            Self::Pinned(Pinned::Single(link, target)) => {
                Some(vec![(link.name, &target.immutable.0)])
            }
            Self::Pinned(Pinned::Pair([a, b], [left, right])) => Some(vec![
                (a.name, &left.immutable.0),
                (b.name, &right.immutable.0),
            ]),
            Self::Coupled {
                source,
                link,
                immutable: Some(fields),
                ..
            } if source == name => Some(vec![(link.name, &fields.0)]),
            Self::Direct | Self::Coupled { .. } => None,
        }
    }
}

pub(super) struct Site<'a> {
    pub(super) primary: &'a ResourceBinding,
    sibling: Option<&'a ResourceBinding>,
    peers: BTreeMap<&'a str, &'a Shape>,
    aliases: BTreeMap<&'a str, &'a str>,
    slice: Vec<SliceDeclaration>,
}

impl<'a> Site<'a> {
    pub(super) fn select(
        name: &str,
        action: &Value,
        bindings: &'a [ResourceBinding],
        scope: Scope<'a>,
    ) -> Result<Self> {
        if let [primary] = bindings {
            let needs_link = match scope {
                Scope::Direct => false,
                Scope::Pinned(..) => true,
                Scope::Coupled { source, .. } => source == name,
            };
            if action.get("linkWrites").is_some()
                || primary.object_type.0 != name
                || (primary.mode == BindingMode::Consume
                    && (!matches!(scope, Scope::Direct) || array(at(action, "/slice")).len() != 1))
                || (needs_link && primary.mode != BindingMode::Pin)
                || array(at(action, "/slice")).iter().any(|item| {
                    at(item, "/key").as_str() != Some("triggerObject")
                        || at(item, "/name").as_str() != Some(primary.name.as_str())
                        || at(item, "/objectType").as_str() != Some(name)
                        || item.get("optional").is_some_and(|v| v != false)
                })
            {
                return Err("need a single direct constructor or update".to_owned());
            }
            return Ok(Self {
                primary,
                sibling: None,
                peers: BTreeMap::new(),
                aliases: BTreeMap::new(),
                slice: Vec::new(),
            });
        }
        let (primary, other, fields, slice, sibling) = match scope {
            Scope::Direct => return Err("multiple or absent row bindings".to_owned()),
            Scope::Pinned(Pinned::Pair(links, targets)) => {
                let site = linked::multiple::bindings(name, links, action, bindings)?;
                return Ok(Self {
                    primary: site.primary,
                    sibling: None,
                    peers: site
                        .aliases
                        .iter()
                        .map(|(&alias, &link)| {
                            let fields = links
                                .iter()
                                .zip(targets)
                                .find_map(|(declared, target)| {
                                    (declared.name == link).then_some(&target.shape)
                                })
                                .ok_or("unknown peer link")?;
                            Ok((alias, fields))
                        })
                        .collect::<Result<_>>()?,
                    aliases: site.aliases,
                    slice: site.slice,
                });
            }
            Scope::Pinned(Pinned::Single(link, target)) => {
                let (primary, pinned, slice) = linked::bindings(name, link, action, bindings)?;
                (primary, pinned, &target.shape, slice, None)
            }
            Scope::Coupled {
                source,
                link,
                other,
                joint,
                ..
            } => {
                let (child, parent, slice) = linked::pair(source, link, action, bindings)?;
                let (row, peer) = if name == source {
                    (child, parent)
                } else if name == link.target {
                    (parent, child)
                } else {
                    return Err("record outside the coupled writer".to_owned());
                };
                let id = at(action, "/contract/actionId")
                    .as_str()
                    .ok_or("missing paired action id")?;
                let writes_both = joint.contains(id);
                if !writes_both && peer.mode != BindingMode::Pin {
                    return Err("a read-only peer must be pinned".to_owned());
                }
                (row, peer, other, slice, writes_both.then_some(peer))
            }
        };
        let mut peers = BTreeMap::new();
        if other.mode == BindingMode::Pin {
            peers.insert(other.name.as_str(), fields);
        }
        Ok(Self {
            primary,
            sibling,
            peers,
            aliases: BTreeMap::new(),
            slice,
        })
    }

    pub(super) fn needs_peer(&self) -> bool {
        !self.peers.is_empty()
    }

    pub(super) fn writes_sibling(&self, write: &Value) -> bool {
        self.sibling.is_some_and(|binding| {
            at(write, "/binding").as_str() == Some(binding.name.as_str())
                && at(write, "/objectType").as_str() == Some(binding.object_type.as_str())
        })
    }

    pub(super) fn program(
        &self,
        value: &Value,
        inputs: &Shape,
        row: &Shape,
        target: &CoreType,
    ) -> Result<Program> {
        if self.slice.is_empty() {
            return Program::for_write(
                value,
                &self.primary.name,
                &self.primary.object_type.0,
                inputs,
                row,
                target,
            );
        }
        let rule = Program::for_proposal(
            decode(value)?,
            &self.slice,
            std::slice::from_ref(self.primary),
            &self.peers,
            inputs,
            row,
            target,
        )?;
        if self.aliases.is_empty() {
            rule.with_single_peer()
        } else {
            rule.with_link_slots(&self.aliases)
        }
    }
}
