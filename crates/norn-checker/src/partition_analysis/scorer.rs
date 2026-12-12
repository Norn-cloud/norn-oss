use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ObjectTypeName;
use norn_ir::cell_id::CellId;
use norn_ir::verification::{LawModality, LawResponse};

use super::{
    AuthorityBoundary, LawFootprint, PartitionGraph, PartitionTopology, TopologyApproval,
    TopologyApprovalError,
};
use norn_ir::ScopeRef;

/// The coordination needed to enforce a law on one candidate placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LawClass {
    /// Every declared protected subject lives in one cell.
    SingleCellLocal,
    /// All affected writers use quota, with initial rights bounded by the cap.
    Escrowable,
    /// A cut invariant needs one owning coordinator or a verified terminal obligation.
    RequiresCoordinatorOrCommitment,
}

/// Reviewed lowering of a pinned law to `sum(nonnegative local usage) <= cap`.
/// The producer must prove the lowering, including that all mutation paths
/// consume rights before increasing usage. The scorer rechecks its exact
/// law pin, declared writer coverage, boundary coverage and allocation bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscrowWitness {
    /// Claimed law content pin, as returned by the graph.
    pub law_digest: String,
    /// Exact writer closure that enforces the local quota gate.
    pub metered_actions: BTreeSet<String>,
    /// Global quota bound in one exact unit.
    pub cap: u64,
    /// Genesis rights at each affected authority boundary.
    pub allocations: BTreeMap<AuthorityBoundary, u64>,
}

/// Deployment assumptions, admitted lowering evidence and optional live rates.
#[derive(Debug, Default, Clone)]
pub struct PartitionConstraints {
    /// All authority scopes that can contain each object type.
    pub subjects: BTreeMap<ObjectTypeName, BTreeSet<AuthorityBoundary>>,
    /// Observed or static write-rate weight per action. The default weight is one.
    pub action_weights: BTreeMap<String, u64>,
    /// Static coupling weight per law. The default weight is one.
    pub law_weights: BTreeMap<String, u64>,
    /// Source-bound escrow lowerings, keyed by stable law id.
    pub escrow: BTreeMap<String, EscrowWitness>,
    /// Actions whose cut effects have an explicitly admitted commitment lowering.
    pub commitment_actions: BTreeSet<String>,
    /// Timed eventual action laws whose bound and terminal obligation are enforced.
    pub commitment_laws: BTreeSet<String>,
    /// Directed approvals for classified flows between cells. A mixed footprint
    /// conservatively requires approval for both directions of every pair.
    pub approved_information_flows: BTreeSet<(CellId, CellId)>,
}

/// One hard constraint a candidate fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlacementViolation {
    /// A type has an absent or incomplete placement.
    MissingSubject(ObjectTypeName),
    /// An action's complete execution footprint could not be established.
    IncompleteAction(String),
    /// A cut action lacks an admitted commitment or crosses a local/offline boundary.
    CutAction(String),
    /// A cut footprint would exchange classified data without flow approval.
    InformationFlow(String),
    /// The placement lacks a mechanism to preserve this law.
    BrokenLaw(String),
}

/// Exact share of the total write weight. Zero workload has zero numerator and denominator.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WriteRate {
    /// Weight attributable to the named class of writes.
    pub weight: u128,
    /// Total weight of measured writes in this workload.
    pub total: u128,
}

/// Checked metrics for one authority-boundary placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionScore {
    /// Evaluated placement.
    pub topology: PartitionTopology,
    /// Weight of writes whose complete execution footprint stays in one cell.
    pub local_write_ratio: WriteRate,
    /// Weight of writes needing a cross-cell protocol, at least one per cut action.
    pub cross_cell_commitment_rate: WriteRate,
    /// Maximum sum of write weights touching any cell. A cut write contributes
    /// its full weight to every touched cell as a conservative load estimate.
    pub max_cell_load: u128,
    /// Number of occupied cell identities.
    pub cell_count: usize,
    /// Number of laws covered by a checked escrow lowering.
    pub escrowed_law_count: usize,
    /// Class of every law, including laws on an invalid candidate.
    pub laws: BTreeMap<String, LawClass>,
    /// Hard-constraint failures. Only empty lists are admitted to the frontier.
    pub violations: Vec<PlacementViolation>,
}

