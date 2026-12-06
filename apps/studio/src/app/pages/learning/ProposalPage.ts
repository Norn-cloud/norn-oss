import type { View } from "@effect/ui"
import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowLeft, CircleCheck, FileDiff, GitCommitHorizontal, Scale, ShieldAlert, ShieldCheck, ShieldX } from "lucide"

import { Scope } from "#domain/Account"
import { GAP_PROPOSAL_TYPE, offers } from "#domain/learning/Capabilities"
import { blocking, decodeGapProposal, PROPOSALS_UNAVAILABLE, REPLAY_LABEL, replayRows, ReplayView, STATUS_LABEL, type GapProposal, type ProposalReplay, type ReplayOutcome } from "#domain/learning/Proposals"
import { decoding, recordOf } from "#domain/learning/Read"
import { when } from "#domain/learning/Words"
import { GetLearningCapabilities, GetLearningRecord, RefreshLearning } from "#queries/Learning"
import { Affordances } from "#services/Affordances"
import { EmptyState, Icon, LinkButton, PageHeader, Panel, Stat, StatStrip, Tabs, type Tone } from "#ui"
import { Acting, ActingSheet, RecordActionButtons } from "../../features/learning/LearningActions.ts"
import { AppRoute } from "../../routes.ts"
import { CELL, Chip, GateView, ReadState, Table } from "./Parts.ts"
import { STATUS_TONE } from "./ProposalsPage.ts"

export const ProposalMessage = UiSchema.TaggedEnum({
  SelectedReplayView: { view: Schema.String },
  PickedAction: { acting: Acting },
  ClosedActionSheet: {},
  ClickedRefresh: {},
})

const REPLAY_TONE: Readonly<Record<ReplayOutcome, Tone>> = { allowed: "success", refused: "danger", would_block: "warning", waived: "warning" }

const EpisodeLink = <M>(h: Html.H<M>, id: string) => h.a.attr("href", AppRoute.Episode.href({ params: { id } })).class("font-mono text-meta underline-offset-4 hover:underline").children(id)

const Replay = <M>(h: Html.H<M>, replay: ProposalReplay | null, view: ReplayView, onSelect: (view: string) => M) => {
  if (replay === null) {
    return Panel(h, {
      title: "Curated-case replay",
      icon: ShieldAlert,
      children: [EmptyState(h, { icon: ShieldAlert, title: "Not replayed yet", description: "Submit this proposal so the cell checks admission and replays curated cases against the proposed definition." })],
    })
  }
  const rows = replayRows(replay, view)
  return Panel(h, {
    title: "Curated-case replay",
    icon: replay.admissionStatus === "refused" ? ShieldX : ShieldCheck,
    action: [`${replay.evalSetName} v${replay.evalSetVersion}`],
    children: [
      h.div.class("grid gap-4 p-4").children(
        replay.admissionStatus === "refused"
          ? h.div.attr("role", "alert").attr("data-replay-refusal", "true").class("grid gap-1 rounded-(--radius-well) border border-destructive/40 bg-destructive/5 px-4 py-3 text-body text-destructive-text").children(
              h.p.class("flex items-center gap-2").children(Icon(h, ShieldX, { class: "size-4 shrink-0" }), "Admission refused by replay"),
              h.p.class("text-foreground").children(
                replay.refusalReason ?? `${replay.protectedFlippedCount} protected ${replay.protectedFlippedCount === 1 ? "case" : "cases"} would change outcome under the proposed definition.`,
              ),
            )
          : null,
        StatStrip(h).children(
          Stat(h, { label: "Replayed cases", value: String(replay.totalCases), sub: `${replay.evalSetName} v${replay.evalSetVersion}` }),
          Stat(h, { label: "Unchanged", value: String(replay.totalCases - replay.flippedCount), sub: "Same outcome" }),
          Stat(h, { label: "Would change", value: String(replay.flippedCount), sub: "Outcome flips" }),
          Stat(h, { label: "Protected flipped", value: String(replay.protectedFlippedCount), sub: replay.protectedFlippedCount > 0 ? "Blocks admission" : "None flipped", tone: replay.protectedFlippedCount > 0 ? "danger" : "neutral" }),
        ),
        Tabs(h, {
          label: "Filter replayed cases",
          value: view,
          tabs: [
            { value: "all", label: "All", count: String(replay.cases.length) },
            { value: "flipped", label: "Flipped", count: String(replay.flippedCount) },
            { value: "protected", label: "Protected flipped", count: String(replay.protectedFlippedCount) },
          ],
          onSelect,
          panel: () => [
            rows.length === 0
              ? EmptyState(h, { icon: ShieldCheck, title: "No cases in this view", description: "No replayed cases match this filter." })
              : Table(h, {
                  label: "Replayed cases",
                  headers: [{ text: "Case" }, { text: "Protection" }, { text: "Before" }, { text: "Under proposal" }, { text: "Impact" }],
                  rows: rows.map((c) =>
                    h.tr
                      .key(c.caseId)
                      .attr("data-replay-case", c.caseId)
                      .attr("data-flipped", c.flipped ? "true" : "false")
                      .class(blocking(c) && "bg-destructive/5")
                      .children(
                        h.td.class(CELL, "max-w-xs").children(
                          h.div.class("grid gap-0.5").children(h.span.children(c.label), EpisodeLink(h, c.episodeId), c.detail === null ? null : h.span.class("text-meta text-muted-foreground").children(c.detail)),
                        ),
                        h.td.class(CELL).children(
                          h.div.class("flex flex-wrap items-center gap-1").children(Chip(h, c.protected ? "accent" : "neutral", c.protected ? "Protected" : "Standard"), c.supersededByRuling ? Chip(h, "info", "Superseded") : null),
                        ),
                        h.td.class(CELL).children(Chip(h, REPLAY_TONE[c.beforeOutcome], REPLAY_LABEL[c.beforeOutcome])),
                        h.td.class(CELL).children(Chip(h, REPLAY_TONE[c.afterOutcome], REPLAY_LABEL[c.afterOutcome])),
                        h.td.class(CELL).children(blocking(c) ? Chip(h, "danger", "Blocks admission") : c.flipped ? Chip(h, "warning", "Flipped") : Chip(h, "neutral", "Unchanged")),
                      ),
                  ),
                }),
          ],
        }),
      ),
    ],
  })
}

