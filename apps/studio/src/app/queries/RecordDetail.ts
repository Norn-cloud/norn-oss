import { Command, Query } from "@effect/ui"
import { Effect, Schema } from "effect"

import { parseExactJson } from "../../../../../packages/norn-sdk/src/exact-json.ts"
import { Scope } from "#domain/Account"
import { CellError, Undecodable } from "#domain/Cell"
import { ObjectRecord } from "#domain/Records"
import { FactRef, LinkPage, ObjectFindings, ObjectHistory, RecordRead, SourceLineage, UpstreamLineages, factKey, lineageGraph, recordedFile, type RecordReads } from "#domain/RecordDetail"
import { cellGet, type CellRead } from "#services/CellRead"
import { NornHost, type NornHostShape } from "#services/NornHost"

export const RecordTag = Query.Tag("cell/Record")
export const RecordFindingsTag = Query.Tag("cell/RecordFindings")
export const RecordHistoryTag = Query.Tag("cell/RecordHistory")

const absent = (error: CellError): boolean =>
  error._tag === "NotServed" || (error._tag === "CellRefused" && (error.status === 404 || error.status === 403))

const objectRead = (objectType: string, id: string): CellRead<ObjectRecord> => ({
  what: "The record",
  schema: ObjectRecord,
  ask: (client, signal) => client.get("/v1/objects/{type}/{id}", { path: { type: objectType, id }, signal }),
})

const linksRead = (objectType: string, id: string): CellRead<LinkPage> => ({
  what: "The record's links",
  schema: LinkPage,
  ask: (client, signal) => client.get("/v1/objects/{type}/{id}/links", { path: { type: objectType, id }, signal }),
})

const lineageRead = (objectType: string, id: string, version?: number): CellRead<SourceLineage> => ({
  what: "The record's lineage",
  schema: SourceLineage,
  ask: (client, signal) => client.get("/v1/objects/{type}/{id}/lineage", { path: { type: objectType, id }, ...(version === undefined ? {} : { query: { version } }), signal }),
})

const orNull = <A>(effect: Effect.Effect<A, CellError>): Effect.Effect<A | null, CellError> =>
  effect.pipe(Effect.catch((error) => (absent(error) ? Effect.succeed(null) : Effect.fail(error))))

const liveRecord = (host: NornHostShape, scope: Scope, objectType: string, id: string): Effect.Effect<RecordRead, CellError> =>
  orNull(cellGet(host, scope, objectRead(objectType, id))).pipe(
    Effect.flatMap((object): Effect.Effect<RecordRead, CellError> =>
      object === null
        ? Effect.succeed(RecordRead.cases.Absent.make({}))
        : Effect.all([orNull(cellGet(host, scope, linksRead(objectType, id))), orNull(cellGet(host, scope, lineageRead(objectType, id)))], { concurrency: 2 }).pipe(
            Effect.map(([links, source]): RecordRead => {
              const reads: RecordReads = { origin: "live", object, links: links ?? { id, objectType, items: [], hasMore: false }, source }
              return RecordRead.cases.Found.make({ reads })
            }),
          ),
    ),
  )

const recordings = () => import.meta.glob<string>("../../../../../fixtures/demo/explorer/objects/**/*.json", { query: "?raw", import: "default" })

const recordedDocument = <A>(file: string, schema: Schema.Decoder<A>): Effect.Effect<A | null, Undecodable> => {
  const load = recordings()[`../../../../../fixtures/demo/explorer/objects/${file}`]
  if (load === undefined) return Effect.succeed(null)
  return Effect.tryPromise({ try: load, catch: () => new Undecodable({ what: "The recording", issue: "it could not be loaded" }) }).pipe(
    Effect.flatMap((text) => Schema.decodeUnknownEffect(schema)(parseExactJson(text)).pipe(Effect.mapError((issue) => new Undecodable({ what: "The recording", issue: String(issue) })))),
  )
}

