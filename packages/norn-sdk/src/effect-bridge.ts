import { Data, Result } from "effect"
/**
 * The legacy structural adapter and the shared implementation behind
 * the native Effect v4 entry point.
 */
import {
  NornUnavailable,
  type ActionId, type ActionInput, type ActionMapShape, type ActionReceipt, type ActionSummary,
  type CallOptions, type DeleteRoute, type ExactDocument, type FileRoute, type GetRoute, type Intent, type IntentOptions,
  type NornClient, type ObjectMapShape, type Operation, type PendingDecision, type PostRoute, type PutRoute, type Refusal,
  type RouteArgs, type Success, type UntypedActions, type UntypedObjects,
} from "./client.ts"
import type { EffectLike } from "./perform.ts"
import type { DiffOptions, ForkOptions } from "./scenarios.ts"

/** Tagged error raised in the Effect failure channel when the cell returns a `Refusal@2`. */
export class NornRefusalError extends Data.TaggedError("NornRefusal")<{ message: string }> {
  readonly refusal: Refusal

  constructor(refusal: Refusal) {
    super({ message: `${refusal.code}: ${refusal.message}` })
    this.name = "NornRefusalError"
    this.refusal = refusal
  }
}

/** Tagged error raised by `callReceipt` when an approval gate parks the call as `pending`. */
export class NornPendingError extends Data.TaggedError("NornPending")<{ message: string }> {
  readonly decision: PendingDecision

  constructor(decision: PendingDecision) {
    super({ message: `action pending approval (${decision.id})` })
    this.name = "NornPendingError"
    this.decision = decision
  }
}

export interface EffectFamily {
  readonly success: unknown
  readonly error: unknown
  readonly effect: unknown
}

interface StructuralEffect extends EffectFamily {
  readonly effect: EffectLike<this["success"], this["error"], never>
}

type Kind<F extends EffectFamily, A, E> = (F & { readonly success: A; readonly error: E })["effect"]

/** The operations shared by the structural adapter and the native Effect entry point. */
export interface EffectAdapter<F extends EffectFamily = StructuralEffect> {
  readonly tryPromise: <A, E>(opts: {
    readonly try: (signal: AbortSignal) => Promise<A>
    readonly catch: (error: unknown) => E
  }) => Kind<F, A, E>
  readonly fail: <E>(error: E) => Kind<F, never, E>
  readonly succeed: <A>(value: A) => Kind<F, A, never>
  readonly flatMap: <A, E1, B, E2>(
    self: Kind<F, A, E1>,
    f: (a: A) => Kind<F, B, E2>,
  ) => Kind<F, B, E1 | E2>
}

export type NornEffectError = NornRefusalError | NornUnavailable

export type EffectCallSuccess =
  | { readonly kind: "receipt"; readonly receipt: ActionReceipt }
  | { readonly kind: "pending"; readonly decision: PendingDecision }

export type EffectCatalogSuccess =
  | { readonly kind: "catalog"; readonly items: readonly ActionSummary[]; readonly definitionsVersion: number }
  | { readonly kind: "stale"; readonly pinned: number; readonly served: number }

export interface EffectDocumentSuccess<T> {
  readonly kind: "document"
  readonly status: number
  readonly document: ExactDocument<T>
}

export interface EffectFileSuccess {
  readonly kind: "file"
  readonly status: number
  readonly contentType: string
  readonly bytes: ArrayBuffer
}

function asTransportError(error: unknown): NornUnavailable {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (error instanceof NornUnavailable) return error
    return yield* Result.fail(error)
  }), error => error)
}

type Refused = { readonly kind: "refused" } & Refusal

function isRefused(result: { readonly kind: string }): result is Refused {
  return result.kind === "refused"
}

function withSignal<O>(args: RouteArgs<O>, signal: AbortSignal): RouteArgs<O> {
  const call = args[0]
  return [{ ...call, signal: call?.signal ?? signal }] as RouteArgs<O>
}

export function createEffectNornClient<M extends ActionMapShape<M>, O extends ObjectMapShape<O> = UntypedObjects>(
  client: NornClient<M, O>,
  effectApi: EffectAdapter,
) {
  return bridgeClient<M, O, StructuralEffect>(client, effectApi)
}

