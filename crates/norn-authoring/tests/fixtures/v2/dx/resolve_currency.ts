import { E, Norn, T } from "@norn/authoring/v2"

export const quotes = Norn.domain({ namespace: "quotes", version: "1.0.0", scope: ["org", "environment"], access: "quotes.desk", timezone: "UTC" })

const bankTotal = T.option(T.decimal({ scale: 2, lo: "0.00", hi: "1000.00", currencySource: { property: "bank_currency" } }))
const erpTotal = T.option(T.decimal({ scale: 2, lo: "0.00", hi: "1000.00", currencySource: { property: "erp_currency" } }))
const settledTotal = T.option(T.decimal({ scale: 2, lo: "0.00", hi: "1000.00" }))
const reason = T.option(T.text({ maxBytes: 40 }))

export const Quote = Norn.object(quotes, {
  name: "Quote",
  implements: ["core.Process"],
  properties: {
    bank_currency: T.currency(),
    erp_currency: T.currency(),
    bank_total: bankTotal,
    erp_total: erpTotal,
    erp_net: erpTotal,
    total: settledTotal,
    total_reason: reason,
    disputed: T.bool(),
    net: settledTotal,
    net_reason: reason,
  },
})

export const record = Norn.action(quotes, {
  id: "record",
  produces: { quote: Quote },
  decide: ({ input }) => ({
    write: {
      quote: {
        bank_currency: input.bank_currency,
        erp_currency: input.erp_currency,
        bank_total: input.bank_total,
        erp_total: input.erp_total,
        erp_net: input.erp_net,
        disputed: false,
      },
    },
  }),
})

export const settle = Norn.action(quotes, {
  id: "settle",
  pins: { quote: Quote },
  decide: ({ quote }) => {
    const total = Norn.resolve({ bank: quote.bank_total, erp: quote.erp_total })
      .when("bank", (v) => v.bank > E.dec("0.00"), "bank")
      .prefer("bank").fallback("erp")
      .onConflict("preferHighest", "the bank is final")
    const net = Norn.resolve({ total: quote.erp_total, net: quote.erp_net })
      .prefer("net").fallback("total")
      .onConflict("review")
    return {
      write: {
        quote: {
          total: total.value,
          total_reason: total.reason,
          disputed: total.disagreed,
          net: net.value,
          net_reason: net.reason,
        },
      },
    }
  },
})

export const desk = Norn.access(quotes, { id: "desk", roles: ["clerk"] })
