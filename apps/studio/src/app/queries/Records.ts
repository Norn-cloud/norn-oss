import { Command, Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { parseExactJson } from "../../../../../packages/norn-sdk/src/exact-json.ts"
import { Scope } from "#domain/Account"
import { CellError, CellUnavailable, NotServed, Undecodable } from "#domain/Cell"
import { ObjectPage, Predicate, RecordsQuery, SNAPSHOT_MOVED, queryParams } from "#domain/Records"
import { Quarantined } from "#domain/Quarantine"
import { RecordsPage as PreviewPage } from "#domain/SavedView"
import { cellGetText, documentOf } from "#services/CellJson"
import { cellGet, type CellRead } from "#services/CellRead"
import { NornHost, refusalError, unansweredError } from "#services/NornHost"

export const RecordsTag = Query.Tag("cell/Records")

export const RecordsSource = Schema.TaggedUnion({
  Live: { scope: Scope },
  Recorded: {},
})
export type RecordsSource = typeof RecordsSource.Type

export const QueryDiagnostic = Schema.Struct({ code: Schema.String, message: Schema.String, pointer: Schema.NullOr(Schema.String) })
export type QueryDiagnostic = typeof QueryDiagnostic.Type

export const RecordsRead = Schema.TaggedUnion({
  Page: { page: ObjectPage, recorded: Schema.Boolean },
  Refused: { status: Schema.Number, code: Schema.String, message: Schema.String, diagnostics: Schema.Array(QueryDiagnostic) },
  Restart: {},
})
export type RecordsRead = typeof RecordsRead.Type

export const RecordsArgs = Schema.Struct({ source: RecordsSource, objectType: Schema.String, query: RecordsQuery })
export type RecordsArgs = typeof RecordsArgs.Type

const recordedFiles = () =>
  import.meta.glob<string>("../../../../../fixtures/demo/explorer/objects/*.page.json", { query: "?raw", import: "default" })

const recordedName = (objectType: string, after: string | undefined): string =>
  `../../../../../fixtures/demo/explorer/objects/${objectType}${after === undefined ? "" : `.after.${after.replaceAll("/", "~")}`}.page.json`

const decodePage = (document: unknown, recorded: boolean): Effect.Effect<RecordsRead, CellError> =>
  Schema.decodeUnknownEffect(ObjectPage)(document).pipe(
    Effect.map((page) => RecordsRead.cases.Page.make({ page, recorded })),
    Effect.mapError((issue) => new Undecodable({ what: "The records", issue: String(issue) })),
  )

const readRecorded = (objectType: string, query: RecordsQuery): Effect.Effect<RecordsRead, CellError> => {
  if (query.sort.length > 0 || query.filter !== null) {
    return Effect.succeed(RecordsRead.cases.Refused.make({ status: 0, code: "studio.query_unavailable", message: "The recording can't sort or filter records.", diagnostics: [] }))
  }
  const load = recordedFiles()[recordedName(objectType, query.after)]
  if (load === undefined) return Effect.fail(new NotServed({ what: "Recorded records of this type are" }))
  return Effect.tryPromise({ try: load, catch: () => new CellUnavailable({ status: 0 }) }).pipe(Effect.flatMap((text) => decodePage(parseExactJson(text), true)))
}

const readLive = (host: NornHost["Service"], scope: Scope, objectType: string, query: RecordsQuery): Effect.Effect<RecordsRead, CellError> =>
  Effect.tryPromise({
    try: (signal) => host.client(scope).get("/v1/objects/{type}", { path: { type: objectType }, query: queryParams(query), signal }),
    catch: unansweredError("Records of this type are"),
  }).pipe(
    Effect.flatMap((result): Effect.Effect<RecordsRead, CellError> => {
      if (result.kind === "document") return decodePage(result.document, false)
      if (result.status === 409 && result.code === SNAPSHOT_MOVED) return Effect.succeed(RecordsRead.cases.Restart.make({}))
      if (result.status === 503 || result.status === 401 || result.status === 403) return Effect.fail(refusalError(result))
      return Effect.succeed(RecordsRead.cases.Refused.make({ status: result.status, code: result.code, message: result.message, diagnostics: result.diagnostics }))
    }),
  )

export class GetRecords extends Query.Service<GetRecords>()("cell/GetRecords", {
  args: RecordsArgs,
  success: RecordsRead,
  error: CellError,
  tags: [RecordsTag],
  staleTime: "10 seconds",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ source, objectType, query }) => (source._tag === "Live" ? readLive(host, source.scope, objectType, query) : readRecorded(objectType, query))
    }),
  )
}

export class RetryRecords extends Command.Service<RetryRecords>()("cell/RetryRecords", {
  invalidates: () => [RecordsTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}

const Count = Schema.NumberFromString

export const FacetValue = Schema.Struct({ value: Schema.Union([Schema.String, Schema.Boolean]), count: Count })
export type FacetValue = typeof FacetValue.Type

export const Facet = Schema.Struct({ property: Schema.String, values: Schema.Array(FacetValue), otherRows: Count, nulls: Count })
export type Facet = typeof Facet.Type

export const Facets = Schema.Struct({ rows: Count, withheldRows: Count, lowerBound: Schema.Boolean, facets: Schema.Array(Facet) })
export type Facets = typeof Facets.Type

export const FacetsArgs = Schema.Struct({ scope: Scope, objectType: Schema.String, filter: Schema.NullOr(Predicate), property: Schema.NullOr(Schema.String) })

const facetsRead = (objectType: string, filter: Predicate | null, property: string | null): CellRead<Facets> => ({
  what: "Value counts",
  schema: Facets,
  ask: (client, signal) =>
    client.get("/v1/objects/{type}:facets", {
      path: { type: objectType },
      query: { ...(filter === null || filter.all.length === 0 ? {} : { filter: JSON.stringify(filter) }), ...(property === null ? {} : { properties: property }) },
      signal,
    }),
})

export class GetFacets extends Query.Service<GetFacets>()("cell/GetFacets", {
  args: FacetsArgs,
  success: Facets,
  error: CellError,
  tags: [RecordsTag],
  staleTime: "10 seconds",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType, filter, property }) => cellGet(host, scope, facetsRead(objectType, filter, property)).pipe(Effect.timeoutOrElse({ duration: "15 seconds", orElse: () => Effect.fail(new CellUnavailable({ status: 0 })) }))
    }),
  )
}

