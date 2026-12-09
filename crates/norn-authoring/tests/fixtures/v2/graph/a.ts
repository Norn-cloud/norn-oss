import { Norn } from "@norn/authoring/v2"
import { b } from "./b"

export const a = Norn.domain({ namespace: "a", version: "1.0.0", scope: ["org"], access: "a.x" })
