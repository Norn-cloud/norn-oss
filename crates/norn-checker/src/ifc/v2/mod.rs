//! v2 symbolic information-flow analysis over the frozen `norn_ir::v2` label
//! types.
//!
//! - [`lattice`]: the three-axis [`LabelSet`] lattice compiled from the
//!   marking catalog.
//! - [`summary`]: the per-expression [`IfcSummary`] of one core program.

pub mod lattice;
pub mod summary;

pub use norn_ir::v2::label::{
    DeclassifySite, IfcSummary, ImplicitRead, LabelExpr, LabelSet, RowIndependence, WriteSite,
};
