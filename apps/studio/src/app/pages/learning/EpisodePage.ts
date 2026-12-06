import type { View } from "@effect/ui"
import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowLeft, Bot, CircleCheck, CircleDashed, Clock, Database, GitCompareArrows, Hourglass, Scale, ShieldAlert, ShieldCheck, ShieldX, UserCheck } from "lucide"

import { Scope } from "#domain/Account"
import { EPISODE_TYPE, offers } from "#domain/learning/Capabilities"
import { AGREEMENT_STYLE, decodeEpisode, EPISODES_UNAVAILABLE, OUTCOME_LABEL, RULE_LABEL, VERDICT_LABEL, type Episode } from "#domain/learning/Episode"
import { decoding, recordOf } from "#domain/learning/Read"
import { flowWords, humanize, when } from "#domain/learning/Words"
import { GetLearningCapabilities, GetLearningRecord, RefreshLearning } from "#queries/Learning"
import { Affordances } from "#services/Affordances"
import { EmptyState, Icon, LinkButton, PageHeader, Panel, type IconData, type Tone } from "#ui"
import { Acting, ActingSheet, RecordActionButtons } from "../../features/learning/LearningActions.ts"
import { AppRoute } from "../../routes.ts"
import { Chip, GateView, ReadState } from "./Parts.ts"

export const EpisodeMessage = UiSchema.TaggedEnum({
  PickedAction: { acting: Acting },
  ClosedActionSheet: {},
  ClickedRefresh: {},
})

const OUTCOME_ICON: Readonly<Record<Episode["outcome"]["state"], IconData>> = { recorded: CircleCheck, open: Hourglass, overdue: Clock }
const OUTCOME_TONE: Readonly<Record<Episode["outcome"]["state"], Tone>> = { recorded: "success", open: "neutral", overdue: "danger" }
const RULE_TONE: Readonly<Record<Episode["ruleOutcomes"][number]["outcome"], Tone>> = { allowed: "success", would_block: "warning", blocked: "danger" }
const RULE_ICON: Readonly<Record<Episode["ruleOutcomes"][number]["outcome"], IconData>> = { allowed: ShieldCheck, would_block: ShieldAlert, blocked: ShieldX }

const Band = <M, C extends View.Children<M>, A extends View.Children<M> = readonly []>(h: Html.H<M>, options: { readonly icon: IconData; readonly title: string; readonly aside?: A; readonly emphasis?: boolean; readonly children: C }) =>
  h.li.class("relative grid grid-cols-[2.3rem_minmax(0,1fr)] gap-3").children(
    h.span.class("relative z-10 mt-3 grid size-9 place-items-center rounded-full border border-line bg-card text-muted-foreground").children(Icon(h, options.icon, { class: "size-4" })),
    h.section.attr("aria-label", options.title).class("grid gap-2 rounded-(--radius-well) border bg-card p-4", options.emphasis === true ? "border-warning/50" : "border-line").children(
      h.div.class("flex flex-wrap items-center gap-2").children(h.h2.class("text-body").children(options.title), h.span.class("flex-1"), options.aside === undefined ? null : options.aside),
      options.children,
    ),
  )

const Receipt = <M>(h: Html.H<M>, label: string, hash: string) =>
  h.div.key(label).class("grid gap-0.5").children(h.dt.class("text-meta text-muted-foreground").children(label), h.dd.class("min-w-0 truncate font-mono text-meta").attr("title", hash).children(hash))

