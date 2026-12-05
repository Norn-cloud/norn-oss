import { Query } from "@effect/ui"
import { Effect, Schema } from "effect"
import type { HttpClient } from "effect/http"

import { Scope } from "#domain/Account"
import { CellError, CellUnavailable, Undecodable } from "#domain/Cell"
import { Dashboard, StoredDashboard, dashboardId, duplicateDashboard } from "#domain/Dashboard"
import { failureWords, type Installed } from "#domain/Definition"
import { cellGetText, plainJson } from "#services/CellJson"
import { DefinitionsTag, admitDefinition, installDefinition, retireDefinition } from "./Definitions.ts"

const Body = Schema.Struct({ id: Schema.optionalKey(Schema.String), version: Schema.Number, lifecycle: Schema.optionalKey(Schema.String), payload: Dashboard, code: Schema.optionalKey(Schema.String) })
const CodeBody = Schema.Struct({ code: Schema.String })

export const readDashboard = (scope: Scope, id: string): Effect.Effect<StoredDashboard | null, CellError, HttpClient.HttpClient> =>
  cellGetText(scope, `/v1/definitions/${encodeURIComponent(id)}`).pipe(
    Effect.flatMap((answer): Effect.Effect<StoredDashboard | null, CellError> => {
      if (answer.status === 404 && Schema.decodeUnknownOption(CodeBody)(plainJson(answer.text)).pipe((code) => code._tag === "Some" && code.value.code === "definition.not_found")) return Effect.succeed(null)
      if (answer.status !== 200) return Effect.fail(new CellUnavailable({ status: answer.status }))
      return Schema.decodeUnknownEffect(Body)(plainJson(answer.text)).pipe(
        Effect.map((body) => (body.lifecycle === "retired" ? null : { id: body.id ?? id, version: body.version, dashboard: body.payload })),
        Effect.mapError((issue) => new Undecodable({ what: "The dashboard", issue: String(issue) })),
      )
    }),
  )

export class GetDashboard extends Query.Service<GetDashboard>()("cell/GetDashboard", {
  args: { scope: Scope, id: Schema.String },
  success: Schema.NullOr(StoredDashboard),
  error: CellError,
  staleTime: "30 seconds",
  tags: [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(({ scope, id }) => readDashboard(scope, id))
}

const unique = Effect.sync(() => crypto.randomUUID().replaceAll("-", "").slice(0, 12))

export const saveDashboard = (scope: Scope, id: string | null, dashboard: Dashboard, expectedVersion: number | null): Effect.Effect<Installed, CellError, HttpClient.HttpClient> =>
  Effect.gen(function* () {
    const target = id ?? dashboardId(dashboard.title, yield* unique)
    const payload: Dashboard = { ...dashboard, origin: { by: "studio" } }
    const admission = yield* admitDefinition(scope, "dashboard", target, payload)
    if (admission._tag === "Rejected") return { _tag: "Rejected", findings: admission.findings } as const
    return yield* installDefinition(scope, "dashboard", target, payload, expectedVersion ?? undefined)
  })

export const duplicateStored = (scope: Scope, id: string): Effect.Effect<string, string, HttpClient.HttpClient> =>
  Effect.gen(function* () {
    const stored = yield* readDashboard(scope, id).pipe(Effect.mapError(() => "The dashboard could not be read."))
    if (stored === null) return yield* Effect.fail("This dashboard is no longer saved.")
    const copy = duplicateDashboard(stored.dashboard)
    const target = dashboardId(copy.title, yield* unique)
    const installed = yield* installDefinition(scope, "dashboard", target, copy).pipe(Effect.mapError(() => "The cell did not answer; nothing was saved."))
    if (installed._tag === "Saved") return installed.id
    return yield* Effect.fail(installed._tag === "Conflict" ? "Someone changed this dashboard since the list was read; reload and try again." : failureWords(installed.findings, "The cell refused the change."))
  })

export const retireStored = (scope: Scope, id: string, version: number): Effect.Effect<number, string, HttpClient.HttpClient> =>
  retireDefinition(scope, id, version).pipe(
    Effect.mapError(() => "The cell did not answer; nothing was deleted."),
    Effect.flatMap((installed) =>
      installed._tag === "Saved" ? Effect.succeed(installed.version) : Effect.fail(installed._tag === "Conflict" ? "Someone changed this dashboard since the list was read; reload and try again." : failureWords(installed.findings, "The cell refused the change.")),
    ),
  )

export const restoreStored = (scope: Scope, id: string, dashboard: Dashboard, version: number): Effect.Effect<string, string, HttpClient.HttpClient> =>
  installDefinition(scope, "dashboard", id, dashboard, version).pipe(
    Effect.mapError(() => "The cell did not answer; nothing was restored."),
    Effect.flatMap((installed) => (installed._tag === "Saved" ? Effect.succeed(installed.id) : Effect.fail(installed._tag === "Conflict" ? "Someone changed this dashboard since it was deleted." : failureWords(installed.findings, "The cell refused the change.")))),
  )

export const deleteStored = (scope: Scope, id: string, version: number): Effect.Effect<{ readonly dashboard: Dashboard; readonly version: number }, string, HttpClient.HttpClient> =>
  Effect.gen(function* () {
    const stored = yield* readDashboard(scope, id).pipe(Effect.mapError(() => "The dashboard could not be read."))
    const retired = yield* retireStored(scope, id, version)
    return { dashboard: stored?.dashboard ?? { title: "", tiles: [] }, version: retired }
  })
