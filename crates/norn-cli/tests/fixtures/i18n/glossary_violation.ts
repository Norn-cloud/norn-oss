import { Norn } from "@norn/authoring/v2"

export const lexicon = Norn.lexicon({
  id: "sales.g",
  entries: [
    {
      target: { kind: "objectType", objectType: "sales.SalesOrder" },
      label: { en: "VAT Invoice", "ar-EG": "فاتورة" },
    },
  ],
  glossary: [{ term: "VAT", mode: { kind: "do_not_translate" } }],
})
