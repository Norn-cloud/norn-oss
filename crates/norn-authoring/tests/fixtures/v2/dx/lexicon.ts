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
  implements: ["core.Document"],
  properties: {
    total: T.int({ lo: 0, hi: 1_000_000 }),
  },
})

const baseLexicon = Norn.lexicon(sales, {
  id: "base_labels",
  title: "Sales Base Lexicon",
  layer: "base",
  requiredLocales: ["en", "ar-EG"],
  reviewStatus: "needs_review",
  entries: [
    {
      target: { kind: "objectType", objectType: "sales.Invoice" },
      label: { en: "Invoice", "ar-EG": "فاتورة" },
      aliases: { en: ["Bill"], "ar-EG": ["ايصال"] },
      plural: {
        "ar-EG": {
          zero: "لا فواتير",
          one: "فاتورة",
          two: "فاتورتان",
          few: "{count} فواتير",
          many: "{count} فاتورة",
          other: "{count} فاتورة",
        },
      },
    },
  ],
  uiStrings: [
    {
      namespace: "sales.ui",
      contentHash: "h1",
      label: { en: "Create Invoice", "ar-EG": "إنشاء فاتورة" },
      reviewStatus: "reviewed",
    },
  ],
  glossary: [
    { term: "VAT", mode: { kind: "do_not_translate" } },
    { term: "Invoice", mode: { kind: "fixed", byLocale: { "ar-EG": "فاتورة" } } },
  ],
})

const tenantOverlay = Norn.lexicon({
  id: "tenant.ar_eg",
  version: "0.2.0",
  layer: "tenant",
  entries: [
    {
      target: { kind: "uiString", namespace: "ui", contentHash: "k1" },
      label: { "ar-EG": "حفظ" },
    },
  ],
})
