//! Static law footprints and deterministic authority-boundary placement scoring.

mod graph;
mod scorer;
mod topology;

pub use graph::{ActionFootprint, LawFootprint, PartitionGraph};
pub use scorer::{
    EscrowWitness, LawClass, LawVerdict, PartitionConstraints, PartitionScore, PlacementReport,
    PlacementViolation, WriteRate, evaluate, evaluate_reviewed, natural_cuts, pareto_frontier,
    propose_placements, validate_topology_approval,
};
pub use topology::{
    AuthorityBoundary, AuthorityKind, PartitionPlacement, PartitionTopology, TopologyApproval,
    TopologyApprovalError,
};
