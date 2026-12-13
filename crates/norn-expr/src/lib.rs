//! `norn-expr`: Ring-0 domain typing, closed schema validation, monotonic turn
//! fuel metering, versioned temporal/tzdb helpers, and typed
//! [`CoreProgram`](norn_ir::v2::core::CoreProgram) utilities over `norn-core`.
//!
//! Ring 0 — pure, portable semantic core (see `AGENTS.md`). Every expression
//! and decision graph executes typed [`CoreProgram`](norn_ir::v2::core::CoreProgram)
//! values through `norn-core` directly; ZEN parsing, bytecode, and text
//! evaluation are removed.
//!
//! - [`ZenTypeEnv::from_artifact_set`] derives the closed, versioned,
//!   content-addressed domain type environment of an `EntityIR` v2 artifact
//!   set, with the closed [`actor`] operand.
//! - [`schema`] validates closed JSON schemas, exact decimal refinements,
//!   action derivation environments, and post-slice derivation splits.
//! - [`fuel`] provides [`TurnFuel`], [`EvaluationBudget`], [`Evaluation`],
//!   [`EvaluationAttempt`], [`sort_cost`], [`FuelCertificate`],
//!   [`certify_program`], and [`fuel_semantics`].
//! - [`check`] provides [`CHECKER_PROFILE`], [`core_type_matches`],
//!   [`check_core_reads`], and [`evaluate_core_metered`] directly over
//!   `norn_core::AdmittedCore`, `norn_core::ValidatedInputs`, and
//!   `norn_core::eval`.
//! - [`temporal`] exposes pure validation for `EntityIR` dates and strict
//!   RFC 3339 timestamps, Allen interval relations, and pinned offline IANA
//!   tzdb bundles.
//! - [`program_reads`], [`program_read_paths`], [`program_element_paths`],
//!   [`object_literals`], [`command_records`], and [`row_expression`] inspect
//!   typed [`CoreProgram`](norn_ir::v2::core::CoreProgram) values directly.

#![forbid(unsafe_code)]

#[cfg(test)]
mod fixtures {
    use norn_ir::v2::{
        core::{Block, CoreProgram, Let, Op, ReadPath},
        idx::{Idx, IdxVec, ValueId},
        ty::CoreType,
    };
    use norn_ir::{LinkId, PropertyId};
    pub(super) fn id(n: u32) -> ValueId {
        ValueId::from_raw(n)
    }
    pub(super) fn bind(n: u32, ty: CoreType, op: Op) -> Let {
        Let { id: id(n), ty, op }
    }
    pub(super) fn read(alias: &str, link: Option<&str>, field: &str) -> Op {
        let hops = link.into_iter().map(|name| LinkId(name.into())).collect();
        let path = ReadPath {
            alias: alias.into(),
            hops,
            property: PropertyId(field.into()),
        };
        Op::Read { path }
    }
    pub(super) fn program(lets: Vec<Let>, result: u32) -> CoreProgram {
        let body = Block {
            lets,
            result: id(result),
        };
        CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body,
        }
    }
}

macro_rules! assert_shared_limit {
    ($zen:ident, $core:ident, $expected:literal) => {
        const _: () = assert!(
            zen_expression::functions::$zen == $expected && norn_ir::v2::core::$core == $expected
        );
    };
}
assert_shared_limit!(MAX_TOKEN_COUNT, MAX_TOKEN_COUNT, 256);
assert_shared_limit!(MAX_TOKEN_BYTES, MAX_TOKEN_BYTES, 256);
assert_shared_limit!(MAX_TAKE_SCALARS, MAX_TAKE_SCALARS, 16_384);

#[cfg(test)]
#[allow(
    dead_code,
    reason = "Compile build-script unit tests in the library test harness"
)]
#[path = "../build.rs"]
mod build_script;

pub mod actor;
pub mod check;
mod convert;
pub mod decision;
pub mod env;
mod env_index;
mod error;
pub mod fuel;
mod fuel_core;
mod literals;
mod reads;
mod row_tree;
/// Exact validation of the admitted closed JSON schema dialect.
pub mod schema;
pub mod temporal;
mod tzdb;
mod units;
mod value;

pub use check::{
    CHECKER_PROFILE, check_core_reads, core_type_matches, evaluate_core_metered,
    evaluate_core_metered_in,
};
pub use convert::{from_core_value, rescale_decimal, to_core_value};
/// Closed server commit clock operand (`ACTION-CLOCK-1`).
pub const CLOCK_VARIABLE: &str = "clock";
/// Record name of the server commit clock bound during action derivation (`ACTION-CLOCK-1`).
pub const ACTION_CLOCK_RECORD: &str = "norn:ActionClock";

pub(crate) fn action_clock_record_fields() -> std::collections::BTreeMap<String, Type> {
    std::collections::BTreeMap::from([
        ("nowMillis".to_owned(), Type::Integer),
        ("nowIso".to_owned(), Type::text()),
    ])
}

pub use env::{
    ACTOR_VARIABLE, EntityDefinitions, EnvError, EnvOptions, Field, FieldSource, INPUT_VARIABLE,
    RecordKind, RecordType, SELF_VARIABLE, TYPE_ENV_HASH_PROFILE, TYPE_ENV_ID, TYPE_ENV_VERSION,
    Type, TypeEnvRef, ZenTypeEnv,
};
pub use error::ExprError;
pub use fuel::{
    Evaluation, EvaluationAttempt, EvaluationBudget, FuelCertificate, TurnFuel, certify_program,
    fuel_semantics, sort_cost,
};
pub use literals::{FieldValue, ObjectLiteral, command_records, object_literals};
pub use reads::{ExpressionReads, program_element_paths, program_read_paths, program_reads};
pub use row_tree::row_expression;
pub use value::{Number, Value};

#[cfg(test)]
fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}
