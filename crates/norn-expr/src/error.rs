//! Norn-owned expression errors for typed Core evaluation, exact numbers, and
//! fuel metering.
//!
//! `Display`/`Error` are implemented by hand so `ExprError` stays self-contained.

use std::fmt;

/// An error from exact numeric conversion, typed value bridging, fuel metering,
/// or Core program evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExprError {
    /// Evaluation failed (type contract mismatch, runtime trap, invalid
    /// decimal site, ...).
    Evaluation {
        /// Diagnostic detail (not a stable wire contract).
        message: String,
    },
    /// Evaluation or turn accounting needed more fuel units than its
    /// [`EvaluationBudget`].
    ///
    /// Unit counts are deterministic: they depend only on the program and its
    /// inputs, identically natively and on `wasm32-unknown-unknown`.
    ///
    /// [`EvaluationBudget`]: crate::EvaluationBudget
    BudgetExhausted {
        /// The budget's unit limit.
        limit: u64,
        /// Failing total, saturated at `u64::MAX` when the mathematical sum overflows.
        used: u64,
    },
    /// A decimal string is not an exact, supported Norn number.
    InvalidNumber {
        /// The rejected input.
        input: String,
        /// Why it was rejected.
        reason: String,
    },
    /// An input object has two keys that are one key after NFC normalization
    /// (P6): the bridge refuses rather than keep whichever sorts last.
    KeyCollision {
        /// The NFC form both keys normalize to.
        key: String,
    },
    /// An exact runtime value exceeded the caller's nesting limit.
    ValueDepth {
        /// Maximum depth below the root.
        limit: usize,
    },
}

impl fmt::Display for ExprError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Evaluation { message } => write!(f, "expression evaluation failed: {message}"),
            Self::BudgetExhausted { limit, used } => write!(
                f,
                "expression evaluation budget exhausted: {used} units needed, limit {limit}"
            ),
            Self::InvalidNumber { input, reason } => {
                write!(f, "invalid number `{input}`: {reason}")
            }
            Self::KeyCollision { key } => {
                write!(f, "input keys collide after NFC normalization at `{key}`")
            }
            Self::ValueDepth { limit } => write!(f, "value nesting depth exceeds {limit}"),
        }
    }
}

impl std::error::Error for ExprError {}
