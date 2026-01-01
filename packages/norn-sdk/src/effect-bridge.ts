/**
 * Zero-dependency Effect v4 bridge for `NornClient` and `LiveClient`.
 *
 * `@norn/sdk` keeps zero runtime dependencies (`boundary.json`), while letting
 * Effect apps pass their own `Effect` module once (`createEffectNornClient`) to
 * get typed `Effect.Effect<..., NornRefusalError | NornUnavailable | NornUnexpectedResponse>`
 * calls compatible with `Effect.catchTag("NornRefusal", ...)` and Effect Streams.
 */
import type {
  ActionId, ActionInput, ActionMapShape, ActionReceipt, ActionSummary, CallOptions,
  ExactDocument, FileRoute, GetRoute, Intent, NornClient, NornUnavailable, NornUnexpectedResponse,
  Operation, PendingDecision, PostRoute, Refusal, RouteArgs, Success, UntypedActions,
} from "./client.ts"
import type { LiveClient, LiveRefusal, LiveSnapshot } from "./live.ts"
import type { EffectLike } from "./perform.ts"

/** Tagged error raised in the Effect failure channel when the cell returns a `Refusal@2`. */
export class NornRefusalError extends Error {
  readonly _tag = "NornRefusal" as const
  readonly refusal: Refusal

  constructor(refusal: Refusal) {
    super(`${refusal.code}: ${refusal.message}`)
    this.name = "NornRefusalError"
    this.refusal = refusal
  }
}

/** Tagged error raised by `callReceipt` when an approval gate parks the call as `pending`. */
export class NornPendingError extends Error {
  readonly _tag = "NornPending" as const
  readonly decision: PendingDecision

  constructor(decision: PendingDecision) {
    super(`action pending approval (${decision.id})`)
    this.name = "NornPendingError"
    this.decision = decision
  }
}

/** Minimal Effect module surface required by `createEffectNornClient`. */
export interface EffectAdapter {
  readonly tryPromise: <A, E>(opts: {
    readonly try: (signal: AbortSignal) => Promise<A>
    readonly catch: (error: unknown) => E
  }) => EffectLike<A, E, never>
  readonly fail: <E>(error: E) => EffectLike<never, E, never>
  readonly succeed: <A>(value: A) => EffectLike<A, never, never>
  readonly flatMap: <A, E1, B, E2>(
    self: EffectLike<A, E1, never>,
    f: (a: A) => EffectLike<B, E2, never>,
  ) => EffectLike<B, E1 | E2, never>
}

export type NornEffectError = NornRefusalError | NornUnavailable | NornUnexpectedResponse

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

function asTransportError(error: unknown): NornUnavailable | NornUnexpectedResponse {
  return error as NornUnavailable | NornUnexpectedResponse
}

function stripKind({ kind: _kind, ...refusal }: { readonly kind: "refused" } & Refusal): Refusal {
  return refusal
}

function withSignal<T extends readonly unknown[]>(args: T, signal: AbortSignal): T {
  const first = args[0]
  if (first !== null && typeof first === "object") {
    const rec = first as Record<string, unknown>
    return [{ ...rec, signal: rec.signal ?? signal }] as unknown as T
  }
  return [{ signal }] as unknown as T
}

/**
 * Wraps a `NornClient` with typed Effect operations using the caller's `Effect`
 * module (`import { Effect } from "effect"`). Preserves `SDK-INTENT-1`: callers
 * supply an explicit `CallOptions.idempotencyKey` (or use `intent(...)`).
 */
