import { Effect } from "effect"
import type { ActionHookState, ObjectId } from "@norn/authoring/v2"

declare const closeLot: ActionHookState<{ readonly lot: ObjectId<"inventory.Lot"> }, { readonly receipt: string }, "inventory.close_lot">

export function close(lot: ObjectId<"inventory.Lot">): Promise<void> { return Effect.runPromise(Effect.gen(function* () {
    if (!closeLot.canRun) return
    yield* Effect.promise(() => closeLot.submit({ lot }, closeLot.proof))
    // @ts-expect-error a plain string is not an ObjectId<"inventory.Lot">; ids come from reads and SDK calls
    yield* Effect.promise(() => closeLot.submit({ lot: "L1" }, closeLot.proof))
  })) }
