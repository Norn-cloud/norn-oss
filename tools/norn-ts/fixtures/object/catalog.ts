import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const Markings = Norn.markings({
  id: "demo.markings.entity", title: "Classifications", version: "1.0.0",
  markings: [
    { id: "demo.a", label: "Contact", severity: "high", category: "pii.contact", mask: { kind: "redacted" } },
    { id: "demo.b", label: "Identity", severity: "high", category: "pii.identity", mask: { kind: "redacted" } },
  ],
})
const Rule = Norn.decision({
  id: "demo.rule", title: "Review", version: "1.0.0", contract: "decide", scopeRequired: ["orgId", "environmentId"],
  input: Schema.Struct({ slice: Schema.Struct({}), event: Schema.Struct({ kind: Schema.String }) }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({ op: Schema.Literal("delete"), objectType: Schema.Literal("demo.Org"), key: Schema.String })),
    commands: Schema.Array(Schema.Struct({ actionId: Schema.String })), timers: Schema.Array(Schema.Struct({ id: Schema.String })),
  }),
}, () => ({ facts: [], commands: [], timers: [] }))

const Id = { en: "Identifier", ar: "المعرّف" }
const Labels = Norn.labels({
  id: "demo.members", title: "Member labels", version: "1.0.0",
  types: {
    "demo.Org": { label: { en: "Organization", ar: "المنظمة" }, properties: { id: Id, balance: { en: "Balance", ar: "الرصيد" }, share: { en: "Share", ar: "الحصة" } } },
    "demo.Item": {
      properties: { id: Id, currency: { en: "Currency", ar: "العملة" }, amount: { en: "Amount", ar: "المبلغ" }, state: { en: "State", ar: "الحالة" } },
      values: { state: { open: { en: "Open", ar: "مفتوح" }, closed: { en: "Closed", ar: "مغلق" } } },
    },
  },
  actions: {
    "demo.item.approve": { label: { en: "Approve", ar: "اعتماد" } },
    "demo.item.register": { label: { en: "Register", ar: "تسجيل" } },
    "demo.item.rename": { label: { en: "Rename", ar: "إعادة تسمية" } },
  },
})
