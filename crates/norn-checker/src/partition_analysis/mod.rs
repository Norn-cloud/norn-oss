//! Static law footprints and deterministic authority-boundary placement scoring.
//!
//! Scoring is conditional on complete compiled inputs, declared authority scopes,
//! and evidence for any escrow or asynchronous lowering. It does not infer a
//! proof of confluence from an expression's spelling.

mod graph;
mod paths;
mod scorer;
mod topology;

pub use graph::{ActionFootprint, LawFootprint, PartitionGraph};
pub use scorer::{
    EscrowWitness, LawClass, PartitionConstraints, PartitionScore, PlacementViolation, WriteRate,
    evaluate, evaluate_reviewed, natural_cuts, pareto_frontier, validate_topology_approval,
};
pub use topology::{
    AuthorityBoundary, AuthorityKind, PartitionPlacement, PartitionTopology, TopologyApproval,
    TopologyApprovalError,
};
