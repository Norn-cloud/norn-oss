mod graph;
mod lifecycle;
mod shape;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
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

    pub(super) fn report(self, room: Option<&mut usize>) -> Value {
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
        index.report(room)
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
    fn complete_shape(&self) -> Option<&Shape> {
        self.refined
            .as_ref()
            .filter(|r| r.missing == 0)
            .map(|r| &r.shape)
    }

    fn may_match(&self, other: &Self) -> bool {
        match (self.complete_shape(), other.complete_shape()) {
            (Some(left), Some(right)) => left.may_match(right),
            _ => self.entity.may_match(&other.entity),
        }
    }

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

struct Buckets<'a>(BTreeMap<usize, Vec<(&'a str, &'a Object)>>);

impl<'a> Buckets<'a> {
    fn new(objects: &'a BTreeMap<String, Object>) -> Self {
        let mut buckets = Self(BTreeMap::new());
        for (name, object) in objects {
            buckets
                .0
                .entry(object.entity.width())
                .or_default()
                .push((name, object));
        }
        buckets
    }

    fn peers(&self, object: &Object, after: Option<&str>) -> Vec<(&'a str, &'a Object)> {
        let width = object.entity.width();
        let low = width
            .checked_mul(NEAR_BPS)
            .map_or(0, |n| n.div_ceil(EXACT_BPS));
        let high = width
            .checked_mul(EXACT_BPS)
            .and_then(|n| n.checked_div(NEAR_BPS))
            .unwrap_or(usize::MAX);
        let mut peers = Vec::new();
        for bucket in self.0.range(low..=high).map(|(_, rows)| rows) {
            let start = after.map_or(0, |name| bucket.partition_point(|(id, _)| *id <= name));
            peers.extend(
                bucket
                    .get(start..)
                    .unwrap_or_default()
                    .iter()
                    .copied()
                    .filter(|(_, other)| object.may_match(other)),
            );
        }
        peers.sort_unstable_by_key(|&(name, _)| name);
        peers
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
            .filter(|item| {
                item.target != object.name && super::ontology_lint::is_informative(&item.reason)
            })
            .map(|item| {
                (
                    item.target.as_str().to_owned(),
                    item.reason.trim().to_owned(),
                )
            })
            .keyed();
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

    fn report(&self, room: Option<&mut usize>) -> Value {
        if !self.errors.is_empty() {
            return unavailable(&self.errors.join(", "));
        }
        let candidates = Buckets::new(&self.candidates);
        let installed = Buckets::new(&self.base);
        let pairs = self.candidates.iter().flat_map(|(name, object)| {
            let own = candidates.peers(object, Some(name)).into_iter();
            let known = installed.peers(object, None).into_iter();
            own.map(|pair| (false, pair))
                .chain(known.map(|pair| (true, pair)))
                .map(move |(base, (target, peer))| {
                    object
                        .compare(name, peer, target, base)
                        .map_err(|error| format!("{name} and {target}: {error}"))
                })
        });
        let (rows, unwaived) = match gather(pairs, room.as_deref().copied()) {
            Ok(found) => found,
            Err(error) => return unavailable(&error),
        };
        let listed = rows.len();
        let mut report = json!({"format":"norn-checker/structural@1","status":"complete",
            "nonTrivialDuplicates":rows,"decodeErrors":[]});
        if let (Some(room), Some(map)) = (room, report.as_object_mut()) {
            *room = room.saturating_sub(listed);
            map.insert("unwaived".to_owned(), json!(unwaived));
        }
        report
    }
}

pub(super) fn lacks_waiver(row: &Value) -> bool {
    row.get("waived").and_then(Value::as_bool) != Some(true)
        || row
            .get("waiverReason")
            .and_then(Value::as_str)
            .is_none_or(|reason| reason.trim().is_empty())
}

fn gather(
    pairs: impl Iterator<Item = Result<Option<Value>, String>>,
    room: Option<usize>,
) -> Result<(Vec<Value>, usize), String> {
    let mut rows = Vec::new();
    let mut unwaived = 0_usize;
    for pair in pairs {
        let Some(row) = pair? else {
            continue;
        };
        let open = lacks_waiver(&row);
        if open {
            unwaived = unwaived.saturating_add(1);
        }
        if room.is_none_or(|room| open && rows.len() < room) {
            rows.push(row);
        }
    }
    Ok((rows, unwaived))
}

pub(super) fn unavailable(reason: &str) -> Value {
    json!({"format":"norn-checker/structural@1","status":"unavailable","error":reason,
        "nonTrivialDuplicates":[],"decodeErrors":[reason]})
}