const Timeline = <M>(h: Html.H<M>, e: Episode, actions: View.Input<M>) => {
  const label = (option: string) => e.decision.options.find((o) => o.id === option)?.label ?? option
  const agreement = AGREEMENT_STYLE[e.agreement]
  const state = e.outcome.state
  return h.div.class("mx-auto grid max-w-5xl gap-5").children(
    h.div.class("grid gap-2").children(
      h.p.class("text-meta text-muted-foreground").children(`${flowWords(e.run.flow.ruleId, e.run.flow.title)} · ${e.run.step.label ?? humanize(e.run.step.id)}`),
      h.div.class("flex flex-wrap items-start justify-between gap-3").children(
        PageHeader(h, {
          title: e.decision.question,
          description: e.standing === "measured" ? "Its outcome is recorded, so it can become a curated case." : "Its outcome isn't recorded yet, so it stays context: it can't become a curated case or a score.",
          meta: [Chip(h, e.standing === "measured" ? "success" : "neutral", e.standing === "measured" ? "Measured" : "Context only")],
        }),
        LinkButton(h, { href: AppRoute.LearningEpisodes.href(), variant: "ghost", size: "sm" }).children(Icon(h, ArrowLeft, { class: "rtl:rotate-180" }), "All episodes"),
      ),
    ),
    h.div.class("grid gap-5 lg:grid-cols-[minmax(0,1fr)_18rem]").children(
      h.ol.attr("aria-label", "Episode").class("relative grid gap-3").children(
        Band(h, {
          icon: Database,
          title: "What was known",
          aside: [h.span.class("text-meta text-muted-foreground").children(`as of ${when(e.decision.recordedAtMs)}`)],
          children: [
            e.context.subjects.length === 0
              ? h.p.class("text-body text-muted-foreground").children("No records were named as this decision's subjects.")
              : h.ul.attr("aria-label", "Subjects").class("flex flex-wrap gap-2").children(
                  e.context.subjects.map((s) =>
                    h.li.key(`${s.objectType}:${s.id}`).children(
                      h.a.attr("href", `${AppRoute.SourceConcept.href({ params: { concept: s.objectType } })}/${encodeURIComponent(s.id)}`).class("inline-flex items-center rounded-(--radius-row) border border-line bg-background px-2.5 py-1 text-body hover:bg-muted/60").children(s.label ?? s.id),
                    ),
                  ),
                ),
          ],
        }),
        Band(h, {
          icon: Bot,
          title: "What was suggested",
          aside: e.recommendation === null ? [] : [Chip(h, "accent", humanize(e.recommendation.producer.lifecycle))],
          children: [
            e.recommendation === null
              ? h.p.class("text-body text-muted-foreground").children("Nothing was suggested for this decision.")
              : h.div.class("grid gap-1.5 text-body").children(
                  h.p.children(h.span.class("text-muted-foreground").children("Suggested "), label(e.recommendation.pick)),
                  e.recommendation.rationale === null ? null : h.p.class("text-muted-foreground").children(e.recommendation.rationale),
                  h.p.class("text-meta text-muted-foreground").children(`by ${humanize(e.recommendation.producer.functionId)}`),
                ),
          ],
        }),
        Band(h, {
          icon: UserCheck,
          title: "What was decided",
          aside: [Chip(h, e.agreement === "overridden" ? "warning" : e.agreement === "accepted" ? "success" : "neutral", agreement.label)],
          emphasis: e.agreement === "overridden",
          children: [
            h.div.class("grid gap-1.5 text-body").children(
              h.p.children(label(e.decision.choice), h.span.class("text-muted-foreground").children(` · ${e.decision.decidedBy}, ${when(e.decision.recordedAtMs)}`)),
              e.decision.note === null ? null : h.blockquote.class("border-s-2 border-line ps-3 text-muted-foreground").children(e.decision.note),
              h.p.class("text-meta text-muted-foreground").children(agreement.hint),
              h.ul.attr("aria-label", "Options").class("mt-1 flex flex-wrap gap-1.5").children(
                e.decision.options.map((o) =>
                  h.li
                    .key(o.id)
                    .class("rounded-md border px-2 py-0.5 text-meta", o.id === e.decision.choice ? "border-foreground/40 bg-muted" : "border-line text-muted-foreground")
                    .children(o.label, o.id === e.recommendation?.pick ? h.span.attr("aria-label", "suggested").class("ms-1").children("•") : null),
                ),
              ),
            ),
          ],
        }),
        Band(h, {
          icon: Scale,
          title: "Rules that applied",
          aside: e.ruleOutcomes.length === 0 ? [] : [h.span.class("text-meta text-muted-foreground tabular-nums").children(String(e.ruleOutcomes.length))],
          children: [
            e.ruleOutcomes.length === 0
              ? h.p.class("text-body text-muted-foreground").children("No rule was checked for this decision.")
              : h.ul.attr("aria-label", "Rules").class("grid gap-2").children(
                  e.ruleOutcomes.map((r) => {
                    const waived = r.waiver !== null && r.outcome === "blocked"
                    return h.li.key(r.lawId).class("grid gap-1 rounded-(--radius-row) border border-line bg-background p-2.5 text-body").children(
                      h.div.class("flex flex-wrap items-center gap-2").children(
                        Icon(h, waived ? ShieldAlert : RULE_ICON[r.outcome], { class: "size-4 shrink-0 text-muted-foreground" }),
                        h.span.children(r.title),
                        h.span.class("flex-1"),
                        Chip(h, waived ? "warning" : RULE_TONE[r.outcome], waived ? "Blocked · waived" : RULE_LABEL[r.outcome]),
                      ),
                      r.waiver === null ? null : h.p.class("text-meta text-muted-foreground").children(`Waived by ${r.waiver.by}: ${r.waiver.reason}`),
                    )
                  }),
                ),
          ],
        }),
        Band(h, {
          icon: OUTCOME_ICON[state],
          title: "What happened",
          aside: [Chip(h, OUTCOME_TONE[state], OUTCOME_LABEL[state])],
          children: [
            h.div.class("grid gap-1.5 text-body").children(
              h.p.class("text-muted-foreground").children(`Measured by: ${e.outcome.spec.title}${e.outcome.spec.within === null ? "" : ` · within ${e.outcome.spec.within}`}`),
              e.outcome.record === null
                ? h.p.class("text-muted-foreground").children(state === "overdue" ? "No outcome was recorded in the time allowed." : "No outcome has been recorded yet.")
                : h.dl.class("grid grid-cols-[minmax(7rem,auto)_1fr] gap-x-4 gap-y-1").children(
                    e.outcome.record.values.map((v) => h.div.key(v.name).class("contents").children(h.dt.class("text-muted-foreground").children(v.name), h.dd.class("tabular-nums").children(v.display))),
                    h.dt.class("text-muted-foreground").children("Recorded"),
                    h.dd.children(when(e.outcome.record.recordedAtMs)),
                  ),
            ),
          ],
        }),
      ),
      h.aside.attr("aria-label", "Receipts").class("grid content-start gap-3").children(
        Panel(h, {
          title: "Triage",
          children: [
            h.div.class("grid gap-3 p-4").children(
              e.triage === null
                ? h.p.class("flex items-center gap-1.5 text-meta text-muted-foreground").children(Icon(h, CircleDashed, { class: "size-3.5" }), "Not triaged yet")
                : h.div.class("grid gap-1 text-body").children(
                    Chip(h, "accent", VERDICT_LABEL[e.triage.verdict]),
                    h.p.class("text-muted-foreground").children(e.triage.reason),
                    h.p.class("text-meta text-muted-foreground").children(`${e.triage.curator}, ${when(e.triage.atMs)}`),
                  ),
              h.div.class("border-t border-line pt-3").children(actions),
            ),
          ],
        }),
        Panel(h, {
          title: "Receipts",
          children: [
            h.div.class("grid gap-3 p-4").children(
              h.dl.class("grid gap-2 text-body").children(
                Receipt(h, "Decision", e.decision.receiptHash),
                e.recommendation === null ? null : Receipt(h, "Suggestion", e.recommendation.producer.receiptHash),
                e.outcome.record === null ? null : Receipt(h, "Outcome", e.outcome.record.receiptHash),
                e.ruleOutcomes.flatMap((r) => (r.waiver === null ? [] : [Receipt(h, `Waiver · ${r.title}`, r.waiver.receiptHash)])),
              ),
              h.a.attr("href", AppRoute.Run.href({ params: { id: e.run.id } })).class("text-meta underline-offset-4 hover:underline").children("Open the run"),
            ),
          ],
        }),
      ),
    ),
  )
}

