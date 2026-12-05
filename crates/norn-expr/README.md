# norn-expr

Portable admission, metered evaluation and diagnostics for the Norn ZEN expression profile. See the [Rust API](src/lib.rs), [conformance tests](tests/profile_conformance.rs) and the pinned profile below.

<!-- profile:start -->
# Norn ZEN Expression / JDM profile `norn-zen/7`

This is the versioned contract for every ZEN Expression and every JDM decision that Norn admits. It is the value of `norn_expr::check::CHECKER_PROFILE`, and `norn-checker` records it in every check receipt (`exprProfile`) beside the type-environment hash. `norn-decisions` records it in each decision's `DecisionBinding`.

**Changing any rule below is a new profile id.** This includes the admitted grammar, a bound, the numeric or error semantics, and any semantic change from an engine update. Qualified compatibility-only source updates retain the profile id and re-pin this document’s hash. `tests/profile_conformance.rs` pins this file's hash together with the id, so a rule change that does not bump the id fails CI.

`norn-zen/7` (2026-11-23) adds four fail-closed deterministic temporal builtins on top of `norn-zen/6`: half-open proper-interval overlap, gap, and intersection in exact decimal seconds (`intervals_overlap`, `interval_gap_seconds`, `interval_intersection_seconds`), which refuse improper intervals (`start >= end`) with `TemporalError::InvalidInterval`, and `resolve_local_timestamp(localWallTime, ianaTz, dstPolicy)` against the pinned IANA timezone database (`jiff-tzdb` 0.1.4, tzdb `2025b`), refusing nonexistent spring-forward wall times and refusing ambiguous fall-back times under `"reject"`. No epoch-seconds or epoch-milliseconds conversion builtins are admitted.

`norn-zen/6` (2026-10-09) adds the default-off fork feature `bounded-strings`: bounded ASCII alphanumeric token runs, Unicode-scalar prefixes, and bounded string joins. The syntax-only decision loader enforces all literal controls as well as the typed checker. The S7 release was qualified at `norn-v2.0.1-11`, with native/wasm32 bounded-string and metering parity validated in a disposable sandbox before publication. The current `norn-v2.0.1-12` source adds C12 zip 9 archive-loader compatibility with no change to this profile’s features or semantics.

`norn-zen/5` (2026-10-06, temporal comparison follow-up) adopts ZEN fork S5 deterministic temporal ordering and pure date/time arithmetic. Entity temporal properties remain typed JSON strings with same-kind wire equality; expressions explicitly parse them with `date(text)` or `timestamp(text)` to use semantic equality and ordering. Six pure temporal builtins provide checked calendar-day and instant arithmetic. Invalid dynamic text and non-integer dynamic amounts fail with typed runtime errors.

`norn-zen/4` (2026-10-05) admitted semantic date and timestamp property values as typed JSON strings with same-kind equality. Profile `/5` preserves that wire contract and adds explicit parsing, parsed-value comparison and checked arithmetic.

`norn-zen/3` (2026-10-02) admits only `split(text, '')`, reusing the pinned engine's Unicode-scalar splitting for schema-compatible character counts. `len(split(text, '')) - 2` counts Unicode scalar values in NFC input (the two empty end entries are removed). Its result bound is the input byte bound plus two entries, each at most four bytes. The engine pin and `len` semantics are unchanged.

`norn-zen/2` (2026-10-02) supersedes `norn-zen/1`: decision outputs are exact runtime values (an output decimal that `f64` cannot hold, which `/1` refused, is now carried exactly), and numeric output defaults are admitted from the artifact's exact source text. Grammar, bounds, arithmetic, and the engine pin are unchanged.

Enforcement is Norn's: the `norn-expr` checker (T2 admission), the `norn-checker` JDM profile, and `norn-decisions` admission. The vendored ZEN carries only engine-internal patches.

## Engine

