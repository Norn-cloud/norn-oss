import { Command, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowUp, Check, CircleCheck, CornerDownRight, X } from "lucide"

import { Scope } from "#domain/Account"
import { PROPOSAL_STATES, dashboardField, dollars, tileMetrics, viewWords, type Proposal } from "#domain/Dashboard"
import { plainMetricLabel } from "#domain/Metrics"
import { QuestionCatalog, declarationsOf, issuesOf, type CatalogMetric } from "#domain/Question"
import { DefinitionsTag } from "#queries/Definitions"
import { ProposalsTag, GetProposals, proposalCall } from "#queries/Assistant"
import { withHttp } from "#services/CellJson"
import { Button, Icon, LinkButton, StatusChip, TextArea } from "#ui"
import { conceptTitle } from "../../../lib/catalog.ts"
import { AppNavigation } from "../../navigation.ts"
import { AppRoute } from "../../routes.ts"
import { IssueList } from "../answers/AnswerParts.ts"
import { DashboardBoard } from "./Board.ts"

export const DashboardAssistantMessage = UiSchema.TaggedEnum({
  UpdatedRequest: { value: Schema.String },
  SubmittedRequest: {},
  PickedExample: { text: Schema.String },
  SucceededAskAssistant: {},
  FailedAskAssistant: { reason: Schema.String },
  ClickedAccept: { id: Schema.String },
  ClickedDecline: { id: Schema.String },
  SucceededDecideProposal: { installed: Schema.NullOr(Schema.String) },
  FailedDecideProposal: { reason: Schema.String },
})
type Message = typeof DashboardAssistantMessage.Type

export class AskAssistant extends Command.Service<AskAssistant>()("dashboards/AskAssistant", {
  args: { scope: Schema.NullOr(Scope), request: Schema.String, dashboardId: Schema.NullOr(Schema.String) },
  success: DashboardAssistantMessage,
  invalidates: () => [ProposalsTag],
}) {
  static readonly layer = this.toLayer(
    withHttp(({ scope, request, dashboardId }: { readonly scope: Scope | null; readonly request: string; readonly dashboardId: string | null }) =>
      proposalCall(scope, "", { request, ...(dashboardId === null ? {} : { dashboardId }) }).pipe(
        Effect.match({ onSuccess: () => DashboardAssistantMessage.SucceededAskAssistant(), onFailure: (error) => DashboardAssistantMessage.FailedAskAssistant({ reason: error.message }) }),
      ),
    ),
  )
}

export class DecideProposal extends Command.Service<DecideProposal>()("dashboards/DecideProposal", {
  args: { scope: Schema.NullOr(Scope), id: Schema.String, decision: Schema.Literals(["accept", "decline"]) },
  success: DashboardAssistantMessage,
  invalidates: () => [ProposalsTag, DefinitionsTag],
}) {
  static readonly layer = this.toLayer(
    withHttp(({ scope, id, decision }: { readonly scope: Scope | null; readonly id: string; readonly decision: "accept" | "decline" }) =>
      proposalCall(scope, `/${encodeURIComponent(id)}/${decision}`, {}).pipe(
        Effect.match({
          onSuccess: (decided) => DashboardAssistantMessage.SucceededDecideProposal({ installed: decision === "accept" ? decided.installed?.id ?? null : null }),
          onFailure: (error) => DashboardAssistantMessage.FailedDecideProposal({ reason: `${decision === "accept" ? "Not accepted." : "Not declined."} ${error.message}` }),
        }),
      ),
    ),
  )
}

const inWords = (label: string): string => label.replace(/\b(?:[a-z][a-z0-9_]*\.)+[A-Z][A-Za-z0-9]*\b/g, (id) => conceptTitle(id))

const spoken = (metric: CatalogMetric): string => metric.display ?? inWords(metric.label)

