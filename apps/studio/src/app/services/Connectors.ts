import { Context, Effect, Layer, Schema } from "effect"

import type { Scope } from "#domain/Account"
import { ConnectorFailure, fixActionOf } from "#domain/Connections"
import { EXPECTED_ENV_HEADER, EXPECTED_ORG_HEADER } from "./NornHost.ts"

export interface ConnectorRequest {
  readonly method?: "GET" | "POST" | "PATCH" | "DELETE"
  readonly body?: unknown
}

type Fetch = (input: string, init?: RequestInit) => Promise<Response>

export interface ConnectorsShape {
  readonly call: (scope: Scope | null, path: string, request?: ConnectorRequest) => Effect.Effect<unknown, ConnectorFailure>
}

const headersOf = (scope: Scope | null, json: boolean): Record<string, string> => ({
  ...(json ? { "content-type": "application/json" } : {}),
  ...(scope === null ? {} : { [EXPECTED_ORG_HEADER]: scope.orgId, [EXPECTED_ENV_HEADER]: scope.environmentId }),
})

const parse = (text: string): unknown => {
  try {
    return JSON.parse(text)
  } catch {
    return null
  }
}

const isObject = (value: unknown): value is object => typeof value === "object" && value !== null && !Array.isArray(value)
const field = (value: unknown, key: string): unknown => (isObject(value) ? Reflect.get(value, key) : undefined)

const unreadable = (status: number) => new ConnectorFailure({ status, code: "connectors.unreadable", message: "The server's answer could not be read.", action: null })

export const makeConnectors = (fetcher: Fetch): ConnectorsShape => ({
  call: (scope, path, request = {}) =>
    Effect.tryPromise({
      try: async (signal) => {
        const method = request.method ?? "GET"
        const send = async () => {
          const response = await fetcher(`/api/connectors${path}`, {
            method,
            credentials: "same-origin",
            headers: headersOf(scope, request.body !== undefined),
            signal,
            ...(request.body === undefined ? {} : { body: JSON.stringify(request.body) }),
          })
          return { status: response.status, ok: response.ok, body: parse(await response.text()) }
        }
        let answer = await send()
        if (method === "GET" && answer.status === 401 && field(answer.body, "code") === "connectors.refresh_required") {
          const refreshed = await fetcher("/api/connectors/refresh", { method: "POST", credentials: "same-origin", headers: headersOf(scope, false), signal })
          if (refreshed.ok) answer = await send()
        }
        return answer
      },
      catch: () => new ConnectorFailure({ status: 0, code: "connectors.unreachable", message: "The server did not answer.", action: null }),
    }).pipe(
      Effect.flatMap(({ status, ok, body }) => {
        if (!ok) {
          const error = field(body, "error")
          const code = field(body, "code")
          return Effect.fail(
            new ConnectorFailure({
              status,
              code: typeof code === "string" ? code : "connectors.unreadable",
              message: typeof error === "string" ? error : `The server answered ${status}.`,
              action: fixActionOf(field(body, "action")),
            }),
          )
        }
        return isObject(body) ? Effect.succeed(body) : Effect.fail(unreadable(status))
      }),
    ),
})

export class Connectors extends Context.Service<Connectors, ConnectorsShape>()("studio/Connectors") {
  static readonly layer = Layer.sync(Connectors, () => makeConnectors((input, init) => globalThis.fetch(input, init)))
}

export const connectorRead = <A>(schema: Schema.Decoder<A>) => (body: unknown): Effect.Effect<A, ConnectorFailure> =>
  Schema.decodeUnknownEffect(schema)(body).pipe(Effect.mapError(() => unreadable(200)))
