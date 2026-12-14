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

fn reads_root(program: &norn_ir::v2::core::CoreProgram, root: &str) -> bool {
    let reads = crate::program_reads(program, root);
    reads.whole_root || !reads.fields.is_empty()
}

/// ACTION-SLICE-DERIVE-1: index of the first derivation step that reads
/// `slice` or `aggregates` (when declared on the action) and therefore runs
/// after `load_action_slice`.
#[must_use]
pub fn first_slice_derivation_index_for(
    derive: &[norn_ir::ActionInputDerivation],
    roots: PostSliceRoots,
) -> Option<usize> {
    if roots == PostSliceRoots::None {
        return None;
    }
    derive.iter().position(|step| {
        (roots.has_slice() && reads_root(&step.expression, "slice"))
            || (roots.has_aggregates() && reads_root(&step.expression, "aggregates"))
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
