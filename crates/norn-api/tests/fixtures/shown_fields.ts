import { Norn, T, marking } from "@norn/authoring/v2"

export const sample = Norn.domain({ namespace: "sample", version: "1.0.0", scope: ["org", "environment"], access: "sample.people" })

export const Card = Norn.object(sample, {
  name: "Card",
  implements: ["finance.CashContainer"],
  properties: {
    amount: T.int({ lo: 0, hi: 1000 }),
    note: T.int({ lo: 0, hi: 1000 }),
    cost: marking("sample.restricted", T.int({ lo: 0, hi: 1000 })),
  },
})

export const settle = Norn.action(sample, {
  id: "settle",
  pins: { card: Card },
  input: { amount: Card.properties.amount },
  decide: (ctx) => ({ write: { card: { amount: ctx.input.amount, cost: 0 } } }),
})

export const people = Norn.access(sample, {
  id: "people",
  roles: ["reviewer", "clerk"],
  reveal: { reviewer: ["sample.restricted"] },
})
