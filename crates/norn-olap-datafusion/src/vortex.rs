//! `DataFusion` `TableProvider` integration for `VTXF` Vortex files.

mod range_scan;
pub mod table;

pub use table::{
    VortexDatasetTable, VortexWriteSummary, batches_from_table_rows, read_vortex_batches,
    register_vortex_dataset, table_schema_to_arrow, write_vortex_batches,
};
