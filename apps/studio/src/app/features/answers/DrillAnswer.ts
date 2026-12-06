import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ChartLine } from "lucide"

import { Scope } from "#domain/Account"
import { Declarations, Question, buckets, chartEmpty, chartFrame, figure, shortLabel } from "#domain/Answer"
import { EvaluateQuestion } from "#queries/Questions"
import { Chart, EmptyState, Meter } from "#ui"
import { NoAnswer, OriginChips } from "./AnswerParts.ts"

export const DrillAnswer = Html.component({
  name: "DrillAnswer",
  props: Schema.Struct({ scope: Scope, question: Question, title: Schema.String, unit: Schema.NullOr(Schema.String), declarations: Declarations }),
  model: Schema.Struct({}),
  message: Schema.Never,
  queries: { evaluation: { query: EvaluateQuestion, args: ({ props }) => ({ scope: props.scope, question: props.question }) } },
}).make({
  init: () => ({}),
  update: ($) => $.model,
  view: (h) =>
    h.div.class("contents").children(AsyncResult.match(h.queries.evaluation, {
      onInitial: () => h.div.attr("role", "status").class("h-40 animate-pulse rounded-(--radius-well) bg-muted motion-reduce:animate-none").children(h.span.class("sr-only").children("Answering the question")),
      onFailure: () => h.p.attr("role", "alert").class("text-body text-destructive-text").children("The cell did not answer."),
      onSuccess: ({ value: evaluation }) => {
        if (evaluation._tag !== "Answered") return NoAnswer(h, evaluation)
        const rows = buckets(h.props.question, h.props.declarations, evaluation.answer)
        const frame = chartFrame(rows)
        const counted = rows.filter(({ suppressed }) => !suppressed)
        const top = Math.max(0, ...counted.map(({ value }) => Number(value)).filter(Number.isFinite))
        return h.div.class("flex flex-col gap-4").children(
          OriginChips(h, { origin: "live", freshness: evaluation.answer.freshness }),
          frame === undefined
            ? EmptyState(h, { icon: ChartLine, title: chartEmpty(rows) })
            : Chart(h, { key: "drill", props: { id: "drill", kind: "bar", name: h.props.title, points: frame.points, scale: frame.scale, unit: frame.unit, tone: "trend", height: "md", highlight: null } }),
          h.ul.class("divide-y divide-line rounded-(--radius-well) border border-(--table-border) bg-card").children(
            rows.map((bucket) =>
              h.li.key(bucket.key).class("flex items-center justify-between gap-3 px-3 py-2 text-body").children(
                h.span.class("min-w-0 truncate").children(shortLabel(bucket.label)),
                h.span.class("flex items-center gap-3 tabular-nums").children(
                  bucket.suppressed || top <= 0 ? null : Meter(h, { ratio: Number(bucket.value) / top }),
                  figure(bucket, h.props.unit),
                ),
              ),
            ),
          ),
        )
      },
    })),
})
