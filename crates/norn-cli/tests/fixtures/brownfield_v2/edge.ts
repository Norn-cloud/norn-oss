// Drafted by norn source introspect --v2 from sampled rows. Review every proposal.

import { Agg, E, Norn, T } from "@norn/authoring/v2"

export const domain = Norn.domain({ namespace: "shop", version: "1.0.0", scope: ["org", "environment"], access: "shop.operator" })

export const Class = Norn.object(domain, {
  name: "Class",
  implements: ["shop.SourceRecord"],
  properties: {
    id: T.text({ maxBytes: 256 }),
    name: T.text({ maxBytes: 256 }),
  },
  unique: [["id"]],
})

export const T2 = Norn.object(domain, {
  name: "T2",
  implements: ["shop.SourceRecord"],
  properties: {
    id: T.text({ maxBytes: 256 }),
    default_col: T.enum(["x", "y"]),
    return_col: T.int({ lo: -9007199254740991, hi: 9007199254740991 }),
    gross: T.decimal({ scale: 2, lo: "-999999999999999.99", hi: "999999999999999.99" }),
    discount: T.decimal({ scale: 2, lo: "-999999999999999.99", hi: "999999999999999.99" }),
    net: T.decimal({ scale: 2, lo: "-999999999999999.99", hi: "999999999999999.99" }),
    nid: T.protected("shop.pii", T.text({ maxBytes: 256 })),
    card: T.protected("shop.pii", T.text({ maxBytes: 256 })),
    acct: T.protected("shop.pii", T.text({ maxBytes: 256 })),
    host: T.text({ maxBytes: 256 }),
    seen: T.text({ maxBytes: 256 }),
    at: T.text({ maxBytes: 256 }),
  },
  links: { class_ref: T.link("shop.Class", "one") },
  unique: [["id"]],
})

export const t2ReturnColNonNegative = Norn.law(domain, { id: "t2_return_col_non_negative", on: T2, invariant: (row) => row.return_col >= E.int(0) })

export const t2GrossNonNegative = Norn.law(domain, { id: "t2_gross_non_negative", on: T2, invariant: (row) => row.gross >= E.dec("0") })

export const t2DiscountNonNegative = Norn.law(domain, { id: "t2_discount_non_negative", on: T2, invariant: (row) => row.discount >= E.dec("0") })

export const t2NetNonNegative = Norn.law(domain, { id: "t2_net_non_negative", on: T2, invariant: (row) => row.net >= E.dec("0") })

export const t2NetBalances = Norn.law(domain, { id: "t2_net_balances", on: T2, invariant: (row) => row.net === row.gross - row.discount })

export const classSummary = Norn.view(domain, { id: "class_summary", from: Class, select: { rows: Agg.count() }, limit: { default: 50, max: 500 } })

export const t2Summary = Norn.view(domain, { id: "t2_summary", from: T2, select: { rows: Agg.count(), sum_return_col: Agg.sum("return_col") }, limit: { default: 50, max: 500 } })

export const operatorAccess = Norn.access(domain, { id: "operator", roles: ["operator", "auditor"], reveal: { auditor: ["shop.pii"] } })
