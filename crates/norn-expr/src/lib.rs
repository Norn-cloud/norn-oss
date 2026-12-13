//! `norn-expr`: Norn's wrapper over ZEN Expression.
//!
//! ZEN is Norn's general-purpose expression language. This crate checks
//! expressions and runs compiled bytecode through `zen_expression::Isolate`.
//! Decision graphs ([`decision`]) run their standard expressions and unary
//! tests through that same isolate.
//! The `Expr` type in `crates/norn-authoring/src/compiler/expr.rs` is only the
//! authoring compiler's typed builder: it renders to ZEN strings for IR. The
//! one deliberate exception is the closed, versioned ledger amount grammar
//! (`crates/norn-ir/src/quantity_ledger/expression.rs`), which is not ZEN.
//!
//! Ring 0 — pure, portable semantic core (see `AGENTS.md`). This crate is the
//! only Norn crate that depends on `zen-expression`, pinned to the
//! `the ZEN fork` fork, which carries only engine-internal patches
//! (`crates/norn-skeleton-guard/zen-pin.json`). Its public API is
//! Norn-owned: [`Expression`], [`Value`], [`Number`], [`EvaluationBudget`],
//! [`Evaluation`], [`EvaluationAttempt`], [`UnaryTest`], [`ExprError`], the type environment
//! ([`ZenTypeEnv`], [`Type`], [`RecordType`]), and the checker
//! ([`check_expression`], [`check_unary`], [`InferredType`], [`Diagnostic`]). No `zen-*` type crosses this boundary,
//! so an engine change never ripples into the kernel (the
//! `public-api-boundary` CI job checks this with `cargo public-api`).
//!
//! - [`Expression`] compiles and evaluates standard expressions under an
//!   explicit operation budget; [`EvaluationAttempt`] preserves
//!   consumed units when evaluation returns an error.
//! - [`ZenTypeEnv::from_artifact_set`] derives the closed, versioned,
//!   content-addressed type environment of an `EntityIR` v2 artifact set, with
//!   the closed [`actor`] operand.
//! - [`check_expression`] type-checks an expression against it under the
//!   `norn-zen/7` profile: the `norn-expr/4` structural grammar with explicit
//!   temporal constructors, same-kind ordering, checked temporal arithmetic,
//!   proper-interval and pinned-IANA DST builtins, and bounded string normalization
//!   ([`check`]). [`check_unary`] checks
//!   a decision-table [`UnaryTest`] against its column's subject type the same
//!   way.
//! - [`temporal`] exposes pure validation for `EntityIR` dates and strict
//!   RFC 3339 timestamps plus canonical UTC timestamp formatting. Entity
//!   temporal properties remain JSON strings; checked expression temporals
//!   are opaque ZEN values internally and project to canonical JSON strings.
//!
//! - Every admitted expression is structurally bounded and has a static
//!   [`CostEstimate`] within the limit profile's decide fuel budget, and
//!   evaluation is always metered.
//!
//! The versioned Norn profile is published in this crate's `README.md`.
//! Compilation alone does not imply admission: the checker proves the profile
//! grammar, types, and static cost against the declared environment.
//!
//! ```
//! use norn_expr::{EvaluationBudget, Expression, Number, Value};
//!
//! let expr = Expression::compile("price * quantity")?;
//! let context = Value::object([
//!     ("price", Value::Number("12.50".parse()?)),
//!     ("quantity", Value::Number(Number::from(3))),
//! ]);
//! let evaluation = expr.evaluate(&context, EvaluationBudget::new(100))?;
//! assert_eq!(evaluation.value(), &Value::Number("37.5".parse()?));
//! # Ok::<(), norn_expr::ExprError>(())
//! ```

#![forbid(unsafe_code)]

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
mod expression;
mod fuel;
mod fuel_core;
pub mod graph;
mod literals;
mod prepared;
mod reads;
mod row_tree;
/// Exact validation of the admitted closed JSON schema dialect.
pub mod schema;
pub mod temporal;
mod tzdb;
mod value;

pub use check::{
    CheckedExpression, ConstructionSource, CostEstimate, Diagnostic, InferredType, RootCostBounds,
    StructuralLimits, check_expression, check_expression_in, check_expression_under,
    check_expression_under_in, check_expression_with, check_expression_with_in,
    check_expression_with_root_bounds, check_expression_with_root_bounds_in,
    check_expression_with_sources, check_expression_with_sources_in, check_inherited_expression,
    check_inherited_expression_in, check_inherited_expression_under,
    check_inherited_expression_under_in, check_unary, check_unary_in, check_unary_with,
    check_unary_with_in, condition_null_guards, validate_evaluation_source,
    validate_profile_constructs, validate_unary_evaluation_source,
};
pub use convert::rescale_decimal;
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
pub use expression::{
    Evaluation, EvaluationAttempt, EvaluationBudget, Expression, UnaryTest, check_unary_syntax,
};
pub use fuel::{TurnFuel, sort_cost};
pub use literals::{FieldValue, ObjectKeyShape, ObjectLiteral, command_records, object_literals};
pub use prepared::{
    PreparedAdmission, action_expression_root_bounds, action_input_expression_limits,
    owned_row_expression_root_bounds,
};
pub use reads::{
    ExpressionReads, expression_element_paths, expression_read_paths,
    expression_read_paths_with_closures, expression_reads, unary_test_reads,
};
pub use row_tree::row_expression;
pub use value::{Number, Value};

#[cfg(test)]
fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}
