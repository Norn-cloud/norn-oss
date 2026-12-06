import { Command, Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { Scope } from "#domain/Account"
import { CellError, CellRefused, CellUnavailable, Undecodable } from "#domain/Cell"
import { DefinitionsDocument, Workspace } from "#domain/Workspace"
import { NornHost } from "#services/NornHost"
import { NO_HOST_ERROR } from "../../../../../packages/norn-sdk/src/client.ts"

export const WorkspaceTag = Query.Tag("studio/Workspace")

const RefusalBody = Schema.Struct({ code: Schema.optional(Schema.String), message: Schema.optional(Schema.String), error: Schema.optional(Schema.String) })

const noHost = (body: unknown): boolean => Schema.decodeUnknownOption(RefusalBody)(body).pipe((found) => found._tag === "Some" && found.value.error === NO_HOST_ERROR)

export class GetWorkspace extends Query.Service<GetWorkspace>()("studio/GetWorkspace", {
  args: Schema.NullOr(Scope),
  success: Workspace,
  error: CellError,
  staleTime: "5 minutes",
  tags: [WorkspaceTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) => {
        if (scope === null) return Effect.succeed(Workspace.cases.Recorded.make({}))
        return host.readJson(scope, "/v1/definitions").pipe(
          Effect.flatMap(({ status, body }): Effect.Effect<Workspace, CellError> => {
            if (status === 404 || (status === 503 && noHost(body))) return Effect.succeed(Workspace.cases.Recorded.make({}))
            if (status < 200 || status >= 300) {
              const refusal = Schema.decodeUnknownOption(RefusalBody)(body)
              return Effect.fail(
                refusal._tag === "Some" && refusal.value.code !== undefined && status !== 503
                  ? new CellRefused({ status, code: refusal.value.code, message: refusal.value.message ?? "" })
                  : new CellUnavailable({ status }),
              )
            }
            if (body === undefined) return Effect.succeed(Workspace.cases.Recorded.make({}))
            return Schema.decodeUnknownEffect(DefinitionsDocument)(body).pipe(
              Effect.map(({ artifacts }) => Workspace.cases.Live.make({ scope, artifacts })),
              Effect.mapError((issue) => new Undecodable({ what: "The definitions", issue: String(issue) })),
            )
          }),
        )
      }
    }),
  )
}

export class RetryWorkspace extends Command.Service<RetryWorkspace>()("studio/RetryWorkspace", {
  invalidates: () => [WorkspaceTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
