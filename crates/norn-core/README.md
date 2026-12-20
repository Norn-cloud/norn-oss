# norn-core

Ring-0 checker and evaluator for typed A-normal-form core programs (`norn_ir::v2::core::CoreProgram`). See the [Rust API](src/lib.rs) and the [property suite](tests/suites.rs).

- `admit_core` checks ids, dominance-based scoping, types and range refinements (`IntRange`, `DecimalTy`, `QuantityTy`, `max_len`, `max_bytes`), and reports every reachable trap site with a static worst-case fuel bound. A program is `Total` iff it has no trap site and the bound fits the budget.
- Footprints: the may-read `prefetch` set and the result's data and control dependencies per read source, with link-hop prefixes; undeclared aliases fail closed to whole-alias reads.
- Native and WebAssembly action predicates, writes and row invariants use `fuel::V2_RULE_FUEL` per evaluated rule. A separate `fuel::V2_VIEW_FUEL` bounds analytical view programs. An upper bound over the budget prevents a totality claim. A concrete exhaustion requires a metered execution on actual inputs.
- `eval` is pure and fuel-metered: checked 96-bit decimal and `i64` arithmetic, explicit rounding and scale on division, and explicit `Clamp`/`Reject` month arithmetic.

Rules: depend only on `norn-ir`; no floats, clocks, IO, randomness or `unsafe`. Every operator is defined once on abstractions and once on values, side by side in `src/ops.rs`; a change to one side changes the other, with a row in the property suite.