export function bridgeClient<M extends ActionMapShape<M>, O extends ObjectMapShape<O>, F extends EffectFamily>(
  client: NornClient<M, O>,
  effectApi: EffectAdapter<F>,
) {
  function lift<S extends { readonly kind: string }>(
    run: (signal: AbortSignal) => Promise<S | Refused>,
  ): Kind<F, S, NornEffectError> {
    const effect = effectApi.tryPromise({ try: run, catch: asTransportError })
    return effectApi.flatMap<S | Refused, NornUnavailable, S, NornRefusalError>(effect, (result) => {
      if (isRefused(result)) {
        const { kind: _kind, ...refusal } = result
        return effectApi.fail(new NornRefusalError(refusal))
      }
      return effectApi.succeed(result)
    })
  }

  function runCall<A extends ActionId<M>>(actionId: A, input: ActionInput<M, A>, options: CallOptions) {
    return lift<EffectCallSuccess>((signal) => client.call(actionId, input, { ...options, signal: options.signal ?? signal }))
  }

  return {
    raw: client,

    intent<A extends ActionId<M>>(actionId: A, input: ActionInput<M, A>, options?: string | IntentOptions): Intent {
      return client.intent(actionId, input, options)
    },

    pinned(definitionsVersion: number) {
      return bridgeClient<M, O, F>(client.pinned(definitionsVersion), effectApi)
    },

    call: runCall,

    callEncoded(actionId: ActionId<M>, input: string, options: CallOptions) {
      return lift<EffectCallSuccess>((signal) => client.callEncoded(actionId, input, { ...options, signal: options.signal ?? signal }))
    },

    callReceipt<A extends ActionId<M>>(actionId: A, input: ActionInput<M, A>, options: CallOptions) {
      return effectApi.flatMap<EffectCallSuccess, NornEffectError, ActionReceipt, NornPendingError>(
        runCall(actionId, input, options),
        (result) => result.kind === "pending"
          ? effectApi.fail(new NornPendingError(result.decision))
          : effectApi.succeed(result.receipt),
      )
    },

    listActions(query?: Parameters<typeof client.listActions>[0]) {
      return lift<EffectCatalogSuccess>((signal) => client.listActions(query, signal))
    },

    get<P extends GetRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>) {
      return lift<EffectDocumentSuccess<Success<Operation<P, "get">>>>((signal) => client.get(route, ...withSignal<Operation<P, "get">>(args, signal)))
    },

    post<P extends PostRoute>(route: P, ...args: RouteArgs<Operation<P, "post">>) {
      return lift<EffectDocumentSuccess<Success<Operation<P, "post">>>>((signal) => client.post(route, ...withSignal<Operation<P, "post">>(args, signal)))
    },

    put<P extends PutRoute>(route: P, ...args: RouteArgs<Operation<P, "put">>) {
      return lift<EffectDocumentSuccess<Success<Operation<P, "put">>>>((signal) => client.put(route, ...withSignal<Operation<P, "put">>(args, signal)))
    },

    delete<P extends DeleteRoute>(route: P, ...args: RouteArgs<Operation<P, "delete">>) {
      return lift<EffectDocumentSuccess<Success<Operation<P, "delete">>>>((signal) => client.delete(route, ...withSignal<Operation<P, "delete">>(args, signal)))
    },

    download<P extends FileRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>) {
      return lift<EffectFileSuccess>((signal) => client.download(route, ...withSignal<Operation<P, "get">>(args, signal)))
    },

    path<P extends GetRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>) {
      return client.path(route, ...args)
    },

    scenarios: {
      fork: (name: string, options?: ForkOptions) =>
        lift((signal) => client.scenarios.fork(name, { ...options, signal: options?.signal ?? signal })),
      list: () => lift((signal) => client.scenarios.list(signal)),
      get: (id: string) => lift((signal) => client.scenarios.get(id, signal)),
      call: <A extends ActionId<M>>(id: string, action: A, input: ActionInput<M, A>, options: CallOptions) =>
        lift((signal) => client.scenarios.call(id, action, input, { ...options, signal: options.signal ?? signal })),
      object: <T extends keyof O & string>(id: string, type: T, objectId: string) =>
        lift((signal) => client.scenarios.object(id, type, objectId, signal)),
      answer: (id: string, question: string) => lift((signal) => client.scenarios.answer(id, question, signal)),
      diff: (id: string, options?: DiffOptions) =>
        lift((signal) => client.scenarios.diff(id, { ...options, signal: options?.signal ?? signal })),
      propose: (id: string) => lift((signal) => client.scenarios.propose(id, signal)),
      discard: (id: string) => lift((signal) => client.scenarios.discard(id, signal)),
    },
  }
}

export type EffectNornClient<M extends ActionMapShape<M> = UntypedActions, O extends ObjectMapShape<O> = UntypedObjects> =
  ReturnType<typeof createEffectNornClient<M, O>>

export { liveSubscriptionIterable, type LiveStreamItem } from "./live.ts"
