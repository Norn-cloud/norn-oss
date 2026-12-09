//! Pure-Rust Apache `DataFusion` OLAP engine, Vortex `TableProvider`,
//! VIEW-ENGINE-1 transform evaluator, governed multi-view SQL composition, the
//! governed Arrow snapshot bus, and the two-stage recursive Datalog bridge.

pub mod compose;
pub mod datafusion;
pub mod datalog_bridge;
pub mod snapshot_bus;
pub mod transform;
pub mod vortex;

#[cfg(test)]
mod arrow_bus_tests;
