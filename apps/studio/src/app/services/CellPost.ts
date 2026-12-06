import { Context, Effect, Layer, Schema } from "effect"

import { parseExactJson } from "../../../../../packages/norn-sdk/src/exact-json.ts"
import { readRefusal } from "../../../../../packages/norn-sdk/src/client.ts"
import type { Scope } from "#domain/Account"
import { CellUnavailable, NotServed, Undecodable, type CellError } from "#domain/Cell"
import { hostFetch, refusalError } from "./NornHost.ts"

type Fetch = (input: string, init?: RequestInit) => Promise<Response>

export interface CellPostShape {
  readonly post: (scope: Scope, path: string, body: unknown, what: string) => Effect.Effect<unknown, CellError>
  readonly put: (url: string, headers: Readonly<Record<string, string>>, file: File) => Effect.Effect<void, CellUnavailable>
}

export const STEP_MS = 90_000

export const makeCellPost = (fetcher: Fetch): CellPostShape => ({
  post: (scope, path, body, what) =>
    Effect.tryPromise({
      try: async (signal) => {
        const response = await hostFetch(fetcher, scope)(`${path}?${new URLSearchParams(scope)}`, {
          method: "POST",
          headers: { accept: "application/json", "content-type": "application/json" },
          body: JSON.stringify(body),
          signal: AbortSignal.any([signal, AbortSignal.timeout(STEP_MS)]),
        })
        return { status: response.status, ok: response.ok, text: await response.text() }
      },
      catch: () => new CellUnavailable({ status: 0 }),
    }).pipe(
      Effect.flatMap(({ status, ok, text }): Effect.Effect<unknown, CellError> => {
        if (ok) {
          const document = parseExactJson(text)
          return document === undefined ? Effect.fail(new Undecodable({ what, issue: "not JSON" })) : Effect.succeed(document)
        }
        if (status === 404) return Effect.fail(new NotServed({ what }))
        const refusal = readRefusal(status, text)
        return Effect.fail(refusal === null ? new CellUnavailable({ status }) : refusalError(refusal))
      }),
    ),
  put: (url, headers, file) =>
    Effect.tryPromise({
      try: (signal) => fetcher(url, { method: "PUT", headers, body: file, signal: AbortSignal.any([signal, AbortSignal.timeout(STEP_MS)]) }),
      catch: () => new CellUnavailable({ status: 0 }),
    }).pipe(Effect.flatMap((response) => (response.ok ? Effect.void : Effect.fail(new CellUnavailable({ status: response.status }))))),
})

export class CellPost extends Context.Service<CellPost, CellPostShape>()("studio/CellPost") {
  static readonly layer = Layer.sync(CellPost, () => makeCellPost((input, init) => globalThis.fetch(input, init)))
}

export const decodeAs = <A>(schema: Schema.Decoder<A>, what: string) => (document: unknown): Effect.Effect<A, CellError> =>
  Schema.decodeUnknownEffect(schema)(document).pipe(Effect.mapError((issue) => new Undecodable({ what, issue: String(issue) })))
