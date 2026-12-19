import { E, marking, Norn, T } from "@norn/authoring/v2"

export const treasury = Norn.domain({
  namespace: "treasury",
  version: "3.0.0",
  scope: ["org", "environment"],
  access: "treasury.cash_office",
})

export const cashOffice = Norn.access(treasury, {
  id: "cash_office",
  roles: ["cashier"],
  reveal: { supervisor: ["treasury.blind_count"] },
})

export const Float = Norn.object(treasury, {
  name: "Float",
  implements: ["canon.Catalog"],
  unique: [["id"]],
  invariants: { balance_non_negative: drawer => E.ge(drawer.expected_balance, E.dec("0")) },
  properties: {
    id: T.text({ maxBytes: 36 }), code: T.text({ maxBytes: 36 }), label: T.text({ maxBytes: 36 }),
    expected_balance: marking("treasury.blind_count", T.decimal({ scale: 2, lo: "0", hi: "1000000.00" })), currency: T.enum(["EGP", "USD"]) },
})
export const openDrawer = Norn.action(treasury, {
  id: "open_drawer",
  produces: { drawer: Float },
  input: { id: Float.properties.id, currency: Float.properties.currency },
  decide: (ctx) => ({ write: { drawer: {
    id: ctx.input.id, code: ctx.input.id, label: ctx.input.id, expected_balance: E.dec("1000.00"), currency: ctx.input.currency } } }),
})
