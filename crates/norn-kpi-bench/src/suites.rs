//! The five reproducible KPI suites. Each `run` validates every result it
//! times, so a regression that returns wrong answers fails instead of
//! reporting a fast number.

pub mod arrow_datalog;
pub mod cell_commit;
pub mod core_eval;
pub mod ds_ocel;
pub mod scaling;
