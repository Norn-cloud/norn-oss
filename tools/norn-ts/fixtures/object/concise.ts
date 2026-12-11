import { Norn } from "@norn/authoring"
import { Money, Quantity } from "@norn/units"
import { defineTrait } from "@norn/traits"
import { Schema } from "effect"

const A = Norn.marking("demo.a")
const B = Norn.marking("demo.b")
const Named = defineTrait("demo.Named", {
  version: "2.0.0", fields: { id: Norn.string() }, actions: ["approve"],
  laws: { named: { must: self => self.id !== "", because: "An item has an identifier" } },
})
const Org = Norn.object("demo.Org", { title: "Org",
  fields: {
    id: Norn.string(), balance: Quantity.semiAdditive(),
    share: Norn.decimal(3).ratio("balance", "balance"),
  } })
export const Item = Norn.object("demo.Item", {
  title: "Item", version: "2.1.0", label: { en: "Item", ar: "عنصر" }, implements: [Named],
  fields: {
    id: Norn.string(), currency: Norn.string(), amount: Money.marked(B).additive().default(0).marked(A).optional().marked(B),
    state: Schema.Literals(["open", "closed"]), org: Norn.refTo(Org),
  },
  states: { property: "state", initial: ["open"], terminal: ["closed"], transitions: [{ id: "approve", from: ["open"], to: "closed" }] },
  laws: { named: Named.laws.named },
  actions: {
    approve: Norn.transition({ title: "Approve", lifecycle: "state", transition: "approve" }),
    register: Norn.create({ input: Norn.pick(Org, ["id"]) }),
    rename: Norn.update({ input: Norn.pick(Org, ["id"]) }),
  },
  security: { allow: [{ ruleId: "approve", actions: ["demo.item.approve", "norn.read"], scope: { dimensions: ["org", "environment"] } }] },
})
const Pack = Norn.pack({ id: "demo.bundle", title: "Bundle", version: "3.0.0", artifacts: [Org, Item] })
const Approvals = Norn.pack({ id: "demo.approvals", title: "Approvals", version: "1.0.0", artifacts: [Item.actions.approve] })
const Catalog = Norn.labels({
  id: "demo.labels", title: "Labels", version: "2.1.0", requiredLocales: ["en", "ar"],
  laws: { "demo.Item.named": { label: { en: "Named", ar: "مسمى" } } },
  rules: { "demo.rule": { label: { en: "Rule", ar: "قاعدة" } } },
})
