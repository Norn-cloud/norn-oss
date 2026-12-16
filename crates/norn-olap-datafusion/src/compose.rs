#![doc = " Sandboxed `DataFusion` planning, semantic checking, and execution for"]
#![doc = " governed multi-view SQL post-processing (#76)."]

mod exec;
mod expr_check;
mod plan_check;

pub use exec::{compose_views, compose_views_async};
pub use norn_cell::compose::COMPOSE_SEMANTIC_CHASM_TRAP;
pub use plan_check::check_compose_plan;
