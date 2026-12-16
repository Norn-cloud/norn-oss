#![doc = " `norn-core`: Norn's native checker and evaluator for typed A-normal-form"]
#![doc = " core programs ([`norn_ir::v2::core::CoreProgram`])."]
#![doc = ""]
#![doc = " Ring 0: pure, deterministic and `wasm32`-clean. No floats, no clock, no IO"]
#![doc = " and no `unsafe`; every integer operation is checked."]
#![doc = ""]
#![doc = " - [`admit_core`] checks ids, scoping (every value is bound once and used"]
#![doc = "   only where its binding dominates), types and range refinements, and"]
#![doc = "   returns an [`AdmittedCore`] carrying:"]
#![doc = "   - a [`TotalityReport`](norn_ir::v2::core::TotalityReport): every"]
#![doc = "     reachable trap site and a sound static worst-case fuel bound computed"]
#![doc = "     from the declared `max_len` and `max_bytes` bounds. A program is"]
#![doc = "     [`Totality::Total`] iff it has no trap site and its bound is within"]
#![doc = "     the environment's budget."]
#![doc = "   - the inferred [`Abs`] range of its result."]
#![doc = "   - its [`Footprints`]: the may-read prefetch set and the result's"]
#![doc = "     dependencies, grouped by [`ReadSource`](norn_ir::v2::core::ReadSource),"]
#![doc = "     failing closed to whole-alias reads for undeclared aliases."]
#![doc = " - [`eval`] runs an admitted program on [`ValidatedInputs`] under the fuel"]
#![doc = "   budget and reports its exit, the paths it read, and the fuel it spent."]
#![doc = "   Validated inputs carry the [`AdmittedCore::digest`] they were checked"]
#![doc = "   against, and `eval` refuses them for any other program. Reviewed,"]
#![doc = "   effective-dated [`Settings`] bound through"]
#![doc = "   [`ValidatedInputs::with_settings`] answer `ReadSetting`: the one version"]
#![doc = "   active on the read date, else `None` for an optional binding and a"]
#![doc = "   `SettingMissing` trap otherwise."]
#![doc = " - [`eval_with_budget`] runs [`eval`] under an effective fuel cap of"]
#![doc = "   `core.budget().min(limit)`, stopping immediately with"]
#![doc = "   [`EvalExit::OutOfFuel`] when a charge passes that cap."]
#![doc = " - [`eval_with_budget_in`] runs the same budgeted evaluation against a"]
#![doc = "   caller-selected [`TimeZoneResolver`] with no fallback to"]
#![doc = "   [`PinnedTzdb::v2025b`]; callers verify [`TimeZoneResolver::sha256`]"]
#![doc = "   separately."]
#![doc = " - [`eval_elided`] runs the same evaluation but skips the declared-range"]
#![doc = "   check of each integer binding an [`ElisionCertificate`](norn_ir::v2::core::ElisionCertificate)"]
#![doc = "   names. Checks stay on by default: the certificate must be sealed to the"]
#![doc = "   admitted program's digest and name only sites admission proved"]
#![doc = "   ([`AdmittedCore::proven_elidable`]), else nothing runs."]
#![doc = ""]
#![doc = " Match tables are typed, covered and proven `unique` by `norn-match`, the"]
#![doc = " single match authority, over the scrutinee ranges admission infers."]
#![doc = ""]
#![doc = " Decimals are exact: a mantissa of at most 96 bits at a scale of at most 28."]
#![doc = " Each binding's declared type is a checked refinement: a value outside it"]
#![doc = " traps (`OutOfRange`, `TextTooLong`, `ListTooLong`), a narrower scale is"]
#![doc = " reached only by the declared rounding mode (else `RoundingRequired`), and"]
#![doc = " arithmetic past the representable range traps (`Overflow`). Division traps"]
#![doc = " on a zero divisor unless a dominating branch condition excludes zero, and"]
#![doc = " [`add_months`] takes an explicit [`DateOverflowMode`](norn_ir::v2::core::DateOverflowMode)."]
#![doc = ""]
#![doc = " Every operator is defined once on abstractions and once on values, side by"]
#![doc = " side in `ops` (conformance in `abs`, exact arithmetic in `num`), and the"]
#![doc = " property suite in `tests/` checks on generated programs (`sampled`) that"]
#![doc = " total programs never trap, every runtime trap is a reported site, observed"]
#![doc = " fuel stays within the static bound, results stay inside the inferred range,"]
#![doc = " and executed reads stay inside the prefetch set."]
#![forbid(unsafe_code)]

mod abs;
mod batch;
mod check;
mod compiled;
mod eval;
mod footprint;
pub mod fuel;
pub mod fuel_core;
mod num;
mod ops;
mod pat;
pub mod persisted;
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
mod vm;

pub use abs::Abs;
pub use batch::{eval_batch, eval_batch_bound};
pub use check::{AdmittedCore, BoundElision, CheckError, CoreEnv, ErrorCode, Totality, admit_core};
pub use eval::{
    ContractError, EvalExit, EvalReport, EvalScratch, ValidatedInputs, eval, eval_bound,
    eval_bound_with_scratch, eval_elided, eval_reference, eval_with_budget, eval_with_budget_in,
    eval_with_scratch,
};
pub use footprint::{Footprints, ReadSet};
pub use fuel::{EvaluationBudget, FuelExhausted, TurnFuel, sort_cost};
pub use num::{MAX_MANTISSA, MAX_SCALE};
pub use scaled::{QuotientRefusal, ScaledArithmetic, ScaledOp, ScaledRefusal};
pub use settings::{SettingVersion, Settings};
pub use temporal::{
    DstPolicy, INSTANT_MAX_NANOS, INSTANT_MIN_NANOS, NAMING_SERIES_TZDB_VERSION, NamingSeriesDate,
    TemporalError, naming_series_date_at, resolve_local_timestamp,
    resolve_next_local_day_start_millis, resolve_next_local_day_start_millis_in,
    timestamp_ordering_key, validate_date, validate_timezone,
};
pub use tzdb::{PinnedTzdb, TZDB_RELEASE_2025B, TZDB_SHA256_2025B, TimeZoneResolver};
pub use value::{Date, Dec, Value, add_months};
