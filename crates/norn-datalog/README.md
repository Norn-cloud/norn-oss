# norn-datalog

Native Ring-0 Datalog engine: rule AST, admission, semi-naive recursive evaluation, overlap/dataflow analysis, and metered reference execution over finite facts with zero external Datalog dependencies. See the [Rust API](src/lib.rs), [contract tests](tests/contract.rs) and [crate boundary](../norn-skeleton-guard/src/boundaries/registry.rs).
