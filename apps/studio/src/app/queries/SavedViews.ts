import { Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import type { NornClient } from "../../../../../packages/norn-sdk/src/client.ts"
import { Scope } from "#domain/Account"
import { CellError, Undecodable } from "#domain/Cell"
import { SavedView, StoredView, VIEW_KIND } from "#domain/SavedViews"
import { NornHost, refusalError, unansweredError } from "#services/NornHost"

export const SavedViewsTag = Query.Tag("cell/SavedViews")

const ListPage = Schema.Struct({ items: Schema.Array(Schema.Struct({ id: Schema.String })), cursor: Schema.optionalKey(Schema.NullOr(Schema.String)) })

const Definition = Schema.Struct({ kind: Schema.String, version: Schema.NumberFromString, lifecycle: Schema.optionalKey(Schema.String), payload: Schema.Unknown })

const undecodable = (issue: unknown) => new Undecodable({ what: "The saved views", issue: String(issue) })

const listIds = (client: NornClient): Effect.Effect<readonly string[], CellError> =>
  Effect.gen(function* () {
    const ids: string[] = []
    const seen = new Set<string>()
    let cursor: string | undefined
    for (;;) {
      const at = cursor
      const result = yield* Effect.tryPromise({
        try: (signal) => client.get("/v1/definitions:list", { query: { kind: VIEW_KIND, limit: 50, ...(at === undefined ? {} : { cursor: at }) }, signal }),
        catch: unansweredError("Saved views are"),
      })
      if (result.kind === "refused") return yield* Effect.fail(refusalError(result))
      const page = yield* Schema.decodeUnknownEffect(ListPage)(result.document).pipe(Effect.mapError(undecodable))
      ids.push(...page.items.map(({ id }) => id))
      const next = page.cursor ?? undefined
      if (next === undefined || seen.has(next)) return ids
      seen.add(next)
      cursor = next
    }
  })

const readView = (client: NornClient, scope: Scope, id: string): Effect.Effect<StoredView | undefined, CellError> =>
  Effect.tryPromise({ try: (signal) => client.get("/v1/definitions/{id}", { path: { id }, signal }), catch: unansweredError("Saved views are") }).pipe(
    Effect.flatMap((result): Effect.Effect<StoredView | undefined, CellError> => {
      if (result.kind === "refused") return result.status === 404 ? Effect.succeed(undefined) : Effect.fail(refusalError(result))
      return Schema.decodeUnknownEffect(Definition)(result.document).pipe(
        Effect.flatMap((definition) =>
          definition.kind !== VIEW_KIND || definition.lifecycle === "retired"
            ? Effect.succeed(undefined)
            : Schema.decodeUnknownEffect(SavedView)(definition.payload).pipe(Effect.map((view) => ({ id, version: definition.version, scope, view }))),
        ),
        Effect.mapError(undecodable),
      )
    }),
  )

export class GetTypeViews extends Query.Service<GetTypeViews>()("cell/GetTypeViews", {
  args: Schema.Struct({ scope: Scope, objectType: Schema.String }),
  success: Schema.Array(StoredView),
  error: CellError,
  tags: [SavedViewsTag],
  staleTime: "30 seconds",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType }) => {
        const client = host.client(scope)
        return listIds(client).pipe(
          Effect.flatMap((ids) => Effect.forEach(ids, (id) => readView(client, scope, id), { concurrency: 6 })),
          Effect.map((views) => views.flatMap((view) => (view === undefined || view.view.objectType !== objectType ? [] : [view]))),
        )
      }
    }),
  )
}
