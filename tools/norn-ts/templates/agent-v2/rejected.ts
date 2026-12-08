import type { ActionHookState, ObjectId } from "@norn/authoring/v2"

declare const closeLot: ActionHookState<{ readonly lot: ObjectId<"inventory.Lot"> }, { readonly receipt: string }, "inventory.close_lot">

export async function close(lot: ObjectId<"inventory.Lot">): Promise<void> {
  if (!closeLot.canRun) return
  await closeLot.submit({ lot }, closeLot.proof)
  // @ts-expect-error a plain string is not an ObjectId<"inventory.Lot">; ids come from reads and SDK calls
  await closeLot.submit({ lot: "L1" }, closeLot.proof)
}
