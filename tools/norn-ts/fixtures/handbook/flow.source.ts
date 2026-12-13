import { Data, Effect } from "effect"
import { Norn } from "@norn/authoring"

export class ChargeDeclined extends Data.TaggedError("ChargeDeclined")<{ readonly reason: string }> {}

export const loadOrder = Norn.fn<
  { readonly orderId: string },
  { readonly id: string; readonly totalMinor: number }
>({ id: "billing.load_order", version: "1.0.0" })

export const capturePayment = Norn.fn<
  { readonly orderId: string; readonly totalMinor: number },
  { readonly receiptId: string },
  ChargeDeclined
>({ id: "billing.capture_payment", version: "1.0.0" })

export default Norn.flow(
  { id: "billing.capture_flow", version: "1.0.0" },
  Effect.gen(function* () {
    const order = yield* Norn.perform("load", loadOrder, { orderId: "ord-1" })
    const payment = yield* Norn.perform("capture", capturePayment, {
      orderId: order.id,
      totalMinor: order.totalMinor,
    })
    return { orderId: order.id, receiptId: payment.receiptId }
  }),
)
