import { Norn, T } from "@norn/authoring/v2"

const sales = Norn.domain({
  namespace: "sales",
  version: "1.0.0",
  scope: ["org"],
  access: "sales.desk",
})

const desk = Norn.access(sales, {
  id: "desk",
  roles: ["operator"],
})

const Invoice = Norn.object(sales, {
  name: "Invoice",
  implements: ["core.Process"],
  properties: {
    total: T.int({ lo: 0, hi: 1_000_000 }),
  },
})

const overLimit = Norn.refusal(sales, {
  code: "over_limit",
  status: "precondition",
})

const baseLexicon = Norn.lexicon(sales, {
  id: "refusal_labels",
  title: "Sales Refusal Labels",
  layer: "base",
  requiredLocales: ["en", "ar-EG"],
  entries: [
    {
      target: { kind: "refusal", code: "sales.over_limit" },
      label: { en: "Approval limit exceeded", "ar-EG": "تم تجاوز حد الموافقة" },
      description: { en: "Ask a manager to approve this request." },
    },
  ],
})

const tenantOverlay = Norn.lexicon({
  id: "tenant.refusals",
  version: "0.2.0",
  layer: "tenant",
  entries: [
    {
      target: { kind: "refusal", code: "sales.over_limit" },
      label: { "ar-EG": "تجاوزت الحد المسموح" },
    },
  ],
})