- **Upstream:** `gorules/zen` at `zen-engine-v2.0.1`, vendored in `vendor/zen`; `vendor/zen/provenance.json` records the upstream commit and every patched file.
- **Engine profile:** default features off, plus `regex-lite`, `strict-errors`, `deterministic-maps`, `deterministic-temporal`, `metering`, and `bounded-strings` on `zen-engine`, `zen-expression`, and `zen-tmpl`. There is no JavaScript, HTTP, JSON Schema, swc, or OS randomness. An engine update that changes these semantics requires a new profile id; the qualified C12 compatibility update preserves `norn-zen/6`.

## Grammar and builtins

The admitted grammar is the checker's `norn-zen/7` allowlist (`src/check.rs`, module docs), built on the `norn-expr/4` structural grammar with nullable quotient typing and semantic temporal values. It is a positive grammar; invalid dynamic temporal text, improper intervals (`start >= end`), unknown IANA zones, nonexistent or rejected-ambiguous DST wall times, and fractional or overflowing temporal amounts can fail with typed evaluation errors. Everything else is `expr.construct.unsupported`.

**Admitted builtins:**
- `len` (UTF-8 bytes for a string, element count for a list)
- `split(text, '')` (only an empty string literal separator; Unicode scalar values with an empty entry at each end)
- `lower`, `upper`, `trim`
- `contains`, `startsWith`, `endsWith`
- `tokens(text, 'alnum', maxCount, maxLength)`: returns the first `maxCount` maximal ASCII `[A-Za-z0-9]+` runs, truncating each at `maxLength` bytes; both caps are integer literals in `0..=256`. Zero for either cap yields `[]`. Every non-ASCII scalar and every other non-alphanumeric character is a separator; case is preserved, and a long run is truncated rather than split into additional tokens. The builtin does not normalize or case-fold. Runtime values converted from Norn `Value`s are NFC-normalized before ZEN evaluation, while expression literals retain their authored spelling unless the authoring or artifact-canonicalization path normalized them. Callers that need normalization-independent tokenization should NFC-normalize literal text before authoring it.
- `take(text, maxScalars)`: returns a UTF-8-safe prefix measured in Unicode scalar values; the cap is an integer literal in `0..=16384`. A scalar boundary can split a grapheme cluster, including a base letter from its combining mark, a ZWJ emoji sequence, or a flag; this API does not promise grapheme-cluster boundaries. Its maximum result is 65,536 UTF-8 bytes, independent of `join`'s separate 16,384-byte cap.
- `join(strings, separator)`: joins a list of strings using a literal separator no longer than 256 UTF-8 bytes; output up to and including 16,384 UTF-8 bytes is allowed, and larger output is a typed runtime error. An empty list returns `""`; non-string elements fail at runtime.
- `abs`, `floor`, `ceil`
- `round` and `trunc`, with an integer-literal precision 0..=28
- `sum` (a list of numbers)
- `date(text)` and `timestamp(text)` (explicitly parse a string or matching typed temporal property)
- `days_between(date, date)`, `add_days(date, integer)`
- `seconds_between(timestamp, timestamp)`, `add_seconds(timestamp, integer)`
- `intervals_overlap(aStart, aEnd, bStart, bEnd)` (half-open `[start, end)` overlap on four parsed timestamps; refuses `start >= end` with `TemporalError::InvalidInterval`)
- `interval_gap_seconds(aStart, aEnd, bStart, bEnd)` (exact decimal seconds between two proper half-open timestamp intervals; `0` when touching or overlapping; refuses improper intervals)
- `interval_intersection_seconds(aStart, aEnd, bStart, bEnd)` (exact decimal seconds of overlap between two proper half-open timestamp intervals; `0` when disjoint or touching; refuses improper intervals)
- `resolve_local_timestamp(localWallTime, ianaTz, dstPolicy)` (resolves an offset-free local wall-clock timestamp `YYYY-MM-DDTHH:MM:SS[.f{1..9}]` against pinned IANA tzdb `2025b` under `"reject"`, `"earlier"`, or `"later"`, returning a parsed UTC timestamp; always refuses nonexistent spring-forward wall times and refuses ambiguous fall-back wall times under `"reject"`)
- the closures `some`, `all`, `none`, `one`, `filter`, `count`, `map`, `flatMap`

