//! v2 symbolic information-flow analysis: the seam the v2 IFC checks fill.
//!
//! The contracts it computes over are the frozen `norn_ir::v2` label types.

pub use norn_ir::v2::label::{
    DeclassifySite, IfcSummary, ImplicitRead, LabelExpr, LabelSet, RowIndependence, WriteSite,
};
