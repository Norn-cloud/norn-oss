import { Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { Scope } from "#domain/Account"
import { ActionSummary } from "#domain/ActionForm"
import { CellError, CellRefused, Undecodable } from "#domain/Cell"
import { NornHost, unansweredError } from "#services/NornHost"

export class GetActionCatalog extends Query.Service<GetActionCatalog>()("norn/GetActionCatalog", {
  args: Scope,
  success: Schema.Array(ActionSummary),
  error: CellError,
  staleTime: "60 seconds",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) =>
        Effect.tryPromise({ try: (signal) => host.client(scope).listActions({}, signal), catch: unansweredError("Actions") }).pipe(
          Effect.flatMap((catalog): Effect.Effect<readonly ActionSummary[], CellError> => {
            switch (catalog.kind) {
              case "catalog":
                return Schema.decodeUnknownEffect(Schema.Array(ActionSummary))(catalog.items).pipe(Effect.mapError((issue) => new Undecodable({ what: "The actions", issue: String(issue) })))
              case "stale":
                return Effect.fail(new CellRefused({ status: 409, code: "defs.stale", message: "The cell's definitions changed." }))
              case "refused":
                return Effect.fail(new CellRefused({ status: catalog.status, code: catalog.code, message: catalog.message }))
            }
          }),
        )
    }),
  )
}