export const examples = (catalog: QuestionCatalog): readonly string[] => {
  const [first, second] = catalog.metrics.filter(({ type }) => type !== "ratio").map(spoken)
  const found = catalog.metrics.find(({ type }) => type === "ratio")
  const ratio = found === undefined ? undefined : spoken(found)
  const category = catalog.properties.find(({ kind }) => kind === "text" || kind === "enum")?.name.replaceAll("_", " ")
  return [
    first === undefined ? undefined : `Weekly ${first}${second === undefined ? "" : ` and ${second}`}`,
    ratio === undefined || category === undefined ? undefined : `${ratio.charAt(0).toUpperCase()}${ratio.slice(1)} by ${category}, week by week`,
    first === undefined || category === undefined ? undefined : `Which ${category} has the most ${first}?`,
  ].filter((text): text is string => text !== undefined)
}

const metricWords = (catalog: QuestionCatalog, name: string): string => {
  const metric = catalog.metrics.find((candidate) => candidate.name === name)
  return metric === undefined ? name : metric.display ?? plainMetricLabel(inWords(metric.label))
}

const Mascot = <M>(h: Html.H<M>) =>
  h.svg.attrs({ viewBox: "0 0 32 32", "aria-hidden": "true", "data-slot": "mascot", "data-state": "idle" }).class("size-5 shrink-0 rtl:-scale-x-100").children(
    h.path.attrs({ d: "M16 7C23.6 7 27.5 10.6 27.5 18.2C27.5 25.2 23.4 28.4 16 28.4C8.6 28.4 4.5 25.2 4.5 18.2C4.5 10.6 8.4 7 16 7Z", fill: "var(--mascot-body)" }),
    h.path.attrs({ d: "M16 7.2V5.1M16 5.1C13.9 4.9 13.6 1.7 16 1.7C18.4 1.7 18.1 4.9 16 5.1", fill: "none", stroke: "var(--mascot-body)", "stroke-width": "2" }),
    h.g.attrs({ fill: "var(--mascot-eye)", "data-part": "eyes" }).children(
      h.rect.attrs({ x: "10.4", y: "15.2", width: "3.4", height: "6", rx: "1.7" }),
      h.rect.attrs({ x: "18.2", y: "15.2", width: "3.4", height: "6", rx: "1.7" }),
    ),
  )

const ProposalCard = (h: Html.H<Message>, options: { readonly proposal: Proposal; readonly catalog: QuestionCatalog; readonly scope: Scope | null; readonly deciding: boolean; readonly preview: boolean }) => {
  const { proposal, catalog } = options
  const state = PROPOSAL_STATES[proposal.state]
  const verdict = proposal.verdict
  return h.article.key(proposal.id).attr("data-proposal", proposal.id).attr("data-state", proposal.state).class("flex flex-col gap-3 rounded-(--radius-panel) border border-(--panel-border) bg-card p-4 shadow-(--panel-shadow)").children(
    h.header.class("flex flex-wrap items-start gap-2").children(
      Mascot(h),
      h.div.class("flex min-w-0 flex-1 flex-col gap-1").children(h.h3.class("text-body").children(proposal.definition.title), h.p.class("text-meta text-muted-foreground").children(`You asked: “${proposal.request}”`)),
      StatusChip(h, state.tone).children(state.label),
    ),
    verdict.note === "" ? null : h.p.class("text-body").children(verdict.note),
    verdict.admitted
      ? h.div.class("flex flex-col gap-2 rounded-(--radius-well) border border-line bg-(--well) p-3 text-body").children(
          h.div.class("flex items-center gap-2").children(Icon(h, CircleCheck, { class: "size-4 text-success" }), "The cell's checker admitted this dashboard"),
          proposal.definition.tiles.length === 0
            ? null
            : h.ul.attr("data-proposal-summary", "").class("list-disc ps-5 text-meta text-muted-foreground").children(
                proposal.definition.tiles.map((tile) => {
                  const metrics = tileMetrics(tile).map((name) => metricWords(catalog, name))
                  return h.li.key(tile.id).children(h.span.class("text-foreground").children(tile.title), ` — ${viewWords(tile.view)}${metrics.length === 0 ? "" : ` (${metrics.join(", ")})`}`)
                }),
              ),
          verdict.restatement === null
            ? null
            : h.div.class("flex flex-col gap-1").children(
                h.p.class("text-meta text-muted-foreground").children(`In the checker's own words${proposal.state === "pending" ? "; accepting signs exactly these words" : ""}:`),
                h.pre.attr("data-restatement", "").class("rounded-(--radius-row) bg-card px-3 py-2 font-sans text-meta leading-relaxed whitespace-pre-wrap").children(verdict.restatement),
              ),
        )
      : IssueList(h, { title: "The cell's checker refused this proposal", issues: issuesOf(verdict.findings, dashboardField) }),
    options.preview && verdict.admitted && proposal.state !== "declined" && options.scope !== null
      ? DashboardBoard(h, { scope: options.scope, dashboard: proposal.definition, declarations: declarationsOf(catalog), editHref: null, prefix: proposal.id })
      : null,
    h.footer.class("flex flex-wrap items-center gap-2 border-t border-line pt-3").children(
      h.span.class("text-meta text-muted-foreground").children(`${proposal.model} · ${dollars(proposal.costMicroUsd)}`),
      proposal.state === "accepted" && proposal.installed !== null
        ? h.span.class("ms-auto").children(LinkButton(h, { href: AppRoute.Dashboard.href({ params: { id: proposal.installed.id } }), size: "sm" }).children(`Open version ${proposal.installed.version}`))
        : null,
      proposal.state === "pending"
        ? h.div.class("ms-auto flex gap-2").children(
            Button(h, { onPress: DashboardAssistantMessage.ClickedDecline({ id: proposal.id }), variant: "ghost", size: "sm", disabled: options.deciding }).children(Icon(h, X), "Decline"),
            Button(h, { onPress: DashboardAssistantMessage.ClickedAccept({ id: proposal.id }), variant: "primary", size: "sm", busy: options.deciding }).children(Icon(h, Check), proposal.targetVersion === null ? "Accept and save" : "Accept the change"),
          )
        : null,
      proposal.state === "refused" ? h.span.class("ms-auto text-meta text-muted-foreground").children("Nothing was saved. Rephrase and ask again.") : null,
    ),
  )
}