export const EpisodePageNoDeps = Html.component({
  name: "EpisodePage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), id: Schema.String }),
  model: Schema.Struct({ acting: Schema.NullOr(Acting) }),
  message: EpisodeMessage,
  queries: {
    capabilities: { query: GetLearningCapabilities, args: ({ props }) => props.scope ?? undefined },
    episode: {
      query: GetLearningRecord,
      args: ({ props, queries }) =>
        props.scope !== null && AsyncResult.isSuccess(queries.capabilities) && offers(queries.capabilities.value, "episodes") ? { scope: props.scope, objectType: EPISODE_TYPE, id: props.id } : undefined,
    },
    actions: {
      query: Affordances,
      args: ({ props, queries }) =>
        props.scope !== null && AsyncResult.isSuccess(queries.episode) && queries.episode.value._tag === "Served" ? { scope: props.scope, objectKind: EPISODE_TYPE, objectId: props.id } : undefined,
    },
  },
}).make({
  init: () => ({ acting: null }),
  update: ($, message) =>
    EpisodeMessage.match(message, {
      PickedAction: ({ acting }) => $.evolve({ acting }),
      ClosedActionSheet: () => $.evolve({ acting: null }).run(RefreshLearning.make()),
      ClickedRefresh: () => $.run(RefreshLearning.make()),
    }),
  head: () => [Head.title("Episode")],
  view: (h, model) =>
    GateView(h, {
      surface: "episodes",
      title: "Episode",
      icon: GitCompareArrows,
      scoped: h.props.scope !== null,
      capabilities: h.queries.capabilities,
      onRetry: EpisodeMessage.ClickedRefresh(),
      content: () => [
        ReadState(h, h.queries.episode, {
          label: "Reading the episode",
          icon: GitCompareArrows,
          unavailable: EPISODES_UNAVAILABLE,
          notFound: "No such episode",
          onRetry: EpisodeMessage.ClickedRefresh(),
          served: (document) => {
            const decoded = decoding(() => decodeEpisode(document))
            if (decoded.kind === "malformed") return [EmptyState(h, { icon: GitCompareArrows, title: "Can't show this episode", description: `The cell sent an episode Studio can't read (${decoded.problem}). Nothing is guessed.` })]
            const offered = decoding(() => recordOf(document, EPISODE_TYPE).offers)
            return [
              Timeline(
                h,
                decoded.item,
                RecordActionButtons(h, {
                  label: "Episode actions",
                  empty: "The cell offers you no actions on this episode.",
                  result: h.queries.actions,
                  offers: offered.kind === "ok" ? offered.item : null,
                  objectId: decoded.item.id,
                  onPick: (acting) => EpisodeMessage.PickedAction({ acting }),
                }),
              ),
            ]
          },
        }),
        h.props.scope === null
          ? null
          : ActingSheet(h, { scope: h.props.scope, acting: model.acting, onClose: EpisodeMessage.ClosedActionSheet() }),
      ],
    }),
})

export const EpisodePage = EpisodePageNoDeps.pipe(Component.provide([GetLearningCapabilities.layer, GetLearningRecord.layer, Affordances.layer, RefreshLearning.layer]))
