import { Norn } from "@norn/authoring/v2"

export const lexicon = Norn.lexicon({
  id: "sales.a",
  entries: [
    {
      target: { kind: "property", objectType: "sales.SalesOrder", property: "region" },
      label: { en: "Region" },
      aliases: { en: ["Amt"] },
    },
    {
      target: { kind: "property", objectType: "sales.SalesOrder", property: "stage" },
      label: { en: "Stage" },
      aliases: { en: ["Amt"] },
    },
  ],
})
