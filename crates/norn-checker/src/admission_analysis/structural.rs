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
struct Index {
    candidates: BTreeMap<String, Object>,
    base: BTreeMap<String, Object>,
    errors: Vec<String>,
}

#[derive(Default)]
pub(super) struct Sources {
    objects: Vec<(EntityRootV2, bool)>,
    extensions: BTreeMap<String, Vec<norn_ir::ObjectTypeExtension>>,
}

impl Sources {
    pub(super) fn add(&mut self, root: EntityRootV2, base: bool) {
        self.objects.push((root, base));
    }

    pub(super) fn extend(&mut self, extension: norn_ir::ObjectTypeExtension) {
        self.extensions
            .entry(extension.target.as_str().to_owned())
            .or_default()
            .push(extension);
    }

    pub(super) fn report(self) -> Value {
        let mut index = Index::default();
        for (mut root, base) in self.objects {
            let object = &mut root.object_type;
            if let Some(extensions) = self.extensions.get(object.name.as_str()) {
                for extension in extensions {
                    object.properties.extend_from_slice(&extension.properties);
                    object.links.extend_from_slice(&extension.links);
                }
            }
            index.include(&root, base);
        }
        index.report()
    }
}

struct Object {
    entity: Shape,
    refined: Option<shape::Refinement>,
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
        let ((similarity, corresponds), entity_basis, limit) = match (&self.refined, &other.refined)
        {
            (Some(a), Some(b)) if a.missing == 0 && b.missing == 0 => {
                (a.shape.comparison(&b.shape)?, false, EXACT_BPS)
            }
            (Some(a), Some(b)) => (
                self.entity.comparison(&other.entity)?,
                true,
                a.shape
                    .field_overlap(&b.shape, a.missing.saturating_add(b.missing)),
            ),
            _ => (
                self.entity.comparison(&other.entity)?,
                self.refined.is_some() || other.refined.is_some(),
                EXACT_BPS,
            ),
        };
        let score = similarity.min(limit);
        let exact = corresponds && score == EXACT_BPS;
        if score < NEAR_BPS {
            return Ok(None);
        }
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
        if let Some(map) = row.as_object_mut() {
            if entity_basis {
                map.insert("comparisonBasis".to_owned(), json!("entity_ir"));
            }
            if let Some(reason) = reason {
                map.insert("waiverReason".to_owned(), json!(reason));
            }
        }
        Ok(Some(row))
    }
}

impl Index {
    fn include(&mut self, root: &EntityRootV2, base: bool) {
        let object = &root.object_type;
        if !shape::nontrivial(object) {
            return;
        }
        let (entity, refined) = match shape::shapes(root) {
            Ok(shapes) => shapes,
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
            entity,
            refined,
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

    fn report(&self) -> Value {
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
