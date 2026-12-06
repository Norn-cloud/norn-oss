import { Command, Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { Scope } from "#domain/Account"
import { CellError, CellRefused, CellUnavailable, Undecodable } from "#domain/Cell"
import { DefinitionsDocument } from "#domain/Workspace"
import { LearningCapabilities } from "#domain/learning/Capabilities"
import { isJson } from "#domain/learning/Read"
import { NornHost, unansweredError, type NornHostShape } from "#services/NornHost"
import type { NornClient, RouteResult } from "../../../../../packages/norn-sdk/src/client.ts"
import { catalogOf } from "../../lib/catalog.ts"

export const LearningTag = Query.Tag("learning/Learning")

export const LearningDiagnostic = Schema.Struct({ code: Schema.String, message: Schema.String, pointer: Schema.NullOr(Schema.String) })

export const LearningRead = Schema.TaggedUnion({
  Served: { document: Schema.Unknown },
  Refused: { status: Schema.Number, code: Schema.String, message: Schema.String, diagnostics: Schema.Array(LearningDiagnostic) },
  NotServed: {},
})
export type LearningRead = typeof LearningRead.Type

const learningRead = (host: NornHostShape, scope: Scope, what: string, ask: (client: NornClient, signal: AbortSignal) => Promise<RouteResult<unknown>>): Effect.Effect<LearningRead, CellError> =>
  Effect.tryPromise({ try: (signal) => ask(host.client(scope), signal), catch: unansweredError(what) }).pipe(
    Effect.flatMap((result): Effect.Effect<LearningRead, CellError> => {
      if (result.kind === "document") return Effect.succeed(LearningRead.cases.Served.make({ document: result.document }))
      if (result.status === 503) return Effect.fail(new CellUnavailable({ status: 503 }))
      return Effect.succeed(
        LearningRead.cases.Refused.make({
          status: result.status,
          code: result.code,
          message: result.message,
          diagnostics: result.diagnostics.map(({ code, message, pointer }) => ({ code, message, pointer })),
        }),
      )
    }),
    Effect.catchTag("NotServed", () => Effect.succeed(LearningRead.cases.NotServed.make({}))),
  )

const LIVE_ARTIFACT = Schema.Struct({ kind: Schema.String, lifecycle: Schema.optional(Schema.Unknown), payload: Schema.Struct({ objectType: Schema.optional(Schema.Struct({ name: Schema.optional(Schema.Unknown) })) }) })

const objectTypeOf = (artifact: unknown): readonly string[] => {
  const decoded = Schema.decodeUnknownOption(LIVE_ARTIFACT)(artifact)
  if (decoded._tag === "None") return []
  const { kind, lifecycle, payload } = decoded.value
  const name = payload.objectType?.name
  return kind === "entity" && lifecycle !== "retired" && typeof name === "string" && name !== "" ? [name] : []
}

const publishedOf = (body: unknown): readonly string[] => {
  const raw: unknown = isJson(body) ? body["publishedQuestions"] : undefined
  return Array.isArray(raw) ? raw.flatMap((name: unknown) => (typeof name === "string" && name !== "" ? [name] : [])) : []
}

export class GetLearningCapabilities extends Query.Service<GetLearningCapabilities>()("learning/GetLearningCapabilities", {
  args: Scope,
  success: LearningCapabilities,
  error: CellError,
  staleTime: "1 minute",
  tags: [LearningTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) =>
        host.readJson(scope, "/v1/definitions").pipe(
          Effect.flatMap(({ status, body }): Effect.Effect<LearningCapabilities, CellError> => {
            if (status === 404 || status === 503) return Effect.succeed(LearningCapabilities.cases.NotLive.make({}))
            if (status < 200 || status >= 300) {
              const code: unknown = isJson(body) ? body["code"] : undefined
              const message: unknown = isJson(body) ? body["message"] : undefined
              return Effect.fail(typeof code === "string" ? new CellRefused({ status, code, message: typeof message === "string" ? message : "" }) : new CellUnavailable({ status }))
            }
            return Schema.decodeUnknownEffect(DefinitionsDocument)(body).pipe(
              Effect.mapError((issue) => new Undecodable({ what: "The definitions", issue: String(issue) })),
              Effect.map(({ artifacts }) => {
                const lawTitles: Record<string, string> = {}
                for (const concept of catalogOf(artifacts).concepts) {
                  for (const law of concept.laws) lawTitles[law.id] = law.title ?? law.rationale
                }
                return LearningCapabilities.cases.Live.make({ objectTypes: artifacts.flatMap(objectTypeOf), publishedQuestions: publishedOf(body), lawTitles })
              }),
            )
          }),
        )
    }),
  )
}

