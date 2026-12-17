import { Agg, Norn, T } from "@norn/authoring/v2"

export const sample = Norn.domain({ namespace: "sample", version: "1.0.0", scope: ["org", "environment"], access: "sample.reviewers" })

export const Scan = Norn.object(sample, {
  name: "Scan",
  markings: ["sample.restricted"],
  implements: ["core.Document"],
  properties: { graph: T.text({ maxBytes: 32768 }) },
})

export const Payment = Norn.object(sample, {
  name: "Payment",
  markings: ["sample.restricted"],
  implements: ["finance.CashContainer"],
  properties: {
    available: T.int({ lo: 0, hi: 10000000 }),
    allocated: T.int({ lo: 0, hi: 10000000 }),
  },
  invariants: { within_available: (row) => row.allocated <= row.available },
})

export const land = Norn.action(sample, {
  id: "land",
  produces: { scan: Scan },
  input: { graph: Scan.properties.graph },
  decide: (ctx) => ({ write: { scan: { graph: ctx.input.graph } } }),
})

export const allocate = Norn.action(sample, {
  id: "allocate",
  pins: { payment: Payment },
  input: { amount: Payment.properties.allocated },
  review: {
    subjectType: Scan,
    graphProperty: "graph",
    keys: { payment: "reference" },
    inputs: { amount: "amount_minor" },
  },
  decide: (ctx) => ({ write: { payment: { allocated: ctx.input.amount } } }),
})

export const reviewers = Norn.access(sample, { id: "reviewers", roles: ["reviewer"], reveal: { reviewer: ["sample.restricted"] } })

export const correct = Norn.action(sample, {
  id: "correct",
  pins: { scan: Scan },
  input: { graph: Scan.properties.graph },
  decide: (ctx) => ({ write: { scan: { graph: ctx.input.graph } } }),
})

export const paymentSummary = Norn.view(sample, {
  id: "payment_summary",
  from: Payment,
  select: { payments: Agg.count() },
})
