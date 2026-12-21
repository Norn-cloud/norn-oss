use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::super::{Graph, ResolvedTypes, Subject, program::FUEL_ERROR};
use super::{
    Analysis, MAX_RULES, Prepared, Result, array, at,
    dependency::{Immutable, Scope, Target, independent_target},
    induction, linked,
    pool::Outcome,
};
use crate::obligations::exact_commitment;

#[derive(Clone, Copy)]
pub(super) struct Pair<'g, 'a> {
    pub(super) source: &'g Subject<'a>,
    pub(super) target: &'g Subject<'a>,
    link: linked::Link<'a>,
}

pub(super) fn index<'g, 'a>(graph: &'g Graph<'a>) -> BTreeMap<&'a str, Pair<'g, 'a>> {
    let mut unique = BTreeMap::new();
    for source in graph.subjects.values() {
        if source.writers.is_empty() || source.writers.len() > MAX_RULES {
            continue;
        }
        let Ok(Some(link)) = linked::inspect(source) else {
            continue;
        };
        let Ok(target) = independent_target(source, link, graph) else {
            continue;
        };
        if source.writers.iter().any(|(id, writer)| {
            array(at(writer.extension, "/action/contract/bindings")).len() == 2
                && target
                    .writers
                    .get(id)
                    .is_some_and(|sibling| std::ptr::eq(writer.extension, sibling.extension))
        }) {
            unique
                .entry(target.name)
                .and_modify(|pair| *pair = None)
                .or_insert(Some(Pair {
                    source,
                    target,
                    link,
                }));
        }
    }
    unique
        .into_values()
        .flatten()
        .flat_map(|pair| [(pair.source.name, pair), (pair.target.name, pair)])
        .collect()
}

impl<'a> Pair<'_, 'a> {
    fn shared_writers(&self) -> Result<BTreeSet<&'a str>> {
        let mut common = BTreeSet::new();
        for (row, peer) in [(self.source, self.target), (self.target, self.source)] {
            for (&id, writer) in &row.writers {
                let bindings = array(at(writer.extension, "/action/contract/bindings"));
                match (bindings.len(), peer.writers.get(id)) {
                    (1, None) => {}
                    (2, None) if peer.reads.contains(id) => {}
                    (2, Some(other))
                        if writer.artifact == other.artifact
                            && std::ptr::eq(writer.extension, other.extension) =>
                    {
                        common.insert(id);
                    }
                    _ => {
                        return Err(format!("{id} must write only records in this linked pair"));
                    }
                }
            }
        }
        if common.is_empty() {
            return Err("no common writer for the two records".to_owned());
        }
        Ok(common)
    }

    pub(super) fn prove(
        &self,
        types: &ResolvedTypes<'_, '_>,
        retain: bool,
        fuel: &mut TurnFuel,
    ) -> Analysis<(Outcome, Outcome)> {
        if fuel.remaining() == 0 {
            return Err(FUEL_ERROR.into());
        }
        let source = self.source;
        let target = self.target;
        let left = types.get(source.name).copied();
        let right = types.get(target.name).copied();
        let source_shape = Prepared::shape_for(source, left)?;
        let target_shape = Prepared::shape_for(target, right)?;
        if source_shape.columns.active() || target_shape.columns.active() {
            return Err("coupled writers require unmarked columns".into());
        }
        let writers = self.shared_writers()?;
        let parent = Prepared::load(
            target,
            target_shape,
            Scope::Coupled {
                source: source.name,
                link: self.link,
                other: &source_shape.fields,
                joint: &writers,
                immutable: None,
            },
        )?;
        let immutable = Immutable::from_writers(&parent.shape, &parent.actions);
        let child = Prepared::load(
            source,
            source_shape,
            Scope::Coupled {
                source: source.name,
                link: self.link,
                other: &parent.shape,
                joint: &writers,
                immutable: Some(&immutable),
            },
        )?;
        let binding: [u8; 32] = Sha256::new()
            .chain_update(b"norn.typed-coupled-writers/1")
            .chain_update(induction::binding(source)?)
            .chain_update(induction::binding(target)?)
            .finalize()
            .into();
        let digest = exact_commitment(b"norn.typed-coupled-record/1", &[&binding])
            .map_err(|why| why.to_string())?;
        let evidence = json!({
            "source":source.name, "target":target.name, "link":self.link.name,
            "writers":writers, "bindingDigest":digest
        });
        let ([a, b], samples) =
            induction::coupled([&child, &parent], [left, right], binding, &evidence, fuel)?;
        let peer = retain.then_some(Target {
            immutable,
            shape: parent.shape,
            samples: samples.into_iter().map(|row| vec![row]).collect(),
            binding,
        });
        Ok((Outcome::new(a, None), Outcome::new(b, peer)))
    }
}