**Never admitted:**
- `rand`
- every ambient clock form: `d()`, `now`, `today`, `yesterday`; legacy `d(...)`, date methods, and date ranges
- epoch-seconds or epoch-milliseconds conversion builtins
- conversions: `string`, `number`, `bool`
- `keys`, `values`, `merge`, `mergeDeep`
- regex: `matches`, `extract`
- `max`, `min`, `avg`, `median`, `mode`
- `%` and `^`
- templates, slices, assignments, `$root`
- every other builtin

Bounded string controls are source literals even at syntax-only JDM sites; dynamic modes, caps, or separators are rejected during admission. The fork's `tokens` mode is checked at runtime as well. `join` accepts only a statically proven list of ordinary strings in typed expression sites. The fork meters scan/copy work before execution; `norn-expr`'s cost model includes these precharges and the result traversal. Norn converts runtime `Value` strings and keys to NFC before evaluation, but this does not imply that source literals are normalized: their spelling depends on the authoring or artifact-canonicalization path.

**JDM nodes** (enforced by the `norn-checker` JDM profile and re-checked by `norn-decisions`):
- Admitted: `inputNode`, `outputNode`, `expressionNode`, `decisionTableNode` (`first`/`collect`), `switchNode` (`first`/`collect`), and `decisionNode` (a bounded sub-decision closure).
- Rejected: `functionNode` and `customNode`, including custom-node template fields, which are never decoded (`rule.validation.jdm_custom_node_rejected`, v1). Graph imports and node-level schemas are also rejected.

## Types

- Typed entity/invariant expression sites use the closed environment (`norn.expr.env/1`). There is no residual `Any` at any intermediate site and no dynamic read at those sites. JDM graph expression admission remains syntax-only (see the temporal boundary below).
  - `o[k]` with a non-literal `k` is `expr.read.dynamic`.
  - `o['x'] - 1` with `o.x: text` is `expr.type.error`.
- Nullable values are admitted only in the documented positions (`??`, `== null`, a branch, a record field, an optional result).
- Results are representable as a Norn `Value`. Entity temporal properties remain typed JSON strings. Constructor/arithmetic results are checked ZEN temporal `Dynamic` values internally and project to canonical JSON strings. Intervals are not admitted.
- `InferredType::Date` and `InferredType::Timestamp` preserve their kinds recursively in optionals, lists, records, and conditionals. They may be projected to unformatted JSON string outputs, but cannot be compared with ordinary strings or passed to string builtins. Date literals are not implicitly converted to dates.
- `date(text)` parses exactly `YYYY-MM-DD` in years `0000..9999`. `timestamp(text)` parses the known-offset RFC 3339 subset and normalizes to UTC in that same range. Both accept a matching typed temporal property or ordinary text. Constructor results have parsed kinds distinct from wire properties, so raw/parsed comparisons and mixed date/timestamp values are rejected. Invalid string literals are rejected during checking. Invalid dynamic text is a typed evaluation error.
- `days_between(start, end)` returns signed calendar days as `end - start`. `add_days(date, integer)` adds signed days. `seconds_between(start, end)` returns exact signed decimal seconds including nanoseconds. `add_seconds(timestamp, integer)` adds signed seconds while preserving the fraction. Additions use checked arithmetic and reject overflow or results outside years `0000..9999`.
- A date is exactly `YYYY-MM-DD`, four ASCII year digits, and a real proleptic-Gregorian calendar day; year `0000` is admitted. A timestamp is the supported RFC 3339 subset with uppercase `T`/`Z`, an explicit known offset, seconds 00–59, and up to nine fractional digits. Lowercase separators, offset-less values, `-00:00`, leap seconds, and greater precision are refused.
- `resolve_local_timestamp` requires both the local wall time and the resolved UTC instant to fall within years `0001..9999`.
- The shared cell decoder canonicalizes valid stored timestamps from either timezone policy to UTC against the effective property contract before any value consumer runs; write admission canonicalizes new values before guards and persistence. Shared temporal property invariants validate date/timestamp values; invalid observed strings remain source evidence for finding validation, and write paths refuse invalid values. UTC rollover outside years `0000`–`9999` is refused. Consequently admitted expressions compare stored canonical timestamp instants.

