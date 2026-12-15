//! Retired legacy Quint obligation compatibility shim.
//!
//! Legacy Quint syntax emission and the native `norn-proof-quint` driver have
//! been retired in favor of Spock (`norn-mc`) and Ring-0 Rust provers. This
//! module retains only the minimal [`Batch`] and [`Bounds`] compatibility
//! surface required by downstream crates until the CLI `verify quint`
//! subcommand is removed.

use std::collections::BTreeSet;

use serde_json::Value;

pub use super::transition::Bounds;
use super::{ApprovedContract, Challenge, ChallengeError, DefinitionSource};

const RETIRED_BACKEND_REASON: &str =
    "legacy Quint obligation backend retired; use Spock (norn-mc) or Ring-0 Rust provers";

/// Compatibility inventory returned for retired Quint obligation requests.
#[derive(Debug)]
pub struct Batch {
    /// Fresh checker-owned challenge.
    pub challenge: Challenge,
    /// Exact bounds and declaration interpretation for evidence binding.
    pub bounds: Value,
    /// One result per generated obligation, in challenge order.
    pub goals: Vec<Result<String, String>>,
}

impl ApprovedContract {
    /// Retired legacy Quint obligation entrypoint.
    ///
    /// Preserves challenge reconstruction via [`Self::finite`] while reporting
    /// every obligation as unsupported because legacy Quint emission has been
    /// retired.
    ///
    /// # Errors
    /// Returns the ordinary admission/challenge error, never a solver verdict.
    pub fn quint(
        &self,
        source: &DefinitionSource,
        registry: &BTreeSet<norn_ir::PropertyTypeName>,
        bounds: &Bounds,
    ) -> Result<Batch, ChallengeError> {
        let batch = self.finite(source, registry, bounds)?;
        Ok(Batch {
            challenge: batch.challenge,
            bounds: batch.bounds,
            goals: batch
                .goals
                .into_iter()
                .map(|goal| {
                    Err(goal
                        .err()
                        .unwrap_or_else(|| RETIRED_BACKEND_REASON.to_owned()))
                })
                .collect(),
        })
    }
}
