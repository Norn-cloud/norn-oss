import { Norn } from "@norn/authoring/v2"
import { missing } from "./nowhere"

export const lost = Norn.domain({ namespace: "lost", version: "1.0.0", scope: ["org"], access: "lost.x" })
