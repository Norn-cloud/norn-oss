#![doc = " v2 symbolic information-flow analysis over the frozen `norn_ir::v2` label"]
#![doc = " types."]
#![doc = ""]
#![doc = " - [`lattice`]: the three-axis [`LabelSet`] lattice compiled from the"]
#![doc = "   marking catalog."]
#![doc = " - [`summary`]: the per-expression [`IfcSummary`] of one core program."]
#![doc = " - [`admission`]: the cooperative admission context that admits each"]
#![doc = "   program once and feeds its totality, match and fuel facts to the"]
#![doc = "   summary."]

pub mod admission;
pub mod lattice;
pub mod summary;

pub use norn_ir::v2::label::{
    DeclassifySite, IfcSummary, ImplicitRead, LabelExpr, LabelSet, RowIndependence, WriteSite,
};
