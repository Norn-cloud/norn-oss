/**
 * The self-only, parameter-free subset of RuleIR v3 used for classified
 * entity invariants and lifecycle guards.
 */
export type CoreRounding = "refuse" | "toward_zero" | "half_even" | "half_away_from_zero" | "floor"

export type CoreType =
  | { readonly kind: "bool" }
  | { readonly kind: "int"; readonly lo: number | `${bigint}`; readonly hi: number | `${bigint}` }
  | { readonly kind: "decimal"; readonly scale: number; readonly lo: string; readonly hi: string; readonly rounding?: CoreRounding }
  | { readonly kind: "quantity"; readonly amount: { readonly scale: number; readonly lo: string; readonly hi: string; readonly rounding?: CoreRounding }; readonly unit: { readonly system: "ucum" | "qudt"; readonly code: string } }
  | { readonly kind: "currency" }
  | { readonly kind: "text"; readonly maxBytes: number }
  | { readonly kind: "enum"; readonly values: ReadonlyArray<string> }
  | { readonly kind: "instant" }
  | { readonly kind: "date" }
  | { readonly kind: "duration" }
  | { readonly kind: "option"; readonly inner: CoreType }
  | { readonly kind: "list"; readonly elem: CoreType; readonly maxLen: number }
  | { readonly kind: "record"; readonly members: Readonly<Record<string, CoreType>> }
  | { readonly kind: "json-ext" }

export type CoreUnOp = "not" | "neg" | "abs" | "is-some" | "len"
/** `add` is typed arithmetic for numbers and bounded UTF-8 concatenation for text. */
export type CoreBinOp = "add" | "sub" | "mul" | "min" | "max" | "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "and" | "or"

type CoreLiteral =
  | { readonly kind: "bool"; readonly value: boolean }
  | { readonly kind: "int"; readonly value: number | `${bigint}` }
  | { readonly kind: "decimal" | "text" | "enum" | "date"; readonly value: string }
  | { readonly kind: "none"; readonly value?: never }

export type CoreOp =
  | { readonly kind: "const"; readonly value: CoreLiteral }
  | { readonly kind: "read"; readonly path: { readonly alias: "self"; readonly hops?: readonly []; readonly property: string } }
  | { readonly kind: "un"; readonly fun: CoreUnOp; readonly arg: number }
  | { readonly kind: "bin"; readonly fun: CoreBinOp; readonly lhs: number; readonly rhs: number }
  | { readonly kind: "div"; readonly num: number; readonly den: number; readonly rounding: CoreRounding; readonly scale: number }
  | { readonly kind: "if"; readonly cond: number; readonly then: CoreBlock; readonly otherwise: CoreBlock }
  | { readonly kind: "unwrap"; readonly value: number }
  | { readonly kind: "record"; readonly fields: Readonly<Record<string, number>> }
  | { readonly kind: "list"; readonly items: ReadonlyArray<number> }
  | { readonly kind: "field"; readonly record: number; readonly field: string }

export interface CoreLet {
  readonly id: number
  readonly ty: CoreType
  readonly op: CoreOp
}

export interface CoreBlock {
  readonly lets: ReadonlyArray<CoreLet>
  readonly result: number
}

/** A CoreProgram with no parameters, table dispatch, linked reads, or settings. */
export interface CoreProgram {
  readonly params: readonly []
  readonly tables?: readonly []
  readonly body: CoreBlock
}

/** Typed invariant contract embedded in an EntityIR v2 interface or object. */
export interface RulePayloadV3 {
  readonly ruleId: string
  readonly ruleVersion: "3"
  readonly params: Readonly<Record<string, never>>
  readonly output: { readonly kind: "bool" }
  readonly slice: readonly [{ readonly name: "self"; readonly objectType: string; readonly key: "triggerObject" }]
  readonly program: CoreProgram
  readonly bound?: never
  readonly onUnknown?: "refuse" | "require_approval"
}
