import { Command, Query } from "@effect/ui"
import { Effect, Schema, Stream } from "effect"
import * as Queue from "effect/Queue"

import { Scope } from "#domain/Account"
import { CellError, CellRefused, Undecodable } from "#domain/Cell"
import { Clause, LaneTarget, PAGE_LIMIT, RescheduleAction, STARTS_AT, rescheduleActionOf, windowFilter } from "#domain/Schedule"
import { cellGet, type CellRead } from "#services/CellRead"
import { NornHost, refusalError, unansweredError } from "#services/NornHost"
import type { LiveSnapshot } from "../../../../../../packages/norn-sdk/src/live.ts"

export const CalendarRecordsTag = Query.Tag("calendar/Records")

const QueriedRecord = Schema.Struct({
  id: Schema.String,
  objectType: Schema.String,
  values: Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown)),
  withheld: Schema.optionalKey(Schema.Boolean),
})

export const RangePage = Schema.Struct({
  records: Schema.Array(QueriedRecord),
  next: Schema.optionalKey(Schema.NullOr(Schema.String)),
})
export type RangePage = typeof RangePage.Type

export const RangeArgs = Schema.Struct({
  scope: Scope,
  objectType: Schema.String,
  start: Schema.Number,
  end: Schema.Number,
  filter: Schema.Array(Clause),
})
export type RangeArgs = typeof RangeArgs.Type

const rangeRead = (args: RangeArgs): CellRead<RangePage> => {
  const call = {
    path: { type: args.objectType },
    query: { limit: PAGE_LIMIT, sort: `${STARTS_AT}:asc`, filter: JSON.stringify({ all: windowFilter(args, args.filter) }) },
  }
  return {
    what: "The records in view",
    schema: RangePage,
    ask: (client, signal) => client.get("/v1/objects/{type}", { ...call, signal }),
    path: (client) => client.path("/v1/objects/{type}", call),
  }
}

const decodeSnapshot = (snapshot: LiveSnapshot): Effect.Effect<RangePage, CellError> =>
  snapshot.refusal !== undefined
    ? Effect.fail(refusalError(snapshot.refusal))
    : Schema.decodeUnknownEffect(RangePage)(snapshot.exact).pipe(Effect.mapError((issue) => new Undecodable({ what: "The records in view", issue: String(issue) })))

export class GetRecordsInRange extends Query.StreamService<GetRecordsInRange>()("calendar/GetRecordsInRange", {
  args: RangeArgs,
  success: RangePage,
  error: CellError,
  tags: [CalendarRecordsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (args) => {
        const read = rangeRead(args)
        const first = Stream.fromEffect(cellGet(host, args.scope, read))
        const socket = host.live(args.scope)
        const path = read.path
        if (socket === undefined || path === undefined) return first
        const pushed = Stream.callback<LiveSnapshot>((queue) =>
          Effect.acquireRelease(
            Effect.sync(() =>
              socket.subscribe(path(host.client(args.scope)), (snapshot) => Queue.offerUnsafe(queue, snapshot), {
                onRefused: () => Queue.endUnsafe(queue),
              }),
            ),
            (unsubscribe) => Effect.sync(unsubscribe),
          ),
        ).pipe(
          Stream.filter((snapshot) => snapshot.status >= 200 && snapshot.status < 300),
          Stream.mapEffect(decodeSnapshot),
        )
        return Stream.concat(first, pushed)
      }
    }),
  )
}

export class RetryCalendar extends Command.Service<RetryCalendar>()("calendar/RetryCalendar", {
  invalidates: () => [CalendarRecordsTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}

export const ActionArgs = Schema.Struct({ scope: Scope, objectType: Schema.String })

export class GetRescheduleAction extends Query.Service<GetRescheduleAction>()("calendar/GetRescheduleAction", {
  args: ActionArgs,
  success: Schema.NullOr(RescheduleAction),
  error: CellError,
  staleTime: "30 seconds",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType }) =>
        Effect.tryPromise({ try: (signal) => host.client(scope).listActions({ objectKind: objectType }, signal), catch: unansweredError("Actions") }).pipe(
          Effect.flatMap((catalog): Effect.Effect<RescheduleAction | null, CellError> => {
            switch (catalog.kind) {
              case "catalog":
                return Effect.succeed(rescheduleActionOf(catalog.items, objectType))
              case "stale":
                return Effect.fail(new CellRefused({ status: 409, code: "defs.stale", message: "The cell's definitions changed." }))
              case "refused":
                return catalog.status === 403 ? Effect.succeed(null) : Effect.fail(new CellRefused({ status: catalog.status, code: catalog.code, message: catalog.message }))
            }
          }),
        )
    }),
  )
}

export const LaneArgs = Schema.Struct({ scope: Scope, objectType: Schema.String, id: Schema.String, link: Schema.String })

const LinkPage = Schema.Struct({
  items: Schema.Array(Schema.Struct({ target: Schema.String })),
  hasMore: Schema.optionalKey(Schema.Boolean),
  next: Schema.optionalKey(Schema.NullOr(Schema.String)),
})

export class GetLaneTarget extends Query.Service<GetLaneTarget>()("calendar/GetLaneTarget", {
  args: LaneArgs,
  success: LaneTarget,
  staleTime: "30 seconds",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return ({ scope, objectType, id, link }) =>
        cellGet(host, scope, {
          what: "The link",
          schema: LinkPage,
          ask: (client, signal) => client.get("/v1/objects/{type}/{id}/links", { path: { type: objectType, id }, query: { direction: "out", link, limit: 1 }, signal }),
        }).pipe(
          Effect.map((page): LaneTarget => {
            const first = page.items[0]
            if (first !== undefined) return LaneTarget.cases.Target.make({ id: first.target })
            return page.hasMore === true || (page.next !== undefined && page.next !== null) ? LaneTarget.cases.Unavailable.make({}) : LaneTarget.cases.Unlinked.make({})
          }),
          Effect.orElseSucceed(() => LaneTarget.cases.Unavailable.make({})),
        )
    }),
  )
}
