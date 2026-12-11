//! Always-on runtime invariant primitives (never stripped in release builds).
//!
//! Workspace policy forbids raw `panic!` in production code (`clippy::panic = "deny"`).
//! [`crate::norn_invariant!`] evaluates its condition unconditionally in both debug and
//! release profiles and returns a typed [`InvariantViolation`] on a `#[cold]` path
//! instead of aborting the host isolate.

use std::fmt::Arguments;

/// Typed always-on invariant violation returned by [`crate::norn_invariant!`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invariant violation [{id}]: {detail}")]
pub struct InvariantViolation {
    /// Stable identifier for the violated invariant (for example `"CELL-COMMIT-HEAD-1"`).
    pub id: &'static str,
    /// Diagnostic context describing how the invariant failed.
    pub detail: String,
}

impl InvariantViolation {
    /// Construct a typed invariant violation with a stable identifier and detail.
    #[must_use]
    pub fn new(id: &'static str, detail: impl Into<String>) -> Self {
        Self {
            id,
            detail: detail.into(),
        }
    }
}

/// Cold failure constructor used by [`crate::norn_invariant!`] so the happy
/// path stays compact and avoids formatting work unless the invariant fails.
#[cold]
#[inline(never)]
pub fn fail(id: &'static str, detail: impl Into<String>) -> Result<(), InvariantViolation> {
    Err(InvariantViolation::new(id, detail))
}

/// Cold formatted failure constructor used by [`crate::norn_invariant!`].
#[cold]
#[inline(never)]
pub fn fail_fmt(id: &'static str, args: Arguments<'_>) -> Result<(), InvariantViolation> {
    Err(InvariantViolation::new(id, std::fmt::format(args)))
}

/// Always-on invariant check evaluated in both debug and release builds.
///
/// Unlike `debug_assert!`, this check is never stripped in release profiles, and
/// unlike `assert!`, it never panics: when `$cond` evaluates to `false`, it
/// returns `Err(InvariantViolation { id, detail }.into())` via `?` from a
/// `#[cold]` helper.
#[macro_export]
macro_rules! norn_invariant {
    ($cond:expr, $id:expr $(,)?) => {
        if !($cond) {
            $crate::invariant::fail($id, ::core::stringify!($cond))?;
        }
    };
    ($cond:expr, $id:expr, $($arg:tt)+) => {
        if !($cond) {
            $crate::invariant::fail_fmt($id, ::core::format_args!($($arg)+))?;
        }
    };
}
