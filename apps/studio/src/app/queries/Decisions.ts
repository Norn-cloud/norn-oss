import { Command, Query } from "@effect/ui"
import { Clock, Effect, Stream } from "effect"

import { Scope } from "#domain/Account"
import { CellError } from "#domain/Cell"
import { DecisionsPage, Received, RequestedPage } from "#domain/Decisions"
import { cellLive, type CellRead } from "#services/CellRead"
import { NornHost } from "#services/NornHost"

export const DecisionsTag = Query.Tag("cell/Decisions")

export const DecisionsRead: CellRead<DecisionsPage> = {
  what: "Decisions",
  schema: DecisionsPage,
  ask: (client, signal) => client.get("/v1/decisions", { query: { state: "pending" }, signal }),
  path: (client) => client.path("/v1/decisions", { query: { state: "pending" } }),
}

export const RequestedRead: CellRead<RequestedPage> = {
  what: "Your requests",
  schema: RequestedPage,
  ask: (client, signal) => client.get("/v1/decisions:requested", { signal }),
  path: (client) => client.path("/v1/decisions:requested"),
}

const stamped = <A>(stream: Stream.Stream<A, CellError>) => stream.pipe(Stream.mapEffect((page) => Effect.map(Clock.currentTimeMillis, (receivedAtMs) => ({ page, receivedAtMs }))))

export class GetDecisions extends Query.StreamService<GetDecisions>()("cell/GetDecisions", {
  args: Scope,
  success: Received(DecisionsPage),
  error: CellError,
  tags: [DecisionsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) => stamped(cellLive(host, scope, DecisionsRead))
    }),
  )
}

export class GetRequested extends Query.StreamService<GetRequested>()("cell/GetRequested", {
  args: Scope,
  success: Received(RequestedPage),
  error: CellError,
  tags: [DecisionsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) => stamped(cellLive(host, scope, RequestedRead))
    }),
  )
}

export class RetryDecisions extends Command.Service<RetryDecisions>()("cell/RetryDecisions", {
  invalidates: () => [DecisionsTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
