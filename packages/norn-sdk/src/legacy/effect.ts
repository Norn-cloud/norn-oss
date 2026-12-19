import * as Effect from "effect/Effect"
import type { ActionMapShape, NornClient, ObjectMapShape, UntypedActions, UntypedObjects } from "../client.ts"
import { bridgeClient, type EffectFamily } from "../effect-bridge.ts"

export { NornPendingError, NornRefusalError } from "../effect-bridge.ts"
export type { EffectCallSuccess, EffectCatalogSuccess, EffectDocumentSuccess, EffectFileSuccess, NornEffectError } from "../effect-bridge.ts"

interface NativeEffect extends EffectFamily {
  readonly effect: Effect.Effect<this["success"], this["error"]>
}

export function createEffectNornClient<M extends ActionMapShape<M>, O extends ObjectMapShape<O> = UntypedObjects>(
  client: NornClient<M, O>,
) {
  return bridgeClient<M, O, NativeEffect>(client, {
    tryPromise: Effect.tryPromise,
    fail: Effect.fail,
    succeed: Effect.succeed,
    flatMap: (self, next) => Effect.flatMap(self, next),
  })
}

export type EffectNornClient<M extends ActionMapShape<M> = UntypedActions, O extends ObjectMapShape<O> = UntypedObjects> =
  ReturnType<typeof createEffectNornClient<M, O>>
