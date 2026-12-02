import { Command, Query } from "@effect/ui"
import { Effect } from "effect"

import { Scope } from "#domain/Account"
import { CellError } from "#domain/Cell"
import { Inbox } from "#domain/Inbox"
import { cellLive, type CellRead } from "#services/CellRead"
import { NornHost } from "#services/NornHost"

export const InboxTag = Query.Tag("cell/Inbox")

export const InboxRead: CellRead<Inbox> = {
  what: "The inbox",
  schema: Inbox,
  ask: (client, signal) => client.get("/v1/inbox", { signal }),
  path: (client) => client.path("/v1/inbox"),
}

export class GetInbox extends Query.StreamService<GetInbox>()("cell/GetInbox", {
  args: Scope,
  success: Inbox,
  error: CellError,
  tags: [InboxTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) => cellLive(host, scope, InboxRead)
    }),
  )
}

export class RetryInbox extends Command.Service<RetryInbox>()("cell/RetryInbox", {
  invalidates: () => [InboxTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
