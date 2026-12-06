import { Effect, Schema } from "effect"
import { Query } from "@effect/ui"

import { Scope } from "#domain/Account"
import { CellError, CellRefused, Undecodable } from "#domain/Cell"
import { NornHost, unansweredError } from "./NornHost.ts"

export const Affordance = Schema.Struct({
  actionId: Schema.String,
  title: Schema.String,
  description: Schema.optional(Schema.NullOr(Schema.String)),
  objectKind: Schema.String,
  objectIdField: Schema.String,
})
export type Affordance = typeof Affordance.Type

export const AffordancesArgs = Schema.Struct({ scope: Scope, objectKind: Schema.String, objectId: Schema.String })

export class Affordances extends Query.Service<Affordances>()("norn/Affordances", {
  args: AffordancesArgs,
  success: Schema.Array(Affordance),
  error: CellError,
  staleTime: "15 seconds",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectKind, objectId }) =>
        Effect.tryPromise({ try: (signal) => host.client(scope).listActions({ objectKind, objectId }, signal), catch: unansweredError("Actions") }).pipe(
          Effect.flatMap((catalog): Effect.Effect<readonly Affordance[], CellError> => {
            switch (catalog.kind) {
              case "catalog":
                return Schema.decodeUnknownEffect(Schema.Array(Affordance))(catalog.items).pipe(Effect.mapError((issue) => new Undecodable({ what: "The actions", issue: String(issue) })))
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

export const offers = (affordances: readonly Affordance[], actionId: string): Affordance | undefined =>
  affordances.find((affordance) => affordance.actionId === actionId)
