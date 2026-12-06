import { Command, Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { Scope } from "#domain/Account"
import { CellError } from "#domain/Cell"
import { TransformLineage, TransformPage, TransformPlan } from "#domain/Transforms"
import { cellGet } from "#services/CellRead"
import { NornHost } from "#services/NornHost"

export const TransformsTag = Query.Tag("cell/Transforms")

export const TRANSFORM_PAGE_SIZE = 50

export class GetTransformRows extends Query.Service<GetTransformRows>()("cell/GetTransformRows", {
  args: Schema.Struct({ scope: Scope, id: Schema.String, after: Schema.NullOr(Schema.String) }),
  success: TransformPage,
  error: CellError,
  staleTime: "30 seconds",
  tags: [TransformsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, id, after }) =>
        cellGet(host, scope, {
          what: "Transform rows",
          schema: TransformPage,
          ask: (client, signal) =>
            client.get("/v1/transforms/{transform}/rows", { path: { transform: id }, query: after === null ? { limit: TRANSFORM_PAGE_SIZE } : { limit: TRANSFORM_PAGE_SIZE, after }, signal }),
        })
    }),
  )
}

export class GetTransformLineage extends Query.Service<GetTransformLineage>()("cell/GetTransformLineage", {
  args: Schema.Struct({ scope: Scope, id: Schema.String, rowId: Schema.String }),
  success: TransformLineage,
  error: CellError,
  staleTime: "30 seconds",
  tags: [TransformsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, id, rowId }) =>
        cellGet(host, scope, {
          what: "Transform lineage",
          schema: TransformLineage,
          ask: (client, signal) => client.get("/v1/transforms/{transform}/rows/{row}/lineage", { path: { transform: id, row: rowId }, signal }),
        })
    }),
  )
}

export class GetTransformPlan extends Query.Service<GetTransformPlan>()("cell/GetTransformPlan", {
  args: Schema.Struct({ scope: Scope, id: Schema.String }),
  success: TransformPlan,
  error: CellError,
  staleTime: "30 seconds",
  tags: [TransformsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, id }) =>
        cellGet(host, scope, {
          what: "Transform plans",
          schema: TransformPlan,
          ask: (client, signal) => client.get("/v1/transforms/{transform}/plan", { path: { transform: id }, signal }),
        })
    }),
  )
}

export class RetryTransform extends Command.Service<RetryTransform>()("cell/RetryTransform", {
  invalidates: () => [TransformsTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
