import type { Norn } from "@norn/authoring"
import type { CoreOp, RulePayloadV3 } from "../src/v2/core-wire.ts"
import type { CoreWireOp } from "../src/builder/core-program.ts"
export type SameOps = AssertSame<CoreOp, Norn.CoreWireOp>
type AssertSame<A extends Norn.CoreWireOp, B extends CoreOp> = [A, B]
export const accepted: ReadonlyArray<CoreOp> = [
  { kind: "exists", path: { alias: "self", property: "name" } },
  { kind: "const", value: { kind: "decimal", value: "10.00" } },
  { kind: "bin", fun: "add", lhs: 0, rhs: 1 },
  { kind: "list-concat", lhs: 0, rhs: 1 },
  { kind: "days-between", from: 0, to: 1 },
  { kind: "seconds-between", from: 0, to: 1 },
  { kind: "tokens", text: 0, maxCount: 0, maxBytes: 256 },
  { kind: "tokens", text: 0, maxCount: 256, maxBytes: 0 },
  { kind: "scaled-binary", fun: "add", lhs: 0, rhs: 1, scale: 2, rounding: "refuse" },
  { kind: "scaled-binary", fun: "subtract", lhs: 0, rhs: 1, scale: 2, rounding: "toward_zero" },
  { kind: "scaled-binary", fun: "multiply", lhs: 0, rhs: 1, scale: 4, rounding: "half_even" },
  { kind: "scaled-binary", fun: "divide", lhs: 0, rhs: 1, scale: 2, rounding: "half_away_from_zero" },
  { kind: "scaled-binary", fun: "divide", lhs: 0, rhs: 1, scale: 0, rounding: "floor" },
  { kind: "tally", list: 0, measure: { kind: "count" } },
  { kind: "tally", list: 0, filter: { field: "amount", cmp: "greater", rhs: 1 }, measure: { kind: "count" } },
  { kind: "tally", list: 0, measure: { kind: "sum-compare", field: "amount", cmp: "equal", rhs: 1 } },
  { kind: "tally", list: 0, filter: { field: "sku", cmp: "not-equal", rhs: 2 }, measure: { kind: "sum-compare", cmp: "less-or-equal", rhs: 1 } },
  { kind: "tally", list: 0, measure: { kind: "sum-compare", cmp: "less", rhs: 1 } },
  { kind: "tally", list: 0, measure: { kind: "sum-compare", cmp: "greater-or-equal", rhs: 1 } },
]
export const builderAccepted: ReadonlyArray<CoreWireOp> = [...accepted, { kind: "param", param: 0 }, { kind: "read", path: { alias: "input", property: "a" } }]
// @ts-expect-error The builder wire shares invariant tally measures, so comparisons stay spelled out.
export const badBuilderTally: CoreWireOp = { kind: "tally", list: 0, measure: { kind: "sum-compare", cmp: "eq", rhs: 1 } }
type Rejects<T extends ReadonlyArray<unknown>> = { [K in keyof T]: T[K] extends CoreOp ? false : true }
export const rejected: Rejects<[
  foreignAlias: { kind: "exists"; path: { alias: "other"; property: "name" } },
  lossyDecimal: { kind: "const"; value: { kind: "decimal"; value: 10.01 } },
  unknownLiteral: { kind: "const"; value: { kind: "expression"; value: "self.a" } },
  unknownBinOp: { kind: "bin"; fun: "concat"; lhs: 0; rhs: 1 },
  kebabRounding: { kind: "scaled-binary"; fun: "divide"; lhs: 0; rhs: 1; scale: 2; rounding: "half-even" },
  shortScaledOp: { kind: "scaled-binary"; fun: "sub"; lhs: 0; rhs: 1; scale: 2; rounding: "floor" },
  secondsMissingTo: { kind: "seconds-between"; from: 0 },
  secondsTextFrom: { kind: "seconds-between"; from: "0"; to: 1 },
  shortTallyCmp: { kind: "tally"; list: 0; measure: { kind: "sum-compare"; cmp: "eq"; rhs: 1 } },
  sumMissingRhs: { kind: "tally"; list: 0; measure: { kind: "sum-compare"; field: "amount"; cmp: "equal" } },
  filterMissingField: { kind: "tally"; list: 0; filter: { cmp: "greater"; rhs: 1 }; measure: { kind: "count" } },
  bareSumMeasure: { kind: "tally"; list: 0; measure: { kind: "sum" } },
  textTallyList: { kind: "tally"; list: "0"; measure: { kind: "count" } },
  tokensMissingMaxBytes: { kind: "tokens"; text: 0; maxCount: 8 },
  tokensSnakeCaps: { kind: "tokens"; text: 0; max_count: 8; max_bytes: 16 },
  tokensTextOperandName: { kind: "tokens"; value: 0; maxCount: 8; maxBytes: 16 },
  tokensTextCap: { kind: "tokens"; text: 0; maxCount: "8"; maxBytes: 16 },
]> = [true, true, true, true, true, true, true, true, true, true, true, true, true, true, true, true, true]
export const rejectsIsNotVacuous: Rejects<[count: { kind: "tally"; list: 0; measure: { kind: "count" } }]> = [false]
// @ts-expect-error Count carries no comparison; compare its Int result with an ordinary bin op.
export const badTallyCount: CoreOp = { kind: "tally", list: 0, measure: { kind: "count", cmp: "greater", rhs: 1 } }
// @ts-expect-error Tokens splits on fixed ASCII alphanumeric runs; it takes no mode.
export const badTokensMode: CoreOp = { kind: "tokens", text: 0, maxCount: 8, maxBytes: 16, mode: "words" }
// @ts-expect-error An invariant cannot depend on a caller-supplied parameter.
export const invalidParams: RulePayloadV3["params"] = { amount: { kind: "int", lo: 0, hi: 1 } }
