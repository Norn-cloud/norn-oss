import { Command, Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { Scope } from "#domain/Account"
import { CellError } from "#domain/Cell"
import { ObjectFindings, ObjectHistory } from "#domain/Evidence"
import { cellLive, type CellRead } from "#services/CellRead"
import { NornHost } from "#services/NornHost"

export const EvidenceTag = Query.Tag("cell/Evidence")

const ObjectArgs = Schema.Struct({ scope: Scope, objectType: Schema.String, objectId: Schema.String })

const historyRead = (type: string, id: string): CellRead<ObjectHistory> => ({
  what: "History",
  schema: ObjectHistory,
  ask: (client, signal) => client.get("/v1/objects/{type}/{id}/history", { path: { type, id }, signal }),
  path: (client) => client.path("/v1/objects/{type}/{id}/history", { path: { type, id } }),
})

const findingsRead = (type: string, id: string): CellRead<ObjectFindings> => ({
  what: "Findings",
  schema: ObjectFindings,
  ask: (client, signal) => client.get("/v1/objects/{type}/{id}/findings", { path: { type, id }, signal }),
  path: (client) => client.path("/v1/objects/{type}/{id}/findings", { path: { type, id } }),
})

export class GetHistory extends Query.StreamService<GetHistory>()("cell/GetHistory", {
  args: ObjectArgs,
  success: ObjectHistory,
  error: CellError,
  tags: [EvidenceTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType, objectId }) => cellLive(host, scope, historyRead(objectType, objectId))
    }),
  )
}

export class GetFindings extends Query.StreamService<GetFindings>()("cell/GetFindings", {
  args: ObjectArgs,
  success: ObjectFindings,
  error: CellError,
  tags: [EvidenceTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType, objectId }) => cellLive(host, scope, findingsRead(objectType, objectId))
    }),
  )
}

export class RetryEvidence extends Command.Service<RetryEvidence>()("cell/RetryEvidence", {
  invalidates: () => [EvidenceTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
