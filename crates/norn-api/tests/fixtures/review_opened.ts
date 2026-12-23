import { Norn, T, marking } from "@norn/authoring/v2"

export const sample = Norn.domain({ namespace: "sample", version: "1.0.0", scope: ["org", "environment"], access: "sample.reviewers" })

export const Scan = Norn.object(sample, { name: "Scan", implements: ["finance.CashContainer"], properties: { graph: marking("sample.restricted", T.text({ maxBytes: 32768 })) } })
export const Page = Norn.object(sample, { name: "Page", implements: ["finance.CashContainer"], properties: { graph: T.text({ maxBytes: 32768 }) } })
export const Held = Norn.object(sample, { name: "Held", implements: ["finance.CashContainer"], properties: { allocated: marking("sample.restricted", T.int({ lo: 0, hi: 1000 })) } })
export const Payment = Norn.object(sample, { name: "Payment", implements: ["finance.CashContainer"], properties: { allocated: T.int({ lo: 0, hi: 1000 }) } })

export const from_scan = Norn.action(sample, {
  id: "from_scan",
  pins: { payment: Held },
  input: { amount: Payment.properties.allocated },
  review: { subjectType: Scan, graphProperty: "graph", keys: { payment: "reference" }, inputs: { amount: "amount_minor" } },
  decide: (ctx) => ({ write: { payment: { allocated: ctx.input.amount } } }),
})

export const from_page = Norn.action(sample, {
  id: "from_page",
  pins: { payment: Payment },
  input: { amount: Payment.properties.allocated },
  review: { subjectType: Page, graphProperty: "graph", keys: { payment: "reference" }, inputs: { amount: "amount_minor" } },
  decide: (ctx) => ({ write: { payment: { allocated: ctx.input.amount } } }),
})

export const reviewers = Norn.access(sample, {
  id: "reviewers",
  roles: ["reviewer", "clerk"],
  reveal: { reviewer: ["sample.restricted"] },
})
