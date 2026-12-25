import { Norn, T, marking } from "@norn/authoring/v2"

export const sample = Norn.domain({ namespace: "sample", version: "1.0.0", scope: ["org", "environment"], access: "sample.people" })

export const Scan = Norn.object(sample, { name: "Scan", implements: ["sample.Scanned"], properties: { graph: T.text({ maxBytes: 32768 }) } })
export const Payment = Norn.object(sample, { name: "Payment", implements: ["sample.Paid"], properties: { allocated: marking("sample.second", T.int({ lo: 0, hi: 1000000 })) } })
export const Card = Norn.object(sample, { name: "Card", implements: ["sample.Carded"], properties: { label: T.text({ maxBytes: 32 }), cost: marking("sample.first", T.int({ lo: 0, hi: 1000000 })) } })

export const from_scan = Norn.action(sample, {
  id: "from_scan",
  pins: { payment: Payment },
  input: { amount: Payment.properties.allocated },
  review: { subjectType: Scan, graphProperty: "graph", keys: { payment: "reference" }, inputs: { amount: "amount_minor" } },
  decide: (ctx) => ({ write: { payment: { allocated: ctx.input.amount } } }),
})

export const people = Norn.access(sample, {
  id: "people",
  roles: ["reviewer", "holder", "clerk"],
  reveal: { reviewer: ["sample.first", "sample.second"], holder: ["sample.first"] },
})