## Errors

- **Typed and fatal:** a failure is a typed error and never a silent value.
  - Expressions fail with `ExprError` (`Evaluation`, `BudgetExhausted`, `InvalidNumber`, `UnsupportedResult`).
  - Decisions fail with `DecisionError`.
- **Zero effects:** a failing decision has zero effects.
- **Strict tables and switches:** a decision-table cell or switch condition that fails, or is not a boolean, aborts the decision (`strict-errors`). It never falls through to another row or branch.
- **Temporal errors:** invalid dynamic input to `date`/`timestamp`/`resolve_local_timestamp`, improper intervals (`start >= end`) in `intervals_overlap`/`interval_gap_seconds`/`interval_intersection_seconds`, unknown IANA zones, nonexistent DST spring-forward wall times, ambiguous DST fall-back wall times under `"reject"`, fractional dynamic arithmetic amounts, integer conversion overflow, checked arithmetic overflow, and years outside the supported ranges are typed fatal `ExprError::Evaluation`s. Static invalid temporal/local-timestamp/timezone/DST-policy literals and fractional literal amounts are refused by the checker. Budget exhaustion remains typed and fatal.

## Ordering

- Lists keep their order in every admitted operation, and closures iterate in list order.
- `==`/`!=` admit same-kind wire-property equality and same-kind parsed temporal equality. Parsed timestamps compare normalized instants; parsed dates compare calendar days.
- `<`, `<=`, `>`, and `>=` admit numbers and same-kind parsed dates or timestamps only. Raw temporal properties, raw/parsed pairs, mixed date/timestamp values, and strings are refused; Norn does not compare temporal text lexicographically.
- Map-iteration results (`keys`, `values`, `merge`) are not admitted.
- Engine maps are insertion-ordered at every size (`deterministic-maps`). Norn values are key-ordered records, so an evaluation's result never depends on hash seeds.

## Numbers

- **Representation:** exact decimals. A value or literal is the engine's 96-bit decimal, scale ≤ 28. Literals use plain decimal text; scientific notation is outside this profile, including exact exponent forms. Admission validates the engine lexer's original numeric token spans with Norn's exact `Number` parser, so scientific mantissa rounding cannot become an admitted value. An unrepresentable input value is `InvalidNumber`; an unsupported literal is an admission refusal, never rounded. Numbers never pass through `f64` or serde inside the evaluator. `9007199254740993` round-trips exactly.
- **Arithmetic:** `+`, `-`, `*`, `/` use the pinned engine's checked 96-bit decimal arithmetic. Results may reduce scale to fit (at most 28 fractional digits), including multiplication underflow to zero; arithmetic precision reduction uses ties to even, distinct from explicit `round`. Fixtures pin `0.1 + 0.2`, multiplication at the scale boundary, and `1 / 3`.
- **Rounding:** `round(x, p)` rounds half away from zero, and `trunc` truncates. The mode is pinned by fixtures.
- **Division:** division by zero or quotient overflow returns null at this pin. A quotient is nullable unless the divisor is a numeric literal with absolute value at least one. A required numeric result must handle a nullable quotient, for example `(a / b) ?? 0`. Fixtures pin both zero and quotient overflow.
- **Errors:** overflow in `+`, `-`, `*` and `sum` is a typed evaluation error.
- **Wire:**
  - Inside the kernel boundary, numbers travel as exact decimal text: Norn1 canonical JSON, via `value_from_canonical` / `value_to_canonical`.
  - The canonical `norn_ir::DecisionOutput` carries exact runtime values (`norn_ir::RuntimeValue`): an output decimal is never narrowed or rounded. The same exact values carry facts, the cell store, ledger events, commands and timers, and the dev host's HTTP JSON (exact number tokens). Definition IR keeps `f64` `JsonValue` so its historical hashes stay stable.
  - Runtime decimals are this profile's numbers: 96-bit mantissa, scale ≤ 28, refused (never rounded) outside. Canonical form and hashing are Norn1's number form (`1.50` → `1.5`, `-0` → `0`); the golden corpus is `crates/norn-ir/tests/golden/runtime-decimals.json`, and the checker ABI's `canonicalRuntimeValue` is byte-identical natively and on `wasm32` (CI `checker-wasm`).
  - Numeric RuleIR output `defaults` are admitted from the artifact's exact source text (`AdmittedDecision::admit_with_defaults`; `norn dev` passes it); without the source text they are refused, because IR JSON is `f64`. EntityIR numeric property defaults are exact decimal strings (the checker refuses JSON numbers there).