const Exact = Schema.Unknown

export const PropertyProfile = Schema.Struct({
  property: Schema.String,
  kind: Schema.String,
  count: Count,
  nulls: Count,
  distinct: Count,
  min: Exact,
  max: Exact,
  quantiles: Schema.Array(Schema.Struct({ percent: Count, value: Exact })),
  histogram: Schema.NullOr(Schema.Struct({ kind: Schema.String, bins: Schema.Array(Schema.Struct({ lower: Exact, upper: Exact, count: Count })) })),
})
export type PropertyProfile = typeof PropertyProfile.Type

export const ObjectProfile = Schema.Struct({
  objectType: Schema.String,
  rows: Count,
  withheldRows: Count,
  quarantinedRows: Count,
  approximate: Schema.Boolean,
  scanLimit: Count,
  engine: Schema.String,
  properties: Schema.Array(PropertyProfile),
})
export type ObjectProfile = typeof ObjectProfile.Type

export const TypeArgs = Schema.Struct({ scope: Scope, objectType: Schema.String })

export class GetProfile extends Query.Service<GetProfile>()("cell/GetProfile", {
  args: TypeArgs,
  success: ObjectProfile,
  error: CellError,
  tags: [RecordsTag],
  staleTime: "1 minute",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType }) =>
        cellGet(host, scope, { what: "Profiles are", schema: ObjectProfile, ask: (client, signal) => client.get("/v1/objects/{type}:profile", { path: { type: objectType }, signal }) })
    }),
  )
}

export { Quarantined }

export class GetQuarantined extends Query.Service<GetQuarantined>()("cell/GetQuarantined", {
  args: TypeArgs,
  success: Quarantined,
  error: CellError,
  tags: [RecordsTag],
  staleTime: "30 seconds",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType }) =>
        cellGet(host, scope, { what: "Quarantined records are", schema: Quarantined, ask: (client, signal) => client.get("/v1/objects/{type}:quarantined", { path: { type: objectType }, signal }) })
    }),
  )
}

export const LinkEdge = Schema.Struct({ link: Schema.String, source: Schema.String, sourceType: Schema.String, target: Schema.String, targetType: Schema.String })
export type LinkEdge = typeof LinkEdge.Type

export const RecordLinks = Schema.Struct({ id: Schema.String, objectType: Schema.String, hasMore: Schema.Boolean, items: Schema.Array(LinkEdge) })
export type RecordLinks = typeof RecordLinks.Type

export const RecordLinksArgs = Schema.Struct({ source: RecordsSource, objectType: Schema.String, id: Schema.String })

const recordedObjectFiles = () =>
  import.meta.glob<string>("../../../../../fixtures/demo/explorer/objects/*/*.links.json", { query: "?raw", import: "default" })

export class GetRecordLinks extends Query.Service<GetRecordLinks>()("cell/GetRecordLinks", {
  args: RecordLinksArgs,
  success: Schema.NullOr(RecordLinks),
  error: CellError,
  tags: [RecordsTag],
  staleTime: "30 seconds",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ source, objectType, id }) => {
        if (source._tag === "Recorded") {
          const load = recordedObjectFiles()[`../../../../../fixtures/demo/explorer/objects/${objectType}/${id.replaceAll("/", "~")}.links.json`]
          if (load === undefined) return Effect.succeed(null)
          return Effect.tryPromise({ try: load, catch: () => new CellUnavailable({ status: 0 }) }).pipe(
            Effect.flatMap((text) => Schema.decodeUnknownEffect(RecordLinks)(parseExactJson(text))),
            Effect.mapError((error) => (error instanceof CellUnavailable ? error : new Undecodable({ what: "The links", issue: String(error) }))),
          )
        }
        return cellGet(host, source.scope, { what: "Links are", schema: RecordLinks, ask: (client, signal) => client.get("/v1/objects/{type}/{id}/links", { path: { type: objectType, id }, signal }) }).pipe(
          Effect.catchTag("NotServed", () => Effect.succeed(null)),
        )
      }
    }),
  )
}

export class GetRecordsPreview extends Query.Service<GetRecordsPreview>()("cell/GetRecordsPreview", {
  args: { scope: Scope, objectType: Schema.String, sort: Schema.String, filter: Schema.String, limit: Schema.Number },
  success: PreviewPage,
  error: CellError,
  staleTime: "30 seconds",
  tags: [RecordsTag],
}) {
  static readonly layer = this.toLayer(({ scope, objectType, sort, filter, limit }) => {
    const params = new URLSearchParams({ limit: String(limit) })
    if (sort !== "") params.set("sort", sort)
    if (filter !== "") params.set("filter", filter)
    return cellGetText(scope, `/v1/objects/${encodeURIComponent(objectType)}?${params.toString()}`).pipe(Effect.flatMap(documentOf(PreviewPage, "Records", true)))
  })
}
