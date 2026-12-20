#![forbid(unsafe_code)]

pub mod temporal {
    mod allen;
    mod allen_core;

    pub use allen::{AllenRelation, allen_relation, allen_relation_by};
    pub use norn_core::temporal::{
        NAMING_SERIES_TZDB_VERSION, NamingSeriesDate, TemporalError, canonical_timestamp,
        naming_series_date_at, resolve_next_local_day_start_millis,
        resolve_next_local_day_start_millis_in, timestamp_ordering_key, validate_date,
        validate_timezone,
    };
}

pub use norn_core::fuel::{EvaluationBudget, FuelExhausted, TurnFuel, sort_cost};
pub use norn_core::temporal::{
    naming_series_date_at, resolve_next_local_day_start_millis, validate_timezone,
};
