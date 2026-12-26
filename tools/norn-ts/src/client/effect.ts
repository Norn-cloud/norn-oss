import { Context, Effect, Layer, Queue, Stream } from "effect"
import type { ActionHookState, SubmitOptions, SubmitResult } from "../v2/hooks.ts"
import type { ActionCaller, NornClient, ObjectDecoder, ObjectId, ObjectState } from "./index.ts"

export class NornActions extends Context.Service<NornActions, NornClient>()("@norn/authoring/client/NornActions") {}

export const nornActionsLayer = (client: NornClient): Layer.Layer<NornActions> => Layer.succeed(NornActions, client)

export const objectStates = <T extends string, Row>(decoder: ObjectDecoder<T, Row>, id: ObjectId<T>): Stream.Stream<ObjectState<Row>, never, NornActions> =>
  Stream.unwrap(
    NornActions.useSync(client =>
      Stream.callback<ObjectState<Row>>(queue =>
        Effect.acquireRelease(
          Effect.sync(() => {
            const stop = client.watchObject(decoder, id)
            let previous: ObjectState<Row> | undefined
            const emit = () => {
              const state = client.useNornObject(decoder, id)
              if (state !== previous) Queue.offerUnsafe(queue, state)
              previous = state
            }
            const unsubscribe = client.subscribe(emit)
            emit()
            return () => { unsubscribe(); stop() }
          }),
          release => Effect.sync(release),
        ),
      ),
    ),
  )

export const actionStates = <Id extends string, In, Out>(action: ActionCaller<Id, In, Out>): Stream.Stream<ActionHookState<In, Out, Id>, never, NornActions> =>
  Stream.unwrap(
    NornActions.useSync((client) =>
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
  NornActions.use((client) => Effect.promise(() => client.check(action, call)))

export const submitAction = <Id extends string, In, Out>(state: ActionHookState<In, Out, Id>, input: In, options?: Pick<SubmitOptions, "openResult">): Effect.Effect<SubmitResult<Out>> =>
  state.canRun ? Effect.promise(() => state.submit(input, state.proof, options)) : Effect.succeed({ ok: false, status: "refused", refusal: state.refusal })
