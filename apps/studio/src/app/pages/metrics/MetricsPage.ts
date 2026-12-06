import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ChartLine, Database, Layers, ListTree, Plus, Sigma, Timer } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { hiddenWords, isTyped, type MetricSummary, type ProfileRead } from "#domain/Metrics"
import type { Workspace } from "#domain/Workspace"
import { GetMetrics, RefreshMetrics } from "#queries/Metrics"
import { GetProfile, GetRecordedAnswer, GetRecordedRestatement, RefreshAnswers } from "#queries/Questions"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { EmptyState, Icon, KpiTile, LinkButton, PageHeader, Panel, ReadView, StatStrip } from "#ui"
import { conceptTitle } from "../../../lib/catalog.ts"
import { AnswerView, answerProps } from "../../features/answers/AnswerView.ts"
import { MetricCardFor, boardOf, metricWords, type Board } from "../../features/metrics/Board.ts"
import { MetricsLayers } from "../../features/metrics/Layers.ts"
import { RESTATEMENT } from "../../features/restatements/ApproveRestatement.ts"
import { LiveCorrections, RestatementCard } from "../../features/restatements/Corrections.ts"
import { AppRoute } from "../../routes.ts"

export const MetricsMessage = UiSchema.TaggedEnum({
  ClickedRetryWorkspace: {},
  ClickedRetryMetrics: {},
  ClickedRetryRecorded: {},
})

type Live = Extract<Workspace, { readonly _tag: "Live" }>

