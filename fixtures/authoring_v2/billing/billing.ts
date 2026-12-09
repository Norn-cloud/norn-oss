import { Norn } from "@norn/authoring/v2"

export const billing = Norn.domain({
  namespace: "billing",
  version: "1.0.0",
  scope: ["org", "environment", "business_unit"],
  access: "billing.desk",
})

export const desk = Norn.access(billing, { id: "desk", roles: ["clerk"] })

export const OnHold = Norn.refusal(billing, { code: "on_hold", status: "conflict" })

export const Overdrawn = Norn.refusal(billing, { code: "overdrawn" })