const recordedRecord = (objectType: string, id: string): Effect.Effect<RecordRead, CellError> =>
  recordedDocument(recordedFile(objectType, id, "object"), ObjectRecord).pipe(
    Effect.flatMap((object): Effect.Effect<RecordRead, CellError> =>
      object === null
        ? Effect.succeed(RecordRead.cases.Absent.make({}))
        : Effect.all([recordedDocument(recordedFile(objectType, id, "links"), LinkPage), recordedDocument(recordedFile(objectType, id, "source"), SourceLineage)]).pipe(
            Effect.map(([links, source]): RecordRead => {
              const reads: RecordReads = { origin: "recorded", object, links: links ?? { id, objectType, items: [], hasMore: false }, source }
              return RecordRead.cases.Found.make({ reads })
            }),
          ),
    ),
  )

export const RecordArgs = Schema.Struct({ scope: Schema.NullOr(Scope), objectType: Schema.String, id: Schema.String })

export class GetRecord extends Query.Service<GetRecord>()("cell/GetRecord", {
  args: RecordArgs,
  success: RecordRead,
  error: CellError,
  staleTime: "30 seconds",
  tags: [RecordTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType, id }) => (scope === null ? recordedRecord(objectType, id) : liveRecord(host, scope, objectType, id))
    }),
  )
}

export const LiveRecordArgs = Schema.Struct({ scope: Scope, objectType: Schema.String, id: Schema.String })

export class GetRecordFindings extends Query.Service<GetRecordFindings>()("cell/GetRecordFindings", {
  args: LiveRecordArgs,
  success: ObjectFindings,
  error: CellError,
  staleTime: "30 seconds",
  tags: [RecordFindingsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType, id }) =>
        cellGet(host, scope, {
          what: "The record's findings",
          schema: ObjectFindings,
          ask: (client, signal) => client.get("/v1/objects/{type}/{id}/findings", { path: { type: objectType, id }, signal }),
        })
    }),
  )
}

export class GetRecordHistory extends Query.Service<GetRecordHistory>()("cell/GetRecordHistory", {
  args: LiveRecordArgs,
  success: ObjectHistory,
  error: CellError,
  staleTime: "30 seconds",
  tags: [RecordHistoryTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType, id }) =>
        cellGet(host, scope, {
          what: "The record's history",
          schema: ObjectHistory,
          ask: (client, signal) => client.get("/v1/objects/{type}/{id}/history", { path: { type: objectType, id }, signal }),
        })
    }),
  )
}

export const LINKED_SHOWN = 60

export class GetLinkedRecords extends Query.Service<GetLinkedRecords>()("cell/GetLinkedRecords", {
  args: Schema.Struct({ scope: Scope, objectType: Schema.String, ids: Schema.Array(Schema.String) }),
  success: Schema.Array(ObjectRecord),
  error: CellError,
  staleTime: "30 seconds",
  tags: [RecordTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType, ids }) => Effect.forEach(ids.slice(0, LINKED_SHOWN), (id) => cellGet(host, scope, objectRead(objectType, id)), { concurrency: 6 })
    }),
  )
}

export class GetUpstreamLineages extends Query.Service<GetUpstreamLineages>()("cell/GetUpstreamLineages", {
  args: Schema.Struct({ scope: Scope, root: FactRef, lineage: SourceLineage, hops: Schema.Number }),
  success: UpstreamLineages,
  error: CellError,
  staleTime: "5 minutes",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, root, lineage, hops }) =>
        Effect.gen(function* () {
          let known: UpstreamLineages = {}
          for (let round = 0; round < hops; round += 1) {
            const unread = lineageGraph(root, lineage, known, hops).unread.filter((ref) => !(factKey(ref) in known))
            if (unread.length === 0) break
            const read = yield* Effect.forEach(unread, (ref) => orNull(cellGet(host, scope, lineageRead(ref.objectType, ref.key, ref.version))).pipe(Effect.map((found) => [factKey(ref), found] as const)), { concurrency: 4 })
            known = { ...known, ...Object.fromEntries(read) }
          }
          return known
        })
    }),
  )
}

export class RetryRecord extends Command.Service<RetryRecord>()("cell/RetryRecord", {
  invalidates: () => [RecordTag, RecordFindingsTag, RecordHistoryTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
