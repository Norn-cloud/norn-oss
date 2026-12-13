import { E, Norn, type ObjectId, type Proof as Witnessed, T } from "@norn/authoring/v2"

type LotRow = { readonly lot: ObjectId<"inventory.Lot"> }

export const lot = "L1" as ObjectId<"inventory.Lot">
export const proof = {} as unknown as Witnessed<"run:inventory.close_lot">
export const row = { lot: "L1" } as LotRow
export const loose: any = 1
// @ts-expect-error forged on purpose
export const label = "x" as const

export const flag = Norn.rule({
  id: "inventory.flag",
  params: { qty: T.int({ lo: 0, hi: 10 }) },
  output: T.bool(),
  body: E.gt(E.param<number>("qty"), 5),
})