impl PartitionConstraints {
    /// Stable content digest of the assumptions and enforcement evidence used
    /// to classify a topology. Any changed flow, escrow or scope declaration
    /// invalidates an earlier topology approval.
    pub fn digest(&self) -> Result<String, String> {
        let subjects: Vec<_> = self
            .subjects
            .iter()
            .map(|(subject, boundaries)| {
                (
                    subject,
                    boundaries
                        .iter()
                        .map(AuthorityBoundary::digest_key)
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let escrow: Vec<_> = self
            .escrow
            .iter()
            .map(|(id, witness)| {
                (
                    id,
                    &witness.law_digest,
                    &witness.metered_actions,
                    witness.cap,
                    witness
                        .allocations
                        .iter()
                        .map(|(boundary, amount)| (boundary.digest_key(), amount))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let reviewed = (
            subjects,
            &self.action_weights,
            &self.law_weights,
            escrow,
            &self.commitment_actions,
            &self.commitment_laws,
            &self.approved_information_flows,
        );
        norn_ir::canonical::domain_hash_hex(b"norn.cell.partition-constraints.v1\0", &reviewed)
            .map_err(|error| error.to_string())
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
        violations: Vec::new(),
    };
    for subject in graph.objects().keys() {
        if !subject_bound(graph, topology, constraints, subject) {
            score
                .violations
                .push(PlacementViolation::MissingSubject(subject.clone()));
        }
    }
    score_actions(graph, constraints, &mut score);
    score_laws(graph, constraints, &mut score);
    score
}

/// Evaluate a topology transition for promotion after checking the review that
/// binds the admitted dependency graph, source topology, proposed topology and
/// exact organization/tenant/environment scope.
///
/// The approval must come from the caller's authenticated review store. This
/// function refuses incomplete footprints and every other hard placement
/// violation before considering that approval.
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

/// Check the freshness and scope of a review record before a proposed topology
/// can be promoted. Missing, foreign or stale approvals fail closed.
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
    if scope != &approval.scope {
        return Err(TopologyApprovalError::ScopeMismatch);
    }
    if approval.approval_id.trim().is_empty() {
        return Err(TopologyApprovalError::InvalidApprovalId);
    }
    if approval.graph_digest != graph.digest().map_err(TopologyApprovalError::Digest)? {
        return Err(TopologyApprovalError::StaleGraph);
    }
    if approval.constraints_digest
        != constraints
            .digest()
            .map_err(TopologyApprovalError::Digest)?
    {
        return Err(TopologyApprovalError::StaleConstraints);
    }
    if approval.from_topology_digest != from.digest().map_err(TopologyApprovalError::Digest)? {
        return Err(TopologyApprovalError::StaleSourceTopology);
    }
    if approval.proposed_topology_digest
        != proposed.digest().map_err(TopologyApprovalError::Digest)?
    {
        return Err(TopologyApprovalError::StaleProposal);
    }
    Ok(())
}

fn valid_cell_scope(scope: &ScopeRef) -> bool {
    scope
        .org_id
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
        && scope
            .environment_id
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        && [
            scope.tenant_id.as_deref(),
            scope.workspace_id.as_deref(),
            scope.business_unit_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .all(|value| !value.trim().is_empty())
}

fn subject_bound(
    graph: &PartitionGraph,
    topology: &PartitionTopology,
    constraints: &PartitionConstraints,
    subject: &ObjectTypeName,
) -> bool {
    constraints.subjects.get(subject).is_some_and(|assigned| {
        !assigned.is_empty()
            && assigned
                .iter()
                .all(|boundary| topology.cell_for(boundary).is_some())
            && graph.objects().get(subject).is_some_and(|object| {
                object.extends.as_ref().is_none_or(|parent| {
                    constraints
                        .subjects
                        .get(parent)
                        .is_some_and(|scopes| assigned.is_subset(scopes))
                })
            })
    })
}

fn score_actions(
    graph: &PartitionGraph,
    constraints: &PartitionConstraints,
    score: &mut PartitionScore,
) {
    let mut load = BTreeMap::<_, u128>::new();
    for (id, edge) in graph.actions() {
        let footprint = Projected::new(graph, &score.topology, constraints, edge.subjects());
        if !edge.complete || !footprint.complete {
            score
                .violations
                .push(PlacementViolation::IncompleteAction(id.clone()));
        }
        let cut = footprint.cells.len() > 1;
        if cut {
            if footprint.is_restricted(&score.topology)
                || !allows_commitment(&constraints.commitment_actions, id)
            {
                score
                    .violations
                    .push(PlacementViolation::CutAction(id.clone()));
            }
            if !footprint.permits_flow(&constraints.approved_information_flows) {
                score
                    .violations
                    .push(PlacementViolation::InformationFlow(id.clone()));
            }
        }
        if edge.writes.is_empty() {
            continue;
        }
        let weight = u128::from(*constraints.action_weights.get(id).unwrap_or(&1));
        score.local_write_ratio.total = score.local_write_ratio.total.saturating_add(weight);
        if cut {
            score.cross_cell_commitment_rate.weight = score
                .cross_cell_commitment_rate
                .weight
                .saturating_add(weight);
        } else if edge.complete && footprint.complete {
            score.local_write_ratio.weight = score.local_write_ratio.weight.saturating_add(weight);
        }
        for cell in footprint.cells {
            let value = load.entry(cell).or_default();
            *value = value.saturating_add(weight);
        }
    }
    score.cross_cell_commitment_rate.total = score.local_write_ratio.total;
    score.max_cell_load = load.into_values().max().unwrap_or_default();
}

fn score_laws(
    graph: &PartitionGraph,
    constraints: &PartitionConstraints,
    score: &mut PartitionScore,
) {
    for (id, law) in graph.laws() {
        let footprint = Projected::new(graph, &score.topology, constraints, &law.subjects);
        let class = if law.complete && footprint.complete && footprint.cells.len() == 1 {
            LawClass::SingleCellLocal
        } else if law.complete
            && footprint.complete
            && constraints
                .escrow
                .get(id)
                .is_some_and(|witness| footprint.valid_escrow(law, witness))
        {
            score.escrowed_law_count = score.escrowed_law_count.saturating_add(1);
            LawClass::Escrowable
        } else {
            if !law.complete
                || !footprint.complete
                || !law.timed_obligation()
                || !allows_commitment(&constraints.commitment_laws, id)
                || footprint.is_restricted(&score.topology)
            {
                score
                    .violations
                    .push(PlacementViolation::BrokenLaw(id.clone()));
            }
            if !footprint.permits_flow(&constraints.approved_information_flows) {
                score
                    .violations
                    .push(PlacementViolation::InformationFlow(id.clone()));
            }
            LawClass::RequiresCoordinatorOrCommitment
        };
        score.laws.insert(id.clone(), class);
    }
}

struct Projected<'a> {
    boundaries: BTreeSet<&'a AuthorityBoundary>,
    cells: BTreeSet<&'a CellId>,
    marked: BTreeSet<ObjectTypeName>,
    complete: bool,
}

impl<'a> Projected<'a> {
    fn new<'s>(
        graph: &PartitionGraph,
        topology: &'a PartitionTopology,
        constraints: &'a PartitionConstraints,
        subjects: impl IntoIterator<Item = &'s ObjectTypeName>,
    ) -> Self {
        let mut projected = Self {
            boundaries: BTreeSet::new(),
            cells: BTreeSet::new(),
            marked: BTreeSet::new(),
            complete: true,
        };
        for subject in subjects {
            projected.complete &= subject_bound(graph, topology, constraints, subject);
            if graph.is_marked(subject) {
                projected.marked.insert(subject.clone());
            }
            if let Some(scopes) = constraints.subjects.get(subject) {
                projected.boundaries.extend(scopes);
                projected
                    .cells
                    .extend(scopes.iter().filter_map(|scope| topology.cell_for(scope)));
            }
        }
        projected
    }

    fn is_restricted(&self, topology: &PartitionTopology) -> bool {
        self.boundaries.iter().any(|scope| {
            topology
                .placements()
                .get(*scope)
                .is_some_and(|placement| placement.local_only || placement.offline_pinned.is_some())
        })
    }

    fn permits_flow(&self, approvals: &BTreeSet<(CellId, CellId)>) -> bool {
        self.marked.is_empty()
            || self.cells.iter().all(|from| {
                self.cells
                    .iter()
                    .all(|to| from == to || approvals.contains(&((*from).clone(), (*to).clone())))
            })
    }

    fn valid_escrow(&self, law: &LawFootprint, witness: &EscrowWitness) -> bool {
        self.cells.len() > 1
            && matches!(law.law.modality, LawModality::Always {})
            && matches!(
                law.law.response,
                LawResponse::Predicate { .. } | LawResponse::Invariant { .. }
            )
            && law.law.timing.is_none()
            && law.digest == witness.law_digest
            && law.writers == witness.metered_actions
            && !law.writers.is_empty()
            && witness
                .allocations
                .keys()
                .eq(self.boundaries.iter().copied())
            && witness
                .allocations
                .values()
                .try_fold(witness.cap, |free, rights| free.checked_sub(*rights))
                .is_some()
    }
}

/// Exactly nondominated hard-valid candidates from the supplied search space.
/// Local writes are maximized. Cross-cell writes, peak load, cells and escrowed
/// laws are minimized. Distinct layouts tied across all metrics remain.
#[must_use]
pub fn pareto_frontier(
    graph: &PartitionGraph,
    constraints: &PartitionConstraints,
    candidates: impl IntoIterator<Item = PartitionTopology>,
) -> Vec<PartitionScore> {
    let candidates: BTreeSet<_> = candidates.into_iter().collect();
    let scores: Vec<_> = candidates
        .iter()
        .map(|candidate| evaluate(graph, candidate, constraints))
        .filter(|score| score.violations.is_empty())
        .collect();
    let mut frontier: Vec<_> = scores
        .iter()
        .filter(|score| scores.iter().all(|other| !dominates(other, score)))
        .cloned()
        .collect();
    frontier.sort_by_key(|score| {
        (
            Reverse(score.local_write_ratio.weight),
            score.cross_cell_commitment_rate.weight,
            score.max_cell_load,
            score.cell_count,
            score.escrowed_law_count,
        )
    });
    frontier
}

fn allows_commitment(allowed: &BTreeSet<String>, id: &str) -> bool {
    allowed.contains(id)
}

fn dominates(left: &PartitionScore, right: &PartitionScore) -> bool {
    let left_cost = (
        left.cross_cell_commitment_rate.weight,
        left.max_cell_load,
        left.cell_count,
        left.escrowed_law_count,
    );
    let right_cost = (
        right.cross_cell_commitment_rate.weight,
        right.max_cell_load,
        right.cell_count,
        right.escrowed_law_count,
    );
    left.local_write_ratio.weight >= right.local_write_ratio.weight
        && left_cost.0 <= right_cost.0
        && left_cost.1 <= right_cost.1
        && left_cost.2 <= right_cost.2
        && left_cost.3 <= right_cost.3
        && (left.local_write_ratio.weight > right.local_write_ratio.weight
            || left_cost != right_cost)
}

/// Schism-style weighted natural cuts from a fine-grained seed, via successive
/// affinity-based contraction of authority clusters. At each step choose the
/// feasible merge that leaves the least weighted cross-cell incidence. Pinning
/// can stop contraction early. This heuristic supplies candidates for the exact
/// Pareto filter and makes no global min-cut or completeness guarantee.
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
                for placement in placements
                    .values_mut()
                    .filter(|placement| placement.cell == *from)
                {
                    placement.cell = to.clone();
                }
                PartitionTopology::new(placements).ok()
            })
            .min_by_key(|candidate| cut_weight(graph, constraints, candidate));
        match best {
            Some(candidate) => cuts.push(candidate),
            None => break,
        }
    }
    cuts
}

