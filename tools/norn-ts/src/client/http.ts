/**
 * The built-in HTTP transport over a Norn host's REST API: `POST /v1/actions/{actionId}` for
 * submits, `GET /v1/objects/{type}/{id}` for loads, `GET /v1/objects/{type}` for cursor
 * pages and `GET /v1/views/{viewId}` for bounded view reads, each scoped by `orgId` and `environmentId`. The host has no dry-run route, so the
 * preflight only admits a call whose input already encoded; the cell decides on submit.
 */
import type { Refusal, SubmitOptions, SubmitResult } from "../v2/hooks.ts"
import type { CapabilityToken } from "./local-cell.ts"
import { clientRefusal, decodePending, decodeReceipt, decodeRefusal, field } from "./wire.ts"

/** The `fetch` subset the transport needs; `globalThis.fetch` satisfies it. */
export type FetchLike = (
  url: string,
  init: { readonly method: string; readonly headers: Record<string, string>; readonly body?: string },
) => Promise<{ readonly status: number; readonly json: () => Promise<unknown> }>

/** Query string fields of `GET /v1/objects/{type}` (`ObjectQueryParams`), already serialized. */
export interface ObjectQueryWire {
  readonly limit?: number
  readonly sort?: string
  readonly filter?: string
  readonly after?: string
}

/** The transport a client calls: preflight, submit, row loads, optional cursor queries and capability tokens. */
export interface NornTransport {
  readonly authorize?: (actionId: string, body: unknown) => Promise<CapabilityToken>
  readonly preflight: (actionId: string, body: unknown) => Promise<{ readonly ok: true } | { readonly ok: false; readonly refusal: Refusal }>
  readonly submit: (actionId: string, body: unknown, options?: SubmitOptions) => Promise<SubmitResult<unknown>>
  /** The object envelope (or a bare row); rejects with a {@link NornRequestError} on a refusal. */
  readonly load: (objectType: string, id: string) => Promise<unknown>
  /** One query page; rejects with a {@link NornRequestError} on a refusal. */
  readonly query?: (objectType: string, query: ObjectQueryWire) => Promise<unknown>
  /** The `{ viewId, limit, rows }` of one bounded view read; rejects with a {@link NornRequestError} on a refusal. */
  readonly queryView?: (viewId: string, limit: number) => Promise<unknown>
}

/** A read the host refused, carrying its decoded `norn/refusal@2`. */
export class NornRequestError extends Error {
  readonly refusal: Refusal
  constructor(refusal: Refusal) {
    super(refusal.message)
    this.name = "NornRequestError"
    this.refusal = refusal
  }
}

/** Where and how the transport reaches the host. */
export interface HttpTransportOptions {
  /** The host origin, for example `https://norn.example`; a trailing slash is ignored. */
  readonly baseUrl: string
  readonly orgId: string
  readonly environmentId: string
  /** Extra headers (authorization) sent on every request, or a function computing them per request. */
  readonly headers?: Readonly<Record<string, string>> | (() => Readonly<Record<string, string>> | Promise<Readonly<Record<string, string>>>)
  readonly fetch?: FetchLike
  /** The idempotency key of a submit given none; a random UUID by default. */
  readonly newIdempotencyKey?: () => string
}

const unreachable = (error: unknown): Refusal =>
  clientRefusal("transport.unreachable", `the host could not be reached: ${error instanceof Error ? error.message : String(error)}`, "internal", true)

/** A {@link NornTransport} over the host's REST API. */
export function createHttpTransport(options: HttpTransportOptions): NornTransport {
  const fetcher: FetchLike = options.fetch ?? globalThis.fetch
  const base = options.baseUrl.replace(/\/+$/u, "")
  const newKey = options.newIdempotencyKey ?? (() => globalThis.crypto.randomUUID())
  const url = (path: string, query: ReadonlyArray<readonly [string, string]> = []): string => {
    const params = new URLSearchParams({ orgId: options.orgId, environmentId: options.environmentId })
    for (const [name, value] of query) params.append(name, value)
    return `${base}${path}?${params.toString()}`
  }
  const headers = async (json: boolean): Promise<Record<string, string>> => {
    const extra = typeof options.headers === "function" ? await options.headers() : (options.headers ?? {})
    return json ? { accept: "application/json", "content-type": "application/json", ...extra } : { accept: "application/json", ...extra }
  }
  const body = async (response: { readonly json: () => Promise<unknown> }): Promise<unknown> => response.json().catch(() => null)
  const read = async (target: string): Promise<unknown> => {
    const response = await fetcher(target, { method: "GET", headers: await headers(false) }).catch((error: unknown) => {
      throw new NornRequestError(unreachable(error))
    })
    const raw = await body(response)
    if (response.status !== 200) throw new NornRequestError(decodeRefusal(raw))
    return raw
  }
  const segment = (value: string): string => encodeURIComponent(value)
  return {
    preflight: async () => ({ ok: true }),
    submit: async (actionId, encoded, submitOptions) => {
      const call = { ids: field(encoded, "ids") ?? {}, input: field(encoded, "input") ?? {} }
      const payload = JSON.stringify({ input: call, idempotencyKey: submitOptions?.idempotencyKey ?? newKey() })
      let response: Awaited<ReturnType<FetchLike>>
      try {
        response = await fetcher(url(`/v1/actions/${segment(actionId)}`), { method: "POST", headers: await headers(true), body: payload })
      } catch (error) {
        return { ok: false, status: "refused", refusal: unreachable(error) }
      }
      const raw = await body(response)
      if (response.status === 200) {
        const receipt = decodeReceipt(raw)
        return receipt === null
          ? { ok: false, status: "refused", refusal: clientRefusal("transport.malformed_receipt", "the host committed but its receipt did not decode", "internal", false) }
          : { ok: true, status: receipt.outcome, output: receipt, receiptHash: receipt.receiptHash }
      }
      if (response.status === 202) {
        const decision = decodePending(raw)
        if (decision !== null) {
          const refusal = clientRefusal("approval.pending", `${actionId} waits for approval (decision ${decision.id}); nothing was committed`, "precondition", false)
          return { ok: false, status: "pending", decision, refusal }
        }
      }
      return { ok: false, status: "refused", refusal: decodeRefusal(raw) }
    },
    load: async (objectType, id) => read(url(`/v1/objects/${segment(objectType)}/${segment(id)}`)),
    query: async (objectType, query) => {
      const params: Array<readonly [string, string]> = []
      if (query.limit !== undefined) params.push(["limit", String(query.limit)])
      if (query.sort !== undefined) params.push(["sort", query.sort])
      if (query.filter !== undefined) params.push(["filter", query.filter])
      if (query.after !== undefined) params.push(["after", query.after])
      return read(url(`/v1/objects/${segment(objectType)}`, params))
    },
    queryView: async (viewId, limit) => read(url(`/v1/views/${segment(viewId)}`, [["limit", String(limit)]])),
  }
}
