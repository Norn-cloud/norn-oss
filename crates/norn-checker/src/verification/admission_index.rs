use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::graph::{Budget, Direction, Graph, reachability};
use norn_ir::{ArtifactEnvelope, PropertyTypeName};

use crate::EffectiveCatalog;
use crate::entity_scopes::{ScopedView, ScopedViews};

use super::writer_inventory;

pub(crate) type LawTypeOwners<'a> = BTreeMap<String, Option<&'a ArtifactEnvelope>>;

pub(crate) fn law_type_owners<'a>(view: &ScopedView<'a>) -> LawTypeOwners<'a> {
    let mut interfaces = BTreeMap::<_, BTreeSet<_>>::new();
    for (definition, owner) in view
        .layer()
        .interfaces
        .iter()
        .zip(&view.layer().interface_owners)
    {
        let Some(artifact) = view.pool().get(*owner) else {
            continue;
        };
        interfaces
            .entry((artifact.artifact_id.as_str(), artifact.version.as_str()))
            .or_default()
            .insert(definition.name.as_str());
    }
    let catalog = view.catalog();
    let mut owners = BTreeMap::new();
    for artifact in view.pool().iter().copied() {
        let key = (artifact.artifact_id.as_str(), artifact.version.as_str());
        let mut names = interfaces.get(&key).cloned().unwrap_or_default();
        if let Some(Ok(object)) = catalog.object_type(&artifact.artifact_id) {
            names.insert(object.name.as_str());
        }
        for name in names {
            owners
                .entry(name.to_owned())
                .and_modify(|owner| *owner = None)
                .or_insert(Some(artifact));
        }
    }
    owners
}

pub(super) fn closure_is_available(
    law: &ArtifactEnvelope,
    pool: &[&ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    views: &ScopedViews<'_>,
    budget: Budget,
) -> bool {
    if closure_reachability(law, pool, budget).is_err() {
        return false;
    }
    if pool.iter().any(|artifact| {
        norn_canonical::serialize_json_verbatim(artifact)
            .and_then(norn_canonical::parse_json_verbatim)
            .is_err()
    }) {
        return false;
    }
    let shared = views.whole_set_view().or_else(|| {
        views
            .get(law)
            .filter(|view| view.pool().len() == pool.len())
    });
    let local;
    let catalog = match shared {
        Some(view) if !crate::entity_scopes::has_narrower_extension(pool, view.layer()) => {
            view.catalog()
        }
        _ => {
            local = EffectiveCatalog::inventory_in(pool, registry, Some(views));
            &local
        }
    };
    writer_inventory::writer_objects(pool, catalog).all(|object| object.is_ok())
}

pub(super) fn closure_reachability<'a>(
    law: &'a ArtifactEnvelope,
    pool: &[&'a ArtifactEnvelope],
    budget: Budget,
) -> Result<BTreeSet<&'a str>, norn_datalog::graph::Error<String>> {
    if pool.len() > budget.max_nodes {
        return Err(norn_datalog::graph::Error::BudgetExceeded(
            norn_datalog::graph::BudgetExceeded {
                resource: norn_datalog::graph::Limit::Nodes,
                limit: budget.max_nodes,
            },
        ));
    }
    let nodes: Vec<_> = pool.iter().map(|a| a.artifact_id.as_str()).collect();
    let by_id: BTreeMap<_, _> = pool.iter().map(|a| (a.artifact_id.as_str(), a)).collect();
    let mut edges = Vec::new();
    for a in pool {
        if edges.len() >= budget.max_edges {
            return Err(norn_datalog::graph::Error::BudgetExceeded(
                norn_datalog::graph::BudgetExceeded {
                    resource: norn_datalog::graph::Limit::Edges,
                    limit: budget.max_edges,
                },
            ));
        }
        edges.push((law.artifact_id.as_str(), a.artifact_id.as_str()));
        for d in &a.dependencies {
            if let Some(target) = by_id.get(d.artifact_id.as_str()) {
                if d.version.as_ref() != Some(&target.version) || d.kind != target.kind() {
                    return Err(norn_datalog::graph::Error::UnknownNode(
                        d.artifact_id.clone(),
                    ));
                }
                if edges.len() >= budget.max_edges {
                    return Err(norn_datalog::graph::Error::BudgetExceeded(
                        norn_datalog::graph::BudgetExceeded {
                            resource: norn_datalog::graph::Limit::Edges,
                            limit: budget.max_edges,
                        },
                    ));
                }
                edges.push((a.artifact_id.as_str(), target.artifact_id.as_str()));
            } else if d.required {
                return Err(norn_datalog::graph::Error::UnknownNode(
                    d.artifact_id.clone(),
                ));
            }
        }
    }
    reachability(
        &Graph { nodes, edges },
        &[law.artifact_id.as_str()],
        Direction::Downstream,
        budget,
    )
    .map_err(owned_graph_error)
}

fn owned_graph_error(
    error: norn_datalog::graph::Error<&str>,
) -> norn_datalog::graph::Error<String> {
    use norn_datalog::graph::Error;
    match error {
        Error::BudgetExceeded(limit) => Error::BudgetExceeded(limit),
        Error::DuplicateNode(node) => Error::DuplicateNode(node.to_owned()),
        Error::UnknownNode(node) => Error::UnknownNode(node.to_owned()),
        Error::Cycle(nodes) => Error::Cycle(nodes.into_iter().map(str::to_owned).collect()),
        Error::Invariant => Error::Invariant,
    }
}
