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

export type CoreUnOp = "not" | "neg" | "abs" | "is-some" | "len" | "trim"
export type CoreBinOp = "add" | "sub" | "mul" | "try-mul" | "nearest-quotients" | "min" | "max" | "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "and" | "or"
export type CoreScaledOp = "add" | "subtract" | "multiply" | "divide"
export type CoreComparison = "equal" | "not-equal" | "less" | "less-or-equal" | "greater" | "greater-or-equal"
export interface CoreTallyFilter { readonly field: string; readonly cmp: CoreComparison; readonly rhs: number }
export type CoreListQuery =
  | { readonly kind: "at"; readonly index: number }
  | { readonly kind: "has-key"; readonly key: number }
  | { readonly kind: "lookup"; readonly key: number; readonly select: ReadonlyArray<string> }
  | { readonly kind: "distinct-count"; readonly fields: ReadonlyArray<string> }

export type CoreTallyMeasure =
  | { readonly kind: "count" }
  | { readonly kind: "sum-compare"; readonly field?: string; readonly cmp: CoreComparison; readonly rhs: number }

type CoreLiteral =
  | { readonly kind: "bool"; readonly value: boolean }
  | { readonly kind: "int"; readonly value: number | `${bigint}` }
  | { readonly kind: "decimal" | "text" | "enum" | "date"; readonly value: string }
  | { readonly kind: "none"; readonly value?: never }

export interface CoreReadPath {
  readonly alias: "self"
  readonly hops?: ReadonlyArray<string>
  readonly property: string
}

export type CoreOp =
  | { readonly kind: "const"; readonly value: CoreLiteral }
  | { readonly kind: "read"; readonly path: CoreReadPath }
  | { readonly kind: "exists"; readonly path: CoreReadPath }
  | { readonly kind: "un"; readonly fun: CoreUnOp; readonly arg: number }
  | { readonly kind: "bin"; readonly fun: CoreBinOp; readonly lhs: number; readonly rhs: number }
  | { readonly kind: "div"; readonly num: number; readonly den: number; readonly rounding: CoreRounding; readonly scale: number }
  | { readonly kind: "scaled-binary"; readonly fun: CoreScaledOp; readonly lhs: number; readonly rhs: number; readonly scale: number; readonly rounding: CoreRounding }
  | { readonly kind: "date-add-months"; readonly date: number; readonly months: number; readonly mode: "clamp" | "reject" }
  | { readonly kind: "intervals-overlap"; readonly aStart: number; readonly aEnd: number; readonly bStart: number; readonly bEnd: number }
  | { readonly kind: "starts-with"; readonly text: number; readonly prefix: number }
  | { readonly kind: "take"; readonly text: number; readonly count: number }
  | { readonly kind: "tokens"; readonly text: number; readonly maxCount: number; readonly maxBytes: number }
  | { readonly kind: "days-between"; readonly from: number; readonly to: number }
  | { readonly kind: "seconds-between"; readonly from: number; readonly to: number }
  | { readonly kind: "add-days"; readonly date: number; readonly days: number }
  | { readonly kind: "add-seconds"; readonly instant: number; readonly seconds: number }
  | { readonly kind: "resolve-local-timestamp"; readonly local: number; readonly zone: number; readonly policy: number }
  | { readonly kind: "if"; readonly cond: number; readonly then: CoreBlock; readonly otherwise: CoreBlock }
  | { readonly kind: "list-query"; readonly list: number; readonly query: CoreListQuery }
  | { readonly kind: "agree-by"; readonly list: number; readonly fields: ReadonlyArray<string>; readonly elem: number; readonly step: CoreBlock }
  | { readonly kind: "fold"; readonly list: number; readonly init: number; readonly acc: number; readonly elem: number; readonly step: CoreBlock }
  | { readonly kind: "unwrap"; readonly value: number }
  | { readonly kind: "record"; readonly fields: Readonly<Record<string, number>> }
  | { readonly kind: "list"; readonly items: ReadonlyArray<number> }
  | { readonly kind: "list-concat"; readonly lhs: number; readonly rhs: number }
  | { readonly kind: "tally"; readonly list: number; readonly filter?: CoreTallyFilter; readonly measure: CoreTallyMeasure }
  | { readonly kind: "field"; readonly record: number; readonly field: string }
  | { readonly kind: "read-setting"; readonly key: string; readonly asOf?: number }

export interface CoreLet {
  readonly id: number
  readonly ty: CoreType
  readonly op: CoreOp
}

export interface CoreBlock {
  readonly lets: ReadonlyArray<CoreLet>
  readonly result: number
}

export interface CoreProgram {
  readonly params: readonly []
  readonly tables?: readonly []
  readonly body: CoreBlock
}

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