const Review = <M>(h: Html.H<M>, p: GapProposal, view: ReplayView, onSelect: (view: string) => M, actions: View.Input<M>) =>
  h.div.class("mx-auto grid max-w-5xl gap-5").children(
    h.div.class("flex flex-wrap items-start justify-between gap-3").children(
      PageHeader(h, { title: p.title, description: p.summary, meta: [Chip(h, STATUS_TONE[p.status], STATUS_LABEL[p.status]), Chip(h, "neutral", p.target.label ?? p.target.artifactId)] }),
      LinkButton(h, { href: AppRoute.LearningProposals.href(), variant: "ghost", size: "sm" }).children(Icon(h, ArrowLeft, { class: "rtl:rotate-180" }), "All proposals"),
    ),
    h.div.class("grid gap-5 lg:grid-cols-[minmax(0,1fr)_18rem]").children(
      h.div.class("grid content-start gap-5").children(
        Panel(h, {
          title: "Proposed definition diff",
          icon: FileDiff,
          action: [p.target.kind],
          children: [
            h.div.class("grid gap-3 p-4").children(
              h.p.class("text-body").children(p.diff.summary),
              h.div.class("grid gap-3 sm:grid-cols-2").children(
                h.div.class("rounded-md border border-line bg-muted/40 p-3").children(h.div.class("text-meta text-muted-foreground").children("Current definition"), h.div.class("mt-1 font-mono text-body").children(p.diff.before)),
                h.div.class("rounded-md border border-warning/30 bg-warning/5 p-3").children(h.div.class("text-meta text-muted-foreground").children("Proposed definition"), h.div.class("mt-1 font-mono text-body").children(p.diff.after)),
              ),
              h.pre.class("overflow-x-auto rounded-md border border-line bg-muted/30 p-3 font-mono text-meta leading-relaxed").children(p.diff.patch),
            ),
          ],
        }),
        Replay(h, p.replay, view, onSelect),
        Panel(h, {
          title: "Checker admission",
          icon: Scale,
          action: [Chip(h, p.checker.status === "admitted" ? "success" : p.checker.status === "refused" ? "danger" : "neutral", p.checker.status === "admitted" ? "Admitted" : p.checker.status === "refused" ? "Refused" : "Not run yet")],
          children: [
            h.div.class("grid gap-2 p-4 text-body").children(
              p.checker.diagnostics.length === 0
                ? h.p.class("text-muted-foreground").children(p.checker.status === "not_run" ? "Submit this proposal to run the checker and curated-case replay." : "No checker diagnostics.")
                : h.ul.attr("aria-label", "Checker diagnostics").class("grid gap-2").children(
                    p.checker.diagnostics.map((d, index) => h.li.key(`${d.code}:${index}`).class("rounded-md border border-destructive/30 bg-destructive/5 px-3 py-2 text-destructive-text").children(d.message)),
                  ),
            ),
          ],
        }),
      ),
      h.aside.attr("aria-label", "Proposal details").class("grid content-start gap-3").children(
        Panel(h, {
          title: "Review actions",
          children: [
            h.div.class("grid gap-3 p-4").children(
              h.dl.class("grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-meta").children(
                h.dt.class("text-muted-foreground").children("Author"),
                h.dd.children(p.author),
                h.dt.class("text-muted-foreground").children("Updated"),
                h.dd.children(when(p.updatedAtMs)),
                p.supersedesProposalId === null
                  ? null
                  : h.div.class("contents").children(
                      h.dt.class("text-muted-foreground").children("Supersedes"),
                      h.dd.children(h.a.attr("href", AppRoute.LearningProposal.href({ params: { id: p.supersedesProposalId } })).class("font-mono underline-offset-4 hover:underline").children(p.supersedesProposalId)),
                    ),
              ),
              h.div.class("border-t border-line pt-3").children(actions),
            ),
          ],
        }),
        p.ruling === null
          ? null
          : Panel(h, {
              title: "Ruling",
              icon: CircleCheck,
              children: [
                h.dl.class("grid gap-1.5 p-4 text-body").children(
                  h.div.children(h.dt.class("text-meta text-muted-foreground").children("Ratified by"), h.dd.children(`${p.ruling.ratifiedBy}, ${when(p.ruling.ratifiedAtMs)}`)),
                  h.div.children(h.dt.class("text-meta text-muted-foreground").children("Receipt"), h.dd.class("truncate font-mono text-meta").attr("title", p.ruling.receiptHash).children(p.ruling.receiptHash)),
                  p.ruling.supersededCaseIds.length === 0
                    ? null
                    : h.div.children(
                        h.dt.class("text-meta text-muted-foreground").children("Superseded protected cases"),
                        h.dd.class("flex flex-wrap gap-1 pt-1").children(p.ruling.supersededCaseIds.map((caseId) => h.span.key(caseId).children(Chip(h, "accent", caseId)))),
                      ),
                ),
              ],
            }),
        Panel(h, {
          title: "Cited episodes",
          icon: GitCommitHorizontal,
          action: [String(p.episodeIds.length)],
          children: [
            h.div.class("p-4").children(
              p.episodeIds.length === 0
                ? h.p.class("text-meta text-muted-foreground").children("No episodes cited.")
                : h.ul.attr("aria-label", "Cited episodes").class("grid gap-1.5").children(p.episodeIds.map((id) => h.li.key(id).children(EpisodeLink(h, id)))),
            ),
          ],
        }),
      ),
    ),
  )

