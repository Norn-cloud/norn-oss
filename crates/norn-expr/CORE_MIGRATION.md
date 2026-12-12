# Core IR migration inventory

This note records the expression boundaries at the Wave 2 integration base. It is an inventory for #467, not a claim that the ZEN runtime has been removed.

## Existing typed Core IR path

- V2 authoring lambdas are lowered to `norn_ir::v2::core::CoreProgram` by `crates/norn-authoring/src/compiler/v2/anf.rs` and the V2 compiler modules. `RulePayloadV3` carries the program or its legacy body form. `crates/norn-kernel/src/action_commit/v2_rules.rs` and `v2_row_laws.rs` interpret supported programs. API view evaluation also consumes Core IR in `crates/norn-api/src/view_routes.rs`.
- `crates/norn-expr/src/lower_core.rs` projects a bounded subset of the existing row expression AST to Core IR for the analytical transform path. `lower_core_source` refuses syntax it cannot project. It does not evaluate that input with the legacy runtime as a fallback.
- The lowerable row subset is literals, `root.<column>` reads, `+`, `-`, `*`, comparisons, Boolean `and`/`or`/`not`, `??`, and `?:`. Exact arithmetic ranges and read provenance are part of the resulting Core program.

## Remaining compatibility and runtime consumers

- `crates/norn-ir/src/lib.rs` defines `ZenExpression(String)`. It remains in serialized V1 decision rules, preconditions, derivations, entity invariants, lifecycle guards, computed properties, and UI expressions. These fields still need explicit versioned migration and historical replay before the wrapper can be removed.
- `crates/norn-authoring/src/compiler/expr.rs` still renders the legacy typed builder to expression text. V2 lambda compilation is a separate typed path; not every authoring surface uses it.
- `crates/norn-expr/src/expression.rs` parses and compiles expressions to the pinned ZEN bytecode and calls `run_compiled`. `crates/norn-expr/src/check.rs` and `reads.rs` still use ZEN parser structures for admission, diagnostics, and read analysis.
- Kernel precondition and governing-law paths consume legacy expression fields in `crates/norn-kernel/src/action_commit/{input,preconditions}.rs` and `crates/norn-kernel/src/governing_laws.rs`. Checker anchoring extracts expressions from legacy artifacts in `crates/norn-checker/src/anchoring/interval.rs`.
- `crates/norn-expr/src/row_tree.rs` is an analysis projection, not a replacement runtime. Division, calls, closures, intervals, templates, assignments, nested or dynamic member access, and other unrecognized syntax do not enter this row subset. Callers must preserve the full-object dependency or refuse the optimization when projection fails.

## Diagnostics and source locations

`lower_core_source` reports an explicit `Unsupported` error and attaches the byte range of the authored expression. The range currently covers the whole expression because the row projection returns `None` without identifying the exact unsupported AST node. Programmatic lowering from a `RowExpr` has no source range. A future parser-owned node-span projection can narrow this diagnostic without changing the refusal behavior.

## Removal gates

Before deleting the old parser/runtime or its vendor dependencies, #467 still requires a consumer-by-consumer migration inventory, typed artifact versioning and historical replay, differential native/WASM coverage for the issue's listed edge cases, and dependency/dispatch guards that prevent the old runtime from returning. This document does not establish those gates.
