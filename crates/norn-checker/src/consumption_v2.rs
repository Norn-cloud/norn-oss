//! v2 durable-claim consumption checks: the seam the v2 claim checks fill.
//!
//! The contracts they check are the frozen `norn_ir::v2` claim types.

pub use norn_ir::v2::claims::{
    ActionContractV2, BindingMode, ClaimDelta, ClaimRefusal, ClaimState, ClaimView,
    DischargeProofKind, ResourceBinding,
};