const liveOf = (workspace: AsyncResult.AsyncResult<Workspace, unknown>): Live | undefined => (AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live" ? workspace.value : undefined)

const typesOf = (metrics: readonly MetricSummary[]): readonly string[] => [...new Set(metrics.flatMap((metric) => (isTyped(metric) ? [metric.objectType] : [])))]

const rowsOf = (read: AsyncResult.AsyncResult<ProfileRead, unknown> | undefined): number | undefined =>
  read !== undefined && AsyncResult.isSuccess(read) && read.value._tag === "Profiled" ? read.value.profile.rows : undefined

const MetricsHeader = <M>(h: Html.H<M>) =>
  PageHeader(h, {
    title: "Metrics",
    description: "The numbers your records add up to, answered exactly by the cell. Every number opens to the records behind it.",
    meta: [
      h.div.class("ms-auto flex flex-wrap items-center gap-2").children(
        LinkButton(h, { href: AppRoute.MetricBuild.href(), size: "sm" }).children(Icon(h, ListTree), "Build step by step"),
        LinkButton(h, { href: AppRoute.MetricNew.href(), size: "sm", variant: "primary" }).children(Icon(h, Plus), "Explore a metric"),
      ),
    ],
  })

const LiveBoard = <M>(h: Html.H<M>, options: { readonly scope: Scope; readonly board: Board; readonly metrics: readonly MetricSummary[]; readonly profiles: ReadonlyMap<string, AsyncResult.AsyncResult<ProfileRead, unknown>> }) => {
  const typed = options.metrics.filter(isTyped)
  const combined = options.metrics.filter((metric) => !isTyped(metric))
  const types = typesOf(typed)
  const rows = (type: string) => rowsOf(options.profiles.get(type))
  const held = types.filter((type) => rows(type) !== 0)
  const without = types.filter((type) => rows(type) === 0)
  const read = types.filter((type) => rows(type) !== undefined).length
  return h.div.class("flex flex-col gap-8").children(
    StatStrip(h).children(
      KpiTile(h, { label: "Metrics", value: String(options.metrics.length), sub: `${typed.length} over one type · ${combined.length} combined`, icon: Sigma, tone: "trend" }),
      KpiTile(h, { label: "Types with records", value: String(held.length - (types.length - read)), unit: `of ${types.length}`, sub: read < types.length ? `Reading ${types.length - read} more…` : "every type was read", icon: Database, tone: "positive" }),
      KpiTile(h, { label: "Waiting for data", value: String(without.length), sub: without.length === 0 ? "every type has records" : "types with nothing to add up", icon: Timer, tone: without.length === 0 ? "neutral" : "warning" }),
    ),
    held.map((type) =>
      h.section.key(type).attr("data-metric-type", type).class("flex flex-col gap-4").children(
        h.h2.class("flex items-center gap-2 text-heading").children(
          h.span.attr("aria-hidden", "true").class("size-2 rounded-full bg-(--chart-1)"),
          h.a.attr("href", AppRoute.Records.href({ params: { type } })).class("underline-offset-4 hover:underline").children(conceptTitle(type)),
        ),
        h.div.class("grid gap-8").children(typed.filter((metric) => metric.objectType === type).map((metric) => MetricCardFor(h, { scope: options.scope, board: options.board, metric }))),
      ),
    ),
    without.length === 0
      ? null
      : Panel(h, {
          title: "No records yet",
          icon: Sigma,
          children: [
            h.ul.class("divide-y divide-line p-1.5").children(
              without.map((type) => {
                const profile = options.profiles.get(type)
                const hidden = profile !== undefined && AsyncResult.isSuccess(profile) && profile.value._tag === "Profiled" ? hiddenWords(profile.value.profile) : ""
                return h.li.key(type).class("flex flex-wrap items-baseline gap-x-3 gap-y-0.5 px-2.5 py-2 text-body").children(
                  h.a.attr("href", AppRoute.Records.href({ params: { type } })).class("underline-offset-4 hover:underline").children(conceptTitle(type)),
                  h.span.class("min-w-0 text-meta text-muted-foreground").children(typed.filter((metric) => metric.objectType === type).map(metricWords).join(" · ")),
                  hidden === "" ? null : h.span.class("text-meta text-muted-foreground").children(hidden),
                )
              }),
            ),
            h.p.class("px-4 pb-3 text-meta text-muted-foreground").children("Nothing readable is loaded for these yet, so there is nothing to add up."),
          ],
        }),
    combined.length === 0
      ? null
      : Panel(h, {
          title: "Combined metrics",
          icon: Layers,
          children: [
            h.ul.attr("data-combined-metrics", "").class("divide-y divide-line p-1.5").children(
              combined.map((metric) => h.li.key(metric.name).class("px-2.5 py-2 text-body").children(metricWords(metric))),
            ),
            h.p.class("px-4 pb-3 text-meta text-muted-foreground").children("Each combines other metrics, so it is asked from a question or a dashboard tile, not on its own here."),
          ],
        }),
    options.board.catalog.byName.has(RESTATEMENT) ? LiveCorrections(h, { key: "corrections", props: { scope: options.scope } }) : null,
  )
}

export const MetricsPageNoDeps = Html.component({
  name: "MetricsPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({}),
  message: MetricsMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    metrics: { query: GetMetrics, args: ({ queries }) => liveOf(queries.workspace)?.scope },
    profiles: {
      queryMany: GetProfile,
      args: ({ queries }) => {
        const live = liveOf(queries.workspace)
        if (live === undefined || !AsyncResult.isSuccess(queries.metrics)) return []
        return typesOf(queries.metrics.value.metrics).map((objectType) => ({ scope: live.scope, objectType }))
      },
    },
    recorded: { query: GetRecordedAnswer, args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Recorded" ? {} : undefined) },
    restatement: { query: GetRecordedRestatement, args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Recorded" ? {} : undefined) },
  },
}).make({
  init: () => ({}),
  update: ($, message) =>
    MetricsMessage.match(message, {
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
      ClickedRetryMetrics: () => $.run(RefreshMetrics.make()),
      ClickedRetryRecorded: () => $.run(RefreshAnswers.make()),
    }),
  head: () => [Head.title("Metrics")],
  view: (h) =>
    h.section.attr("data-metrics", "").class("mx-auto flex w-full max-w-6xl flex-col gap-6").children(
      MetricsHeader(h),
      ReadView(h, h.queries.workspace, {
        label: "Connecting to workspace",
        onRetry: MetricsMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: (workspace) =>
          workspace._tag === "Live"
            ? [
                ReadView(h, h.queries.metrics, {
                  label: "Reading metrics",
                  onRetry: MetricsMessage.ClickedRetryMetrics(),
                  describe: cellErrorWords,
                  skeleton: "cards",
                  success: (list) =>
                    list.metrics.length === 0
                      ? [
                          h.div.class("rounded-(--radius-well) border border-line bg-card").children(
                            EmptyState(h, {
                              icon: ChartLine,
                              title: "No metrics yet",
                              description: "No admitted type declares an additive measure yet, so there is nothing to add up.",
                              action: [LinkButton(h, { href: AppRoute.Sources.href(), size: "sm" }).children(Icon(h, Database), "Open Sources")],
                            }),
                          ),
                        ]
                      : [
                          LiveBoard(h, {
                            scope: workspace.scope,
                            board: boardOf(workspace),
                            metrics: list.metrics,
                            profiles: new Map(h.queries.profiles.map((entry) => [entry.args.objectType, entry.result])),
                          }),
                        ],
                }),
              ]
            : [
                ReadView(h, h.queries.recorded, {
                  label: "Reading metrics",
                  onRetry: MetricsMessage.ClickedRetryRecorded(),
                  describe: cellErrorWords,
                  skeleton: "cards",
                  success: (recorded) => [
                    AnswerView(h, { key: recorded.question.name, props: answerProps({ scope: null, question: recorded.question, answer: recorded.answer, declarations: recorded.declarations, origin: "recorded", link: true }) }),
                  ],
                }),
                ReadView(h, h.queries.restatement, {
                  label: "Reading corrections",
                  onRetry: MetricsMessage.ClickedRetryRecorded(),
                  describe: cellErrorWords,
                  skeleton: "lines",
                  success: (restatement) => [RestatementCard(h, restatement)],
                }),
              ],
      }),
    ),
})


export const MetricsPage = MetricsPageNoDeps.pipe(Component.provide(MetricsLayers))
