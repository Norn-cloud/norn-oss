import { Norn, T } from "@norn/authoring/v2"

export const sample = Norn.domain({ namespace: "sample", version: "1.0.0", scope: ["org", "environment"], access: "sample.reviewers" })

export const Scan = Norn.object(sample, {
  name: "Scan",
  implements: ["core.Document"],
  properties: { graph: T.text({ maxBytes: 32768 }), note: T.int({ lo: 0, hi: 9 }) },
})

export const Tariff = Norn.object(sample, {
  name: "Tariff",
  implements: ["core.Document"],
  properties: { fee: T.int({ lo: 0, hi: 9 }), hold: T.int({ lo: 0, hi: 9 }), note: T.int({ lo: 0, hi: 9 }) },
})

export const Payment = Norn.object(sample, {
  name: "Payment",
  implements: ["finance.CashContainer"],
  properties: {
    allocated: T.int({ lo: 0, hi: 10000000 }),
    fee: T.int({ lo: 0, hi: 9 }),
    hold: T.int({ lo: 0, hi: 9 }),
    note: T.int({ lo: 0, hi: 9 }),
  },
  links: { tariff: T.link(Tariff, "one") },
})

export const Held = Norn.refusal(sample, { code: "held", status: "precondition" })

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
  refusal: [Held],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.payment.hold > 5, Held), Norn.refuseIf(ctx.payment.tariff.hold > 5, Held)],
    write: { payment: { allocated: ctx.input.amount, fee: ctx.payment.tariff.fee } },
  }),
})

export const reviewers = Norn.access(sample, { id: "reviewers", roles: ["reviewer"] })
