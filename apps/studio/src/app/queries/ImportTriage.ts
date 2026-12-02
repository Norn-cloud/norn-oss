import { Command, Query } from "@effect/ui"
import { Effect, Schedule, Schema, Stream } from "effect"

import { Scope } from "#domain/Account"
import { CellError, CellRefused, CellUnavailable, Undecodable } from "#domain/Cell"
import { ImportTriage, mediaSourceOf, TriageBatch } from "#domain/ImportTriage"
import { hostFetch, NornHost, unansweredError } from "#services/NornHost"

export const ImportTriageTag = Query.Tag("cell/ImportTriage")

export const TRIAGE_REFRESH = "10 seconds"

const Refusal = Schema.Struct({ code: Schema.optionalKey(Schema.String), message: Schema.optionalKey(Schema.String) })

export class GetImportTriage extends Query.StreamService<GetImportTriage>()("cell/GetImportTriage", {
  args: Scope,
  success: ImportTriage,
  error: CellError,
  tags: [ImportTriageTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) =>
        Stream.fromEffectSchedule(
          host.readJson(scope, "/v1/imports/triage").pipe(
            Effect.flatMap(({ status, body }): Effect.Effect<ImportTriage, CellError> => {
              const refusal = Schema.decodeUnknownOption(Refusal)(body)
              const code = refusal._tag === "Some" ? refusal.value.code : undefined
              if (status === 404 || status === 503 || code === "route.not_found") return Effect.succeed(ImportTriage.cases.NotServed.make({}))
              if (status < 200 || status >= 300) {
                return Effect.fail(code === undefined ? new CellUnavailable({ status }) : new CellRefused({ status, code, message: refusal._tag === "Some" ? (refusal.value.message ?? "") : "" }))
              }
              return Schema.decodeUnknownEffect(TriageBatch)(body).pipe(
                Effect.map((batch) => ImportTriage.cases.Served.make({ batch })),
                Effect.mapError((issue) => new Undecodable({ what: "The import triage batch", issue: String(issue) })),
              )
            }),
          ),
          Schedule.spaced(TRIAGE_REFRESH),
        )
    }),
  )
}

export class RetryImportTriage extends Command.Service<RetryImportTriage>()("cell/RetryImportTriage", {
  invalidates: () => [ImportTriageTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}

export class GetOfferedActions extends Query.Service<GetOfferedActions>()("cell/GetOfferedActions", {
  args: Scope,
  success: Schema.Array(Schema.String),
  error: CellError,
  staleTime: "15 seconds",
  tags: [ImportTriageTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) =>
        Effect.tryPromise({ try: (signal) => host.client(scope).listActions({}, signal), catch: unansweredError("Actions") }).pipe(
          Effect.flatMap((catalog): Effect.Effect<readonly string[], CellError> => {
            switch (catalog.kind) {
              case "catalog":
                return Effect.succeed(catalog.items.map((item) => item.actionId))
              case "stale":
                return Effect.fail(new CellRefused({ status: 409, code: "defs.stale", message: "The cell's definitions changed." }))
              case "refused":
                return Effect.fail(new CellRefused({ status: catalog.status, code: catalog.code, message: catalog.message }))
            }
          }),
        )
    }),
  )
}

const ScanAnswer = Schema.Struct({ getUrl: Schema.String })

const browserFetch = (input: string, init?: RequestInit) => globalThis.fetch(input, init)

export class GetTriageMedia extends Query.Service<GetTriageMedia>()("cell/GetTriageMedia", {
  args: Schema.Struct({ scope: Scope, uri: Schema.String }),
  success: Schema.String,
  error: CellError,
  staleTime: "4 minutes",
}) {
  static readonly layer = this.toLayer(({ scope, uri }) => {
    const source = mediaSourceOf(uri)
    const fetch = hostFetch(browserFetch, scope)
    const scoped = (path: string) => `${path}${path.includes("?") ? "&" : "?"}${new URLSearchParams(scope)}`
    switch (source.kind) {
      case "data-uri":
        return Effect.succeed(source.url)
      case "rejected":
        return Effect.fail(new CellRefused({ status: 0, code: "media.rejected", message: source.reason }))
      case "cell-media":
        return Effect.tryPromise({
          try: async (signal) => {
            const response = await fetch(scoped(source.path), { headers: { accept: "image/*,application/octet-stream" }, signal })
            if (!response.ok) throw new CellUnavailable({ status: response.status })
            return URL.createObjectURL(await response.blob())
          },
          catch: unansweredError("The artifact media"),
        })
      case "cell-scan":
        return Effect.tryPromise({
          try: async (signal) => {
            const response = await fetch(scoped("/v1/uploads:read"), { method: "POST", headers: { accept: "application/json", "content-type": "application/json" }, body: JSON.stringify({ uri: source.uri }), signal })
            if (!response.ok) throw new CellUnavailable({ status: response.status })
            const body: unknown = await response.json()
            return body
          },
          catch: unansweredError("The artifact media"),
        }).pipe(
          Effect.flatMap((body) => Schema.decodeUnknownEffect(ScanAnswer)(body).pipe(Effect.mapError((issue) => new Undecodable({ what: "The artifact media", issue: String(issue) })))),
          Effect.map(({ getUrl }) => getUrl),
        )
    }
  })
}
