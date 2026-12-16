# Exact arithmetic models and proofs reference

[`CoreModels.lean`](#coremodelslean) · [`Decimal/FunsExternal.lean`](#decimalfunsexternallean) · [`DecimalProof.lean`](#decimalprooflean) · [`DecimalReference.lean`](#decimalreferencelean) · [`ExactRational/FunsExternal.lean`](#exactrationalfunsexternallean) · [`LedgerProof.lean`](#ledgerprooflean) · [`LedgerReference.lean`](#ledgerreferencelean) · [`QuotientProof.lean`](#quotientprooflean) · [`RationalProof.lean`](#rationalprooflean) · [`RationalReference.lean`](#rationalreferencelean) · [`RoundingMath.lean`](#roundingmathlean) · [`RoundingReference.lean`](#roundingreferencelean) · [`Scaled/FunsExternal.lean`](#scaledfunsexternallean) · [`Scaled/TypesExternal.lean`](#scaledtypesexternallean) · [`ScaledProof.lean`](#scaledprooflean) · [`ScaledReference.lean`](#scaledreferencelean) · [`compare-exact-sum-ir.ts`](#compare-exact-sum-irts)

## [CoreModels.lean](CoreModels.lean)

### Trusted models of Rust core functions that Aeneas leaves external

Aeneas has no model of these `core` functions, so it emits each as an axiom in
`FunsExternal_Template.lean`. They are defined here instead, once, as Rust's
documented semantics, and every extracted module's `FunsExternal` imports them.
These definitions are the stated trust assumption
`TRUST-CHARON-AENEAS-AND-CORE-MODELS`; no axiom is introduced.

### `core.num.I128.unsigned_abs`

`i128::unsigned_abs`: the magnitude as `u128`; total, never panics.

### `core.num.I128.checked_neg`

`i128::checked_neg`: `None` exactly when `-x` leaves the `i128` range.

### `core.num.I128.checked_abs`

`i128::checked_abs`: `None` exactly when `|x|` leaves the `i128` range.

### `I64.Insts.CoreConvertTryFromI128TryFromIntError.try_from`

`<i64 as TryFrom<i128>>::try_from`: `Ok` exactly when the value fits.

### `core.result.Result.ok`

`Result::ok`: `Ok(v)` becomes `Some(v)`, `Err(_)` becomes `None`.

### `core.option.Option.ok_or`

`Option::ok_or`: `Some(v)` becomes `Ok(v)`, `None` becomes `Err(err)`.

### `core.option.Option.Insts.CoreOpsTry_traitTry.branch`

`<Option<T> as Try>::branch`: `Some(v)` continues with `v`; `None` breaks
   with the `None` residual.

### `core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionInfallible.from_residual`

`<Option<T> as FromResidual<Option<Infallible>>>::from_residual`: `None`.

### `core.num.I128.pow`

`i128::pow`: `x^n`. Overflow panics, as with overflow checks on; the
   correspondence theorems show it never happens on the paths they cover, so
   the wrapping release behaviour agrees there.

### `I64.Insts.CoreConvertFromU32.from`

`<i64 as From<u32>>::from`: the same value.

### `core.num.I64.unsigned_abs`

`i64::unsigned_abs`: the magnitude as `u64`; total, never panics.

### `U32.Insts.CoreConvertTryFromU64TryFromIntError.try_from`

`<u32 as TryFrom<u64>>::try_from`: `Ok` exactly when the value fits.

## [Decimal/FunsExternal.lean](Decimal/FunsExternal.lean)

The Rust core functions the extracted `decimal` calls are modelled in
`CoreModels.lean`; this module only routes the generated import there.

## [DecimalProof.lean](DecimalProof.lean)

### Production `canonical_parts` meets VAL-EXACT-1

`Decimal` is the fresh Aeneas translation of the production file
`crates/norn-ir/src/quantity_ledger/decimal.rs`, with the two core models
of `Decimal/FunsExternal.lean`. The theorems cover every `i128` coefficient and
every `u8` scale or exponent: neither function panics or diverges, and each
returns exactly its written VAL-EXACT-1 semantics.

### `loop_spec`

Loop invariant, by strong induction on the scale: from a nonzero
   coefficient the loop returns a canonical form of its input.

### `canonical_parts_correct`

VAL-EXACT-1 correspondence: for every `i128` coefficient and `u8` scale the
   extracted production `canonical_parts` returns (without panic or
   divergence) the canonical form of its input.

### `canonical_parts_unique`

The production result is the unique canonical form: any canonical form of
   the input is exactly what `canonical_parts` returns.

### `checked_pow10_correct`

VAL-EXACT-1 correspondence: for every `u8` exponent the extracted production
   `checked_pow10` returns (without panic or divergence) exactly `10^e`, or
   `None` exactly when `10^e` exceeds the signed 128-bit range.

## [DecimalReference.lean](DecimalReference.lean)

### VAL-EXACT-1 canonical decimal parts: written semantics

`IsCanonicalForm u s c s'` says that the decimal `c × 10^(-s')` is the
canonical form of `u × 10^(-s)`, as VAL-EXACT-1 requires of
`quantity_ledger::decimal::canonical_parts` ("remove only representational
zeros; retain the exact value"):

* the scale never grows (`s' ≤ s`);
* the value is retained exactly (`c × 10^(s - s') = u`);
* zero is canonically `(0, 0)`;
* no representational trailing zero remains (`0 < s'` implies `10 ∤ c`).

`pow10Spec e` is the exact multiplier `10^e`, or a refusal exactly when it does
not fit a signed 128-bit integer.

The statements mention neither machine integers nor the Rust loops.
`IsCanonicalForm.unique` shows these clauses determine `(c, s')` uniquely, so
they are a complete functional specification, not a loose property.

### `pow10Spec`

VAL-EXACT-1: the exact decimal alignment multiplier `10^e`, refused exactly
   when it leaves the signed 128-bit range.

### `IsCanonicalForm`

VAL-EXACT-1: `(c, s')` is the canonical form of the decimal `(u, s)`.

### `IsCanonicalForm.unique`

The canonical form of a decimal is unique.

## [ExactRational/FunsExternal.lean](ExactRational/FunsExternal.lean)

The Rust core functions the extracted `exact_rational` calls are modelled in
`CoreModels.lean`; this module only routes the generated import there.

## [LedgerProof.lean](LedgerProof.lean)

### Production ledger scaled-integer arithmetic meets VAL-EXACT-1

`Decimal` is the fresh Aeneas translation of the production file
`crates/norn-ir/src/quantity_ledger/decimal.rs`. Ledger lowering
(`quantity_ledger::expression`) calls these functions and only attaches an
error code, path and message to a refusal. Each theorem covers every input.

### `ofRust`

The written refusal a production refusal stands for.

### `projRescale`

A production rescale result against the written one.

### `Outcome`

A production amount result against the written unnormalized one: the
   stored amount is the canonical form of the written result, and a refusal
   is the written refusal.

### `Outcome.value_eq`

An accepted production amount is the exact written value.

### `rescale_correct`

VAL-EXACT-1 correspondence for `rescale`, over every amount and `u8` target scale.

The `Result` `?` of the extraction, in the Aeneas library.

### `checked_add_correct`

VAL-EXACT-1 correspondence for `checked_add`, over every pair of amounts.

### `checked_sub_correct`

VAL-EXACT-1 correspondence for `checked_sub`, over every pair of amounts.

### `checked_mul_correct`

VAL-EXACT-1 correspondence for `checked_mul`, over every pair of amounts and
   every `u8` maximum scale.

## [LedgerReference.lean](LedgerReference.lean)

### VAL-EXACT-1 ledger scaled-integer arithmetic: written semantics

A ledger amount is the exact decimal `u × 10^(-s)` with a signed 128-bit
coefficient. Ledger lowering (`quantity_ledger::expression`) adds, subtracts
and multiplies amounts exactly; it never rounds, and it refuses instead of
overflowing. These definitions state, for every input, which result or
refusal each operation returns:

* `rescaleSpec u s t`: the coefficient of `u × 10^(-s)` at scale `t`. It
  refuses a lower target scale (that would discard digits), an alignment
  multiplier `10^(t - s)` outside `i128`, and an aligned coefficient outside
  `i128`, checked in that order.
* `addSpec` / `subSpec`: align both operands to the larger scale (the left
  operand's refusal first), then add or subtract exactly. They refuse a result
  outside `i128`.
* `mulSpec`: the product scale is `sa + sb`. It refuses a scale beyond `u8`,
  then a scale above the caller's maximum, then a product outside `i128`.

A returned amount is then put in canonical form (`IsCanonicalForm`). The
`*_exact` theorems show that every accepted result is the exact rational sum,
difference or product. The statements mention neither machine integers nor
Rust control flow.

### `ledgerValue`

The exact value of the decimal `u × 10^(-s)`.

### `InI128`

`z` is a signed 128-bit integer.

### `LedgerRefusal`

Why exact ledger arithmetic refuses.

### `rescaleSpec`

The coefficient of `u × 10^(-s)` at scale `t`, or the refusal.

### `alignSpec`

Both coefficients at the larger scale, and that scale.

### `addSpec`

The exact sum as an unnormalized `(coefficient, scale)`, or the refusal.

### `subSpec`

The exact difference as an unnormalized `(coefficient, scale)`, or the refusal.

### `mulSpec`

The exact product as an unnormalized `(coefficient, scale)`, with a scale of
   at most `m`, or the refusal.

### `IsCanonicalForm.value_eq`

The canonical form denotes the same value.

### `rescaleSpec_exact`

Rescaling never changes the value.

### `addSpec_exact`

An accepted sum is the exact rational sum.

### `subSpec_exact`

An accepted difference is the exact rational difference.

### `mulSpec_exact`

An accepted product is the exact rational product.

## [QuotientProof.lean](QuotientProof.lean)

### Production `rounded_quotient` meets FOLD-ARITHMETIC

`Scaled` is the fresh Aeneas translation of the scaled core of the production
file `vendor/zen/core/expression/src/scaled.rs`, with the models of
`CoreModels.lean` and `Scaled/`. For every rounding mode and every pair of
`i128` operands `rounded_quotient` returns (never panics or diverges) and its
result is exactly the written semantics `quantize`: refusal is `Err`, and an
`Ok` coefficient is the declared rounding of the exact quotient.

### `modeOf`

The production rounding enum, as the written semantics' mode.

### `project`

A production result as a written-semantics result: `Err` is refusal.

Evaluate the extracted program from the per-operation facts in scope.

### `rounded_quotient_correct`

FOLD-ARITHMETIC correspondence for the production rounding core.

## [RationalProof.lean](RationalProof.lean)

### Production `Rational` meets EXACT-RATIONAL-1

`ExactRational` is the fresh Aeneas translation of the production file
`crates/norn-checker/src/exact_rational.rs`, with the core models of
`CoreModels.lean`.

### `components`

A stored rational's components.

### `value`

The exact value of a stored rational.

### `gcd_loop`

Euclid's loop computes the gcd of two non-negative operands.

### `reduce`

Dividing by the gcd gives Mathlib's canonical numerator and denominator.

### `tail`

The divisions by the gcd succeed, and storing their results is `represent`.

Evaluate the extracted `normalize` from the per-operation facts in scope.

Close the four fit/no-fit cases of the two stored components.

### `normalize_correct`

EXACT-RATIONAL-1 correspondence for `normalize`, over every pair of `i128`.

### `normalize_of`

`normalize` of operands that avoid its intermediate refusals stores `x / y`.

### `mul_some`

The product of a stored numerator-sized and a positive denominator-sized
   component never overflows `i128` and stays clear of `i128::MIN / 2`.

### `mul_pos_some`

A product of two positive denominator-sized components.

Evaluate an extracted operation from the per-operation facts in scope.

### `new_correct`

`new` stores `n / d` and refuses a zero denominator.

### `checked_add_correct`

Exact addition of stored rationals with positive denominators.

### `checked_sub_correct`

Exact subtraction of stored rationals with positive denominators.

### `checked_mul_correct`

Exact multiplication of stored rationals with positive denominators.

### `checked_div_correct`

Exact division of stored rationals with positive denominators; a zero
   divisor refuses.

### `checked_neg_correct`

Exact negation of a stored rational with a positive denominator.

### `cmp_correct`

Exact comparison of stored rationals with positive denominators.

## [RationalReference.lean](RationalReference.lean)

### EXACT-RATIONAL-1: written semantics

`crates/norn-checker/src/exact_rational.rs` stores an exact rational as two
64-bit components and never rounds. This file states, over ℚ and ℤ only, what
each operation must return:

* the stored form of a rational is Mathlib's canonical `(num, den)`: lowest
  terms with a positive denominator; it is refused when either component leaves
  the signed 64-bit range;
* `normalize n d` stores `n / d`; it refuses a zero denominator and, as an
  intermediate overflow of its sign normalization, an `i128::MIN` operand;
* addition, subtraction, multiplication, division and negation store the exact
  result, division by zero refuses, and comparison is exact.

### `fitsI64`

A stored component fits the signed 64-bit range.

### `represent`

EXACT-RATIONAL-1: the stored form of an exact rational, or a refusal.

### `normalizeSpec`

`normalize n d`: the stored form of `n / d`, with its documented refusals.

## [RoundingMath.lean](RoundingMath.lean)

### Truncated division and remainder decide FOLD-ARITHMETIC rounding

`viaRemainder` restates, over unbounded integers, the decision the production
`ScaledArithmetic::quotient` makes from Rust's truncated quotient and remainder.
`roundRat_eq_viaRemainder` proves it equals the written rational semantics.
This file never mentions the extracted code.

### `viaRemainder`

The remainder-based decision, in the shape of the production code.

### `roundRat_frac`

Rounding of `t + e` for a nonzero fractional part `e` with the sign of the
   quotient.

### `roundRat_int`

An integral quotient is returned unchanged by every mode.

### `roundRat_eq_viaRemainder`

The production decision equals the written semantics for every nonzero
   divisor.

## [RoundingReference.lean](RoundingReference.lean)

### FOLD-ARITHMETIC quantization: written semantics

The reference semantics for quantizing an exact quotient `n / d` to an integer
coefficient, transcribed from `verification/ordered-fold-v1/contract.md`
(FOLD-ARITHMETIC and FOLD-SCALED). It is stated over the rationals and never
mentions machine integers, remainders or the Rust implementation:

* division by zero refuses;
* `refuse` rejects a nonzero remainder, i.e. a non-integral quotient;
* `toward_zero` discards the fractional magnitude;
* `half_even` selects the nearest integer and the even one at an exact midpoint;
* `half_away_from_zero` selects the nearest integer and the larger magnitude at
  an exact midpoint;
* `floor` selects the greatest integer at or below the quotient;
* both nearest modes are symmetric for negative quotients;
* a result outside the signed 128-bit coefficient range refuses.

### `Mode`

The declared rounding mode of a quantization site.

### `roundRat`

Quantize an exact rational to an integer under a declared mode.

### `fitsI128`

Signed 128-bit coefficient range.

### `quantize`

FOLD-ARITHMETIC quotient: `none` is a refusal.

## [Scaled/FunsExternal.lean](Scaled/FunsExternal.lean)

### Trusted models of the `rust_decimal` functions the scaled core calls

Written from `rust_decimal` 1.43's documented behaviour, over the
`Decimal` model of `Scaled/TypesExternal.lean`. Part of
`TRUST-CHARON-AENEAS-AND-CORE-MODELS`; no axiom is introduced.

One deliberate difference: see `try_from_i128_with_scale` for the error variant
on a coefficient that is too negative.

### `rust_decimal.decimal.stripZeros`

Remove trailing zeros from `m · 10^(-s)`: the representation `normalize`
   returns, with zero as `(0, 0)`.

### `rust_decimal.decimal.Decimal.scale`

`Decimal::scale`.

### `rust_decimal.decimal.Decimal.mantissa`

`Decimal::mantissa`: the signed 96-bit mantissa as `i128`.

### `rust_decimal.decimal.Decimal.normalize`

`Decimal::normalize`: strip trailing zeros; zero becomes `0` at scale 0.

### `rust_decimal.decimal.Decimal.try_from_i128_with_scale`

`Decimal::try_from_i128_with_scale`: `Ok` exactly when the scale is at most
   28 and the coefficient fits 96 bits.

   The error variant is not modelled faithfully. For a coefficient at or below
   `-2^96` this model returns `ExceedsMaximumPossibleValue`, where
   `rust_decimal` 1.43 returns `LessThanMinimumPossibleValue`. The scaled core
   cannot observe the difference: its only caller, `to_decimal`, discards the
   error with `.ok()`. A caller that inspects the variant must not rely on this
   model.

## [Scaled/TypesExternal.lean](Scaled/TypesExternal.lean)

### Trusted model of the `rust_decimal::Decimal` type

Charon leaves `rust_decimal::Decimal` (1.43) opaque. It is modelled as the exact
decimal `coeff · 10^(-places)` with a 96-bit coefficient and at most 28
decimal places, the range `rust_decimal` documents. The sign of a zero is not
modelled; no modelled function observes it. Part of
`TRUST-CHARON-AENEAS-AND-CORE-MODELS`; no axiom is introduced.

### `rust_decimal.decimal.Decimal`

`rust_decimal::Decimal`: `coeff · 10^(-places)`.

## [ScaledProof.lean](ScaledProof.lean)

### Production scaled core meets FOLD-SCALED / VAL-ROUND / VAL-EXACT-1

`Scaled` is the fresh Aeneas translation of the scaled-arithmetic core of
`vendor/zen/core/expression/src/scaled.rs`, over the `rust_decimal` and core
models. Each theorem covers every input of the extracted function.

### `projDec`

A decimal result as its stored `(coefficient, places)`; `Err` is refusal.

### `projInt`

An integer result; `Err` is refusal.

### `decOf`

The value a modelled decimal denotes.

### `strip_spec`

`stripZeros` returns the canonical form: same value, no trailing zero.

### `exact_at`

A canonical decimal is exact at scale `t` exactly when `t` covers its places.

### `value_preserved`

Normalizing preserves a decimal's value.

### `to_decimal_correct`

`to_decimal` stores exactly what `rust_decimal` can hold.

### `coefficient_correct`

FOLD-SCALED correspondence for `coefficient`, over every `u32` scale and decimal.

### `opOf`

The opcode an extracted `ArithmeticOp` names.

### `exact_result_scale_correct`

VAL-EXACT-1 correspondence for `exact_result_scale`, over every pair of `u32`.

### `store_of_not_fits`

A value outside `i128` is outside `rust_decimal`'s range too.

### `shift_down`

Rescaling by `10^t` a canonical decimal with more places divides it.

### `rescale_correct`

FOLD-RESCALE / VAL-ROUND correspondence for `rescale`, over every site and decimal.

Evaluate an extracted scaled function from the facts in scope.

### `scales_eval`

The scale-alignment step every exact operation starts with.

### `exact_compare_correct`

VAL-EXACT-1 correspondence for `exact_compare`, over every pair of decimals.

### `store_checked`

Storing a checked result: refusal when the checked operation refused.

Close one checked-arithmetic leaf: the program is the checked result stored.

### `exact_binary_correct`

VAL-EXACT-1 correspondence for `exact_binary`, over every opcode and pair of decimals.

### `binary_correct`

FOLD-SCALED correspondence for `binary`, over every site, opcode and pair of decimals.

### `divide_correct`

VAL-ROUND correspondence for `divide`, over every site and pair of decimals.

### `rounding_site_correct`

VAL-ROUND correspondence for `rounding_site`: an explicit mode overrides an
   inherited site, absent modes never round, and the scale is at most 18.

## [ScaledReference.lean](ScaledReference.lean)

### FOLD-SCALED / VAL-ROUND / VAL-EXACT-1: written semantics of the scaled core

The scaled-arithmetic core of `vendor/zen/core/expression/src/scaled.rs`, as
`verification/ordered-fold-v1/contract.md` states it (FOLD-ARITHMETIC,
FOLD-SCALED, FOLD-RESCALE, VAL-ROUND, VAL-EXACT-1), over ℚ and ℤ. A decimal
`(c, s)` denotes `c / 10^s`; a result is stored as `rust_decimal` stores it
(at most 28 places, a 96-bit coefficient) or refused.

FOLD-SCALED fixes the arithmetic as well as the value: coefficients and
intermediate products are checked signed 128-bit integers, and "an
intermediate overflow refuses even if algebraic cancellation could fit the
final result". The specs below therefore state those intermediate refusals.

### `decValue`

The value of the decimal `(c, s)`.

### `store`

A result `rust_decimal` can store, or a refusal.

### `coefficientSpec`

FOLD-SCALED: `v`'s exact integer coefficient at scale `s`; refused above
   scale 18, when `v` is not exact at `s`, or when it leaves `i128`.

### `rescaleSpec`

FOLD-RESCALE / VAL-ROUND: `v` quantized to scale `s` by the declared mode.

### `Op`

The arithmetic opcode a scaled operation names.

### `exactResultScaleSpec`

VAL-EXACT-1: the scale of an exact result, which never exceeds 18.

### `exactBinarySpec`

VAL-EXACT-1: exact addition, subtraction or multiplication; never rounded.
   Multiplication multiplies the stored coefficients; addition and
   subtraction align both operands at the result scale.

### `exactCompareSpec`

VAL-EXACT-1: exact comparison after scale alignment.

### `divideSpec`

VAL-ROUND: `a / b` divided directly into the rounding site `(mode, s)`.
   The operands are aligned by multiplying one coefficient by a power of ten,
   a checked `i128` product.

### `binarySpec`

FOLD-SCALED: one operation on the operands' coefficients at the declared
   scale `s`. Multiplication divides the product by `10^s`, division
   multiplies the numerator by `10^s` before dividing, each quotient by the
   declared rounding.

## [compare-exact-sum-ir.ts](compare-exact-sum-ir.ts)

One-shot comparison of typed source spans in ExactSum's two compiler dumps.

### `parseForms`

Read the pinned VIR printer's S-expressions, respecting quoted spans.
