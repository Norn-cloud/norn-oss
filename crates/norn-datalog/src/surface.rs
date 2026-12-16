#![doc = " Ergonomic surface Datalog facade (parser, stratified planner, packed dense evaluator)."]

pub use crate::eval_program::{
    Derived, Environment, PreparedProgram, evaluate, evaluate_numbered, evaluate_with_budget,
};
pub use crate::parser::{parse_program, parse_queries, parse_query};
pub use crate::program::{
    ArithOp, BudgetResource, Clause, CompareOp, Head, HeadAggregate as Aggregate, HeadTerm,
    SurfaceAtom as Atom, SurfaceBudget as Budget, SurfaceError as Error, SurfaceProgram as Program,
    SurfaceQuery as Query, SurfaceResult as Result, SurfaceRule as Rule, SurfaceTerm as Term,
    SurfaceValue as Value,
};
pub use crate::storage::{
    InMemoryStorage, NumberedFacts, NumberedFactsBuilder, PackedRelation, ValueInterner,
};