## Temporal validation and fork boundary

- No host clock, host timezone, or host zoneinfo is admitted. `date`/`timestamp` parse explicitly using the vendored engine's pure deterministic implementation, and `resolve_local_timestamp` consults only the exact-pinned IANA timezone database (`jiff-tzdb` 0.1.4, tzdb `2025b`, accepting the 597 canonical zones excluding `Factory`). Valid entity timestamps are canonicalized before guards run; shared temporal property invariants validate stored values, while invalid observations remain source evidence for findings. Typed entity-expression sites receive invariant-conforming committed JSON strings.
- Date, timestamp, and local wall-time validation uses the exact-pinned `jiff` 0.2.37 crate (`default-features = false`, `features = ["std"]`) and `jiff-tzdb` 0.1.4. No clock, locale, or host zoneinfo is consulted.
- Both timestamp timezone policies store the same canonical UTC instant. Explicit offsets are required; `-00:00` is rejected because it denotes an unknown offset. Leap seconds and precision beyond nanoseconds are refused rather than discarded. Normalization outside years `0000`–`9999` is rejected.
- The pinned ZEN fork's S5 `Compare` opcode supports numbers and same-kind Dynamic temporal pairs; ordinary strings are never parsed implicitly. The checker keeps wire and parsed kinds separate, and the public Norn boundary converts only registered `Temporal` Dynamics into canonical strings.
- `norn-expr` typed entity/invariant sites run this checker and reject raw-wire or mixed temporal ordering at admission. JDM graph expression admission remains syntax-only: malformed temporal operands may therefore fail at S5 runtime with a typed error and zero effects; this adoption does not add JDM graph type-checking.

## Regex and string bounds

- No regex builtin is admitted. If one is ever added, it uses the pinned `regex-lite` backend (ASCII classes, no `\p{..}`, `O(m * n)`).
- Strings are bounded:
  - A source is at most 16 KiB.
  - A string literal is at most the structural literal bound (`StructuralLimits::NORN_EXPR_4`).
  - Slice strings are bounded by the limit profile's slice byte cap.
  - String `+` and string builtins are metered by the size of their operands.

## Bounds and metering

Structural bounds (`StructuralLimits::NORN_EXPR_4`) and the static cost bound against the decide fuel of `norn.limits/1` are part of the profile. Evaluation is always metered. Temporal parsing pays the input text's shallow byte length plus the call opcode; each temporal arithmetic or interval builtin pays argument shallow sizes, `cost::TEMPORAL_ARITHMETIC = 8`, and the opcode; `resolve_local_timestamp` pays argument shallow sizes, `cost::TEMPORAL_TZ_RESOLVE = 16`, and the opcode. Temporal result copy bounds use canonical string lengths (10 bytes for dates and at most 30 for timestamps).

## Conformance

`cargo test -p norn-expr --test suites profile_conformance::` has one positive and one negative fixture per rule section above, plus the mandatory counterexamples of the zen adoption review (§3, F1/F2/F5):
- `o[k] - 1`
- `keys(o)` over a 40-key object
- `rand` and the ambient-now forms
- `9007199254740993`

Three other suites also cover the profile:
- `tests/check.rs` (per-rule checker fixtures)
- `tests/corpus.rs` (the fork's whole expression corpus, with verdicts)
- `norn-decisions`' `zen_corpus` and `dmn_tck` gates
<!-- profile:end -->
