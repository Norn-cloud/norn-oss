# norn-expr

Portable admission, metered evaluation and diagnostics for the Norn expression and decision profile backed by Norn Core (`norn-core`). See the [Rust API](src/lib.rs), [conformance tests](tests/profile_conformance.rs) and the pinned profile below.

<!-- profile:start -->
# Norn Expression / Decision profile `norn-core/1`

This is the versioned contract for every expression and every decision that Norn admits. It is the value of `norn_expr::check::CHECKER_PROFILE`, and `norn-checker` records it in every check receipt (`exprProfile`) beside the type-environment hash. `norn_expr::decision` records it in each decision's `DecisionBinding` alongside `ENGINE_TAG` (`norn-core-decision/1`).

**Changing any rule below is a new profile id.** This includes the admitted grammar, a bound, the numeric or error semantics, and any semantic change from an engine update. Qualified compatibility-only source updates retain the profile id and re-pin this document’s hash. `tests/profile_conformance.rs` verifies this file's profile markers together with the id, so a rule change that does not bump the id fails CI.

`norn-core/1` supersedes `norn-zen/7`: every expression and decision graph executes typed `CoreProgram` IR directly on `norn-core` (`ENGINE_TAG = "norn-core-decision/1"`), retiring the vendored ZEN parser, bytecode, and VM. Ordered folds execute under declared `Op::ScaledBinary` profiles and `Op::ListConcat`, and local timestamp resolution runs against validated versioned offline `TzdbBundle`s (`2025b` pinned default, plus explicit bundle-aware `evaluate_in` / `evaluate_core_metered_in`).

`norn-zen/7` (2026-11-23) added four fail-closed deterministic temporal builtins on top of `norn-zen/6`: half-open proper-interval overlap, gap, and intersection in exact decimal seconds (`intervals_overlap`, `interval_gap_seconds`, `interval_intersection_seconds`), refusing improper intervals (`start >= end`) with `TemporalError::InvalidInterval`, and `resolve_local_timestamp(localWallTime, ianaTz, dstPolicy)` against the pinned IANA timezone database (`jiff-tzdb` 0.1.4, tzdb `2025b`). Earlier `norn-zen/1..6` revisions established exact runtime decimals, Unicode-scalar splitting, temporal ordering/arithmetic, and bounded string builtins (`tokens`, `take`, `join`).

Enforcement and execution are Norn-owned: `norn-expr` admission and checking, the `norn-checker` profile, and the `norn-core` / `norn-match` ring-0 evaluator (`ENGINE_TAG = "norn-core-decision/1"`).

## Engine

- **Implementation:** Norn-owned typed ANF core evaluator (`norn-core`) and match-table compiler (`norn-match`), exposed through `norn-expr` with `ENGINE_TAG = "norn-core-decision/1"`. Vendored GoRules ZEN crates are retired and banned in `deny.toml`.
- **Engine profile:** pure ring-0 deterministic execution with strict errors, deterministic key ordering, deterministic temporal operations, explicit fuel metering, and bounded string/list operations. There is no JavaScript, HTTP, JSON Schema, swc, host clock, or OS randomness. Fuel evidence in `crates/norn-expr/build.rs` hashes `crates/norn-expr`, `crates/norn-core`, `crates/norn-match`, `crates/norn-ir`, `crates/norn-canonical`, `Cargo.toml`, and `Cargo.lock`. An engine update that changes these semantics requires a new profile id.

## Core operations and JDM profile

The admitted profile is `norn-core/1` (`src/check.rs` and `norn-core`): typed A-normal-form `CoreProgram` values with static scoping, dominance, range refinement, read footprints, and worst-case fuel bounds (`norn_core::admit_core`). Invalid dynamic temporal text, improper intervals (`start >= end`), unknown IANA zones, nonexistent or rejected-ambiguous DST wall times, out-of-range refinements, and arithmetic overflow fail with typed traps or evaluation errors.

**Admitted Core capabilities:**
- exact checked integer (`IntRange`) and 96-bit decimal (`DecimalTy`, `QuantityTy`) arithmetic (`Op::Bin`, `Op::Div`, `Op::ScaledBinary` for declared scale `0..=18` and all five `Rounding` modes)
- bounded text and list operations (`UnOp::Len`, `UnOp::Trim`, `Op::StartsWith`, `Op::Take`, `Op::List`, `Op::ListConcat`, `Op::Fold`, `Op::Record`, `Op::Field`)
- deterministic calendar-date, instant, and interval operations (`Op::DateAddMonths`, `Op::DaysBetween`, `Op::AddDays`, `Op::AddSeconds`, `Op::IntervalsOverlap`, `Op::ResolveLocalTimestamp` with typed `Enum` or direct valid literal DST policy)
- closed match tables (`Op::Match` verified by `norn-match`) and optionals (`UnOp::IsSome`, `Op::Unwrap`)

**Never admitted:**
- ambient randomness, ambient host clocks (`now`, `today`), or host zoneinfo
- dynamic property indexing (`o[k]` with non-literal `k`) or unordered map iteration (`keys`, `values`, `merge`)
- binary floating-point arithmetic, implicit rounding, or text-expression fallback

