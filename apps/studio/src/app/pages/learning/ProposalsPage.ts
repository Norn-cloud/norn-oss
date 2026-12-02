import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { FileDiff, RefreshCw } from "lucide"

import { Scope } from "#domain/Account"
import { GAP_PROPOSAL_TYPE, offers } from "#domain/learning/Capabilities"
import { decodeGapProposal, PROPOSAL_STATUSES, PROPOSALS_UNAVAILABLE, servedStatus, STATUS_LABEL, statusFilter, type GapProposal, type ProposalStatus } from "#domain/learning/Proposals"
import { DATA_CHANGED, pageOf, totalText, type Row } from "#domain/learning/Read"
import { when } from "#domain/learning/Words"
import { GetCreateActions, GetLearningCapabilities, ListLearning, RefreshLearning } from "#queries/Learning"
import { Button, EmptyState, Icon, PageHeader, Panel, Select, type Tone } from "#ui"
import { Acting, ActingSheet, CreateActionButtons } from "../../features/learning/LearningActions.ts"
import { AppRoute } from "../../routes.ts"
import { CELL, Chip, GateView, movedSnapshot, Notice, Pager, ReadState, Table } from "./Parts.ts"

export const STATUS_TONE: Readonly<Record<ProposalStatus, Tone>> = { draft: "neutral", submitted: "info", admitted: "success", refused: "danger", ratified: "accent", withdrawn: "neutral" }

export const ProposalsMessage = UiSchema.TaggedEnum({
  PickedStatus: { value: Schema.String },
  RequestedOpenStatus: {},
  RequestedCloseStatus: {},
  ClickedShowAll: {},
  ClickedPrevious: {},
  ClickedNext: { cursor: Schema.String },
  ClickedRefresh: {},
  MovedSnapshot: {},
  PickedAction: { acting: Acting },
  ClosedActionSheet: {},
})

const ProposalRow = <M>(h: Html.H<M>, row: Row<GapProposal>) => {
  if (row.kind === "withheld") {
    return h.tr.key(row.id).attr("data-withheld", "true").children(h.td.class(CELL, "font-mono text-meta text-muted-foreground").children(row.id), h.td.attr("colspan", "5").class(CELL, "text-muted-foreground").children("Withheld by cell policy"))
  }
  if (row.kind === "malformed") {
    return h.tr.key(row.id).attr("data-malformed", "true").children(h.td.class(CELL, "font-mono text-meta").children(row.id), h.td.attr("colspan", "5").class(CELL).children(Chip(h, "danger", `Malformed proposal (${row.problem})`)))
  }
  const p = row.item
  return h.tr.key(p.id).attr("data-proposal-row", p.id).children(
    h.td.class(CELL, "max-w-md").children(
      h.div.class("grid gap-0.5").children(
        h.a.attr("href", AppRoute.LearningProposal.href({ params: { id: p.id } })).class("text-foreground underline-offset-4 hover:underline").children(p.title),
        h.span.class("text-meta text-muted-foreground").children(p.diff.summary),
      ),
    ),
    h.td.class(CELL).children(p.target.label ?? p.target.artifactId),
    h.td.class(CELL).children(Chip(h, STATUS_TONE[p.status], STATUS_LABEL[p.status])),
    h.td.class(CELL).children(
      p.replay === null
        ? h.span.class("text-meta text-muted-foreground").children("Not replayed yet")
        : h.div.class("flex flex-wrap items-center gap-1.5").children(
            Chip(h, p.replay.flippedCount > 0 ? "warning" : "success", `${p.replay.flippedCount} flipped`),
            p.replay.protectedFlippedCount > 0 ? Chip(h, "danger", `${p.replay.protectedFlippedCount} protected`) : null,
          ),
    ),
    h.td.class(CELL, "text-end tabular-nums text-muted-foreground").children(String(p.episodeIds.length)),
    h.td.class(CELL, "text-end text-muted-foreground").children(h.div.children(p.author), h.div.class("text-meta").children(when(p.updatedAtMs))),
  )
}

