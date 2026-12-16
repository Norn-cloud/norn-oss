#![doc = " Farkas certificate producer for linear obligations."]
#![doc = ""]
#![doc = " Delegates to the unified Ring-0 Octagon + Simplex/Farkas solver in"]
#![doc = " [`crate::obligations::solver`]. Every emitted [`Certificate::FarkasLra`]"]
#![doc = " is untrusted until admitted through `norn_cert::verify` via"]
#![doc = " [`certify_infeasible`]."]

pub use super::super::solver::{
    FarkasFailure, GoalContext, certify_infeasible, farkas_certificate,
};
