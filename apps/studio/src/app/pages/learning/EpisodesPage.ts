import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { CircleDashed, Filter, GitCompareArrows, RefreshCw, X } from "lucide"

import { Scope } from "#domain/Account"
import { EPISODE_TYPE, offers } from "#domain/learning/Capabilities"
import { AGREEMENT_STYLE, AGREEMENTS, agreementFilter, decodeEpisode, EPISODES_UNAVAILABLE, rulesSummary, servedAgreement, VERDICT_LABEL, type Episode, type Severity } from "#domain/learning/Episode"
import { DATA_CHANGED, pageOf, SERVER_QUERY_UNAVAILABLE, totalText, type Row } from "#domain/learning/Read"
import { flowWords, humanize, when } from "#domain/learning/Words"
import { GetLearningCapabilities, ListLearning, RefreshLearning } from "#queries/Learning"
import { Button, EmptyState, Icon, PageHeader, Panel, Select, type Tone } from "#ui"
import { AppRoute } from "../../routes.ts"
import { CELL, Chip, GateView, movedSnapshot, Notice, Pager, ReadState, Table } from "./Parts.ts"

export const Agreement = Schema.Literals(AGREEMENTS)

export const EpisodesMessage = UiSchema.TaggedEnum({
  PickedAgreement: { value: Schema.String },
  RequestedOpenAgreement: {},
  RequestedCloseAgreement: {},
  ClickedClearFilters: {},
  ClickedPrevious: {},
  ClickedNext: { cursor: Schema.String },
  ClickedRefresh: {},
  MovedSnapshot: {},
})

export const EpisodesModel = Schema.Struct({
  agreement: Schema.NullOr(Agreement),
  agreementOpen: Schema.Boolean,
  cursors: Schema.Array(Schema.NullOr(Schema.String)),
  index: Schema.Number,
  notice: Schema.NullOr(Schema.String),
})

export const severityTone = (severity: Severity): Tone => (severity === "bad" ? "danger" : severity === "warn" ? "warning" : severity === "ok" ? "success" : "neutral")

const AGREEMENT_TONE: Readonly<Record<Episode["agreement"], Tone>> = { accepted: "success", edited: "accent", overridden: "warning", none: "neutral" }
const OUTCOME_TONE: Readonly<Record<Episode["outcome"]["state"], Tone>> = { recorded: "success", open: "neutral", overdue: "danger" }
const OUTCOME_SHORT: Readonly<Record<Episode["outcome"]["state"], string>> = { recorded: "Recorded", open: "Open", overdue: "Overdue" }

const EpisodeRow = <M>(h: Html.H<M>, row: Row<Episode>) => {
  if (row.kind === "withheld") {
    return h.tr.key(row.id).attr("data-withheld", "true").children(h.td.class(CELL, "font-mono text-meta text-muted-foreground").children(row.id), h.td.attr("colspan", "5").class(CELL, "text-muted-foreground").children("Withheld by cell policy"))
  }
  if (row.kind === "malformed") {
    return h.tr.key(row.id).attr("data-malformed", "true").children(h.td.class(CELL, "font-mono text-meta").children(row.id), h.td.attr("colspan", "5").class(CELL).children(Chip(h, "danger", `Malformed episode (${row.problem})`)))
  }
  const e = row.item
  const rules = rulesSummary(e)
  return h.tr.key(e.id).attr("data-episode-row", e.id).children(
    h.td.class(CELL, "max-w-md").children(
      h.div.class("grid gap-0.5").children(
        h.a.attr("href", AppRoute.Episode.href({ params: { id: e.id } })).class("text-foreground underline-offset-4 hover:underline").children(e.decision.question),
        h.span.class("text-meta text-muted-foreground").children(`${flowWords(e.run.flow.ruleId, e.run.flow.title)} · ${e.run.step.label ?? humanize(e.run.step.id)}`),
      ),
    ),
    h.td.class(CELL).children(Chip(h, AGREEMENT_TONE[e.agreement], AGREEMENT_STYLE[e.agreement].short)),
    h.td.class(CELL).children(Chip(h, severityTone(rules.severity), rules.text)),
    h.td.class(CELL).children(
      h.div.class("flex flex-wrap items-center gap-1.5").children(
        Chip(h, OUTCOME_TONE[e.outcome.state], OUTCOME_SHORT[e.outcome.state]),
        h.span.class("text-meta text-muted-foreground").children(e.standing === "measured" ? "Measured" : "Context"),
      ),
    ),
    h.td.class(CELL).children(
      e.triage === null
        ? h.span.class("inline-flex items-center gap-1 text-meta text-muted-foreground").children(Icon(h, CircleDashed, { class: "size-3" }), "Not triaged")
        : Chip(h, "info", VERDICT_LABEL[e.triage.verdict]),
    ),
    h.td.class(CELL, "text-end text-muted-foreground").children(h.div.children(e.decision.decidedBy), h.div.class("text-meta").children(when(e.decision.recordedAtMs))),
  )
}

