import { Effect, Schema } from "effect"
import * as Semaphore from "effect/Semaphore"
import { HttpClient, HttpClientRequest } from "effect/http"

import type { Scope } from "#domain/Account"
import { CellRefused, CellUnavailable, NotServed, Undecodable, type CellError } from "#domain/Cell"
import { parseExactJson } from "../../../../../packages/norn-sdk/src/exact-json.ts"
import { EXPECTED_ENV_HEADER, EXPECTED_ORG_HEADER, HOST_BASE, READ_DEADLINE_MS } from "./NornHost.ts"

export interface Exchange {
  readonly status: number
  readonly text: string
}

const addressOf = (scope: Scope, path: string): string => {
  const at = path.indexOf("?")
  const route = at === -1 ? path : path.slice(0, at)
  const params = new URLSearchParams(at === -1 ? "" : path.slice(at + 1))
  params.set("orgId", scope.orgId)
  params.set("environmentId", scope.environmentId)
  return `${HOST_BASE}${route}?${params.toString()}`
}

const exchange = (request: HttpClientRequest.HttpClientRequest, deadline: boolean): Effect.Effect<Exchange, CellUnavailable, HttpClient.HttpClient> =>
  Effect.gen(function* () {
    const http = yield* HttpClient.HttpClient
    const response = yield* http.execute(request)
    const text = yield* response.text
    return { status: response.status, text }
  }).pipe(
    (effect) => (deadline ? Effect.timeout(effect, READ_DEADLINE_MS) : effect),
    Effect.mapError(() => new CellUnavailable({ status: 0 })),
  )

export const cellGetText = (scope: Scope, path: string): Effect.Effect<Exchange, CellUnavailable, HttpClient.HttpClient> =>
  exchange(HttpClientRequest.get(addressOf(scope, path), { headers: { accept: "application/json" } }), true)

export const cellPostText = (scope: Scope, path: string, body: unknown): Effect.Effect<Exchange, CellUnavailable, HttpClient.HttpClient> =>
  exchange(
    HttpClientRequest.post(addressOf(scope, path), { headers: { accept: "application/json", [EXPECTED_ORG_HEADER]: scope.orgId, [EXPECTED_ENV_HEADER]: scope.environmentId } }).pipe(
      HttpClientRequest.bodyText(JSON.stringify(body), "application/json"),
    ),
    false,
  )

export const workerExchange = (method: "GET" | "POST", path: string, scope: Scope | null, body?: unknown): Effect.Effect<Exchange, CellUnavailable, HttpClient.HttpClient> => {
  const headers = { accept: "application/json", ...(scope === null ? {} : { [EXPECTED_ORG_HEADER]: scope.orgId, [EXPECTED_ENV_HEADER]: scope.environmentId }) }
  return method === "GET"
    ? exchange(HttpClientRequest.get(path, { headers }), true)
    : exchange(HttpClientRequest.post(path, { headers }).pipe(HttpClientRequest.bodyText(JSON.stringify(body ?? {}), "application/json")), false)
}

export const plainJson = (text: string): unknown => {
  try {
    return JSON.parse(text)
  } catch {
    return undefined
  }
}

export const exactJson = (text: string): unknown => parseExactJson(text)

const lane = Semaphore.makeUnsafe(1)

const PENDING_WAITS_MS: readonly number[] = [250, 500, 1000, 2000, 4000, 8000, 8000, 8000, 8000, 8000, 8000]

const enginePending = ({ status, text }: Exchange): boolean => (status === 500 || status === 503) && /analytics engine call is pending/i.test(text)

const untilNotPending = <E, R>(ask: Effect.Effect<Exchange, E, R>, waits: readonly number[]): Effect.Effect<Exchange, E, R> =>
  Effect.flatMap(ask, (answer) => {
    const [wait, ...rest] = waits
    return wait === undefined || !enginePending(answer) ? Effect.succeed(answer) : Effect.flatMap(Effect.sleep(wait), () => untilNotPending(ask, rest))
  })

export const inAnalyticsLane = <A, E, R>(effect: Effect.Effect<A, E, R>): Effect.Effect<A, E, R> => Semaphore.withPermit(lane)(effect)

export const askAnalytics = <E, R>(ask: Effect.Effect<Exchange, E, R>): Effect.Effect<Exchange, E, R> => untilNotPending(ask, PENDING_WAITS_MS)

const RefusalBody = Schema.Struct({ code: Schema.String, message: Schema.optionalKey(Schema.String), error: Schema.optionalKey(Schema.String) })

export const refusalOf = ({ status, text }: Exchange, what: string): CellError => {
  const body = Schema.decodeUnknownOption(RefusalBody)(plainJson(text))
  if (status === 404) return new NotServed({ what })
  if (body._tag === "Some" && status !== 503) return new CellRefused({ status, code: body.value.code, message: body.value.message ?? "" })
  return new CellUnavailable({ status })
}

export const documentOf = <A>(schema: Schema.Decoder<A>, what: string, exact: boolean) => (answer: Exchange): Effect.Effect<A, CellError> =>
  answer.status < 200 || answer.status >= 300
    ? Effect.fail(refusalOf(answer, what))
    : Schema.decodeUnknownEffect(schema)(exact ? exactJson(answer.text) : plainJson(answer.text)).pipe(Effect.mapError((issue) => new Undecodable({ what, issue: String(issue) })))

export const withHttp = <Args, A, E>(body: (args: Args) => Effect.Effect<A, E, HttpClient.HttpClient>) =>
  Effect.gen(function* () {
    const http = yield* HttpClient.HttpClient
    return (args: Args): Effect.Effect<A, E> => Effect.provideService(body(args), HttpClient.HttpClient, http)
  })
