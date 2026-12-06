//! Governed cell classification and read-only multi-cell combined management view
//! helpers wired to [`norn_cell::classification`] and [`norn_cell::combined_view`].

use norn_cell::classification::{Classification, ClassificationError};
use norn_cell::combined_view::{
    CellCoverageSpec, CombinedCellAnswer, CombinedViewReport, SpecCellBinding,
};
use norn_cell::compute::QueryContext;
use norn_cell::engine::SqlEngine;
use norn_cell::reactive::{DecodeBudget, SliceItem, VisibleItem};
use norn_cell::{CellError, CellStore};
use norn_checker::classification::Classifier;
use norn_checker::metric::compute::QuestionPlan;

/// Evaluate an admitted `GRAPH-CLASS-1` classification against `store` at one
/// verified commit revision under the caller's per-object visibility callback.
///
/// # Errors
/// Propagates any [`ClassificationError`] from [`norn_cell::classification::evaluate`].
pub fn evaluate_classification<E: SqlEngine>(
    store: &CellStore<E>,
    classifier: &Classifier,
    world: &str,
    visible: &mut dyn FnMut(&SliceItem, &mut DecodeBudget) -> VisibleItem,
) -> Result<Classification, ClassificationError> {
    norn_cell::classification::evaluate(store, classifier, world, visible)
}

/// Evaluate a read-only `READ-LOCAL-1` combined management view across
/// independent cell bindings from a shared pack-authored [`CellCoverageSpec`].
///
/// # Errors
/// Propagates any [`CellError`] from
/// [`norn_cell::combined_view::evaluate_combined_management_view_sealed`].
pub fn evaluate_combined_management_view<E: SqlEngine>(
    spec: &CellCoverageSpec,
    bindings: &[SpecCellBinding<'_, E>],
    evaluate: impl FnMut(
        usize,
        &str,
        &QuestionPlan,
        QueryContext,
    ) -> Result<CombinedCellAnswer, CellError>,
) -> Result<CombinedViewReport, CellError> {
    norn_cell::combined_view::evaluate_combined_management_view_sealed(spec, bindings, evaluate)
}
