//! ACTION-SLICE-DERIVE-1 post-slice derivation split analysis.

/// Which post-slice roots (`slice`, `aggregates`) an action declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostSliceRoots {
    /// Neither `slice` nor `aggregates` is declared.
    None,
    /// Only `slice` is declared.
    SliceOnly,
    /// Only `aggregates` is declared.
    AggregatesOnly,
    /// Both `slice` and `aggregates` are declared.
    SliceAndAggregates,
}

impl PostSliceRoots {
    /// Classify declared post-slice roots from their item counts.
    #[must_use]
    pub const fn from_counts(slice_count: usize, aggregate_count: usize) -> Self {
        match (slice_count > 0, aggregate_count > 0) {
            (false, false) => Self::None,
            (true, false) => Self::SliceOnly,
            (false, true) => Self::AggregatesOnly,
            (true, true) => Self::SliceAndAggregates,
        }
    }

    const fn has_slice(self) -> bool {
        matches!(self, Self::SliceOnly | Self::SliceAndAggregates)
    }

    const fn has_aggregates(self) -> bool {
        matches!(self, Self::AggregatesOnly | Self::SliceAndAggregates)
    }
}

/// ACTION-SLICE-DERIVE-1: index of the first derivation step that reads
/// `slice` or `aggregates` (when declared on the action) and therefore runs
/// after `load_action_slice`. Malformed expressions fail closed as post-slice
/// when a slice or aggregate is declared so checker and kernel agree on the
/// exact split point.
#[must_use]
pub fn first_slice_derivation_index_for(
    derive: &[norn_ir::ActionInputDerivation],
    roots: PostSliceRoots,
) -> Option<usize> {
    if roots == PostSliceRoots::None {
        return None;
    }
    derive.iter().position(|step| {
        (roots.has_slice()
            && crate::expression_reads(step.expression.as_str(), "slice")
                .map_or(true, |reads| reads.whole_root || !reads.fields.is_empty()))
            || (roots.has_aggregates()
                && crate::expression_reads(step.expression.as_str(), "aggregates")
                    .map_or(true, |reads| reads.whole_root || !reads.fields.is_empty()))
    })
}

/// ACTION-SLICE-DERIVE-1: single source of truth for the first post-slice
/// derivation index on an [`norn_ir::ActionRoot`].
#[must_use]
pub fn first_slice_derivation_index(action: &norn_ir::ActionRoot) -> Option<usize> {
    first_slice_derivation_index_for(
        &action.derive,
        PostSliceRoots::from_counts(action.slice.len(), action.aggregates.len()),
    )
}
