//! Typed checking mode flags for expression type-checking.

use std::collections::BTreeMap;

use norn_ir::ResourceLimitProfile;

use super::{CurrencyGuard, RootCostBounds};

pub(crate) struct CheckOptions<'a> {
    pub(super) limits: &'a ResourceLimitProfile,
    pub(super) root_bounds: Option<&'a BTreeMap<String, RootCostBounds>>,
    pub(super) mode: CheckMode,
    pub(super) assumed: &'a [Vec<String>],
    pub(super) assumed_currencies: &'a [CurrencyGuard],
    pub(super) tzdb: &'a crate::temporal::TzdbBundle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ExactMathMode {
    #[default]
    Legacy,
    Exact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum NullCheckPolicy {
    #[default]
    Strict,
    AllowNarrowed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CheckMode {
    pub(super) exact_math: ExactMathMode,
    pub(super) null_checks: NullCheckPolicy,
}

impl CheckMode {
    pub(super) const LEGACY_STRICT: Self = Self {
        exact_math: ExactMathMode::Legacy,
        null_checks: NullCheckPolicy::Strict,
    };

    pub(super) const LEGACY_NARROWED: Self = Self {
        exact_math: ExactMathMode::Legacy,
        null_checks: NullCheckPolicy::AllowNarrowed,
    };

    pub(super) const EXACT_NARROWED: Self = Self {
        exact_math: ExactMathMode::Exact,
        null_checks: NullCheckPolicy::AllowNarrowed,
    };

    pub(super) const fn from_exact(exact_enabled: bool) -> Self {
        Self {
            exact_math: if exact_enabled {
                ExactMathMode::Exact
            } else {
                ExactMathMode::Legacy
            },
            null_checks: NullCheckPolicy::Strict,
        }
    }

    pub(super) const fn is_exact(self) -> bool {
        matches!(self.exact_math, ExactMathMode::Exact)
    }

    pub(super) const fn allows_narrowed_null_checks(self) -> bool {
        matches!(self.null_checks, NullCheckPolicy::AllowNarrowed)
    }

    pub(super) const fn without_exact(self) -> Self {
        Self {
            exact_math: ExactMathMode::Legacy,
            null_checks: self.null_checks,
        }
    }
}
