import { Command, Query } from "@effect/ui"
import { Clock, Effect, Option } from "effect"

import { Scope } from "#domain/Account"
import { CellError, cellErrorWords } from "#domain/Cell"
import { AnswerDocument, KeyNumber, KeyNumberArgs, MetricList, recentWindow } from "#domain/Metrics"
import { cellGet, type CellRead } from "#services/CellRead"
import { NornHost } from "#services/NornHost"

export const MetricsRead: CellRead<MetricList> = {
  what: "The metrics",
  schema: MetricList,
  ask: (client, signal) => client.get("/v1/questions:metrics", { signal }),
  path: (client) => client.path("/v1/questions:metrics"),
}

export const MetricsTag = Query.Tag("cell/Metrics")

export class GetMetrics extends Query.Service<GetMetrics>()("cell/GetMetrics", {
  args: Scope,
  success: MetricList,
  error: CellError,
  staleTime: "1 minute",
  tags: [MetricsTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (scope) => cellGet(host, scope, MetricsRead)
    }),
  )
}

const question = (args: KeyNumberArgs, window: { readonly start: string; readonly end: string }) => ({
  irVersion: "0.1",
  name: "studio.key_number",
  objectSet: args.objectType,
  aggregate: [{ metric: args.metric }],
  window,
  freshness: { kind: "live", maxAgeMs: 60_000 },
  calendar: "iso_utc",
})

const bounds = ({ start, end }: { readonly start: string; readonly end: string }) => ({ start, end })

const evaluateRead = (args: KeyNumberArgs, window: { readonly start: string; readonly end: string }): CellRead<typeof AnswerDocument.Type> => ({
  what: "The key number",
  schema: AnswerDocument,
  ask: (client, signal) => client.post("/v1/questions:evaluate", { body: { question: question(args, window) }, signal }),
})

export class EvaluateKeyNumber extends Query.Service<EvaluateKeyNumber>()("cell/EvaluateKeyNumber", {
  args: KeyNumberArgs,
  success: KeyNumber,
  error: CellError,
  staleTime: "1 minute",
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const host = yield* NornHost
      return (args) =>
        Clock.currentTimeMillis.pipe(
          Effect.flatMap((now) => cellGet(host, args.scope, evaluateRead(args, bounds(recentWindow(now))))),
          Effect.map((answer) => {
            const first = Option.fromNullishOr(Object.values(answer.rows)[0])
            return KeyNumber.cases.Answered.make({ value: Option.match(first, { onNone: () => null, onSome: (row) => row.value ?? null }), freshness: answer.freshness })
          }),
          Effect.catchTag("CellRefused", (refused) => Effect.succeed(KeyNumber.cases.Refused.make({ reason: cellErrorWords(refused) }))),
        )
    }),
  )
}

export class RefreshMetrics extends Command.Service<RefreshMetrics>()("cell/RefreshMetrics", {
  invalidates: () => [MetricsTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
