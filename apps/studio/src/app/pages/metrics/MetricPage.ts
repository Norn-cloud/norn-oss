import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowLeft, ChartLine } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { metricHeading } from "#domain/Metrics"
import type { Workspace } from "#domain/Workspace"
import { GetMetrics, RefreshMetrics } from "#queries/Metrics"
import { GetRecordedAnswer, RefreshAnswers } from "#queries/Questions"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { EmptyState, Icon, LinkButton, ReadView } from "#ui"
import { conceptTitle } from "../../../lib/catalog.ts"
import { AnswerView, answerProps } from "../../features/answers/AnswerView.ts"
import { MetricCardFor, boardOf } from "../../features/metrics/Board.ts"
import { AppRoute } from "../../routes.ts"
import { MetricsLayers } from "../../features/metrics/Layers.ts"

export const MetricMessage = UiSchema.TaggedEnum({
  ClickedRetryWorkspace: {},
  ClickedRetryMetrics: {},
  ClickedRetryRecorded: {},
})

const liveScopeOf = (workspace: AsyncResult.AsyncResult<Workspace, unknown>) => (AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live" ? workspace.value.scope : undefined)

const NotFound = <M>(h: Html.H<M>, name: string) =>
  h.div.class("rounded-(--radius-well) border border-line bg-card").children(
    EmptyState(h, { icon: ChartLine, title: "Metric not found", description: `No metric named ${name} is on the board.`, action: [LinkButton(h, { href: AppRoute.Metrics.href(), size: "sm" }).children("All metrics")] }),
  )

export const MetricPageNoDeps = Html.component({
  name: "MetricPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), name: Schema.String }),
  model: Schema.Struct({}),
  message: MetricMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    metrics: { query: GetMetrics, args: ({ queries }) => liveScopeOf(queries.workspace) },
    recorded: { query: GetRecordedAnswer, args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Recorded" ? {} : undefined) },
  },
}).make({
  init: () => ({}),
  update: ($, message) =>
    MetricMessage.match(message, {
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
      ClickedRetryMetrics: () => $.run(RefreshMetrics.make()),
      ClickedRetryRecorded: () => $.run(RefreshAnswers.make()),
    }),
  head: ($) => {
    const metric = AsyncResult.isSuccess($.queries.metrics) ? $.queries.metrics.value.metrics.find(({ name }) => name === $.props.name) : undefined
    return [Head.title(metric === undefined ? "Metric" : metricHeading(metric))]
  },
  view: (h) =>
    h.section.attr("data-metric-page", h.props.name).class("mx-auto flex w-full max-w-6xl flex-col gap-6").children(
      h.a.attr("href", AppRoute.Metrics.href()).class("inline-flex w-fit items-center gap-1.5 text-meta text-muted-foreground underline-offset-4 hover:text-foreground hover:underline").children(Icon(h, ArrowLeft, { class: "size-3.5 rtl:rotate-180" }), "All metrics"),
      ReadView(h, h.queries.workspace, {
        label: "Connecting to workspace",
        onRetry: MetricMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: (workspace) =>
          workspace._tag === "Live"
            ? [
                ReadView(h, h.queries.metrics, {
                  label: "Reading metric",
                  onRetry: MetricMessage.ClickedRetryMetrics(),
                  describe: cellErrorWords,
                  skeleton: "cards",
                  success: (list) => {
                    const metric = list.metrics.find(({ name }) => name === h.props.name)
                    if (metric === undefined) return [NotFound(h, h.props.name)]
                    return [
                      h.header.class("flex flex-col gap-1").children(
                        h.h1.class("text-title tracking-[-0.025em]").children(metricHeading(metric)),
                        h.p.class("text-body text-muted-foreground").children(metric.objectType === null ? "Combines other metrics" : `Over ${conceptTitle(metric.objectType).toLowerCase()} records`),
                      ),
                      metric.objectType === null
                        ? h.p.class("text-body text-muted-foreground").children("This metric combines other metrics, so it is asked from a question or a dashboard tile.")
                        : MetricCardFor(h, { scope: workspace.scope, board: boardOf(workspace), metric }),
                    ]
                  },
                }),
              ]
            : [
                ReadView(h, h.queries.recorded, {
                  label: "Reading metric",
                  onRetry: MetricMessage.ClickedRetryRecorded(),
                  describe: cellErrorWords,
                  skeleton: "cards",
                  success: (recorded) =>
                    recorded.question.name === h.props.name
                      ? [AnswerView(h, { key: recorded.question.name, props: answerProps({ scope: null, question: recorded.question, answer: recorded.answer, declarations: recorded.declarations, origin: "recorded", heading: "h1" }) })]
                      : [NotFound(h, h.props.name)],
                }),
              ],
      }),
    ),
})

export const MetricPage = MetricPageNoDeps.pipe(Component.provide(MetricsLayers))
