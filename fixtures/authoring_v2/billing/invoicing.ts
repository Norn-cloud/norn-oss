import { E, Norn, T } from "@norn/authoring/v2"
import { OnHold, Overdrawn, billing } from "./billing"
import { Account, Invoice } from "./catalog.ts"

export const settle = Norn.action(billing, {
  id: "settle",
  pins: { invoice: Invoice },
  refusal: [OnHold],
  ownedRows: { invoice: { lines: "lines" } },
  decide: ({ invoice }) => ({
    refuse: [Norn.refuseIf(invoice.note === "hold", OnHold), Norn.refuseIf(invoice.total === 0, OnHold)],
    write: { invoice: { total: E.sub(invoice.total, E.orElse(invoice.discount, 0)), discount: null } },
  }),
})

export const move = Norn.action(billing, {
  id: "move",
  pins: { from: Account, to: Account },
  input: { amount: T.int({ lo: 1, hi: 1000 }) },
  refusal: [Overdrawn],
  decide: ({ input, from, to }) => ({
    refuse: [Norn.refuseIf(input.amount > from.balance, Overdrawn), Norn.refuseIf(from.balance === 0, Overdrawn)],
    write: { from: { balance: from.balance - input.amount }, to: { balance: to.balance + input.amount } },
  }),
})
