import { Data, Effect, Result } from "effect"
import type { Refusal, SubmitOptions, SubmitResult } from "../v2/hooks.ts"
import type { CapabilityToken } from "./local-cell.ts"
import { actionReply, clientRefusal, decodePending, decodeRefusal, field, isRecord, parseReadJson } from "./wire.ts"

export type CapacitySelection = {
  readonly recoverOnly?: boolean
  readonly viewId: string
  readonly goal: unknown
  readonly certificateId: string
  readonly index: number
}

export type FetchLike = (
  url: string,
  init: { readonly redirect?: "error"; readonly method: string; readonly headers: Record<string, string>; readonly body?: string },
) => Promise<{ readonly status: number; readonly json: () => Promise<unknown>; readonly text?: () => Promise<string> }>

/** Optional fields: `limit`, `sort`, `filter`, `after`. */
export interface ObjectQueryWire {
  readonly limit?: number
  readonly sort?: string
  readonly filter?: string
  readonly after?: string
}

/** Required fields: `views`, `purpose`, `idempotencyKey`. */
export interface RevealViewsWire {
  readonly views: ReadonlyArray<{ readonly viewId: string; readonly limit?: number; readonly key?: Readonly<Record<string, string>> }>
  readonly purpose: string
  readonly idempotencyKey: string
}

/** Required fields: `preflight`, `submit`, `load`. Optional fields: `applyCapacity`, `decision`, `watchView`, `watch`, `review`, `authorize`, `query`, `queryView`, `lookupView`, `revealViews`. */
export interface NornTransport {
  readonly applyCapacity?: (actionId: string, body: unknown, options: SubmitOptions, selection: CapacitySelection) => Promise<SubmitResult<unknown>>
  readonly decision?: (viewId: string, goal: unknown) => Promise<unknown>
  readonly watchView?: (viewId: string, changed: () => void, unavailable: () => void) => () => void
  readonly watch?: (objectType: string, id: string, receive: (body: unknown) => void, unavailable: () => void) => () => void
  readonly review?: (actionId: string, body: unknown, verb?: "review" | "open-review" | "accept-review") => Promise<unknown>
  readonly authorize?: (actionId: string, body: unknown) => Promise<CapabilityToken>
  readonly preflight: (actionId: string, body: unknown) => Promise<{ readonly ok: true } | { readonly ok: false; readonly refusal: Refusal }>
  readonly submit: (actionId: string, body: unknown, options?: SubmitOptions) => Promise<SubmitResult<unknown>>
  readonly load: (objectType: string, id: string) => Promise<unknown>
  readonly query?: (objectType: string, query: ObjectQueryWire) => Promise<unknown>
  readonly queryView?: (viewId: string, limit: number) => Promise<unknown>
  readonly lookupView?: (viewId: string, key: Readonly<Record<string, string>>) => Promise<unknown>
  readonly revealViews?: (request: RevealViewsWire) => Promise<unknown>
}

/** Required fields: `subscribe`. */
export interface LiveSource {
  readonly subscribe: (
    path: string,
    listener: (snapshot: { readonly status: number; readonly body: unknown }) => void,
    options: { readonly onRefused: () => void; readonly onStale: () => void },
  ) => () => void
}

function unwrapRefusal(raw: unknown): unknown {
  const nested = field(raw, "refusal")
  return nested !== undefined ? nested : raw
}

function preflightVerdict(raw: unknown, success: boolean) {
  if (success && field(raw, "ok") === true && field(raw, "refusal") === undefined) return { ok: true as const }
  return { ok: false as const, refusal: decodeRefusal(unwrapRefusal(raw)) }
}

export class NornRequestError extends Data.TaggedError("NornRequestError")<{ message: string }> {
  readonly refusal: Refusal
  constructor(refusal: Refusal) {
    super({ message: refusal.message })
    this.name = "NornRequestError"
    this.refusal = refusal
  }
}

/** Required fields: `baseUrl`, `orgId`, `environmentId`. Optional fields: `live`, `headers`, `fetch`, `newIdempotencyKey`. */
export interface HttpTransportOptions {
  readonly live?: LiveSource
  readonly baseUrl: string
  readonly orgId: string
  readonly environmentId: string
  readonly headers?: Readonly<Record<string, string>> | (() => Readonly<Record<string, string>> | Promise<Readonly<Record<string, string>>>)
  readonly fetch?: FetchLike
  readonly newIdempotencyKey?: () => string
}

const unreachable = (error: unknown): Refusal =>
  clientRefusal("transport.unreachable", `the host could not be reached: ${error instanceof Error ? error.message : String(error)}`, "internal", true)

export function createHttpTransport(options: HttpTransportOptions): NornTransport {
  return transportFor(options, { orgId: options.orgId, environmentId: options.environmentId })
}

