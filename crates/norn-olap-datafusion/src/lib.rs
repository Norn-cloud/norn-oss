//! Pure-Rust Apache `DataFusion` OLAP engine, Vortex `TableProvider`,
//! VIEW-ENGINE-1 transform evaluator, governed multi-view SQL composition, the
//! governed Arrow snapshot bus, the two-stage recursive Datalog bridge, the
//! zero-copy bridge into the columnar data science engines, the reactive
//! rollup mirror, and live Tier-2 view execution over the snapshot bus.

pub(crate) mod arrow_conv;
pub mod compose;
pub mod datafusion;
pub mod datalog_bridge;
pub mod ds_arrow_bridge;
pub mod rollup_mirror;
pub mod snapshot_bus;
pub mod transform;
pub mod v2_view;
pub mod vortex;

#[cfg(test)]
mod arrow_bus_tests;
