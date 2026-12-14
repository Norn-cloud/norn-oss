use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::cell_id::CellId;
use norn_ir::verification::{LawModality, LawResponse};
use norn_ir::{ObjectTypeName, ScopeRef};

use super::{
    AuthorityBoundary, LawFootprint, PartitionGraph, PartitionTopology, TopologyApproval,
    TopologyApprovalError,
};

/// Coordination needed to enforce a law on one candidate placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LawClass {
    SingleCellLocal,
    Escrowable,
    RequiresCoordinatorOrCommitment,
}

/// Safety verdict of a law on one candidate placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LawVerdict {
    CoLocated,
    Coordinated,
    WitnessedEscrow,
    Unsafe,
    Unknown,
}

/// Reviewed lowering of a pinned law to `sum(nonnegative local usage) <= cap`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscrowWitness {
    pub law_digest: String,
    pub metered_actions: BTreeSet<String>,
    pub cap: u64,
    pub allocations: BTreeMap<AuthorityBoundary, u64>,
}

/// Deployment assumptions, admitted lowering evidence and optional live rates.
#[derive(Debug, Default, Clone)]
pub struct PartitionConstraints {
    pub subjects: BTreeMap<ObjectTypeName, BTreeSet<AuthorityBoundary>>,
    pub action_weights: BTreeMap<String, u64>,
    pub law_weights: BTreeMap<String, u64>,
    pub escrow: BTreeMap<String, EscrowWitness>,
    pub commitment_actions: BTreeSet<String>,
    pub commitment_laws: BTreeSet<String>,
    pub approved_information_flows: BTreeSet<(CellId, CellId)>,
}

/// One hard constraint a candidate fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlacementViolation {
    MissingSubject(ObjectTypeName),
    WeakenedBoundary(AuthorityBoundary),
    IncompleteAction(String),
    CutAction(String),
    InformationFlow(String),
    BrokenLaw(String),
}

/// Exact share of the total write weight.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WriteRate {
    pub weight: u128,
    pub total: u128,
}

/// Checked metrics for one authority-boundary placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionScore {
    pub topology: PartitionTopology,
    pub local_write_ratio: WriteRate,
    pub cross_cell_commitment_rate: WriteRate,
    pub max_cell_load: u128,
    pub cell_count: usize,
    pub escrowed_law_count: usize,
    pub laws: BTreeMap<String, LawClass>,
    pub verdicts: BTreeMap<String, LawVerdict>,
    pub violations: Vec<PlacementViolation>,
}

/// Advisory placement results for one scoped deployment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementReport {
    pub proposals: Vec<PartitionScore>,
    pub rejected: Vec<PartitionScore>,
}

