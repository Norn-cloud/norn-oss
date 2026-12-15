//! Farkas certificate producer for linear obligations.
//!
//! Delegates to the unified Ring-0 Octagon + Simplex/Farkas solver in
//! [`crate::obligations::solver`]. Every emitted [`Certificate::FarkasLra`]
//! is untrusted until admitted through `norn_cert::verify` via
//! [`certify_infeasible`].

pub use super::super::solver::{
    FarkasFailure, GoalContext, certify_infeasible, farkas_certificate,
};
