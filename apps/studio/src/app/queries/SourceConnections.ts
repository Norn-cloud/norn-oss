import { Command, Query } from "@effect/ui"
import { Effect } from "effect"

import { Scope } from "#domain/Account"
import { CellError } from "#domain/Cell"
import { CONNECTION_TYPE, SourceConnections } from "#domain/Connections"
import { cellGet } from "#services/CellRead"
import { NornHost } from "#services/NornHost"

export const SourceConnectionsTag = Query.Tag("cell/SourceConnections")

export class GetSourceConnections extends Query.Service<GetSourceConnections>()("cell/GetSourceConnections", {
  args: Scope,
  success: SourceConnections,
  error: CellError,
  staleTime: "10 seconds",
  tags: [SourceConnectionsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) =>
        cellGet(host, scope, {
          what: "Source connections",
          schema: SourceConnections,
          ask: (client, signal) => client.get("/v1/objects/{type}", { path: { type: CONNECTION_TYPE }, query: { limit: 200 }, signal }),
        })
    }),
  )
}

export class RetrySourceConnections extends Command.Service<RetrySourceConnections>()("cell/RetrySourceConnections", {
  invalidates: () => [SourceConnectionsTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
