import { Norn } from "@norn/authoring/v2"

const empty = Norn.domain({
  namespace: "tz_a",
  version: "1.0.0",
  scope: ["org"],
  access: "tz_a.p",
  timezone: "",
})

const slash = Norn.domain({
  namespace: "tz_b",
  version: "1.0.0",
  scope: ["org"],
  access: "tz_b.p",
  timezone: "/Africa/Cairo",
})