**JDM nodes** (enforced by the `norn-checker` JDM profile and re-checked at decision admission):
- Admitted: `inputNode`, `outputNode`, `expressionNode`, `decisionTableNode` (`first`/`collect`/`unique`), `switchNode` (`first`/`collect`), and `decisionNode` (a bounded sub-decision closure and declared `orderedFold` steps).
- Rejected: `functionNode` and `customNode`, including custom-node template fields, which are never decoded (`rule.validation.jdm_custom_node_rejected`, v1). Graph imports and node-level schemas are also rejected.
- Table `inputs[].field` and `inputField` are strict dotted paths; unary table input cells bind their subject exclusively to `Op::Param` index 0 named `"$"`, and absent input cells are wildcards.

## Types

- Typed entity/invariant sites check `AdmittedCore` read paths against the closed `ZenTypeEnv` (`norn.expr.env/1`) via `check_core_reads`.
- Results are representable as a Norn `Value`. Record keys and strings are NFC-normalized at the Core boundary; colliding keys after NFC fail closed with `ExprError::KeyCollision`.
- `date` is `YYYY-MM-DD`, `timestamp` is strict RFC 3339 normalized to UTC (explicit known offset; `-00:00`, leap seconds, and >9 fractional digits refused), and `resolve_local_timestamp` requires both local wall time and resolved UTC instant within years `0001..=9999`.

## Errors

- **Typed and fatal:** a failure is a typed error and never a silent value.
  - Expressions fail with `ExprError` (`Evaluation`, `BudgetExhausted`, `InvalidNumber`, `KeyCollision`, `ValueDepth`).
  - Decisions fail with `DecisionError` (including `TzdbMismatch` on bundle digest mismatch).
- **Zero effects:** a failing decision has zero effects.
- **Strict tables and switches:** a decision-table cell or switch condition that fails, or is not a boolean, aborts the decision (`strict-errors`). It never falls through to another row or branch.

## Ordering

- Lists keep their order in every admitted operation, and `Op::Fold` iterates in list order; ordered folds sort ascending lexicographically by declared NFC string / exact integer keys ending in a unique canonical string identity.
- Engine records and Norn values are deterministically key-ordered (`BTreeMap`), so an evaluation's result never depends on hash seeds.

## Numbers

- **Representation:** exact decimals (96-bit mantissa, scale ≤ 28; scale `0..=18` for `Op::ScaledBinary` / `FOLD-SCALED`). Numbers never pass through `f64` inside the evaluator. `9007199254740993` round-trips exactly.
- **Scaled arithmetic:** ordered-fold steps and their helper closure enforce `Op::ScaledBinary` matching the fold's declared `(scale, rounding)` profile at admission (no ordinary numeric `Op::Bin` arithmetic or unprofiled `Op::Div` bypass), using checked `i128` intermediates before 96-bit result checks.
- **Wire:**
  - Inside the kernel boundary, numbers travel as exact decimal text: Norn1 canonical JSON, via `value_from_canonical` / `value_to_canonical`.
  - The canonical `norn_ir::DecisionOutput` carries exact runtime values (`norn_ir::RuntimeValue`): an output decimal is never narrowed or rounded.
  - Numeric RuleIR output `defaults` are admitted from the artifact's exact source text (`AdmittedDecision::admit_with_defaults`).

## Temporal validation and tzdb boundary

- No host clock, host timezone, or host zoneinfo is admitted. `resolve_local_timestamp` resolves against validated offline `TzdbBundle`s (`2025b` pinned default via `evaluate` / `evaluate_core_metered`; explicit bundles such as `2026c` via `admit_in` + `evaluate_in` / `evaluate_core_metered_in`, enforcing `TzdbMismatch` on digest mismatch).
- Date, timestamp, and local wall-time validation uses the exact-pinned `jiff` crate with no ambient clock or host zoneinfo.

## Bounds and metering

Static worst-case fuel bounds (`norn_core::admit_core`) and replayable `FuelCertificate`s / `AssignmentFuel` bounds are checked against `norn.limits/1`. Evaluation is always metered via `norn_core::eval_with_budget` / `eval_with_budget_in` and monotonic sticky `TurnFuel` / `DecisionMeter` tanks shared across sub-decisions, ordered-fold sorting, canonical serialization, and boundary crossings.

## Conformance

`cargo test -p norn-expr --test suites profile_conformance::` checks the published profile markers, `CHECKER_PROFILE`, `ENGINE_TAG`, typed Core read validation, admission refusals, and NFC record-key collision handling.

Other suites covering the profile:
- `tests/check.rs` (checker and type-env fixtures)
- `tests/corpus.rs` (typed Core evaluation corpus)
- `tests/cost.rs` (fuel certificates, bounds, and sticky `TurnFuel`)
- `tests/decimal_binding_zero.rs` (exact decimal rescaling and interface `decimal-binding` reads)
- `tests/ordered_fold_oracles.rs` (1008 FIFO and 648 moving-average oracle replays, independent scaled/rescale oracles, bypass refusals, shared fuel, and `2025b`/`2026c` tzdb bundles)
- the decision corpus gate (`norn-expr` `decision_corpus`)
<!-- profile:end -->
