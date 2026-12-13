import type { Norn } from "@norn/authoring"
import type { CoreOp, RulePayloadV3 } from "../src/v2/core-wire.ts"
export type SameOps = AssertSame<CoreOp, Norn.CoreWireOp>
type AssertSame<A extends Norn.CoreWireOp, B extends CoreOp> = [A, B]
// @ts-expect-error Single-row input does not preserve absence versus explicit null.
export const presence: CoreOp = { kind: "exists", path: { alias: "self", property: "name" } }
export const decimal: CoreOp = { kind: "const", value: { kind: "decimal", value: "10.00" } }
// @ts-expect-error Decimal literals must remain exact at the wire boundary.
export const lossy: CoreOp = { kind: "const", value: { kind: "decimal", value: 10.01 } }
// @ts-expect-error An unknown literal cannot be embedded as a constant.
export const unknownLiteral: CoreOp = { kind: "const", value: { kind: "expression", value: "self.a" } }
export const add: CoreOp = { kind: "bin", fun: "add", lhs: 0, rhs: 1 }
// @ts-expect-error Unknown operations must fail before lowering.
export const invalid: CoreOp = { ...add, fun: "concat" }
// @ts-expect-error An invariant cannot depend on a caller-supplied parameter.
export const invalidParams: RulePayloadV3["params"] = { amount: { kind: "int", lo: 0, hi: 1 } }
