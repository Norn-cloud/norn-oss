import { Norn } from "@norn/authoring"
import { Schema } from "effect"

const Key = Schema.Struct({ id: Schema.String })
const Org = Norn.type({ name: "demo.Org", title: "Org", version: "3.0.0", properties: Schema.Struct({
  id: Schema.String, balance: Norn.ref("core.quantity", { additivity: { kind: "semi_additive" } }),
  share: Norn.decimal(3, { additivity: { kind: "ratio", numerator: "balance", denominator: "balance" } }),
}) })
const Item = Norn.type({
  name: "demo.Item", title: "Item", version: "2.1.0", label: { en: "Item", ar: "عنصر" },
  properties: Schema.Struct({
    id: Schema.String, currency: Schema.String,
    amount: Schema.NullOr(Norn.decimal(2, { currency: "currency", additivity: { kind: "additive" } })),
    state: Schema.Literals(["open", "closed"]),
  }),
  defaults: { amount: 0 }, propertyMarkings: { amount: ["demo.a", "demo.b"] },
  links: [{ id: "org", target: Org, cardinality: { to: "one", from: "many", required: true } }],
  lifecycles: [{ property: "state", initial: ["open"], terminal: ["closed"], transitions: [{ id: "approve", from: ["open"], to: "closed" }] }],
})
const Named = Norn.law("named", { on: Item, sourcePath: "demo.Named@2.0.0/laws/named", must: self => self.id !== "", because: "An item has an identifier" })
const Approve = Norn.action({
  id: "demo.item.approve", title: "Approve", version: "2.1.0", input: Key, output: Key,
  access: { artifactId: "demo.item.access.policy", version: "2.1.0" },
  effect: { kind: "fire_transition", type: Item, objectIdField: "id", lifecycle: "state", transition: "approve" },
})
const Register = Norn.action({
  id: "demo.item.register", title: "register", version: "2.1.0", input: Key, output: Key,
  access: { artifactId: "demo.item.access.policy", version: "2.1.0" },
  effect: { kind: "upsert_input_object", type: Item, objectIdField: "id", writeMode: { kind: "create_only" } },
})
const Rename = Norn.action({
  id: "demo.item.rename", title: "rename", version: "2.1.0", input: Key, output: Key,
  access: { artifactId: "demo.item.access.policy", version: "2.1.0" },
  effect: { kind: "upsert_input_object", type: Item, objectIdField: "id", writeMode: { kind: "update_only" } },
})
const Policy = Norn.access({
  id: "demo.item.access", title: "demo.Item access", version: "2.1.0",
  rules: [{ ruleId: "approve", resourceType: Item, actions: [Approve, "norn.read"], scope: { dimensions: ["org", "environment"] } }],
})
const Pack = Norn.pack({ id: "demo.bundle", title: "Bundle", version: "3.0.0", artifacts: [Org, Item, Named, Approve, Register, Rename, Policy] })
const Approvals = Norn.pack({ id: "demo.approvals", title: "Approvals", version: "1.0.0", artifacts: [Approve] })
const Catalog = Norn.labels({
  id: "demo.labels", title: "Labels", version: "2.1.0", requiredLocales: ["en", "ar"],
  laws: { "demo.Item.named": { label: { en: "Named", ar: "مسمى" } } },
  rules: { "demo.rule": { label: { en: "Rule", ar: "قاعدة" } } },
})
