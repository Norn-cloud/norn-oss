import { Effect } from "effect"
import { Norn } from "@norn/authoring"
import { Item } from "./concise.ts"

const dispatch = Norn.fn<{ action: string }, { ok: boolean }>({ id: "demo.dispatch", version: "1.0.0" })

export default Norn.flow({ id: "demo.workflow", version: "1.0.0" }, Effect.gen(function* () {
  return yield* Norn.perform("approve", dispatch, { action: Item.actions.approve })
}))
