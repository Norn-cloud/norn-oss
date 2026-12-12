import { Norn } from "@norn/authoring/v2"
import { sales } from "./sales"

export const lexicon = Norn.lexicon(sales, {
  id: "regional",
  layer: "tenant",
  uiStrings: [{
    namespace: "sales",
    contentHash: "save",
    label: { en: "Save", "ar-EG": "حفظ" },
    reviewStatus: "needs_review",
    review: { "ar-eg": "reviewed" },
  }],
})