impl PartitionConstraints {
    /// Stable content digest of the assumptions and enforcement evidence.
    pub fn digest(&self) -> Result<String, String> {
        let subjects: Vec<_> = self
            .subjects
            .iter()
            .map(|(s, bs)| {
                (
                    s,
                    bs.iter()
                        .map(AuthorityBoundary::digest_key)
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let escrow: Vec<_> = self
            .escrow
            .iter()
            .map(|(id, w)| {
                let allocs: Vec<_> = w
                    .allocations
                    .iter()
                    .map(|(b, a)| (b.digest_key(), a))
                    .collect();
                (id, &w.law_digest, &w.metered_actions, w.cap, allocs)
            })
            .collect();
        norn_ir::canonical::domain_hash_hex(
            b"norn.cell.partition-constraints.v1\0",
            &(
                subjects,
                &self.action_weights,
                &self.law_weights,
                escrow,
                &self.commitment_actions,
                &self.commitment_laws,
                &self.approved_information_flows,
            ),
        )
        .map_err(|e| e.to_string())
    }
}

/// Evaluate a candidate against law, offline and information-flow constraints.
#[must_use]
pub fn evaluate(
    graph: &PartitionGraph,
    topology: &PartitionTopology,
    constraints: &PartitionConstraints,
) -> PartitionScore {
    let mut score = PartitionScore {
        topology: topology.clone(),
        local_write_ratio: WriteRate::default(),
        cross_cell_commitment_rate: WriteRate::default(),
        max_cell_load: 0,
        cell_count: topology.cells().len(),
        escrowed_law_count: 0,
        laws: BTreeMap::new(),
        verdicts: BTreeMap::new(),
        violations: Vec::new(),
    };
    let mut bound = BTreeSet::new();
    for subject in graph.objects().keys() {
        if subject_bound(graph, topology, constraints, subject) {
            bound.insert(subject);
        } else {
            score
                .violations
                .push(PlacementViolation::MissingSubject(subject.clone()));
        }
    }
    score_actions(graph, constraints, &bound, &mut score);
    score_laws(graph, constraints, &bound, &mut score);
    score
}

/// Evaluate a topology transition for promotion after checking its review record.
pub fn evaluate_reviewed(
    graph: &PartitionGraph,
    from: &PartitionTopology,
    proposed: &PartitionTopology,
    scope: &ScopeRef,
    constraints: &PartitionConstraints,
    approval: Option<&TopologyApproval>,
) -> Result<PartitionScore, TopologyApprovalError> {
    let assessment = evaluate(graph, proposed, constraints);
    if !assessment.violations.is_empty() {
        return Err(TopologyApprovalError::UnsafeProposal(assessment.violations));
    }
    validate_topology_approval(graph, from, proposed, scope, constraints, approval)?;
    Ok(assessment)
}

/// Check freshness and scope of a review record before promoting a proposed topology.
pub fn validate_topology_approval(
    graph: &PartitionGraph,
    from: &PartitionTopology,
    proposed: &PartitionTopology,
    scope: &ScopeRef,
    constraints: &PartitionConstraints,
    approval: Option<&TopologyApproval>,
) -> Result<(), TopologyApprovalError> {
    let approval = approval.ok_or(TopologyApprovalError::Missing)?;
    if !valid_cell_scope(scope) || !valid_cell_scope(&approval.scope) {
        return Err(TopologyApprovalError::IncompleteScope);
    }
    if scope != &approval.scope || !graph.admits_scope(scope) {
        return Err(TopologyApprovalError::ScopeMismatch);
    }
    for (boundary, installed) in from.placements() {
        if installed.offline_pinned.is_none() && !installed.local_only {
            continue;
        }
        let retained = proposed.placements().get(boundary).is_some_and(|next| {
            (!installed.local_only || next.local_only)
                && (installed.offline_pinned.is_none()
                    || installed.offline_pinned == next.offline_pinned)
        });
        if !retained {
            return Err(TopologyApprovalError::UnsafeProposal(vec![
                PlacementViolation::WeakenedBoundary(boundary.clone()),
            ]));
        }
    }
    if approval.approval_id.trim().is_empty() {
        return Err(TopologyApprovalError::InvalidApprovalId);
    }
    for (expected, actual, stale) in [
        (
            &approval.graph_digest,
            graph.digest(),
            TopologyApprovalError::StaleGraph,
        ),
        (
            &approval.constraints_digest,
            constraints.digest(),
            TopologyApprovalError::StaleConstraints,
        ),
        (
            &approval.from_topology_digest,
            from.digest(),
            TopologyApprovalError::StaleSourceTopology,
        ),
        (
            &approval.proposed_topology_digest,
            proposed.digest(),
            TopologyApprovalError::StaleProposal,
        ),
    ] {
        if *expected != actual.map_err(TopologyApprovalError::Digest)? {
            return Err(stale);
        }
    }
    Ok(())
}

fn valid_cell_scope(scope: &ScopeRef) -> bool {
    let nonempty = |s: &str| !s.trim().is_empty();
    scope.org_id.as_deref().is_some_and(nonempty)
        && scope.environment_id.as_deref().is_some_and(nonempty)
        && [
            scope.tenant_id.as_deref(),
            scope.workspace_id.as_deref(),
            scope.business_unit_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .all(nonempty)
}

fn subject_bound(
    graph: &PartitionGraph,
    topology: &PartitionTopology,
    constraints: &PartitionConstraints,
    subject: &ObjectTypeName,
) -> bool {
    constraints.subjects.get(subject).is_some_and(|assigned| {
        !assigned.is_empty()
            && assigned.iter().all(|b| topology.cell_for(b).is_some())
            && graph.objects().get(subject).is_some_and(|o| {
                o.extends.as_ref().is_none_or(|p| {
                    constraints
                        .subjects
                        .get(p)
                        .is_some_and(|s| assigned.is_subset(s))
                })
            })
    })
}

fn score_actions(
    graph: &PartitionGraph,
    constraints: &PartitionConstraints,
    bound: &BTreeSet<&ObjectTypeName>,
    score: &mut PartitionScore,
) {
    let mut load = BTreeMap::<_, u128>::new();
    for (id, edge) in graph.actions() {
        let fp = Projected::new(graph, &score.topology, constraints, bound, edge.subjects());
        if !edge.complete || !fp.complete {
            score
                .violations
                .push(PlacementViolation::IncompleteAction(id.clone()));
        }
        let cut = fp.cells.len() > 1;
        if cut {
            if fp.is_restricted(&score.topology) || !has_id(&constraints.commitment_actions, id) {
                score
                    .violations
                    .push(PlacementViolation::CutAction(id.clone()));
            }
            if !fp.permits_flow(&constraints.approved_information_flows) {
                score
                    .violations
                    .push(PlacementViolation::InformationFlow(id.clone()));
            }
        }
        if edge.writes.is_empty() {
            continue;
        }
        let w = u128::from(*constraints.action_weights.get(id).unwrap_or(&1));
        score.local_write_ratio.total = score.local_write_ratio.total.saturating_add(w);
        if cut {
            score.cross_cell_commitment_rate.weight =
                score.cross_cell_commitment_rate.weight.saturating_add(w);
        } else if edge.complete && fp.complete {
            score.local_write_ratio.weight = score.local_write_ratio.weight.saturating_add(w);
        }
        for cell in fp.cells {
            let entry = load.entry(cell).or_default();
            *entry = entry.saturating_add(w);
        }
    }
    score.cross_cell_commitment_rate.total = score.local_write_ratio.total;
    score.max_cell_load = load.into_values().max().unwrap_or_default();
}

fn score_laws(
    graph: &PartitionGraph,
    constraints: &PartitionConstraints,
    bound: &BTreeSet<&ObjectTypeName>,
    score: &mut PartitionScore,
) {
    for (id, law) in graph.laws() {
        let fp = Projected::new(graph, &score.topology, constraints, bound, &law.subjects);
        let before = score.violations.len();
        let complete = law.complete
            && fp.complete
            && law
                .writers
                .iter()
                .all(|w| graph.actions().get(w).is_some_and(|e| e.complete));
        let class = if complete && fp.cells.len() == 1 {
            LawClass::SingleCellLocal
        } else if complete
            && constraints
                .escrow
                .get(id)
                .is_some_and(|w| fp.valid_escrow(law, w))
        {
            score.escrowed_law_count = score.escrowed_law_count.saturating_add(1);
            LawClass::Escrowable
        } else {
            if !complete
                || !law.timed_obligation()
                || !has_id(&constraints.commitment_laws, id)
                || fp.is_restricted(&score.topology)
            {
                score
                    .violations
                    .push(PlacementViolation::BrokenLaw(id.clone()));
            }
            if !fp.permits_flow(&constraints.approved_information_flows) {
                score
                    .violations
                    .push(PlacementViolation::InformationFlow(id.clone()));
            }
            LawClass::RequiresCoordinatorOrCommitment
        };
        let verdict = match class {
            _ if !complete => LawVerdict::Unknown,
            _ if score.violations.len() != before => LawVerdict::Unsafe,
            LawClass::SingleCellLocal => LawVerdict::CoLocated,
            LawClass::Escrowable => LawVerdict::WitnessedEscrow,
            LawClass::RequiresCoordinatorOrCommitment => LawVerdict::Coordinated,
        };
        score.verdicts.insert(id.clone(), verdict);
        score.laws.insert(id.clone(), class);
    }
}

struct Projected<'a> {
    boundaries: BTreeSet<&'a AuthorityBoundary>,
    cells: BTreeSet<&'a CellId>,
    marked: usize,
    complete: bool,
}

impl<'a> Projected<'a> {
    fn new<'s>(
        graph: &PartitionGraph,
        topology: &'a PartitionTopology,
        constraints: &'a PartitionConstraints,
        bound: &BTreeSet<&ObjectTypeName>,
        subjects: impl IntoIterator<Item = &'s ObjectTypeName>,
    ) -> Self {
        let mut p = Self {
            boundaries: BTreeSet::new(),
            cells: BTreeSet::new(),
            marked: 0,
            complete: true,
        };
        for subject in subjects {
            p.complete &= has_subject(bound, subject);
            if graph.is_marked(subject) {
                p.marked = p.marked.saturating_add(1);
            }
            if let Some(scopes) = constraints.subjects.get(subject) {
                p.boundaries.extend(scopes);
                p.cells
                    .extend(scopes.iter().filter_map(|s| topology.cell_for(s)));
            }
        }
        p
    }

    fn is_restricted(&self, topology: &PartitionTopology) -> bool {
        self.boundaries.iter().any(|s| {
            topology
                .placements()
                .get(*s)
                .is_some_and(|p| p.offline_pinned.is_some() || !topology.permits_endpoint(&p.cell))
        })
    }

    fn permits_flow(&self, approvals: &BTreeSet<(CellId, CellId)>) -> bool {
        self.marked == 0
            || self.cells.iter().all(|f| {
                self.cells
                    .iter()
                    .all(|t| f == t || approvals.contains(&((*f).clone(), (*t).clone())))
            })
    }

    fn valid_escrow(&self, law: &LawFootprint, w: &EscrowWitness) -> bool {
        self.cells.len() > 1
            && matches!(law.law.modality, LawModality::Always {})
            && matches!(
                law.law.response,
                LawResponse::Predicate { .. } | LawResponse::Invariant { .. }
            )
            && law.law.timing.is_none()
            && law.digest == w.law_digest
            && law.writers == w.metered_actions
            && !law.writers.is_empty()
            && w.allocations.keys().eq(self.boundaries.iter().copied())
            && w.allocations
                .values()
                .try_fold(w.cap, |free, r| free.checked_sub(*r))
                .is_some()
    }
}

/// Nondominated hard-valid candidates from the supplied search space.
#[must_use]
pub fn pareto_frontier(
    graph: &PartitionGraph,
    constraints: &PartitionConstraints,
    candidates: impl IntoIterator<Item = PartitionTopology>,
) -> Vec<PartitionScore> {
    let scores: Vec<_> = candidates
        .into_iter()
        .collect::<BTreeSet<_>>()
        .iter()
        .map(|c| evaluate(graph, c, constraints))
        .filter(|s| s.violations.is_empty())
        .collect();
    let mut frontier: Vec<_> = scores
        .iter()
        .filter(|s| scores.iter().all(|o| !dominates(o, s)))
        .cloned()
        .collect();
    frontier.sort_by_key(|s| {
        (
            Reverse(s.local_write_ratio.weight),
            s.cross_cell_commitment_rate.weight,
            s.max_cell_load,
            s.cell_count,
            s.escrowed_law_count,
        )
    });
    frontier
}

fn has_id(set: &BTreeSet<String>, id: &str) -> bool {
    set.contains(id)
}

fn has_subject(set: &BTreeSet<&ObjectTypeName>, subject: &ObjectTypeName) -> bool {
    set.contains(subject)
}

fn dominates(left: &PartitionScore, right: &PartitionScore) -> bool {
    let cost = |s: &PartitionScore| {
        (
            s.cross_cell_commitment_rate.weight,
            s.max_cell_load,
            s.cell_count,
            s.escrowed_law_count,
        )
    };
    let (lc, rc) = (cost(left), cost(right));
    left.local_write_ratio.weight >= right.local_write_ratio.weight
        && lc.0 <= rc.0
        && lc.1 <= rc.1
        && lc.2 <= rc.2
        && lc.3 <= rc.3
        && (left.local_write_ratio.weight > right.local_write_ratio.weight || lc != rc)
}

/// Schism-style weighted natural cuts from a fine-grained seed via contraction.
#[must_use]
pub fn natural_cuts(
    graph: &PartitionGraph,
    constraints: &PartitionConstraints,
    seed: PartitionTopology,
) -> Vec<PartitionTopology> {
    let mut cuts = vec![seed];
    while let Some(current) = cuts.last() {
        let cells = current.cells();
        let best = cells
            .iter()
            .flat_map(|from| cells.iter().map(move |to| (*from, *to)))
            .filter(|(from, to)| from != to)
            .filter_map(|(from, to)| {
                let mut placements = current.placements().clone();
                for p in placements.values_mut().filter(|p| p.cell == *from) {
                    p.cell = to.clone();
                }
                PartitionTopology::new(placements).ok()
            })
            .min_by_key(|c| cut_weight(graph, constraints, c));
        let Some(candidate) = best else { break };
        cuts.push(candidate);
    }
    cuts
}

/// Derive advisory layouts from the installed authorities and optional spare cells.
pub fn propose_placements(
    graph: &PartitionGraph,
    installed: &PartitionTopology,
    scope: &ScopeRef,
    constraints: &PartitionConstraints,
    spare_cells: &BTreeSet<CellId>,
) -> Result<PlacementReport, TopologyApprovalError> {
    if !valid_cell_scope(scope) {
        return Err(TopologyApprovalError::IncompleteScope);
    }
    if !graph.admits_scope(scope) {
        return Err(TopologyApprovalError::ScopeMismatch);
    }
    let bound: BTreeSet<_> = graph
        .objects()
        .keys()
        .filter_map(|s| constraints.subjects.get(s))
        .flatten()
        .collect();
    let used: BTreeSet<_> = installed.cells().into_iter().cloned().collect();
    let mut current = installed.clone();
    let mut candidates = BTreeSet::from([current.clone()]);
    for cell in spare_cells.difference(&used) {
        let mut counts = BTreeMap::<_, usize>::new();
        for p in current.placements().values() {
            let count = counts.entry(&p.cell).or_default();
            *count = count.saturating_add(1);
        }
        let next = bound
            .iter()
            .filter_map(|boundary| {
                let p = current.placements().get(*boundary)?;
                if p.offline_pinned.is_some() || *counts.get(&p.cell)? < 2 {
                    return None;
                }
                let mut placements = current.placements().clone();
                placements.get_mut(*boundary)?.cell = cell.clone();
                PartitionTopology::new(placements).ok()
            })
            .min_by_key(|c| cut_weight(graph, constraints, c));
        let Some(next) = next else { break };
        current = next;
        candidates.insert(current.clone());
    }
    candidates.extend(natural_cuts(graph, constraints, current));
    let (proposals, rejected) = candidates
        .iter()
        .map(|c| evaluate(graph, c, constraints))
        .partition(|s| s.violations.is_empty());
    Ok(PlacementReport {
        proposals,
        rejected,
    })
}

fn cut_weight(
    graph: &PartitionGraph,
    constraints: &PartitionConstraints,
    topology: &PartitionTopology,
) -> u128 {
    let action_cost = graph.actions().iter().fold(0_u128, |acc, (id, e)| {
        let w = *constraints.action_weights.get(id).unwrap_or(&1);
        acc.saturating_add(cut_incidence(constraints, topology, e.subjects(), w))
    });
    graph.laws().iter().fold(action_cost, |acc, (id, e)| {
        let w = *constraints.law_weights.get(id).unwrap_or(&1);
        acc.saturating_add(cut_incidence(constraints, topology, &e.subjects, w))
    })
}

fn cut_incidence<'s>(
    constraints: &PartitionConstraints,
    topology: &PartitionTopology,
    subjects: impl IntoIterator<Item = &'s ObjectTypeName>,
    weight: u64,
) -> u128 {
    let mut cells = BTreeSet::new();
    for subject in subjects {
        if let Some(scopes) = constraints.subjects.get(subject) {
            cells.extend(scopes.iter().filter_map(|s| topology.cell_for(s)));
        }
    }
    let inc = u64::try_from(cells.len().saturating_sub(1)).unwrap_or(u64::MAX);
    u128::from(weight).saturating_mul(u128::from(inc))
}
