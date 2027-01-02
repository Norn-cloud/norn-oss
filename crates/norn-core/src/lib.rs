#![forbid(unsafe_code)]

mod abs;
mod batch;
mod check;
mod compiled;
mod digest;
mod eval;
mod fast_scalar;
mod footprint;
pub mod fuel;
pub mod fuel_core;
mod num;
mod observation_core;
mod ops;
mod pat;
pub mod persisted;
mod predicate;
mod predicate_core;
pub mod scaled;
pub mod scaled_alignment;
pub mod scaled_policy;
pub mod scaled_quotient;
mod settings;
mod tally;
pub mod temporal;
mod tokens;
mod tzdb;
mod value;
mod value_map;
mod vm;

pub use abs::Abs;
pub use batch::{eval_batch, eval_batch_bound};
pub use check::{AdmittedCore, BoundElision, CheckError, CoreEnv, ErrorCode, Totality, admit_core};
pub use eval::{
    ContractError, EvalExit, EvalReport, EvalScratch, ExecutedReads, ValidatedInputs, eval,
    eval_bound, eval_bound_with_scratch, eval_elided, eval_reference, eval_with_budget,
    eval_with_budget_in, eval_with_scratch,
};
pub use footprint::{Footprints, ReadSet};
pub use fuel::{EvaluationBudget, FuelExhausted, TurnFuel, sort_cost};
pub use num::{MAX_MANTISSA, MAX_SCALE};
pub use scaled::{QuotientRefusal, ScaledArithmetic, ScaledOp, ScaledRefusal};
pub use settings::{SettingVersion, Settings, utc_day};
pub use temporal::{
    DstPolicy, INSTANT_MAX_NANOS, INSTANT_MIN_NANOS, NAMING_SERIES_TZDB_VERSION, NamingSeriesDate,
    TemporalError, naming_series_date_at, resolve_local_timestamp,
    resolve_next_local_day_start_millis, resolve_next_local_day_start_millis_in,
    timestamp_ordering_key, validate_date, validate_timezone,
};
pub use tzdb::{PinnedTzdb, TZDB_RELEASE_2025B, TZDB_SHA256_2025B, TimeZoneResolver};
pub use value::{Date, Dec, Value, add_months};
