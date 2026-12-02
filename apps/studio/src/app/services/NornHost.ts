import { Context, Effect, Layer, Schema } from "effect"

import { createNornClient, NornUnavailable, NornUnexpectedResponse, type Fetch, type NornClient, type Refusal } from "../../../../../packages/norn-sdk/src/client.ts"
import { LiveClient } from "../../../../../packages/norn-sdk/src/live.ts"
import { CellRefused, CellUnavailable, NotServed, Undecodable, type CellError } from "#domain/Cell"
import { Scope, scopeKey } from "#domain/Account"
import { NornCall } from "../../../../../packages/norn-ui/src/call.ts"

export const HOST_BASE = "/api/host"
export const READ_DEADLINE_MS = 12_000
export const EXPECTED_ORG_HEADER = "x-norn-expected-org"
export const EXPECTED_ENV_HEADER = "x-norn-expected-env"

export const localGenerationHeaders = (): Readonly<Record<string, string>> => {
  const generation = typeof document === "undefined" ? undefined : document.querySelector<HTMLMetaElement>('meta[name="norn-local-generation"]')?.content
  return generation ? { "x-norn-local-generation": generation } : {}
}

const isRead = (method: string | undefined): boolean => method === undefined || method === "GET" || method === "HEAD" || method === "OPTIONS"

export const hostFetch = (fetcher: Fetch, scope: Scope): Fetch => (input, init) => {
  const url = `${HOST_BASE}${input}`
  if (isRead(init?.method)) {
    const deadline = AbortSignal.timeout(READ_DEADLINE_MS)
    const signal = init?.signal === undefined || init.signal === null ? deadline : AbortSignal.any([init.signal, deadline])
    return fetcher(url, { ...init, signal })
  }
  const headers = new Headers(init?.headers)
  for (const [name, value] of Object.entries(localGenerationHeaders())) headers.set(name, value)
  headers.set(EXPECTED_ORG_HEADER, scope.orgId)
  headers.set(EXPECTED_ENV_HEADER, scope.environmentId)
  return fetcher(url, { ...init, headers })
}

export const refusalError = (refusal: Refusal): CellError =>
  refusal.status === 503
    ? new CellUnavailable({ status: 503 })
    : new CellRefused({ status: refusal.status, code: refusal.code, message: refusal.message })

export const unansweredError = (what: string) => (error: unknown): CellError => {
  if (error instanceof NornUnexpectedResponse) return new Undecodable({ what, issue: error.message })
  if (error instanceof NornUnavailable) return error.notServed ? new NotServed({ what }) : new CellUnavailable({ status: error.status })
  return new CellUnavailable({ status: 0 })
}

export interface NornHostShape {
  readonly client: (scope: Scope) => NornClient
  readonly live: (scope: Scope) => LiveClient | undefined
  readonly readJson: (scope: Scope, path: string) => Effect.Effect<{ readonly status: number; readonly body: unknown }, CellUnavailable>
}

export class NornHost extends Context.Service<NornHost, NornHostShape>()("studio/NornHost") {
  static readonly make = (options: { readonly fetch: Fetch; readonly socketUrl?: (scope: Scope) => string }): NornHostShape => {
    const clients = new Map<string, NornClient>()
    const sockets = new Map<string, LiveClient>()
    const client = (scope: Scope): NornClient => {
      const key = scopeKey(scope)
      const known = clients.get(key)
      if (known !== undefined) return known
      const made = createNornClient({ scope, fetch: hostFetch(options.fetch, scope) })
      clients.set(key, made)
      return made
    }
    const socketUrl = options.socketUrl
    const live = (scope: Scope): LiveClient | undefined => {
      if (socketUrl === undefined) return undefined
      const key = scopeKey(scope)
      const known = sockets.get(key)
      if (known !== undefined) return known
      const made = new LiveClient({ url: () => socketUrl(scope) })
      sockets.set(key, made)
      return made
    }
    const readJson = (scope: Scope, path: string) =>
      Effect.tryPromise({
        try: async (signal) => {
          const response = await hostFetch(options.fetch, scope)(`${path}?${new URLSearchParams(scope)}`, { headers: { accept: "application/json" }, signal })
          const text = await response.text()
          const body: unknown = (() => {
            try {
              return JSON.parse(text)
            } catch {
              return undefined
            }
          })()
          return { status: response.status, body }
        },
        catch: () => new CellUnavailable({ status: 0 }),
      })
    return { client, live, readJson }
  }

  static readonly layerBrowser = Layer.sync(NornHost, () =>
    NornHost.make({
      fetch: (input, init) => globalThis.fetch(input, init),
      socketUrl: (scope) => `${location.origin.replace(/^http/, "ws")}${HOST_BASE}/v1/subscribe?${new URLSearchParams(scope)}`,
    }),
  )

  static readonly layerFetch = (fetch: Fetch) => Layer.succeed(NornHost, NornHost.make({ fetch }))
}

export const ScopeKey = Schema.fromJsonString(Scope)

export const nornCallFor = (key: string): Layer.Layer<NornCall, never, NornHost> =>
  Layer.unwrap(
    Effect.gen(function* () {
      const host = yield* NornHost
      const scope = yield* Schema.decodeEffect(ScopeKey)(key).pipe(Effect.orDie)
      return NornCall.client(host.client(scope))
    }),
  )

export const scopeJson = (scope: Scope): string => Schema.encodeSync(ScopeKey)(scope)
