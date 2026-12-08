/**
 * Nominal brands and operation-scoped witnesses. They are author and agent guardrails checked
 * by `tsc`, the Norn v2 compiler cast ban and the Oxlint anti-forgery preset; Cedar and the
 * Ring 0 kernel stay the runtime authority. No brand has a public constructor: values come
 * only from the SDK calls that check them.
 */
declare const objectIdBrand: unique symbol
declare const currencyBrand: unique symbol
declare const decimalBrand: unique symbol
declare const dateBrand: unique symbol
declare const proofBrand: unique symbol
declare const claimBrand: unique symbol

/** The id of one object of qualified type `T` (`"inventory.Lot"`). */
export type ObjectId<T extends string> = string & { readonly [objectIdBrand]: T }

/** An ISO 4217 code known to be currency `C`. */
export type Currency<C extends string = string> = C & { readonly [currencyBrand]: C }

/** An exact decimal value; never a binary float. */
export type Decimal = { readonly [decimalBrand]: true }

/** A calendar date with no time and no zone. */
export type CalendarDate = { readonly [dateBrand]: true }

/** A witness that the check named `Tag` passed for one operation. */
export type Proof<Tag extends string> = { readonly [proofBrand]: Tag }

/** How an action uses a bound resource (`norn_ir::v2::claims::BindingMode`). */
export type BindingMode = "consume" | "produce" | "pin"

/** A typed handle on one durable claim an action consumes, produces or pins. */
export type ClaimHandle<Mode extends BindingMode, T extends string> = {
  readonly name: string
  readonly [claimBrand]: { readonly mode: Mode; readonly objectType: T }
}

/** Exact decimal source text (`"12.50"`); the compiler refuses anything inexact. */
export type DecimalString = `${number}`

/** A `YYYY-MM-DD` calendar date. */
export type IsoDate = `${number}-${number}-${number}`

/** `namespace.Type`, for example `"inventory.Lot"`. */
export type ObjectTypeName = `${string}.${Capitalize<string>}`

/** A dotted snake_case id with at least one dot, for example `"lending.late_fee"`. */
export type QualifiedId = `${string}.${string}`

/** Rounding modes (`norn_ir::Rounding`). */
export type Rounding = "refuse" | "toward_zero" | "half_even" | "half_away_from_zero" | "floor"

/** SDK-internal: the single place a checked value receives its nominal type. */
export function mint<Branded>(value: unknown): Branded {
  return value as Branded
}
