#![forbid(unsafe_code)]
#![deny(
    clippy::float_arithmetic,
    clippy::integer_division,
    clippy::modulo_arithmetic,
    clippy::disallowed_types
)]

mod algorithms;
#[path = "../../norn-ir/src/decimal_sum.rs"]
mod decimal_sum;
#[path = "../../norn-ir/src/exact_sum.rs"]
pub mod exact_sum;
mod graph;
mod quantity;

pub use algorithms::{
    Aggregation, Bom, Composition, CriticalPath, Explosion, Part, Timing, critical_path, explode,
    hierarchical_rollup,
};
pub use graph::{
    Budget, BudgetExceeded, Direction, Error, Graph, Limit, reachability, topological_order,
};
pub use quantity::{ArithmeticError, DecimalAccumulator, Quantity};
pub use rust_decimal::Decimal;
