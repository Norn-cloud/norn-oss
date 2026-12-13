use norn_cell::compute::Engine;
use norn_cell::compute::transform::{RowAccess, TransformResult};
use norn_cell::{CellError, HostStore, ObjectRecord};
use norn_checker::transform::TransformPlan;

pub(crate) const ENGINE: Engine = Engine::Duckdb;

pub(crate) fn evaluate(
    store: &HostStore,
    plan: &TransformPlan,
    (world, scope): (&str, &str),
    access: impl FnMut(&ObjectRecord) -> Result<RowAccess, CellError>,
) -> Result<TransformResult, CellError> {
    store.evaluate_transform_duckdb(plan, world, scope, access)
}
