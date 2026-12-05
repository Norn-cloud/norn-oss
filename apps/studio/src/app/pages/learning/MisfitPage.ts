import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ChartColumn, ExternalLink, FileDiff, RefreshCw, Scale, TrendingUp } from "lucide"

import { Scope } from "#domain/Account"
import { DRAFT_GAP_PROPOSAL, GAP_PROPOSAL_TYPE, lawTitle, MISFIT_BY_LAW_QUESTION, offers, TRIAGE_OVER_TIME_QUESTION, type LearningCapabilities } from "#domain/learning/Capabilities"
import { VERDICT_LABEL, VERDICTS, type Verdict } from "#domain/learning/Episode"
import { decodeMisfitByLaw, decodeTriageOverTime, MISFIT_UNAVAILABLE, topRateRow, TRIAGE_TREND_UNAVAILABLE, type AnswerMeta, type MisfitBoard, type RateFigure, type TriageTrend } from "#domain/learning/Misfit"
import { FRESHNESS, groupDigits, humanize, stamp, SUPPRESSED } from "#domain/learning/Words"
import { GetCreateActions, GetLearningAnswer, GetLearningCapabilities, RefreshLearning } from "#queries/Learning"
import { Button, EmptyState, Icon, LinkButton, PageHeader, Panel, Stat, StatStrip } from "#ui"
import { Acting, ActingSheet } from "../../features/learning/LearningActions.ts"
import { AppRoute } from "../../routes.ts"
import { CELL, Chip, GateView, ReadState, Table } from "./Parts.ts"

export const MisfitMessage = UiSchema.TaggedEnum({
  ClickedRefresh: {},
  PickedAction: { acting: Acting },
  ClosedActionSheet: {},
})

const VERDICT_COLOR: Readonly<Record<Verdict, string>> = { exception: "var(--tone-blue)", noise: "var(--tone-gray)", pattern: "var(--tone-green)", gap: "var(--tone-amber)" }

const MetaChips = <M>(h: Html.H<M>, meta: AnswerMeta) => {
  const freshness = FRESHNESS[meta.freshness] ?? { label: meta.freshness, meaning: "" }
  return h.div.class("flex flex-wrap items-center gap-1.5 text-meta").children(
    Chip(h, meta.freshness === "exact" || meta.freshness === "fresh" ? "success" : "warning", freshness.label).attr("title", freshness.meaning),
    meta.complete ? null : Chip(h, "warning", "Incomplete coverage"),
    meta.exclusionCount > 0 ? Chip(h, "warning", `${meta.exclusionCount} quarantined excluded`) : null,
    h.span.class("text-muted-foreground tabular-nums").children(`commit ${meta.knownAsOf} · ${stamp(meta.nowMs)}`),
  )
}

const Rate = <M>(h: Html.H<M>, figure: RateFigure | null) => {
  if (figure === null || (!figure.suppressed && figure.percent === null)) return h.span.class("text-muted-foreground").children("—")
  if (figure.suppressed) return Chip(h, "neutral", "Suppressed").attr("title", SUPPRESSED)
  return h.span.class("inline-flex items-baseline justify-end gap-2 tabular-nums").children(
    h.span.children(figure.percent ?? "—"),
    figure.numerator === null || figure.denominator === null ? null : h.span.class("text-meta text-muted-foreground").children(`(${groupDigits(figure.numerator)}/${groupDigits(figure.denominator)})`),
  )
}

const Bar = <M>(h: Html.H<M>, label: string, value: number | null, color: string) =>
  h.div.class("flex items-center gap-2").children(
    h.span.class("w-24 shrink-0 text-meta text-muted-foreground").children(label),
    h.div.class("h-2.5 min-w-0 flex-1 overflow-hidden rounded-full bg-muted").children(h.div.class("h-full rounded-full").style({ width: `${Math.min(100, Math.max(0, value ?? 0))}%`, background: color })),
    h.span.class("w-14 shrink-0 text-end text-meta tabular-nums").children(value === null ? "—" : `${value}%`),
  )

