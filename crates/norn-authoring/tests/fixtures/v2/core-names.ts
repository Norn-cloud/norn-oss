import { E, Norn, T } from "@norn/authoring/v2"

export const enabled = Norn.law({
  id: "shop.enabled",
  params: {
    "true": T.bool(),
    "false": T.bool(),
    "null": T.bool(),
    "and": T.bool(),
    "or": T.bool(),
    "not": T.bool(),
    "in": T.bool(),
    record: T.record({ "and": T.bool() }),
  },
  holds: E.param<boolean>("true"),
})