export const EpisodesPageNoDeps = Html.component({
  name: "EpisodesPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: EpisodesModel,
  message: EpisodesMessage,
  queries: {
    capabilities: { query: GetLearningCapabilities, args: ({ props }) => props.scope ?? undefined },
    episodes: {
      query: ListLearning,
      args: ({ props, model, queries }) =>
        props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "episodes")
          ? { scope: props.scope, objectType: EPISODE_TYPE, filter: agreementFilter(model.agreement), after: model.cursors[model.index] ?? null }
          : undefined,
      onChange: (result) => (movedSnapshot(result) ? EpisodesMessage.MovedSnapshot() : undefined),
    },
  },
}).make({
  init: () => ({ agreement: null, agreementOpen: false, cursors: [null], index: 0, notice: null }),
  update: ($, message) =>
    EpisodesMessage.match(message, {
      PickedAgreement: ({ value }) => $.evolve({ agreement: AGREEMENTS.find((a) => a === value) ?? null, agreementOpen: false, cursors: [null], index: 0, notice: null }),
      RequestedOpenAgreement: () => $.evolve({ agreementOpen: true }),
      RequestedCloseAgreement: () => $.evolve({ agreementOpen: false }),
      ClickedClearFilters: () => $.evolve({ agreement: null, cursors: [null], index: 0, notice: null }),
      ClickedPrevious: () => $.evolve({ index: (index) => Math.max(0, index - 1) }),
      ClickedNext: ({ cursor }) => $.evolve({ cursors: [...$.model.cursors.slice(0, $.model.index + 1), cursor], index: (index) => index + 1 }),
      ClickedRefresh: () => $.evolve({ notice: null }).run(RefreshLearning.make()),
      MovedSnapshot: () => $.evolve({ cursors: [null], index: 0, notice: DATA_CHANGED }),
    }),
  head: () => [Head.title("Episodes")],
  view: (h, model) =>
    GateView(h, {
      surface: "episodes",
      title: "Episodes",
      icon: GitCompareArrows,
      scoped: h.props.scope !== null,
      capabilities: h.queries.capabilities,
      onRetry: EpisodesMessage.ClickedRefresh(),
      content: () => {
        const result = h.queries.episodes
        const served = AsyncResult.isSuccess(result) && result.value._tag === "Served" ? pageOf(result.value.document, decodeEpisode) : undefined
        const page = served?.kind === "ok" ? served.item : undefined
        const echoed = page === undefined ? null : servedAgreement(page.served)
        const filtered = model.agreement !== null
        const notServed = AsyncResult.isSuccess(result) && result.value._tag === "NotServed"
        return [
          h.section.class("grid max-w-6xl gap-5").children(
            h.div.class("flex flex-wrap items-start justify-between gap-3").children(
              PageHeader(h, {
                title: "Episodes",
                description: "Every governed decision joined with its suggestion, rules, recorded outcome and triage verdict.",
                meta: page?.total === undefined || page.total === null ? [] : [h.span.class("text-meta text-muted-foreground tabular-nums").children(totalText(page.total))],
              }),
              Button(h, { onPress: EpisodesMessage.ClickedRefresh(), variant: "ghost", size: "sm", busy: result.waiting }).children(Icon(h, RefreshCw), "Refresh"),
            ),
            notServed
              ? null
              : Panel(h, {
                  title: "Server filters",
                  icon: Filter,
                  action: filtered ? [Button(h, { onPress: EpisodesMessage.ClickedClearFilters(), variant: "ghost", size: "xs" }).children(Icon(h, X), "Clear filters")] : ["Evaluated by the cell"],
                  children: [
                    h.div.class("grid gap-3 p-4").children(
                      h.div.class("sm:max-w-xs").children(
                        Select(h, {
                          label: "Agreement",
                          open: model.agreementOpen,
                          value: model.agreement ?? "",
                          items: [{ value: "", label: "All agreements" }, ...AGREEMENTS.map((a) => ({ value: a, label: AGREEMENT_STYLE[a].short }))],
                          onRequestOpen: EpisodesMessage.RequestedOpenAgreement(),
                          onRequestClose: EpisodesMessage.RequestedCloseAgreement(),
                          onPick: (value) => EpisodesMessage.PickedAgreement({ value }),
                        }),
                      ),
                      page !== undefined && page.served === null ? h.p.class("text-meta text-muted-foreground").children(SERVER_QUERY_UNAVAILABLE) : null,
                      echoed === null
                        ? null
                        : h.div.attr("aria-label", "Applied server filters").class("flex flex-wrap items-center gap-1.5").children(
                            h.span.class("text-meta text-muted-foreground").children("Applied by cell:"),
                            Chip(h, "info", `agreement: ${echoed}`),
                          ),
                    ),
                  ],
                }),
            Notice(h, model.notice),
            ReadState(h, result, {
              label: "Reading episodes",
              icon: GitCompareArrows,
              unavailable: EPISODES_UNAVAILABLE,
              onRetry: EpisodesMessage.ClickedRefresh(),
              served: () => {
                if (served === undefined || served.kind === "malformed") return [EmptyState(h, { icon: GitCompareArrows, title: "Can't read episodes", description: served?.kind === "malformed" ? served.problem : "The cell sent no page." })]
                const { rows, total, next, quarantineCount } = served.item
                if (rows.length === 0) {
                  return [
                    EmptyState(h, {
                      icon: GitCompareArrows,
                      title: filtered ? "No matching episodes" : "No episodes yet",
                      description: filtered ? "No decision episode matched the active server filters." : "When a governed decision is recorded, its episode projection appears here.",
                      action: filtered ? [Button(h, { onPress: EpisodesMessage.ClickedClearFilters(), size: "sm" }).children("Clear filters")] : [],
                    }),
                  ]
                }
                return [
                  Panel(h, {
                    title: "Decision episodes",
                    icon: GitCompareArrows,
                    action: [total === null ? `${rows.length} shown` : totalText(total)],
                    children: [
                      Table(h, {
                        label: "Decision episodes",
                        headers: [{ text: "Decision" }, { text: "Agreement" }, { text: "Rules" }, { text: "Outcome & standing" }, { text: "Triage" }, { text: "Decided", end: true }],
                        rows: rows.map((row) => EpisodeRow(h, row)),
                      }),
                      Pager(h, {
                        label: "Episodes pages",
                        index: model.index,
                        hasNext: next !== null && !result.waiting,
                        onPrevious: EpisodesMessage.ClickedPrevious(),
                        onNext: EpisodesMessage.ClickedNext({ cursor: next ?? "" }),
                        note: quarantineCount > 0 ? `${quarantineCount} quarantined` : "Read-only ledger projection",
                      }),
                    ],
                  }),
                ]
              },
            }),
          ),
        ]
      },
    }),
})

export const EpisodesPage = EpisodesPageNoDeps.pipe(Component.provide([GetLearningCapabilities.layer, ListLearning.layer, RefreshLearning.layer]))
