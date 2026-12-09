import { Context, Effect, Layer, Queue, Stream } from "effect"
import type { ActionHookState, SubmitResult } from "../v2/hooks.ts"
import type { ActionCaller, NornClient } from "./index.ts"

export class NornActions extends Context.Service<NornActions, NornClient>()("@norn/authoring/client/NornActions") {}

export const nornActionsLayer = (client: NornClient): Layer.Layer<NornActions> => Layer.succeed(NornActions, client)

export const actionStates = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>): Stream.Stream<ActionHookState<In, Out, Id>, never, NornActions> =>
  Stream.unwrap(
    Effect.map(NornActions.asEffect(), (client) =>
      Stream.callback<ActionHookState<In, Out, Id>>((queue) =>
        Effect.acquireRelease(
          Effect.sync(() => {
            Queue.offerUnsafe(queue, client.useNornAction(action))
            return client.subscribe(() => Queue.offerUnsafe(queue, client.useNornAction(action)))
          }),
          (unsubscribe) => Effect.sync(unsubscribe),
        ),
      ),
    ),
  )

export const checkAction = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>, call: In): Effect.Effect<ActionHookState<In, Out, Id>, never, NornActions> =>
  Effect.flatMap(NornActions.asEffect(), (client) => Effect.promise(() => client.check(action, call)))

export const submitAction = <Id extends string, In, Out>(state: ActionHookState<In, Out, Id>, input: In): Effect.Effect<SubmitResult<Out>> =>
  state.canRun ? Effect.promise(() => state.submit(input, state.proof)) : Effect.succeed({ ok: false, refusal: state.refusal })