export const ListLearningArgs = Schema.Struct({ scope: Scope, objectType: Schema.String, filter: Schema.NullOr(Schema.String), after: Schema.NullOr(Schema.String) })
export type ListLearningArgs = typeof ListLearningArgs.Type

export const PAGE_LIMIT = 50

export class ListLearning extends Query.Service<ListLearning>()("learning/ListLearning", {
  args: ListLearningArgs,
  success: LearningRead,
  error: CellError,
  staleTime: "30 seconds",
  tags: [LearningTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType, filter, after }) =>
        learningRead(host, scope, `The ${objectType} records`, (client, signal) =>
          client.get("/v1/objects/{type}", {
            path: { type: objectType },
            query: { limit: PAGE_LIMIT, ...(filter === null ? {} : { filter }), ...(after === null ? {} : { after }) },
            signal,
          }),
        )
    }),
  )
}

export class GetLearningRecord extends Query.Service<GetLearningRecord>()("learning/GetLearningRecord", {
  args: Schema.Struct({ scope: Scope, objectType: Schema.String, id: Schema.String }),
  success: LearningRead,
  error: CellError,
  staleTime: "30 seconds",
  tags: [LearningTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType, id }) =>
        learningRead(host, scope, `The ${objectType} record`, (client, signal) => client.get("/v1/objects/{type}/{id}", { path: { type: objectType, id }, signal }))
    }),
  )
}

export class GetLearningAnswer extends Query.Service<GetLearningAnswer>()("learning/GetLearningAnswer", {
  args: Schema.Struct({ scope: Scope, question: Schema.String }),
  success: LearningRead,
  error: CellError,
  staleTime: "30 seconds",
  tags: [LearningTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, question }) =>
        learningRead(host, scope, `The ${question} answer`, (client, signal) => client.get("/v1/questions/{question}/answer", { path: { question }, signal }))
    }),
  )
}

export const CreateAction = Schema.Struct({ actionId: Schema.String, title: Schema.String, effect: Schema.optional(Schema.NullOr(Schema.String)) })
export type CreateAction = typeof CreateAction.Type

export class GetCreateActions extends Query.Service<GetCreateActions>()("learning/GetCreateActions", {
  args: Schema.Struct({ scope: Scope, objectKind: Schema.String }),
  success: Schema.Array(CreateAction),
  error: CellError,
  staleTime: "15 seconds",
  tags: [LearningTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectKind }) =>
        Effect.tryPromise({ try: (signal) => host.client(scope).listActions({ objectKind }, signal), catch: unansweredError("Actions") }).pipe(
          Effect.flatMap((catalog): Effect.Effect<readonly CreateAction[], CellError> => {
            switch (catalog.kind) {
              case "catalog":
                return Schema.decodeUnknownEffect(Schema.Array(CreateAction))(catalog.items).pipe(
                  Effect.map((items) => items.filter((item) => item.effect !== "fire_transition")),
                  Effect.mapError((issue) => new Undecodable({ what: "The actions", issue: String(issue) })),
                )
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

export class RefreshLearning extends Command.Service<RefreshLearning>()("learning/RefreshLearning", {
  invalidates: () => [LearningTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}

export const LearningLayers = [GetLearningCapabilities.layer, ListLearning.layer, GetLearningRecord.layer, GetLearningAnswer.layer, GetCreateActions.layer, RefreshLearning.layer] as const
