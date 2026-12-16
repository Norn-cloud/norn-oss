#![doc = " Compatibility re-export shim for the 3 surviving Ring-0 symbols now owned"]
#![doc = " by `norn-core` (`TurnFuel`/`fuel_core`, `validate_timezone`,"]
#![doc = " `naming_series_date_at`) plus Verus proof modules preserved until"]
#![doc = " `verus-manifest.json` integration."]
#![forbid(unsafe_code)]

#[allow(
    dead_code,
    reason = "Verus-verified fuel_core retained at its manifest path until integration"
)]
pub mod fuel_core;

#[doc = " Temporal and timezone helpers re-exported from `norn-core`."]
pub mod temporal {
    #[allow(
        dead_code,
        unreachable_pub,
        reason = "Verus-verified allen_core retained at its manifest path until integration"
    )]
    mod allen_core;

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
