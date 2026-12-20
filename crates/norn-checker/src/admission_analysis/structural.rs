mod graph;
mod lifecycle;
mod shape;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ConceptRole, EntityRootV2, InterfaceName};
use serde_json::{Value, json};

use graph::{Graph, Shape};

const NEAR_BPS: usize = 9_000;
const EXACT_BPS: usize = 10_000;

#[derive(Default)]
pub(super) struct Index {
    candidates: BTreeMap<String, Object>,
    base: BTreeMap<String, Object>,
    errors: Vec<String>,
}

struct Object {
    shape: Shape,
    members: usize,
    extends: Option<String>,
    interfaces: BTreeSet<InterfaceName>,
    immutable: bool,
    role: ConceptRole,
    waivers: BTreeMap<String, String>,
}

impl Object {
    fn compare(
        &self,
        name: &str,
        other: &Self,
        target: &str,
        base: bool,
    ) -> Result<Option<Value>, String> {
        if name == target || (base && self.extends.as_deref() == Some(target)) {
            return Ok(None);
        }
        let score = self.shape.similarity(&other.shape);
        if score < NEAR_BPS {
            return Ok(None);
        }
        let exact = score == EXACT_BPS && self.shape.equivalent(&other.shape)?;
        if !exact
            && (self.members.min(other.members) < 4
                || (base
                    && (self.immutable != other.immutable
                        || self.role != other.role
                        || self.interfaces != other.interfaces)))
        {
            return Ok(None);
        }
        let kind = if base {
            "base_duplicate"
        } else if exact {
            "candidate_exact"
        } else {
            "candidate_near"
        };
        let reason = self
            .waivers
            .get(target)
            .or_else(|| if base { None } else { other.waivers.get(name) });
        let mut row = json!({"kind":kind,"leftId":name,"rightId":target,"similarityBps":score,"waived":reason.is_some()});
        if let Some(reason) = reason
            && let Some(map) = row.as_object_mut()
        {
            map.insert("waiverReason".to_owned(), json!(reason));
        }
        Ok(Some(row))
    }
}

impl Index {
    pub(super) fn include(&mut self, root: &EntityRootV2, base: bool) {
        let object = &root.object_type;
        if !shape::nontrivial(object) {
            return;
        }
        let shape = match shape::build(root) {
            Ok(shape) => shape,
            Err(error) => {
                self.errors
                    .push(format!("{}: {error}", object.name.as_str()));
                return;
            }
        };
        let members = object
            .properties
            .len()
            .saturating_add(object.links.len())
            .saturating_add(object.lifecycles.len())
            .saturating_add(object.invariants.len())
            .saturating_add(object.owned_collections.len());
        let waivers = object
            .distinct_from
            .iter()
            .filter(|item| item.target != object.name && !item.reason.trim().is_empty())
            .map(|item| {
                (
                    item.target.as_str().to_owned(),
                    item.reason.trim().to_owned(),
                )
            })
            .collect();
        let entry = Object {
            shape,
            members,
            waivers,
            immutable: object.immutable,
            role: object.role.unwrap_or(ConceptRole::Thing),
            extends: object.extends.as_ref().map(|name| name.as_str().to_owned()),
            interfaces: object.implements.iter().cloned().collect(),
        };
        let set = if base {
            &mut self.base
        } else {
            &mut self.candidates
        };
        if set.insert(object.name.as_str().to_owned(), entry).is_some() {
            self.errors.push(format!(
                "multiple visible definitions of {}",
                object.name.as_str()
            ));
        }
    }

    pub(super) fn report(&self) -> Value {
        if !self.errors.is_empty() {
            return unavailable(&self.errors.join(", "));
        }
        let mut matches = Vec::new();
        let mut candidates = self.candidates.iter();
        while let Some((name, object)) = candidates.next() {
            for (base, (target, candidate)) in candidates
                .clone()
                .map(|pair| (false, pair))
                .chain(self.base.iter().map(|pair| (true, pair)))
            {
                match object.compare(name, candidate, target, base) {
                    Ok(Some(pair)) => matches.push(pair),
                    Ok(None) => {}
                    Err(error) => return unavailable(&format!("{name} and {target}: {error}")),
                }
            }
        }
        json!({"format":"norn-checker/structural@1","status":"complete",
            "nonTrivialDuplicates":matches,"decodeErrors":[]})
    }
}

pub(super) fn unavailable(reason: &str) -> Value {
    json!({"format":"norn-checker/structural@1","status":"unavailable","error":reason,
        "nonTrivialDuplicates":[],"decodeErrors":[reason]})
}
