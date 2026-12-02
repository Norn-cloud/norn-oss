import { Command, Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { Scope } from "#domain/Account"
import { CellError } from "#domain/Cell"
import { Run } from "#domain/Runs"
import { cellLive, type CellRead } from "#services/CellRead"
import { NornHost } from "#services/NornHost"

export const RunTag = Query.Tag("cell/Run")

const runRead = (id: string): CellRead<Run> => ({
  what: "The run",
  schema: Run,
  ask: (client, signal) => client.get("/v1/runs/{id}", { path: { id }, signal }),
  path: (client) => client.path("/v1/runs/{id}", { path: { id } }),
})

export class GetRun extends Query.StreamService<GetRun>()("cell/GetRun", {
  args: Schema.Struct({ scope: Scope, id: Schema.String }),
  success: Run,
  error: CellError,
  tags: [RunTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, id }) => cellLive(host, scope, runRead(id))
    }),
  )
}

export class RetryRun extends Command.Service<RetryRun>()("cell/RetryRun", {
  invalidates: () => [RunTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
