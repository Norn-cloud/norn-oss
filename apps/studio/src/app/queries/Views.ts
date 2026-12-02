import { Query } from "@effect/ui"
import { Effect, Schema } from "effect"
import type { HttpClient } from "effect/http"

import { Scope } from "#domain/Account"
import { CellError, CellUnavailable, Undecodable } from "#domain/Cell"
import { failureWords, type Installed } from "#domain/Definition"
import { SavedView, StoredView, cleanView, duplicateView, newViewId } from "#domain/SavedView"
import { cellGetText, plainJson } from "#services/CellJson"
import { DefinitionsTag, admitDefinition, installDefinition, retireDefinition } from "./Definitions.ts"

const Body = Schema.Struct({
  id: Schema.optionalKey(Schema.String),
  version: Schema.Number,
  lifecycle: Schema.optionalKey(Schema.String),
  updatedAtMs: Schema.optionalKey(Schema.Number),
  payload: SavedView,
  code: Schema.optionalKey(Schema.String),
})
const CodeBody = Schema.Struct({ code: Schema.String })

export const readView = (scope: Scope, id: string): Effect.Effect<StoredView | null, CellError, HttpClient.HttpClient> =>
  cellGetText(scope, `/v1/definitions/${encodeURIComponent(id)}`).pipe(
    Effect.flatMap((answer): Effect.Effect<StoredView | null, CellError> => {
      if (answer.status === 404 && Schema.decodeUnknownOption(CodeBody)(plainJson(answer.text)).pipe((code) => code._tag === "Some" && code.value.code === "definition.not_found")) return Effect.succeed(null)
      if (answer.status !== 200) return Effect.fail(new CellUnavailable({ status: answer.status }))
      return Schema.decodeUnknownEffect(Body)(plainJson(answer.text)).pipe(
        Effect.map((body) =>
          body.lifecycle === "retired"
            ? null
            : { id: body.id ?? id, version: body.version, ...(body.updatedAtMs === undefined ? {} : { updatedAtMs: body.updatedAtMs }), view: body.payload },
        ),
        Effect.mapError((issue) => new Undecodable({ what: "The view", issue: String(issue) })),
      )
    }),
  )

export class GetView extends Query.Service<GetView>()("cell/GetView", {
  args: { scope: Scope, id: Schema.String },
  success: Schema.NullOr(StoredView),
  error: CellError,
  staleTime: "30 seconds",
  tags: [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(({ scope, id }) => readView(scope, id))
}

const unique = Effect.sync(() => crypto.randomUUID().replaceAll("-", "").slice(0, 12))

export const saveView = (scope: Scope, id: string | null, view: SavedView, expectedVersion: number | null): Effect.Effect<Installed, CellError, HttpClient.HttpClient> =>
  Effect.gen(function* () {
    const cleaned = cleanView(view)
    const target = id ?? newViewId(cleaned.objectType, cleaned.title, yield* unique)
    const admission = yield* admitDefinition(scope, "view", target, cleaned)
    if (admission._tag === "Rejected") return { _tag: "Rejected", findings: admission.findings } as const
    return yield* installDefinition(scope, "view", target, cleaned, expectedVersion ?? undefined)
  })

export const duplicateStoredView = (scope: Scope, id: string): Effect.Effect<string, string, HttpClient.HttpClient> =>
  Effect.gen(function* () {
    const stored = yield* readView(scope, id).pipe(Effect.mapError(() => "The view could not be read."))
    if (stored === null) return yield* Effect.fail("This view is no longer saved.")
    const copy = duplicateView(stored.view)
    const target = newViewId(copy.objectType, copy.title, yield* unique)
    const installed = yield* installDefinition(scope, "view", target, copy).pipe(Effect.mapError(() => "The cell did not answer; nothing was saved."))
    if (installed._tag === "Saved") return installed.id
    return yield* Effect.fail(installed._tag === "Conflict" ? "Someone changed this view since the list was read; reload and try again." : failureWords(installed.findings, "The cell refused the change."))
  })

export const retireStoredView = (scope: Scope, id: string, version: number): Effect.Effect<number, string, HttpClient.HttpClient> =>
  retireDefinition(scope, id, version).pipe(
    Effect.mapError(() => "The cell did not answer; nothing was deleted."),
    Effect.flatMap((installed) =>
      installed._tag === "Saved" ? Effect.succeed(installed.version) : Effect.fail(installed._tag === "Conflict" ? "Someone changed this view since the list was read; reload and try again." : failureWords(installed.findings, "The cell refused the change.")),
    ),
  )

export const restoreStoredView = (scope: Scope, id: string, view: SavedView, version: number): Effect.Effect<string, string, HttpClient.HttpClient> =>
  installDefinition(scope, "view", id, view, version).pipe(
    Effect.mapError(() => "The cell did not answer; nothing was restored."),
    Effect.flatMap((installed) =>
      installed._tag === "Saved" ? Effect.succeed(installed.id) : Effect.fail(installed._tag === "Conflict" ? "Someone changed this view since it was deleted." : failureWords(installed.findings, "The cell refused the change.")),
    ),
  )

export const deleteStoredView = (scope: Scope, id: string, version: number): Effect.Effect<{ readonly view: SavedView; readonly version: number }, string, HttpClient.HttpClient> =>
  Effect.gen(function* () {
    const stored = yield* readView(scope, id).pipe(Effect.mapError(() => "The view could not be read."))
    const retired = yield* retireStoredView(scope, id, version)
    return { view: stored?.view ?? { title: "", objectType: "" }, version: retired }
  })