export const DashboardAssistant = Html.component({
  name: "DashboardAssistant",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), catalog: QuestionCatalog, dashboardId: Schema.NullOr(Schema.String) }),
  model: Schema.Struct({ request: Schema.String, asking: Schema.Boolean, deciding: Schema.NullOr(Schema.String), error: Schema.NullOr(Schema.String) }),
  message: DashboardAssistantMessage,
  queries: { listing: { query: GetProposals, args: ({ props }) => props.scope } },
}).make({
  init: () => ({ request: "", asking: false, deciding: null, error: null }),
  update: ($, message) => {
    const listing = $.queries.listing
    const capped = AsyncResult.isSuccess(listing) && listing.value.spentMicroUsd >= listing.value.capMicroUsd
    return DashboardAssistantMessage.match(message, {
      UpdatedRequest: ({ value }) => $.evolve({ request: value }),
      PickedExample: ({ text }) => $.evolve({ request: text }),
      SubmittedRequest: () => {
        const request = $.model.request.trim()
        if ($.model.asking || request === "" || capped) return $.model
        return $.evolve({ asking: true, error: null }).run(AskAssistant.make({ scope: $.props.scope, request, dashboardId: $.props.dashboardId }))
      },
      SucceededAskAssistant: () => $.evolve({ asking: false, request: "" }),
      FailedAskAssistant: ({ reason }) => $.evolve({ asking: false, error: reason }),
      ClickedAccept: ({ id }) => ($.model.deciding === null ? $.evolve({ deciding: id, error: null }).run(DecideProposal.make({ scope: $.props.scope, id, decision: "accept" })) : $.model),
      ClickedDecline: ({ id }) => ($.model.deciding === null ? $.evolve({ deciding: id, error: null }).run(DecideProposal.make({ scope: $.props.scope, id, decision: "decline" })) : $.model),
      SucceededDecideProposal: ({ installed }) =>
        installed === null ? $.evolve({ deciding: null }) : $.evolve({ deciding: null }).run(AppNavigation.Dashboard.push({ params: { id: installed } }).pipe(Command.asNoop)),
      FailedDecideProposal: ({ reason }) => $.evolve({ deciding: null, error: reason }),
    })
  },
  view: (h, model) => {
    const props = h.props
    const listing = h.queries.listing
    const capped = AsyncResult.isSuccess(listing) && listing.value.spentMicroUsd >= listing.value.capMicroUsd
    const proposals = AsyncResult.isSuccess(listing)
      ? listing.value.proposals.filter((proposal) => (props.dashboardId === null ? proposal.targetVersion === null : proposal.targetVersion !== null && proposal.targetId === props.dashboardId))
      : []
    const [latest, ...earlier] = proposals
    const label = props.dashboardId === null ? "Ask for a dashboard" : "Ask the assistant to change this dashboard"
    const tried = props.dashboardId === null ? examples(props.catalog) : []
    return h.section.attr("aria-label", "Dashboard assistant").class("flex flex-col gap-4").children(
      h.div.class("flex flex-col gap-3 rounded-(--radius-panel) border border-(--panel-border) bg-card p-3 shadow-(--panel-shadow)").children(
        h.form.attr("novalidate", "").on("submit", DashboardAssistantMessage.SubmittedRequest()).class("rounded-(--radius-well) border border-line bg-background transition-shadow focus-within:border-ring focus-within:shadow-control").children(
          h.p.attr("aria-hidden", "true").class("flex items-center gap-2 px-3 pt-2.5 text-body").children(Mascot(h), label),
          TextArea(h, { label, value: model.request, placeholder: props.dashboardId === null ? "Describe what you want to see" : "e.g. Show the trend as bars and add a total", onInput: (value) => DashboardAssistantMessage.UpdatedRequest({ value }) }),
          h.div.class("flex items-center gap-2 px-3 pb-2.5").children(
            h.p.class("text-meta text-muted-foreground").children("The server proposes; its checker decides; nothing is saved until you accept."),
            h.span.class("ms-auto").children(
              Button(h, { onPress: DashboardAssistantMessage.SubmittedRequest(), variant: "primary", size: "sm", submit: true, busy: model.asking, disabled: model.request.trim() === "" || capped }).children(Icon(h, ArrowUp), model.asking ? "Proposing…" : "Propose"),
            ),
          ),
        ),
        tried.length === 0
          ? null
          : h.div.class("flex flex-col gap-1 px-1").children(
              h.p.class("px-2 text-meta text-muted-foreground").children("Try asking"),
              h.ul.class("grid gap-0.5").children(
                tried.map((example) =>
                  h.li.key(example).children(
                    h.button
                      .attr("type", "button")
                      .on("click", DashboardAssistantMessage.PickedExample({ text: example }))
                      .class("flex w-full items-start gap-2 rounded-(--radius-row) px-2 py-1.5 text-start text-body text-muted-foreground outline-none transition-colors hover:bg-well-hover hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring")
                      .children(Icon(h, CornerDownRight, { class: "mt-0.5 size-3.5" }), h.span.class("min-w-0 text-pretty").children(example)),
                  ),
                ),
              ),
            ),
        capped ? h.p.attr("role", "status").class("text-body text-muted-foreground").children("The assistant has reached its spending cap.") : null,
        model.error === null ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(model.error),
        AsyncResult.isFailure(listing) ? h.p.attr("role", "status").class("text-body text-muted-foreground").children("The assistant's proposals could not be read.") : null,
      ),
      model.asking ? h.div.attr("aria-label", "Proposing").class("h-24 animate-pulse rounded-(--radius-panel) border border-line bg-muted/40 motion-reduce:animate-none") : null,
      latest === undefined ? null : ProposalCard(h, { proposal: latest, catalog: props.catalog, scope: props.scope, deciding: model.deciding === latest.id, preview: true }),
      earlier.length === 0
        ? null
        : h.details.class("rounded-(--radius-panel) border border-line bg-card p-3 text-body").children(
            h.summary.class("cursor-pointer").children(`Earlier proposals (${earlier.length})`),
            h.div.class("mt-3 flex flex-col gap-3").children(earlier.map((proposal) => ProposalCard(h, { proposal, catalog: props.catalog, scope: props.scope, deciding: model.deciding === proposal.id, preview: false }))),
          ),
    )
  },
})
