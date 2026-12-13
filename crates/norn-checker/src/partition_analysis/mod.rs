//! Static law footprints and deterministic authority-boundary placement scoring.
//!
//! Scoring is conditional on complete compiled inputs, declared authority scopes,
//! and evidence for any escrow or asynchronous lowering. It does not infer a
//! proof of confluence from an expression's spelling.

mod graph;
mod paths;
mod proposal;
mod scorer;
mod topology;

pub use graph::{ActionFootprint, LawFootprint, PartitionGraph};
pub use proposal::{PlacementReport, propose_placements};
pub use scorer::{
    EscrowWitness, LawClass, LawVerdict, PartitionConstraints, PartitionScore, PlacementViolation,
    WriteRate, evaluate, evaluate_reviewed, natural_cuts, pareto_frontier,
    validate_topology_approval,
};
pub use topology::{
    AuthorityBoundary, AuthorityKind, PartitionPlacement, PartitionTopology, TopologyApproval,
    TopologyApprovalError,
};

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "partition review fixtures")]
mod tests {
    use super::*;
    use LawVerdict::*;
    use TopologyApprovalError::*;
    use norn_ir::{ArtifactEnvelope, ObjectTypeName, cell_id::CellId};
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};

    fn build(data: &Value) -> Result<PartitionGraph, Box<dyn std::error::Error>> {
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(data.clone())?;
        let types: Vec<_> = serde_json::from_value(json!([
            {"name":"Stock","properties":[{"id":"used","type":{"kind":"integer"}}]}, {"name":"Quota"}
        ]))?;
        PartitionGraph::from_artifacts(types, &artifacts).map_err(Into::into)
    }

    fn boundary(name: &str) -> AuthorityBoundary {
        AuthorityBoundary {
            kind: AuthorityKind::Store,
            scope: name.into(),
        }
    }

    #[test]
    fn scoped_splits_require_evidence_and_review() -> Result<(), Box<dyn std::error::Error>> {
        let data = include_str!("../../tests/fixtures/partition_placement.json");
        let mut inputs: Value = serde_json::from_str(data)?;
        let graph = build(&inputs)?;
        let scope = serde_json::from_value(inputs[0]["scope"].clone())?;

        let cell = |n: u32| CellId::try_from(format!("{n:032x}")).unwrap();
        let host = |local_only, offline_pinned| PartitionPlacement {
            cell: cell(1),
            offline_pinned,
            local_only,
        };
        let spare = BTreeSet::from([cell(2)]);
        let mut rules = PartitionConstraints::default();
        let (mut placements, mut allocations) = (BTreeMap::new(), BTreeMap::new());
        for name in ["Stock", "Quota"] {
            let object = ObjectTypeName(name.into());
            rules.subjects.insert(object, [boundary(name)].into());
            allocations.insert(boundary(name), 5);
            placements.insert(boundary(name), host(false, None));
        }
        let from = PartitionTopology::new(placements).map_err(|e| e.scope)?;
        let propose = |g: &_, c: &_| propose_placements(g, &from, &scope, c, &spare).unwrap();
        let report = propose(&graph, &rules);
        assert_eq!(report.proposals[0].verdicts["cap"], CoLocated);
        assert_eq!(report.rejected[0].verdicts["cap"], Unsafe);
        assert_eq!(report.rejected[0].verdicts["settle"], Unsafe);
        let law = &graph.laws()["cap"];
        let witness = EscrowWitness {
            law_digest: law.digest.clone(),
            metered_actions: law.writers.clone(),
            cap: 10,
            allocations,
        };
        rules.commitment_laws.insert("settle".into());
        rules.escrow.insert("cap".into(), witness);
        let report = propose(&graph, &rules);
        let cut = report.proposals.iter().find(|p| p.cell_count == 2).unwrap();
        assert_eq!(cut.verdicts["cap"], WitnessedEscrow);
        assert_eq!(cut.verdicts["settle"], Coordinated);
        let to = &cut.topology;
        let approval = TopologyApproval {
            scope: scope.clone(),
            graph_digest: graph.digest()?,
            constraints_digest: rules.digest()?,
            from_topology_digest: from.digest()?,
            proposed_topology_digest: to.digest()?,
            approval_id: "review".into(),
        };
        let review = |a: Option<&_>| evaluate_reviewed(&graph, &from, to, &scope, &rules, a);
        assert_eq!(review(None), Err(Missing));
        assert_eq!(review(Some(&approval)), Ok(cut.clone()));
        let stale_pins = [StaleGraph, StaleProposal, StaleSourceTopology];
        for error in stale_pins.into_iter().chain([ScopeMismatch]) {
            let mut stale = approval.clone();
            match error {
                StaleGraph => stale.graph_digest.clear(),
                StaleSourceTopology => stale.from_topology_digest.clear(),
                StaleProposal => stale.proposed_topology_digest.clear(),
                _ => stale.scope.tenant_id = Some("other".into()),
            }
            assert_eq!(review(Some(&stale)), Err(error));
        }
        for local in [true, false] {
            let mut pinned = from.placements().clone();
            pinned.insert(boundary("Stock"), host(local, (!local).then(|| cell(1))));
            let source = PartitionTopology::new(pinned).map_err(|e| e.scope)?;
            let mut fresh = approval.clone();
            fresh.from_topology_digest = source.digest()?;
            let result = evaluate_reviewed(&graph, &source, to, &scope, &rules, Some(&fresh));
            let dropped = PlacementViolation::WeakenedBoundary(boundary("Stock"));
            assert_eq!(result, Err(UnsafeProposal(vec![dropped])));
        }
        let mut shared = to.placements().clone();
        shared.insert(boundary("Private"), host(true, None));
        let shared = PartitionTopology::new(shared).map_err(|e| e.scope)?;
        assert!(!shared.permits_exchange(&cell(1), &cell(2)));
        assert_eq!(evaluate(&graph, &shared, &rules).verdicts["settle"], Unsafe);
        rules.action_weights.insert("spend".into(), 2);
        let check = |t: &PartitionTopology| {
            evaluate_reviewed(&graph, &from, t, &scope, &rules, Some(&approval))
        };
        assert_eq!(check(to), Err(StaleConstraints));
        let empty = PartitionTopology::new(BTreeMap::new()).map_err(|e| e.scope)?;
        assert!(matches!(check(&empty), Err(UnsafeProposal(_))));
        inputs[0]["payload"]["scopeRequired"] = json!(["orgId"]);
        let broad = build(&inputs)?;
        assert_eq!(graph.actions(), broad.actions());
        assert_ne!(graph.digest()?, broad.digest()?);
        inputs[0]["payload"]["commands"] =
            json!([{"connector":"external","operation":"create","doctype":"Order"}]);
        let refused = propose(&build(&inputs)?, &rules);
        assert!(matches!(refused.proposals.as_slice(), []));
        assert_eq!(refused.rejected[0].verdicts["cap"], Unknown);
        inputs[0]["version"] = json!("0.2.0");
        assert!(build(&inputs).is_err());
        Ok(())
    }
}
