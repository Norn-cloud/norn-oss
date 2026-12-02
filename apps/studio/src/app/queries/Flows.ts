import { Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { Scope } from "#domain/Account"
import { CellError, Undecodable } from "#domain/Cell"
import { CheckerAbsent, CheckResult } from "#domain/flows/Check"
import { FlowDefinition, FlowList, RunTypeFlow, runTypeFlows } from "#domain/flows/Workflows"
import { ArtifactEnvelope } from "#domain/Workspace"
import { cellGet, type CellRead } from "#services/CellRead"
import { NornHost } from "#services/NornHost"

export const FlowsTag = Query.Tag("cell/Flows")

export const FlowsRead: CellRead<FlowList> = {
  what: "Automations",
  schema: FlowList,
  ask: (client, signal) => client.get("/v1/definitions:list", { query: { kind: "flow", limit: 50 }, signal }),
}

const flowDefinition = (id: string): CellRead<typeof FlowDefinition.Type> => ({
  what: "An automation",
  schema: FlowDefinition,
  ask: (client, signal) => client.get("/v1/definitions/{id}", { path: { id }, signal }),
})

export class GetFlows extends Query.Service<GetFlows>()("cell/GetFlows", {
  args: Scope,
  success: FlowList,
  error: CellError,
  staleTime: "30 seconds",
  tags: [FlowsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) => cellGet(host, scope, FlowsRead)
    }),
  )
}

export class GetRunTypeFlows extends Query.Service<GetRunTypeFlows>()("cell/GetRunTypeFlows", {
  args: Scope,
  success: Schema.Array(RunTypeFlow),
  error: CellError,
  staleTime: "5 minutes",
  tags: [FlowsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) =>
        cellGet(host, scope, FlowsRead).pipe(
          Effect.flatMap(({ items }) => Effect.forEach(items, ({ id }) => cellGet(host, scope, flowDefinition(id)), { concurrency: 4 })),
          Effect.map((definitions) => runTypeFlows(definitions.map(({ payload }) => payload))),
        )
    }),
  )
}

const recordedSources = (): readonly string[] =>
  Object.values(import.meta.glob<string>("../../../../../registry/core/artifacts/*.json", { query: "?raw", import: "default", eager: true }))

export class GetRecordedDefinitions extends Query.Service<GetRecordedDefinitions>()("studio/GetRecordedDefinitions", {
  success: Schema.Array(ArtifactEnvelope),
  error: Undecodable,
  staleTime: "Infinity",
}) {
  static readonly layer = this.toLayer(() =>
    Effect.try({ try: () => recordedSources().map((source): unknown => JSON.parse(source)), catch: () => new Undecodable({ what: "The recording", issue: "it could not be read" }) }).pipe(
      Effect.flatMap((documents) => Schema.decodeUnknownEffect(Schema.Array(ArtifactEnvelope))(documents)),
      Effect.mapError((error) => (error instanceof Undecodable ? error : new Undecodable({ what: "The recording", issue: String(error) }))),
    ),
  )
}

interface CheckerModule {
  readonly default: (input?: unknown) => Promise<unknown>
  readonly checkArtifactSet: (artifactsJson: string, contextJson: string) => string
}

const checkerModules = (): Readonly<Record<string, () => Promise<CheckerModule>>> => import.meta.glob<CheckerModule>("../../checker/norn_checker_wasm.js")

let loading: Promise<CheckerModule> | undefined

const loadChecker = (): Promise<CheckerModule> => {
  if (loading !== undefined) return loading
  const load = Object.values(checkerModules())[0]
  if (load === undefined) return Promise.reject(new Error("absent"))
  const started = load().then(async (module) => {
    await module.default()
    return module
  })
  started.catch(() => {
    loading = undefined
  })
  loading = started
  return started
}

export class CheckDefinitions extends Query.Service<CheckDefinitions>()("studio/CheckDefinitions", {
  args: Schema.Struct({ artifacts: Schema.String }),
  success: CheckResult,
  error: CheckerAbsent,
  staleTime: "Infinity",
}) {
  static readonly layer = this.toLayer(({ artifacts }) =>
    Effect.tryPromise({ try: () => loadChecker(), catch: () => new CheckerAbsent({ reason: "The checker is not part of this build" }) }).pipe(
      Effect.flatMap((module) => Effect.try({ try: (): unknown => JSON.parse(module.checkArtifactSet(artifacts, "null")), catch: () => new CheckerAbsent({ reason: "The checker could not read these definitions" }) })),
      Effect.flatMap((document) => Schema.decodeUnknownEffect(CheckResult)(document).pipe(Effect.mapError(() => new CheckerAbsent({ reason: "The checker answered with an unknown document" })))),
    ),
  )
}
