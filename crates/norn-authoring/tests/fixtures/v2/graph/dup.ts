import { Norn } from "@norn/authoring/v2"

export const billing = Norn.domain({ namespace: "dup", version: "1.0.0", scope: ["org"], access: "dup.x" })
