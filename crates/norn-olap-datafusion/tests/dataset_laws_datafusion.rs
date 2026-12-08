//! The `dataset_laws` parity suite on `datafusion`.

use super::dataset_cell;
#[path = "backends/datafusion.rs"]
mod analytics_backend;
#[path = "../../norn-cell/tests/dataset_laws.rs"]
mod suite;