export const ProposalsPageNoDeps = Html.component({
  name: "ProposalsPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({
    status: Schema.NullOr(Schema.Literals(PROPOSAL_STATUSES)),
    statusOpen: Schema.Boolean,
    cursors: Schema.Array(Schema.NullOr(Schema.String)),
    index: Schema.Number,
    notice: Schema.NullOr(Schema.String),
    acting: Schema.NullOr(Acting),
  }),
  message: ProposalsMessage,
  queries: {
    capabilities: { query: GetLearningCapabilities, args: ({ props }) => props.scope ?? undefined },
    proposals: {
      query: ListLearning,
      args: ({ props, model, queries }) =>
        props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "proposals")
          ? { scope: props.scope, objectType: GAP_PROPOSAL_TYPE, filter: statusFilter(model.status), after: model.cursors[model.index] ?? null }
          : undefined,
      onChange: (result) => (movedSnapshot(result) ? ProposalsMessage.MovedSnapshot() : undefined),
    },
    creates: {
      query: GetCreateActions,
      args: ({ props, queries }) =>
        props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "proposals") ? { scope: props.scope, objectKind: GAP_PROPOSAL_TYPE } : undefined,
    },
  },
}).make({
  init: () => ({ status: null, statusOpen: false, cursors: [null], index: 0, notice: null, acting: null }),
  update: ($, message) =>
    ProposalsMessage.match(message, {
      PickedStatus: ({ value }) => $.evolve({ status: PROPOSAL_STATUSES.find((s) => s === value) ?? null, statusOpen: false, cursors: [null], index: 0, notice: null }),
      RequestedOpenStatus: () => $.evolve({ statusOpen: true }),
      RequestedCloseStatus: () => $.evolve({ statusOpen: false }),
      ClickedShowAll: () => $.evolve({ status: null, cursors: [null], index: 0 }),
      ClickedPrevious: () => $.evolve({ index: (index) => Math.max(0, index - 1) }),
      ClickedNext: ({ cursor }) => $.evolve({ cursors: [...$.model.cursors.slice(0, $.model.index + 1), cursor], index: (index) => index + 1 }),
      ClickedRefresh: () => $.evolve({ notice: null }).run(RefreshLearning.make()),
      MovedSnapshot: () => $.evolve({ cursors: [null], index: 0, notice: DATA_CHANGED }),
      PickedAction: ({ acting }) => $.evolve({ acting }),
      ClosedActionSheet: () => $.evolve({ acting: null }).run(RefreshLearning.make()),
    }),
  head: () => [Head.title("Proposals")],
  view: (h, model) =>
    GateView(h, {
      surface: "proposals",
      title: "Proposals",
      icon: FileDiff,
      scoped: h.props.scope !== null,
      capabilities: h.queries.capabilities,
      onRetry: ProposalsMessage.ClickedRefresh(),
      content: () => {
        const result = h.queries.proposals
        const served = AsyncResult.isSuccess(result) && result.value._tag === "Served" ? pageOf(result.value.document, decodeGapProposal) : undefined
        const page = served?.kind === "ok" ? served.item : undefined
        const echoed = page === undefined ? null : servedStatus(page.served)
        const notServed = AsyncResult.isSuccess(result) && result.value._tag === "NotServed"
        const create = (primary: boolean) => CreateActionButtons(h, { result: h.queries.creates, primary, onPick: (acting) => ProposalsMessage.PickedAction({ acting }) })
        return [
          h.section.class("grid max-w-6xl gap-5").children(
            h.div.class("flex flex-wrap items-start justify-between gap-3").children(
              PageHeader(h, {
                title: "Proposals",
                description: "Definition diffs citing decision episodes, checked and replayed against curated cases before ratification.",
                meta: page?.total === undefined || page.total === null ? [] : [h.span.class("text-meta text-muted-foreground tabular-nums").children(totalText(page.total))],
              }),
              h.div.class("flex flex-wrap items-center gap-2").children(
                Button(h, { onPress: ProposalsMessage.ClickedRefresh(), variant: "ghost", size: "sm", busy: result.waiting }).children(Icon(h, RefreshCw), "Refresh"),
                create(true),
              ),
            ),
            notServed
              ? null
              : h.div.class("flex flex-wrap items-end gap-3").children(
                  h.div.class("w-60").children(
                    Select(h, {
                      label: "Status",
                      open: model.statusOpen,
                      value: model.status ?? "",
                      items: [{ value: "", label: "All statuses" }, ...PROPOSAL_STATUSES.map((s) => ({ value: s, label: STATUS_LABEL[s] }))],
                      onRequestOpen: ProposalsMessage.RequestedOpenStatus(),
                      onRequestClose: ProposalsMessage.RequestedCloseStatus(),
                      onPick: (value) => ProposalsMessage.PickedStatus({ value }),
                    }),
                  ),
                  echoed === null ? null : Chip(h, "info", `Applied by cell: ${STATUS_LABEL[echoed]}`),
                ),
            Notice(h, model.notice),
            ReadState(h, result, {
              label: "Reading proposals",
              icon: FileDiff,
              unavailable: PROPOSALS_UNAVAILABLE,
              onRetry: ProposalsMessage.ClickedRefresh(),
              served: () => {
                if (served === undefined || served.kind === "malformed") return [EmptyState(h, { icon: FileDiff, title: "Can't read proposals", description: served?.kind === "malformed" ? served.problem : "The cell sent no page." })]
                const { rows, total, next } = served.item
                if (rows.length === 0) {
                  return [
                    EmptyState(h, {
                      icon: FileDiff,
                      title: model.status === null ? "No gap proposals yet" : "No matching proposals",
                      description: model.status === null ? "Draft a gap proposal from the Misfit board or here to change a definition with replay evidence." : "No gap proposal matched this status filter.",
                      action: model.status === null ? [create(false)] : [Button(h, { onPress: ProposalsMessage.ClickedShowAll(), size: "sm" }).children("Show all")],
                    }),
                  ]
                }
                return [
                  Panel(h, {
                    title: "Gap proposals",
                    icon: FileDiff,
                    action: [total === null ? `${rows.length} shown` : totalText(total)],
                    children: [
                      Table(h, {
                        label: "Gap proposals",
                        headers: [{ text: "Proposal" }, { text: "Target" }, { text: "Status" }, { text: "Replay impact" }, { text: "Episodes", end: true }, { text: "Updated", end: true }],
                        rows: rows.map((row) => ProposalRow(h, row)),
                      }),
                      Pager(h, { label: "Proposals pages", index: model.index, hasNext: next !== null && !result.waiting, onPrevious: ProposalsMessage.ClickedPrevious(), onNext: ProposalsMessage.ClickedNext({ cursor: next ?? "" }) }),
                    ],
                  }),
                ]
              },
            }),
            h.props.scope === null ? null : ActingSheet(h, { scope: h.props.scope, acting: model.acting, onClose: ProposalsMessage.ClosedActionSheet() }),
          ),
        ]
      },
    }),
})

export const ProposalsPage = ProposalsPageNoDeps.pipe(Component.provide([GetLearningCapabilities.layer, ListLearning.layer, GetCreateActions.layer, RefreshLearning.layer]))
