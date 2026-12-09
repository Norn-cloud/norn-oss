import { type NornTransport, createNornClient, parseDecimal } from "@norn/authoring/client"
import { CashDrawer, CashShift, reconcileCount, CashCount, type ReconcileCountRefusal } from "./generated/norn.ts"

/** A blind count: the cashier submits what they counted and never sees the expected balance. */
export async function submitBlindCount(transport: NornTransport, shiftRaw: string, drawerRaw: string, counted: string): Promise<string> {
  const client = createNornClient(transport)
  const shift = CashShift.id.parse(shiftRaw)
  const drawer = CashDrawer.id.parse(drawerRaw)
  const count = CashCount.id.parse(globalThis.crypto.randomUUID())
  const amount = parseDecimal(counted)
  if (shift === null || drawer === null || count === null || amount === null) return "invalid input"
  const call = { ids: { shift, drawer, count }, input: { counted: amount } }
  const state = await client.check(reconcileCount, call)
  if (!state.canRun) return state.refusal.message
  const result = await state.submit(call, state.proof)
  return result.ok ? `recorded ${result.receiptHash}` : result.refusal.message
}

/** The shift's lifecycle status, once loaded. */
export function shiftStatus(transport: NornTransport, shiftRaw: string): string {
  const shift = CashShift.id.parse(shiftRaw)
  if (shift === null) return "invalid id"
  const view = createNornClient(transport).useNornObject(CashShift.decoder, shift)
  return view.status === "ready" ? view.row.status : view.status
}

/** What the cashier sees for each refusal `reconcile_count` may raise; the switch is exhaustive over the generated union. */
export function refusalNote(refusal: ReconcileCountRefusal): string {
  switch (refusal.code) {
    case "treasury.shift_not_counting":
      return "start the count first"
    case "treasury.variance_out_of_band":
      return `a ${refusal.payload.band} variance needs a supervisor`
  }
}