const MisfitChart = <M>(h: Html.H<M>, board: MisfitBoard, title: (lawId: string) => string) => {
  const plotted = board.rows.filter((r) => (r.override?.plotPercent ?? null) !== null || (r.exception?.plotPercent ?? null) !== null)
  return plotted.length === 0
    ? null
    : h.figure.attr("aria-label", "Misfit by law chart").class("grid gap-3 p-4").children(
        h.figcaption.class("text-meta text-muted-foreground").children("Override and exception rates per law (%)"),
        plotted.map((r) =>
          h.div.key(r.lawId).class("grid gap-1").children(
            h.div.class("text-body").children(title(r.lawId)),
            Bar(h, "Override", r.override?.plotPercent ?? null, "var(--tone-amber)"),
            Bar(h, "Exception", r.exception?.plotPercent ?? null, "var(--tone-blue)"),
          ),
        ),
      )
}

const TriageChart = <M>(h: Html.H<M>, trend: TriageTrend) => {
  const max = Math.max(1, ...trend.weeks.map((w) => VERDICTS.reduce((sum, v) => sum + (w.counts[v].plot ?? 0), 0)))
  return h.figure.attr("aria-label", "Triage verdicts over time chart").class("grid gap-3 p-4").children(
    h.figcaption.class("text-meta text-muted-foreground").children("Verdict counts per week"),
    h.div.class("flex h-48 items-end gap-2").children(
      trend.weeks.map((w) =>
        h.div.key(w.weekStart).class("flex h-full min-w-0 flex-1 flex-col items-center justify-end gap-1").children(
          h.div.class("flex w-full max-w-10 flex-col-reverse overflow-hidden rounded-t-md").children(
            VERDICTS.map((v) => h.div.key(v).attr("title", `${VERDICT_LABEL[v]}: ${w.counts[v].exact ?? "—"}`).style({ height: `${((w.counts[v].plot ?? 0) / max) * 10}rem`, background: VERDICT_COLOR[v] })),
          ),
          h.span.class("truncate text-meta text-muted-foreground").children(w.label),
        ),
      ),
    ),
    h.ul.class("flex flex-wrap gap-3 text-meta text-muted-foreground").children(
      VERDICTS.map((v) => h.li.key(v).class("inline-flex items-center gap-1.5").children(h.span.class("size-2.5 rounded-sm").style({ background: VERDICT_COLOR[v] }), VERDICT_LABEL[v])),
    ),
  )
}