export function transportFor(options: Omit<HttpTransportOptions, "orgId" | "environmentId">, scope: Record<string, string>): NornTransport {
  const endpoint = new URL(options.baseUrl)
  const loopback = ["localhost", "127.0.0.1", "[::1]"].includes(endpoint.hostname)
  if (endpoint.username || endpoint.password || endpoint.href.includes("?") || endpoint.href.includes("#") ||
      (endpoint.protocol !== "https:" && !(loopback && endpoint.protocol === "http:"))) {
    throw new TypeError("Use an HTTPS base URL without credentials, query or fragment. HTTP is allowed only on loopback.")
  }
  const sendRequest: FetchLike = options.fetch ?? globalThis.fetch
  const fetcher: FetchLike = (target, init) => sendRequest(target, { ...init, redirect: "error" })
  const base = endpoint.href.replace(/\/+$/u, "")
  const newKey = options.newIdempotencyKey ?? (() => globalThis.crypto.randomUUID())
  const scoped = (path: string, query: ReadonlyArray<readonly [string, string]> = []): string => {
    const params = new URLSearchParams(scope)
    for (const [name, value] of query) params.append(name, value)
    return params.size === 0 ? path : `${path}?${params.toString()}`
  }
  const url = (path: string, query?: ReadonlyArray<readonly [string, string]>): string => base + scoped(path, query)
  const headers = (json: boolean) => Effect.map(Effect.tryPromise(() => Promise.resolve(
    typeof options.headers === "function" ? options.headers() : (options.headers ?? {}),
  )), extra => json ? { accept: "application/json", "content-type": "application/json", ...extra } : { accept: "application/json", ...extra })
  const body = (response: Awaited<ReturnType<FetchLike>>) =>
    Effect.catch(Effect.tryPromise(() => response.json()), () => Effect.succeed(null))
  const exactBody = (response: Awaited<ReturnType<FetchLike>>) => {
    const text = response.text?.bind(response)
    return text !== undefined
      ? Effect.catch(Effect.flatMap(Effect.tryPromise(text), source => Effect.try(() => parseReadJson(source))), () => Effect.succeed(null))
      : body(response)
  }
  const actionBody = (response: Awaited<ReturnType<FetchLike>>) =>
    response.status === 200
      ? Effect.catch(
          Effect.flatMap(exactBody(response), raw =>
            field(raw, "ok") === false ? Effect.succeed(raw) : Effect.try(() => actionReply(raw))),
          () => Effect.succeed(null),
        )
      : exactBody(response)
  const read = (target: string, payload?: string) => Effect.runPromise(Effect.gen(function* () {
    const requestHeaders = yield* Effect.catch(headers(payload !== undefined), error => Effect.die(error.cause))
    const response = yield* Effect.tryPromise({
      try: () => fetcher(target, payload === undefined
        ? { method: "GET", headers: requestHeaders }
        : { method: "POST", headers: requestHeaders, body: payload }),
      catch: error => new NornRequestError(unreachable(error)),
    })
    const raw = yield* exactBody(response)
    if (response.status !== 200) return yield* new NornRequestError(decodeRefusal(unwrapRefusal(raw)))
    return raw
  }))
  const segment = (value: string): string => encodeURIComponent(value)
  const objectPath = (type: string, id: string) => `/v1/objects/${segment(type)}/${segment(id)}`
  const sendOnce = (actionId: string, encoded: unknown, submitOptions?: SubmitOptions, selection?: CapacitySelection) => Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<SubmitResult<unknown>> {
      const idempotencyKey = submitOptions?.idempotencyKey ?? field(encoded, "idempotencyKey") ?? newKey()
      if (!isRecord(encoded) || typeof idempotencyKey !== "string" ||
          (encoded.idempotencyKey !== undefined && encoded.idempotencyKey !== idempotencyKey)) {
        return { ok: false, status: "refused", refusal: clientRefusal("norn.intent.mismatch", "Invalid action or conflicting idempotency key.", "invalid", false) }
      }
      const call = { ...encoded, idempotencyKey }
      const payload = JSON.stringify(selection === undefined ? call : { ...selection, call })
      const sent = yield* Effect.result(Effect.flatMap(headers(true), requestHeaders =>
        Effect.tryPromise(() => fetcher(url(`/v2/actions/${segment(actionId)}${selection === undefined ? "" : "/apply-capacity"}`), {
          method: "POST", headers: requestHeaders, body: payload,
        }))))
      const unknown = clientRefusal("norn.submit.unknown", "Check the outcome or retry the same intent.", "internal", true)
      if (Result.isFailure(sent)) return { ok: false, status: "refused", refusal: unknown }
      const response = sent.success
      const raw = yield* actionBody(response)
      if (response.status === 200 && field(raw, "ok") !== false) {
        const receiptHash = field(raw, "receiptHash")
        const output = field(raw, "output")
        if (field(raw, "ok") !== true || typeof receiptHash !== "string" || !receiptHash.trim() || output === undefined || field(raw, "refusal") !== undefined) {
          return { ok: false, status: "refused", refusal: unknown }
        }
        return { ok: true, status: "accepted", output, receiptHash }
      }
      if (response.status === 202) {
        const decision = decodePending(raw)
        if (decision !== null) {
          const refusal = clientRefusal("approval.pending", `${actionId} waits for approval (decision ${decision.id}); nothing was committed`, "precondition", false)
          return { ok: false, status: "pending", decision, refusal }
        }
      }
      return { ok: false, status: "refused", refusal: decodeRefusal(unwrapRefusal(raw)) }
    }))
  const send = async (actionId: string, encoded: unknown, submitOptions?: SubmitOptions, selection?: CapacitySelection): Promise<SubmitResult<unknown>> => {
    const reason = submitOptions?.openResult
    const given = submitOptions?.idempotencyKey ?? field(encoded, "idempotencyKey")
    const keyed = given === undefined ? { ...submitOptions, idempotencyKey: newKey() } : submitOptions
    const answer = await sendOnce(actionId, encoded, keyed, selection)
    return reason !== undefined && isRecord(encoded) && encoded.outcome === undefined && answer.status === "refused" &&
        answer.refusal.code === "action.outcome_choice_required"
      ? sendOnce(actionId, { ...encoded, outcome: { open: reason } }, keyed, selection)
      : answer
  }
  const live = options.live
  const watch: NornTransport["watch"] = live === undefined ? undefined : (type, id, receive, unavailable) =>
    live.subscribe(scoped(objectPath(type, id)), snapshot => {
      if (snapshot.status === 200) receive(snapshot.body)
      else unavailable()
    }, { onRefused: unavailable, onStale: unavailable })
  return {
    ...(watch === undefined ? {} : { watch }),
    ...(live === undefined ? {} : {
      watchView: (viewId: string, changed: () => void, unavailable: () => void) =>
        live.subscribe(scoped(`/v1/views/${segment(viewId)}`), snapshot => {
          if (snapshot.status === 200 && field(snapshot.body, "viewId") === viewId) changed()
          else unavailable()
        }, { onRefused: unavailable, onStale: unavailable }),
    }),
    decision: (viewId, goal) => Effect.runPromise(Effect.gen(function* () {
      const requestHeaders = yield* headers(true)
      const response = yield* Effect.tryPromise(() => fetcher(url(`/v1/views/${segment(viewId)}/decision`), {
        method: "POST", headers: requestHeaders, body: JSON.stringify(goal),
      }))
      const raw = yield* exactBody(response)
      return response.status === 200 ? raw : { refusal: unwrapRefusal(raw) }
    })),
    review: (actionId, request, verb = "review") => Effect.runPromise(Effect.gen(function* () {
      const requestHeaders = yield* headers(true)
      const response = yield* Effect.tryPromise(() => fetcher(url(`/v2/actions/${segment(actionId)}/${verb}`), {
        method: "POST", headers: requestHeaders, body: JSON.stringify(request),
      }))
      const raw = yield* actionBody(response)
      return response.status === 200 ? raw : { ok: false, refusal: unwrapRefusal(raw) }
    })),
    preflight: (actionId, request) => Effect.runPromise(Effect.gen(function* () {
      const sent = yield* Effect.result(Effect.flatMap(headers(true), requestHeaders =>
        Effect.tryPromise(() => fetcher(url(`/v2/actions/${segment(actionId)}/preflight`), {
          method: "POST", headers: requestHeaders, body: JSON.stringify(request),
        }))))
      if (Result.isFailure(sent)) return { ok: false as const, refusal: unreachable(sent.failure.cause) }
      return preflightVerdict(yield* exactBody(sent.success), sent.success.status === 200)
    })),
    submit: send,
    applyCapacity: send,
    load: (objectType, id) => read(url(objectPath(objectType, id))),
    query: (objectType, query) => {
      const params: Array<readonly [string, string]> = []
      if (query.limit !== undefined) params.push(["limit", String(query.limit)])
      if (query.sort !== undefined) params.push(["sort", query.sort])
      if (query.filter !== undefined) params.push(["filter", query.filter])
      if (query.after !== undefined) params.push(["after", query.after])
      return read(url(`/v1/objects/${segment(objectType)}`, params))
    },
    queryView: (viewId, limit) => read(url(`/v1/views/${segment(viewId)}`, [["limit", String(limit)]])),
    lookupView: (viewId, key) => read(url(`/v1/views/${segment(viewId)}/lookup`), JSON.stringify({ key })),
    revealViews: request => read(url("/v1/views/reveal"), JSON.stringify(request)),
  }
}
