import { Norn } from "@norn/authoring/v2"

const badLayer = Norn.lexicon({
  id: "sales.bad_layer",
  layer: "global",
  entries: [],
})

const badTarget = Norn.lexicon({
  id: "sales.bad_target",
  entries: [
    {
      target: { kind: "unknown" },
      label: { en: "Bad" },
    },
  ],
})