export const MisfitPageNoDeps = Html.component({
  name: "MisfitPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({ acting: Schema.NullOr(Acting) }),
  message: MisfitMessage,
  queries: {
    capabilities: { query: GetLearningCapabilities, args: ({ props }) => props.scope ?? undefined },
    misfit: {
      query: GetLearningAnswer,
      args: ({ props, queries }) => (props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "misfit") ? { scope: props.scope, question: MISFIT_BY_LAW_QUESTION } : undefined),
    },
    triage: {
      query: GetLearningAnswer,
      args: ({ props, queries }) => (props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "misfit") ? { scope: props.scope, question: TRIAGE_OVER_TIME_QUESTION } : undefined),
    },
    drafts: {
      query: GetCreateActions,
      args: ({ props, queries }) => (props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "proposals") ? { scope: props.scope, objectKind: GAP_PROPOSAL_TYPE } : undefined),
    },
  },
}).make({
  init: () => ({ acting: null }),
  update: ($, message) =>
    MisfitMessage.match(message, {
      ClickedRefresh: () => $.run(RefreshLearning.make()),
      PickedAction: ({ acting }) => $.evolve({ acting }),
      ClosedActionSheet: () => $.evolve({ acting: null }).run(RefreshLearning.make()),
    }),
  head: () => [Head.title("Misfit board")],
  view: (h, model) =>
    GateView(h, {
      surface: "misfit",
      title: "Misfit board",
      icon: ChartColumn,
      scoped: h.props.scope !== null,
      capabilities: h.queries.capabilities,
      onRetry: MisfitMessage.ClickedRefresh(),
      content: (capabilities: LearningCapabilities) => {
        const title = (lawId: string) => lawTitle(capabilities, lawId, humanize)
        const misfitResult = h.queries.misfit
        const triageResult = h.queries.triage
        const misfitDecoded = AsyncResult.isSuccess(misfitResult) && misfitResult.value._tag === "Served" ? decodeMisfitByLaw(misfitResult.value.document) : undefined
        const triageDecoded = AsyncResult.isSuccess(triageResult) && triageResult.value._tag === "Served" ? decodeTriageOverTime(triageResult.value.document) : undefined
        const misfit = misfitDecoded?.kind === "ok" ? misfitDecoded.item : undefined
        const triage = triageDecoded?.kind === "ok" ? triageDecoded.item : undefined
        const drafts = h.queries.drafts
        const draft = AsyncResult.isSuccess(drafts) ? (drafts.value.find((a) => a.actionId === DRAFT_GAP_PROPOSAL) ?? drafts.value[0]) : undefined
        const topOverride = misfit === undefined ? undefined : topRateRow(misfit.rows, (r) => r.override)
        const topException = misfit === undefined ? undefined : topRateRow(misfit.rows, (r) => r.exception)
        const totals = triage?.weeks.map((w) => w.total) ?? []
        const totalTriaged = triage !== undefined && totals.every((t) => t !== null) ? totals.reduce((sum, t) => sum + BigInt(t ?? "0"), 0n).toString() : null
        const triageMissing = triage === undefined ? "—" : triage.weeks.some((w) => w.anySuppressed) ? "Partial" : "Unknown"
        return [
          h.section.class("grid max-w-6xl gap-5").children(
            h.div.class("flex flex-wrap items-start justify-between gap-3").children(
              PageHeader(h, { title: "Misfit board", description: "Override and exception rates per law alongside weekly triage verdicts, answered directly from the learning pack's questions." }),
              Button(h, { onPress: MisfitMessage.ClickedRefresh(), variant: "ghost", size: "sm", busy: misfitResult.waiting || triageResult.waiting }).children(Icon(h, RefreshCw), "Refresh"),
            ),
            misfit === undefined && triage === undefined
              ? null
              : StatStrip(h).children(
                  Stat(h, { icon: Scale, label: "Laws observed", value: misfit === undefined ? "—" : String(misfit.rows.length), sub: "From learning.misfit_by_law" }),
                  Stat(h, { icon: ChartColumn, label: "Highest override rate", value: topOverride?.override?.percent ?? "—", sub: topOverride === undefined ? "No unsuppressed law" : title(topOverride.lawId) }),
                  Stat(h, { icon: ChartColumn, label: "Highest exception rate", value: topException?.exception?.percent ?? "—", sub: topException === undefined ? "No unsuppressed law" : title(topException.lawId) }),
                  Stat(h, { icon: TrendingUp, label: "Triaged in window", value: totalTriaged === null ? triageMissing : groupDigits(totalTriaged), sub: triage === undefined ? "From learning.triage_over_time" : `${triage.weeks.length} weeks` }),
                ),
            Panel(h, {
              title: "Misfit by law",
              icon: Scale,
              action: [misfit === undefined ? "learning.misfit_by_law" : MetaChips(h, misfit.meta)],
              children: [
                ReadState(h, misfitResult, {
                  label: "Reading misfit by law",
                  icon: Scale,
                  unavailable: MISFIT_UNAVAILABLE,
                  onRetry: MisfitMessage.ClickedRefresh(),
                  served: () => {
                    if (misfitDecoded?.kind === "malformed") return [EmptyState(h, { icon: Scale, title: "Can't read misfit answer", description: `The cell sent a misfit answer Studio can't decode (${misfitDecoded.problem}).` })]
                    if (misfit === undefined || misfit.rows.length === 0) return [EmptyState(h, { icon: Scale, title: "No misfit signal in this window", description: "No episodes matched any law in the active window." })]
                    return [
                      MisfitChart(h, misfit, title),
                      Table(h, {
                        label: "Misfit by law",
                        headers: [{ text: "Law" }, { text: "Override rate", end: true }, { text: "Exception rate", end: true }, { text: "Episodes", end: true }, { text: "Actions", end: true }],
                        rows: misfit.rows.map((row) =>
                          h.tr.key(row.lawId).attr("data-misfit-law", row.lawId).children(
                            h.td.class(CELL).children(title(row.lawId)),
                            h.td.class(CELL, "text-end").children(Rate(h, row.override)),
                            h.td.class(CELL, "text-end").children(Rate(h, row.exception)),
                            h.td.class(CELL, "text-end tabular-nums text-muted-foreground").children(row.episodeCount === null ? "—" : groupDigits(row.episodeCount)),
                            h.td.class(CELL, "text-end").children(
                              h.div.class("flex items-center justify-end gap-1.5").children(
                                offers(capabilities, "episodes") ? LinkButton(h, { href: AppRoute.LearningEpisodes.href(), variant: "ghost", size: "xs" }).children(Icon(h, ExternalLink, { class: "size-3" }), "Episodes") : null,
                                draft === undefined
                                  ? null
                                  : Button(h, { onPress: MisfitMessage.PickedAction({ acting: { actionId: draft.actionId, seed: { target: row.lawId } } }), size: "xs" }).children(Icon(h, FileDiff, { class: "size-3" }), draft.title),
                              ),
                            ),
                          ),
                        ),
                      }),
                    ]
                  },
                }),
              ],
            }),
            Panel(h, {
              title: "Triage over time",
              icon: TrendingUp,
              action: [triage === undefined ? "learning.triage_over_time" : MetaChips(h, triage.meta)],
              children: [
                ReadState(h, triageResult, {
                  label: "Reading triage over time",
                  icon: TrendingUp,
                  unavailable: TRIAGE_TREND_UNAVAILABLE,
                  onRetry: MisfitMessage.ClickedRefresh(),
                  served: () => {
                    if (triageDecoded?.kind === "malformed") return [EmptyState(h, { icon: TrendingUp, title: "Can't read triage trend", description: `The cell sent a triage trend Studio can't decode (${triageDecoded.problem}).` })]
                    if (triage === undefined || triage.weeks.length === 0) return [EmptyState(h, { icon: TrendingUp, title: "No triage verdicts in this window", description: "Verdict counts per week appear here once episodes are triaged." })]
                    return [
                      TriageChart(h, triage),
                      Table(h, {
                        label: "Triage verdicts per week",
                        headers: [{ text: "Week" }, ...VERDICTS.map((v) => ({ text: VERDICT_LABEL[v], end: true })), { text: "Total", end: true }],
                        rows: triage.weeks.map((w) =>
                          h.tr.key(w.weekStart).attr("data-triage-week", w.weekStart).children(
                            h.td.class(CELL).children(w.label),
                            VERDICTS.map((v) => {
                              const cell = w.counts[v]
                              return h.td.key(v).class(CELL, "text-end tabular-nums").children(
                                cell.status === "suppressed"
                                  ? Chip(h, "neutral", "Suppressed").attr("title", SUPPRESSED)
                                  : cell.status === "unknown"
                                    ? h.span.attr("data-missing-bucket", "true").attr("title", "This verdict bucket was not returned by the cell.").class("text-muted-foreground").children("Unknown")
                                    : groupDigits(cell.exact ?? ""),
                              )
                            }),
                            h.td.class(CELL, "text-end tabular-nums").children(w.total === null ? Chip(h, "neutral", w.anySuppressed ? "Partial" : "Unknown") : groupDigits(w.total)),
                          ),
                        ),
                      }),
                    ]
                  },
                }),
              ],
            }),
            h.props.scope === null ? null : ActingSheet(h, { scope: h.props.scope, acting: model.acting, onClose: MisfitMessage.ClosedActionSheet() }),
          ),
        ]
      },
    }),
})

export const MisfitPage = MisfitPageNoDeps.pipe(Component.provide([GetLearningCapabilities.layer, GetLearningAnswer.layer, GetCreateActions.layer, RefreshLearning.layer]))