export const ProposalPageNoDeps = Html.component({
  name: "ProposalPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), id: Schema.String }),
  model: Schema.Struct({ view: Schema.Literals(ReplayView), acting: Schema.NullOr(Acting) }),
  message: ProposalMessage,
  queries: {
    capabilities: { query: GetLearningCapabilities, args: ({ props }) => props.scope ?? undefined },
    proposal: {
      query: GetLearningRecord,
      args: ({ props, queries }) =>
        props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "proposals") ? { scope: props.scope, objectType: GAP_PROPOSAL_TYPE, id: props.id } : undefined,
    },
    actions: {
      query: Affordances,
      args: ({ props, queries }) =>
        props.scope !== null && AsyncResult.isSuccess(queries.proposal) && queries.proposal.value._tag === "Served" ? { scope: props.scope, objectKind: GAP_PROPOSAL_TYPE, objectId: props.id } : undefined,
    },
  },
}).make({
  init: () => ({ view: "all", acting: null }),
  update: ($, message) =>
    ProposalMessage.match(message, {
      SelectedReplayView: ({ view }) => $.evolve({ view: ReplayView.find((candidate) => candidate === view) ?? "all" }),
      PickedAction: ({ acting }) => $.evolve({ acting }),
      ClosedActionSheet: () => $.evolve({ acting: null }).run(RefreshLearning.make()),
      ClickedRefresh: () => $.run(RefreshLearning.make()),
    }),
  head: () => [Head.title("Proposal")],
  view: (h, model) =>
    GateView(h, {
      surface: "proposals",
      title: "Proposal",
      icon: FileDiff,
      scoped: h.props.scope !== null,
      capabilities: h.queries.capabilities,
      onRetry: ProposalMessage.ClickedRefresh(),
      content: () => [
        ReadState(h, h.queries.proposal, {
          label: "Reading the proposal",
          icon: FileDiff,
          unavailable: PROPOSALS_UNAVAILABLE,
          notFound: "No such proposal",
          onRetry: ProposalMessage.ClickedRefresh(),
          served: (document) => {
            const decoded = decoding(() => decodeGapProposal(document))
            if (decoded.kind === "malformed") return [EmptyState(h, { icon: FileDiff, title: "Can't show this proposal", description: `The cell sent a proposal Studio can't read (${decoded.problem}). Nothing is guessed.` })]
            const offered = decoding(() => recordOf(document, GAP_PROPOSAL_TYPE).offers)
            return [
              Review(
                h,
                decoded.item,
                model.view,
                (view) => ProposalMessage.SelectedReplayView({ view }),
                RecordActionButtons(h, {
                  label: "Proposal actions",
                  empty: "The cell offers you no actions on this proposal.",
                  result: h.queries.actions,
                  offers: offered.kind === "ok" ? offered.item : null,
                  objectId: decoded.item.id,
                  onPick: (acting) => ProposalMessage.PickedAction({ acting }),
                }),
              ),
            ]
          },
        }),
        h.props.scope === null ? null : ActingSheet(h, { scope: h.props.scope, acting: model.acting, onClose: ProposalMessage.ClosedActionSheet() }),
      ],
    }),
})

export const ProposalPage = ProposalPageNoDeps.pipe(Component.provide([GetLearningCapabilities.layer, GetLearningRecord.layer, Affordances.layer, RefreshLearning.layer]))
