import { Command, Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { Scope } from "#domain/Account"
import { CellError } from "#domain/Cell"
import { Facets } from "#domain/Lifecycle"
import { cellLive, type CellRead } from "#services/CellRead"
import { NornHost } from "#services/NornHost"

export const StateCountsTag = Query.Tag("cell/StateCounts")

const countsRead = (type: string, property: string): CellRead<Facets> => ({
  what: "State counts",
  schema: Facets,
  ask: (client, signal) => client.get("/v1/objects/{type}:facets", { path: { type }, query: { properties: property }, signal }),
  path: (client) => client.path("/v1/objects/{type}:facets", { path: { type }, query: { properties: property } }),
})

export class GetStateCounts extends Query.StreamService<GetStateCounts>()("cell/GetStateCounts", {
  args: Schema.Struct({ scope: Scope, objectType: Schema.String, property: Schema.String }),
  success: Facets,
  error: CellError,
  tags: [StateCountsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType, property }) => cellLive(host, scope, countsRead(objectType, property))
    }),
  )
}

export class RetryStateCounts extends Command.Service<RetryStateCounts>()("cell/RetryStateCounts", {
  invalidates: () => [StateCountsTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
