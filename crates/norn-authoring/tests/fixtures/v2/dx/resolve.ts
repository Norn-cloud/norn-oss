import { E, Norn, T } from "@norn/authoring/v2"

export const ledger = Norn.domain({ namespace: "ledger", version: "1.0.0", scope: ["org", "environment"], access: "ledger.desk", timezone: "UTC" })

const label = T.option(T.text({ maxBytes: 80 }))
const amount = T.option(T.decimal({ scale: 2, lo: "0.00", hi: "100000.00" }))

export const Payment = Norn.object(ledger, {
  name: "Payment",
  implements: ["core.Process"],
  properties: {
    stripe_name: label,
    odoo_name: label,
    postgres_name: T.text({ maxBytes: 60 }),
    bank_amount: amount,
    odoo_amount: amount,
    postgres_amount: amount,
    settled: T.bool(),
    name: label,
    name_source: T.option(T.enum(["stripe", "odoo", "postgres"])),
    name_reason: T.option(T.text({ maxBytes: 80 })),
    paid: amount,
    paid_source: T.option(T.text({ maxBytes: 16 })),
    paid_outcome: T.enum(["settled", "review"]),
    paid_reason: T.option(T.text({ maxBytes: 80 })),
    disputed: T.bool(),
  },
})

export const NeedsReview = Norn.refusal(ledger, { code: "needs_review" })

export const record = Norn.action(ledger, {
  id: "record",
  produces: { payment: Payment },
  decide: ({ input }) => ({
    write: {
      payment: {
        stripe_name: input.stripe_name,
        odoo_name: input.odoo_name,
        postgres_name: input.postgres_name,
        bank_amount: input.bank_amount,
        odoo_amount: input.odoo_amount,
        postgres_amount: input.postgres_amount,
        settled: input.settled,
        paid_outcome: "review",
        disputed: false,
      },
    },
  }),
})

export const nameParty = Norn.action(ledger, {
  id: "name_party",
  pins: { payment: Payment },
  refusal: [NeedsReview],
  decide: ({ payment }) => {
    const legalName = Norn.resolve({ stripe: payment.stripe_name, odoo: payment.odoo_name, postgres: payment.postgres_name })
      .prefer("stripe").fallback("odoo").fallback("postgres")
      .onConflict("review")
    return {
      refuse: [Norn.refuseIf(legalName.outcome === "review", NeedsReview)],
      write: { payment: { name: legalName.value, name_source: legalName.source, name_reason: legalName.reason } },
    }
  },
})

export const settlePaid = Norn.action(ledger, {
  id: "settle_paid",
  pins: { payment: Payment },
  decide: ({ payment }) => {
    const paidAmount = Norn.resolve({ bank: payment.bank_amount, odoo: payment.odoo_amount, postgres: payment.postgres_amount })
      .when("bank", () => payment.settled === true, "bank")
      .when(["odoo", "postgres"], (v) => E.abs(v.odoo - v.postgres) > E.dec("50.00"), Norn.review("amounts_differ"))
      .prefer("odoo").fallback("postgres").fallback("bank")
      .onConflict("preferHighest", "differences up to 50 are rounding")
    return {
      write: {
        payment: {
          paid: paidAmount.value,
          paid_source: paidAmount.source,
          paid_outcome: paidAmount.outcome,
          paid_reason: paidAmount.reason,
          disputed: paidAmount.disagreed,
        },
      },
    }
  },
})

export const nameStrictly = Norn.action(ledger, {
  id: "name_strictly",
  pins: { payment: Payment },
  decide: ({ payment }) => {
    const strict = Norn.resolve({ stripe: payment.stripe_name, odoo: payment.odoo_name })
      .prefer("stripe").fallback("odoo")
      .onMissing("review")
      .onConflict("preferHighest", "stripe holds the verified legal name")
    return { write: { payment: { name: strict.value } } }
  },
})

export const desk = Norn.access(ledger, { id: "desk", roles: ["clerk"] })
