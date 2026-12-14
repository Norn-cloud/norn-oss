use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ScopeRef, cell_id::CellId};

use super::{
    PartitionConstraints, PartitionGraph, PartitionScore, PartitionTopology, TopologyApprovalError,
    evaluate, natural_cuts, scorer,
};

/// Advisory results for one scoped deployment. No topology is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementReport {
    /// Hard-valid layouts, including the installed layout when valid. Pass any
    /// chosen change to [`super::evaluate_reviewed`] before promotion.
    pub proposals: Vec<PartitionScore>,
    /// Failed layouts retained for diagnosis, including per-law verdicts.
    pub rejected: Vec<PartitionScore>,
}

/// Derive layouts from the installed authorities and optional unused cells.
/// Split one movable boundary at a time, minimizing weighted action and law
/// cuts, then contract by the same affinity. Both paths are heuristic. Only
/// authorities bound by the caller's admitted subject map are eligible to split.
/// Supply the effective graph and constraints for this exact deployment scope.
pub fn propose_placements(
    graph: &PartitionGraph,
    installed: &PartitionTopology,
    scope: &ScopeRef,
    constraints: &PartitionConstraints,
    spare_cells: &BTreeSet<CellId>,
) -> Result<PlacementReport, TopologyApprovalError> {
    if !scorer::valid_cell_scope(scope) {
        return Err(TopologyApprovalError::IncompleteScope);
    }
    if !graph.admits_scope(scope) {
        return Err(TopologyApprovalError::ScopeMismatch);
    }
    let bound: BTreeSet<_> = graph
        .objects()
        .keys()
        .filter_map(|subject| constraints.subjects.get(subject))
        .flatten()
        .collect();
    let used = installed.cells().into_iter().cloned().collect();
    let mut current = installed.clone();
    let mut candidates = BTreeSet::from([current.clone()]);
    for cell in spare_cells.difference(&used) {
        let mut counts = BTreeMap::<_, usize>::new();
        for placement in current.placements().values() {
            let count = counts.entry(&placement.cell).or_default();
            *count = count.saturating_add(1);
        }
        let next = bound
            .iter()
            .filter_map(|boundary| {
                let placement = current.placements().get(*boundary)?;
                if placement.offline_pinned.is_some() || *counts.get(&placement.cell)? < 2 {
                    return None;
                }
                let mut placements = current.placements().clone();
                placements.get_mut(*boundary)?.cell = cell.clone();
                PartitionTopology::new(placements).ok()
            })
            .min_by_key(|candidate| scorer::cut_weight(graph, constraints, candidate));
        let Some(next) = next else { break };
        current = next;
        candidates.insert(current.clone());
    }
    candidates.extend(natural_cuts(graph, constraints, current));
    let (proposals, rejected) = candidates
        .iter()
        .map(|candidate| evaluate(graph, candidate, constraints))
        .partition(|score| score.violations.is_empty());
    Ok(PlacementReport {
        proposals,
        rejected,
    })
}
