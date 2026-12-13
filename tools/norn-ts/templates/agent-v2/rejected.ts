import { Effect } from "effect"
import type { ActionHookState, ObjectId } from "@norn/authoring/v2"

export declare const closeLot: ActionHookState<{ readonly lot: ObjectId<"inventory.Lot"> }, { readonly receipt: string }, "inventory.close_lot">

export function close(lot: ObjectId<"inventory.Lot">): Promise<void> { return Effect.runPromise(Effect.gen(function* () {
    if (!closeLot.canRun) return
    yield* Effect.promise(() => closeLot.submit({ lot }, closeLot.proof))
  })) }