fn cut_weight(
    graph: &PartitionGraph,
    constraints: &PartitionConstraints,
    topology: &PartitionTopology,
) -> u128 {
    let actions = graph.actions().iter().map(|(id, edge)| {
        let footprint = Projected::new(graph, topology, constraints, edge.subjects());
        (footprint, *constraints.action_weights.get(id).unwrap_or(&1))
    });
    let laws = graph.laws().iter().map(|(id, edge)| {
        let footprint = Projected::new(graph, topology, constraints, &edge.subjects);
        (footprint, *constraints.law_weights.get(id).unwrap_or(&1))
    });
    actions
        .chain(laws)
        .fold(0_u128, |cost, (footprint, weight)| {
            let incidence =
                u64::try_from(footprint.cells.len().saturating_sub(1)).unwrap_or(u64::MAX);
            cost.saturating_add(u128::from(weight).saturating_mul(u128::from(incidence)))
        })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "partition review unit tests")]
mod approval_tests {
    use super::*;

    use super::super::{AuthorityKind, PartitionPlacement};
    use TopologyApprovalError as Error;

    #[test]
    fn scoped_review_is_exact_and_stale_or_missing_reviews_fail_closed() {
        let boundary = AuthorityBoundary {
            kind: AuthorityKind::Warehouse,
            scope: "tenant-a/warehouse-1".into(),
        };
        let topology = |id: u32| {
            let placement = PartitionPlacement {
                cell: CellId::try_from(format!("{id:032x}")).unwrap(),
                offline_pinned: None,
                local_only: false,
            };
            PartitionTopology::new(BTreeMap::from([(boundary.clone(), placement)])).unwrap()
        };
        let (from, to) = (topology(1), topology(2));
        let scope = ScopeRef {
            org_id: Some("org-1".into()),
            tenant_id: Some("tenant-a".into()),
            environment_id: Some("prod".into()),
            ..ScopeRef::default()
        };
        let stock = ObjectTypeName("demo.Stock".into());
        let object = serde_json::from_value(serde_json::json!({"name":stock.0})).unwrap();
        let graph = PartitionGraph::from_artifacts([object], &[]).unwrap();
        let mut rules = PartitionConstraints::default();
        rules
            .subjects
            .insert(stock.clone(), BTreeSet::from([boundary.clone()]));
        let approval = TopologyApproval {
            scope: scope.clone(),
            graph_digest: graph.digest().unwrap(),
            constraints_digest: rules.digest().unwrap(),
            from_topology_digest: from.digest().unwrap(),
            proposed_topology_digest: to.digest().unwrap(),
            approval_id: "review-42".into(),
        };
        let review = |a: Option<&TopologyApproval>| {
            evaluate_reviewed(&graph, &from, &to, &scope, &rules, a).map(|_| ())
        };
        assert_eq!(review(Some(&approval)), Ok(()));
        assert_eq!(review(None), Err(Error::Missing));
        for error in [
            Error::StaleGraph,
            Error::StaleSourceTopology,
            Error::StaleProposal,
            Error::ScopeMismatch,
        ] {
            let mut stale = approval.clone();
            match error {
                Error::StaleGraph => stale.graph_digest.clear(),
                Error::StaleSourceTopology => stale.from_topology_digest.clear(),
                Error::StaleProposal => stale.proposed_topology_digest.clear(),
                _ => stale.scope.tenant_id = Some("tenant-b".into()),
            }
            assert_eq!(review(Some(&stale)), Err(error));
        }
        let changed = evaluate_reviewed(&graph, &topology(3), &to, &scope, &rules, Some(&approval));
        assert_eq!(changed.unwrap_err(), Error::StaleSourceTopology);
        let escrow = EscrowWitness {
            law_digest: "law-digest".into(),
            metered_actions: BTreeSet::new(),
            cap: 1,
            allocations: BTreeMap::from([(boundary, 1)]),
        };
        rules.escrow.insert("law-1".into(), escrow);
        let check = |target: &PartitionTopology| {
            evaluate_reviewed(&graph, &from, target, &scope, &rules, Some(&approval))
        };
        assert_eq!(check(&to).unwrap_err(), Error::StaleConstraints);
        let empty = PartitionTopology::new(BTreeMap::new()).unwrap();
        let missing = PlacementViolation::MissingSubject(stock);
        assert_eq!(
            check(&empty).unwrap_err(),
            Error::UnsafeProposal(vec![missing])
        );
    }
}
