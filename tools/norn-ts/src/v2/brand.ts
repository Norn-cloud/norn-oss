declare const rowCountBrand: unique symbol
export type RowCount<T extends string> = number & { readonly [rowCountBrand]: T }

declare const objectIdBrand: unique symbol
declare const currencyBrand: unique symbol
declare const decimalBrand: unique symbol
declare const dateBrand: unique symbol
declare const proofBrand: unique symbol
declare const claimBrand: unique symbol

export type ObjectId<T extends string> = string & { readonly [objectIdBrand]: T }

export type Currency<C extends string = string> = C & { readonly [currencyBrand]: C }

export type Decimal = { readonly [decimalBrand]: true }

export type CalendarDate = { readonly [dateBrand]: true }

export type Proof<Tag extends string> = { readonly [proofBrand]: Tag }

export type BindingMode = "consume" | "produce" | "pin"

export type ClaimHandle<Mode extends BindingMode, T extends string> = {
  readonly name: string
  readonly [claimBrand]: { readonly mode: Mode; readonly objectType: T }
}

export type DecimalString = `${number}`

export type IsoDate = `${number}-${number}-${number}`

type TypeInitial = "A" | "B" | "C" | "D" | "E" | "F" | "G" | "H" | "I" | "J" | "K" | "L" | "M" | "N" | "O" | "P" | "Q" | "R" | "S" | "T" | "U" | "V" | "W" | "X" | "Y" | "Z"

export type ObjectTypeName = `${string}.${TypeInitial}${string}`

export type QualifiedId = `${string}.${string}`

export type Rounding = "refuse" | "toward_zero" | "half_even" | "half_away_from_zero" | "floor"

export type Consumption = "unrestricted" | "affine" | "linear"

export function mint<Branded>(value: unknown): Branded {
  return value as Branded
}
