//! PATH-EQ-1: functional paths compare canonical identity in the full post-state.
use super::{PostState, Projection};
use crate::cell_host::{CellCommit, CommitError, FactKey};
use crate::commit_check::{CommitModel, CommitView};
use crate::decision_commit::TypeCatalog;
use norn_ir::ObjectTypeName;
use norn_ir::entity::PathEquation;
use std::collections::BTreeSet;

fn refuse<X>(key: &FactKey) -> CommitError<X> {
    CommitError::Law {
        key: key.clone(),
        reason: crate::governing_laws::LawEvaluationError::PathEquation,
    }
}

/// Recheck every root whose path can pass through a changed source, including
/// roots reached through removed edges. Optional missing paths assert no existence.
pub(super) fn check_path_equations<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    post: &PostState<'_, '_, V>,
) -> Result<(), CommitError<V::Error>> {
    let model = post.model();
    let Some(declarations) = model.catalog.path_equations else {
        return Ok(());
    };
    if declarations.is_empty() {
        return Ok(());
    }
    let mut budget = super::pre::MAX_LINK_READ_TARGETS;
    let changed: BTreeSet<_> = commit
        .writes
        .iter()
        .map(|w| model.canonical(&w.key))
        .chain(commit.links.iter().map(|w| model.canonical(&w.key.source)))
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    for (owner, equations) in declarations {
        let mut roots = changed.clone();
        for equation in equations {
            for path in [&equation.left, &equation.right] {
                // A write at any prefix may change the endpoint of the whole path.
                for depth in 1..path.len() {
                    let mut frontier = changed.clone();
                    for role in path.iter().take(depth).rev() {
                        let mut parents = BTreeSet::new();
                        for target in frontier {
                            charge(&mut budget, &target)?;
                            let before = post.snapshot();
                            for edges in [
                                before.bounded_incident(&target)?,
                                post.bounded_incident(&target)?,
                            ] {
                                for edge in &edges {
                                    charge(&mut budget, &target)?;
                                    if edge.target == target && edge.link == *role {
                                        parents.insert(edge.source.clone());
                                    }
                                }
                            }
                        }
                        frontier = parents;
                    }
                    roots.extend(frontier);
                }
            }
        }
        for root in roots {
            for equation in equations {
                check_root::<V>(post, owner, equation, &root, &mut budget)?;
            }
        }
    }
    Ok(())
}

/// PATH-EQ-1 over the live graph, as a definitions install proves it: whether
/// `equation`, declared on `owner`, holds at the stored `root`. It reads
/// `view` through the commit check's own projection (with no proposed
/// writes) under one commit's traversal budget. A root that is not an
/// `owner` holds trivially.
///
/// # Errors
/// [`CommitError::Law`] when the paths disagree or cannot resolve identity;
/// [`CommitError::TraversalLimitExceeded`] when the read budget is spent;
/// host read failures.
pub fn check_live_path_equation<V: CommitView + ?Sized>(
    catalog: &TypeCatalog<'_>,
    view: &V,
    owner: &ObjectTypeName,
    equation: &PathEquation,
    root: &FactKey,
) -> Result<(), CommitError<V::Error>> {
    let model = CommitModel::new(catalog);
    let live = Projection::preview(&[], &[], model, view)?;
    let mut budget = super::pre::MAX_LINK_READ_TARGETS;
    check_root(&live, owner, equation, &model.canonical(root), &mut budget)
}

fn check_root<V: CommitView + ?Sized>(
    post: &Projection<'_, '_, V>,
    owner: &ObjectTypeName,
    equation: &PathEquation,
    root: &FactKey,
    budget: &mut usize,
) -> Result<(), CommitError<V::Error>> {
    let Some(concrete) = post.concrete(root)? else {
        return Ok(());
    };
    if !post.model().is_a(&concrete, owner) {
        return Ok(());
    }
    let left = endpoint(post, root, &equation.left, budget)?;
    let right = endpoint(post, root, &equation.right, budget)?;
    if matches!((left, right), (Some(a), Some(b)) if a != b) {
        return Err(refuse(root));
    }
    Ok(())
}

fn charge<X>(budget: &mut usize, key: &FactKey) -> Result<(), CommitError<X>> {
    *budget = budget
        .checked_sub(1)
        .ok_or_else(|| CommitError::TraversalLimitExceeded {
            key: key.clone(),
            reason: "PATH-EQ-1 traversal exceeds the commit read budget".into(),
        })?;
    Ok(())
}

fn endpoint<V: CommitView + ?Sized>(
    post: &Projection<'_, '_, V>,
    root: &FactKey,
    path: &[String],
    budget: &mut usize,
) -> Result<Option<FactKey>, CommitError<V::Error>> {
    let mut current = root.clone();
    for role in path {
        charge(budget, root)?;
        let concrete = post.concrete(&current)?.ok_or_else(|| refuse(root))?;
        let declaration = post
            .model()
            .link(&concrete, role)
            .ok_or_else(|| refuse(root))?;
        if declaration.cardinality.to != norn_ir::Multiplicity::One {
            return Err(refuse(root));
        }
        let edges = post.bounded_incident(&current)?;
        for _ in &edges {
            charge(budget, root)?;
        }
        let mut targets = edges
            .iter()
            .filter(|e| e.source == current && e.link == *role);
        let Some(edge) = targets.next() else {
            return Ok(None);
        };
        if targets.next().is_some() {
            return Err(refuse(root));
        }
        current = post.model().canonical(&edge.target);
        if !post
            .concrete(&current)?
            .is_some_and(|ty| post.model().is_a(&ty, &declaration.target))
        {
            return Err(refuse(root));
        }
    }
    Ok(Some(current))
}
