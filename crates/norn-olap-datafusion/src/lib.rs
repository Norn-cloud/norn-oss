#![doc = " Pure-Rust Apache `DataFusion` OLAP engine, governed multi-view SQL"]
#![doc = " composition, the governed Arrow snapshot bus, Ring-1 `Parquet` telemetry"]
#![doc = " views, and live Tier-2 view execution over the snapshot bus."]

pub(crate) mod arrow_conv;
pub mod compose;
pub mod datafusion;
pub mod datalog_bridge;
pub mod live_introspect;
pub mod remote;
pub(crate) mod shared_runtime;
pub mod snapshot_bus;
pub mod sql_guard;
pub mod telemetry;
pub mod v2_view;