export function createEffectNornClient<M extends ActionMapShape<M> = UntypedActions>(
  client: NornClient<M>,
  effectApi: EffectAdapter,
) {
  function runCall<A extends ActionId<M>>(
    actionId: A,
    input: ActionInput<M, A>,
    options: CallOptions,
  ): EffectLike<EffectCallSuccess, NornEffectError, never> {
    const eff = effectApi.tryPromise({
      try: (signal) => client.call(actionId, input, { ...options, signal: options.signal ?? signal }),
      catch: asTransportError,
    })
    return effectApi.flatMap(eff, (res) => {
      if (res.kind === "refused") return effectApi.fail(new NornRefusalError(stripKind(res)))
      return effectApi.succeed(res)
    })
  }

  return {
    raw: client,

    intent<A extends ActionId<M>>(actionId: A, input: ActionInput<M, A>, idempotencyKey?: string): Intent {
      return client.intent(actionId, input, idempotencyKey)
    },

    pinned(definitionsVersion: number) {
      return createEffectNornClient(client.pinned(definitionsVersion), effectApi)
    },

    call: runCall,

    callReceipt<A extends ActionId<M>>(
      actionId: A,
      input: ActionInput<M, A>,
      options: CallOptions,
    ): EffectLike<ActionReceipt, NornEffectError | NornPendingError, never> {
      return effectApi.flatMap(runCall(actionId, input, options), (res) => {
        if (res.kind === "pending") return effectApi.fail(new NornPendingError(res.decision))
        return effectApi.succeed(res.receipt)
      })
    },

    listActions(
      query?: { readonly objectKind?: string; readonly objectId?: string },
    ): EffectLike<EffectCatalogSuccess, NornEffectError, never> {
      const eff = effectApi.tryPromise({
        try: (signal) => client.listActions(query, signal),
        catch: asTransportError,
      })
      return effectApi.flatMap(eff, (res) => {
        if (res.kind === "refused") return effectApi.fail(new NornRefusalError(stripKind(res)))
        return effectApi.succeed(res)
      })
    },

    get<P extends GetRoute>(
      route: P,
      ...args: RouteArgs<Operation<P, "get">>
    ): EffectLike<EffectDocumentSuccess<Success<Operation<P, "get">>>, NornEffectError, never> {
      const eff = effectApi.tryPromise({
        try: (signal) => client.get(route, ...withSignal(args, signal)),
        catch: asTransportError,
      })
      return effectApi.flatMap(eff, (res) => {
        if (res.kind === "refused") return effectApi.fail(new NornRefusalError(stripKind(res)))
        return effectApi.succeed(res)
      })
    },

    post<P extends PostRoute>(
      route: P,
      ...args: RouteArgs<Operation<P, "post">>
    ): EffectLike<EffectDocumentSuccess<Success<Operation<P, "post">>>, NornEffectError, never> {
      const eff = effectApi.tryPromise({
        try: (signal) => client.post(route, ...withSignal(args, signal)),
        catch: asTransportError,
      })
      return effectApi.flatMap(eff, (res) => {
        if (res.kind === "refused") return effectApi.fail(new NornRefusalError(stripKind(res)))
        return effectApi.succeed(res)
      })
    },

    download<P extends FileRoute>(
      route: P,
      ...args: RouteArgs<Operation<P, "get">>
    ): EffectLike<EffectFileSuccess, NornEffectError, never> {
      const eff = effectApi.tryPromise({
        try: (signal) => client.download(route, ...withSignal(args, signal)),
        catch: asTransportError,
      })
      return effectApi.flatMap(eff, (res) => {
        if (res.kind === "refused") return effectApi.fail(new NornRefusalError(stripKind(res)))
        return effectApi.succeed(res)
      })
    },

    path<P extends GetRoute>(route: P, ...args: RouteArgs<Operation<P, "get">>): string {
      return client.path(route, ...args)
    },
  }
}

export type EffectNornClient<M extends ActionMapShape<M> = UntypedActions> = ReturnType<typeof createEffectNornClient<M>>

export type LiveStreamItem =
  | { readonly kind: "snapshot"; readonly snapshot: LiveSnapshot }
  | { readonly kind: "refused"; readonly refusal: LiveRefusal }

/**
 * Turns a `LiveClient` subscription into an `AsyncIterable<LiveStreamItem>` with
 * clean unsubscribe on `return()` / abort — directly consumable by `for await`
 * or `Stream.fromAsyncIterable(...)` in Effect v4.
 */
export function liveSubscriptionIterable(
  live: LiveClient,
  path: string,
  options?: { readonly signal?: AbortSignal },
): AsyncIterable<LiveStreamItem> {
  return {
    [Symbol.asyncIterator](): AsyncIterator<LiveStreamItem> {
      const queue: LiveStreamItem[] = []
      const waiters: Array<(result: IteratorResult<LiveStreamItem>) => void> = []
      let closed = false

      const push = (item: LiveStreamItem) => {
        if (closed) return
        const waiter = waiters.shift()
        if (waiter) waiter({ value: item, done: false })
        else queue.push(item)
      }

      const close = () => {
        if (closed) return
        closed = true
        unsub()
        options?.signal?.removeEventListener("abort", close)
        while (waiters.length > 0) {
          const waiter = waiters.shift()
          if (waiter) waiter({ value: undefined, done: true })
        }
      }

      const unsub = live.subscribe(
        path,
        (snapshot) => push({ kind: "snapshot", snapshot }),
        { onRefused: (refusal) => push({ kind: "refused", refusal }) },
      )
      if (options?.signal?.aborted) {
        close()
      } else {
        options?.signal?.addEventListener("abort", close, { once: true })
      }

      return {
        next(): Promise<IteratorResult<LiveStreamItem>> {
          const item = queue.shift()
          if (item !== undefined) return Promise.resolve({ value: item, done: false })
          if (closed) return Promise.resolve({ value: undefined, done: true })
          return new Promise((resolve) => {
            waiters.push(resolve)
          })
        },
        return(): Promise<IteratorResult<LiveStreamItem>> {
          close()
          return Promise.resolve({ value: undefined, done: true })
        },
      }
    },
  }
}
