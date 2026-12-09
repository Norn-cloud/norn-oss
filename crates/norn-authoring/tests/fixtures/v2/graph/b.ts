import { Norn } from "@norn/authoring/v2"
import { a } from "./a.ts"

export const b = Norn.domain({ namespace: "b", version: "1.0.0", scope: ["org"], access: "b.x" })
