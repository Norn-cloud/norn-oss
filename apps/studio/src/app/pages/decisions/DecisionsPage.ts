import { Command, Component, Head, Subscription, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Clock, Schema, Stream } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Inbox as InboxIcon, RefreshCw, ShieldAlert, Workflow } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords, type CellError } from "#domain/Cell"
import { badgeText, cellNow, Decision, DECISIONS_UNAVAILABLE, flowTitle, remaining, requestedWords, stepTitle, type DecisionsPage as PendingPage, type RequestedDecision, type RequestedPage } from "#domain/Decisions"
import { sectionOf } from "#domain/Inbox"
import { humanize } from "#domain/Words"
import { GetDecisions, GetRequested, RetryDecisions } from "#queries/Decisions"
import { GetInbox } from "#queries/Inbox"
import { Button, EmptyState, Icon, LinkButton, PageHeader, ReadView, StatusChip, type Tone } from "#ui"
import { Countdown, DecideDecisionSheet, RiskChip } from "../../features/decisions/DecideDecision.ts"
import { RunApprovedButton } from "../../features/decisions/RunApproved.ts"
import { heldCountText } from "../../../lib/guarantees.ts"
import { AppNavigation } from "../../navigation.ts"
import { AppRoute } from "../../routes.ts"

export const DecisionsMessage = UiSchema.TaggedEnum({
  Ticked: { nowMs: Schema.Number },
  PickedDecision: { decision: Decision },
  ClickedRefresh: {},
})

const DecisionsRoute = AppRoute.cases.Decisions

const PANEL = "rounded-(--radius-panel) border border-(--panel-border) bg-card shadow-(--panel-shadow)"

const ticks = Stream.tick("1 second").pipe(
  Stream.mapEffect(() => Clock.currentTimeMillis),
  Stream.map((nowMs) => DecisionsMessage.Ticked({ nowMs })),
)

const notServed = (result: AsyncResult.AsyncResult<unknown, CellError>): boolean => {
  if (!AsyncResult.isFailure(result)) return false
  const error = AsyncResult.error(result)
  return error._tag === "Some" && error.value._tag === "NotServed"
}

export const openDecisions = (page: PendingPage, now: number): readonly Decision[] => page.items.filter((decision) => remaining(decision.expiresAtMs, now) !== null)

const REQUEST_TONE = (item: RequestedDecision): Tone => {
  switch (item.status) {
    case "pending":
      return "warning"
    case "rejected":
      return "danger"
    case "expired":
    case "withdrawn":
      return "neutral"
    case "approved": {
      const state = item.call.state?.state
      return state === "refused" ? "danger" : state === "committed" || !item.canRun ? "success" : "accent"
    }
  }
}

const STATUS_WORD: Readonly<Record<RequestedDecision["status"], string>> = { pending: "Pending", approved: "Approved", rejected: "Rejected", expired: "Expired", withdrawn: "Withdrawn" }

const DecisionRow = <M>(h: Html.H<M>, decision: Decision, now: number, current: boolean, pick: (decision: Decision) => M) => {
  const suggested = decision.agentPick ?? null
  return h.li.key(decision.id).children(
    h.button
      .attr("type", "button")
      .attr("data-decision", decision.id)
      .attr("aria-current", current ? "true" : "false")
      .on("click", pick(decision))
      .class("grid min-h-12 w-full gap-1 rounded-(--radius-row) px-3 py-2.5 text-start outline-none hover:bg-well-hover focus-visible:outline-2 focus-visible:outline-ring aria-[current=true]:bg-card aria-[current=true]:ring-1 aria-[current=true]:ring-(--panel-border)")
      .children(
        h.span.class("flex items-baseline gap-3").children(
          h.span.attr("data-question", "").class("line-clamp-3 min-w-0 flex-1 text-body text-pretty sm:line-clamp-2").children(decision.question),
          h.span.class("shrink-0 max-sm:hidden").children(Countdown(h, decision.expiresAtMs, now)),
        ),
        h.span.class("flex flex-wrap items-center gap-x-3 gap-y-1 text-meta text-muted-foreground").children(
          h.span.class("shrink-0 sm:hidden").children(Countdown(h, decision.expiresAtMs, now)),
          RiskChip(h, decision.risk),
          h.span.children(`${flowTitle(decision)} · ${stepTitle(decision)}`),
          h.span.class("whitespace-nowrap").children(`${decision.options.length} options`),
          suggested === null ? null : h.span.children(`Suggested: ${decision.options.find((option) => option.id === suggested)?.label ?? suggested}`),
        ),
      ),
  )
}

const RequestedCalls = <M>(h: Html.H<M>, scope: Scope, page: RequestedPage, now: number) =>
  page.items.length === 0
    ? null
    : h.section.attr("aria-labelledby", "requested-heading").class("grid gap-2").children(
        h.h2.attr("id", "requested-heading").class("text-heading").children("Your requests"),
        h.div.class(PANEL).children(
          h.ol.attr("aria-label", "Your requests").class("grid gap-px p-1.5").children(
            page.items.map((item) =>
              h.li.key(item.id).attr("data-request", item.id).class("flex min-h-12 flex-wrap items-center gap-3 rounded-(--radius-row) px-3 py-2.5").children(
                StatusChip(h, REQUEST_TONE(item)).attr("data-status", item.status).children(STATUS_WORD[item.status]),
                h.div.class("grid min-w-0 flex-1 gap-1").children(
                  h.span.class("flex flex-wrap items-center gap-2 text-meta text-muted-foreground").children(
                    h.span.children(humanize(item.call.action)),
                    item.status === "pending" ? h.span.class("flex-1") : null,
                    item.status === "pending" ? Countdown(h, item.expiresAtMs, now) : null,
                  ),
                  h.span.class("line-clamp-2 text-body").children(item.question),
                  h.span.class("text-meta text-muted-foreground").children(requestedWords(item)),
                ),
                RiskChip(h, item.risk),
                item.canRun && item.status === "approved"
                  ? RunApprovedButton(h, { key: item.id, props: { scope, action: item.call.action, encodedInput: item.call.encodedInput, idempotencyKey: item.call.idempotencyKey } })
                  : null,
              ),
            ),
          ),
        ),
      )

export const DecisionsPageNoDeps = Html.component({
  name: "DecisionsPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), route: DecisionsRoute }),
  model: Schema.Struct({ nowMs: Schema.Number, held: Schema.NullOr(Decision) }),
  message: DecisionsMessage,
  queries: {
    decisions: { query: GetDecisions, args: ({ props }) => props.scope ?? undefined },
    requested: { query: GetRequested, args: ({ props }) => props.scope ?? undefined },
    inbox: { query: GetInbox, args: ({ props }) => props.scope ?? undefined },
  },
}).make({
  init: () => ({ nowMs: 0, held: null }),
  update: ($, message) =>
    DecisionsMessage.match(message, {
      Ticked: ({ nowMs }) => $.evolve({ nowMs }),
      PickedDecision: ({ decision }) => $.evolve({ held: decision }).run(AppNavigation.Decisions.replace({ search: { open: decision.id } }).pipe(Command.asNoop)),
      ClickedRefresh: () => $.run(RetryDecisions.make()),
    }),
  subscriptions: ({ queries }) => [AsyncResult.isSuccess(queries.decisions) && queries.decisions.value.page.items.length > 0 && Subscription.make("clock", ticks)],
  head: () => [Head.title("Inbox")],
  view: (h, model) => {
    const scope = h.props.scope
    if (scope === null) return h.div.class("grid max-w-4xl gap-6").children(EmptyState(h, { icon: InboxIcon, title: "No data cell", description: "Connect a data cell to this workspace to decide what its flows ask." }))
    const read = h.queries.decisions
    const received = AsyncResult.isSuccess(read) ? read.value : undefined
    const now = received === undefined ? null : cellNow(received.page.serverNowMs, received.receivedAtMs, model.nowMs)
    const open = received === undefined ? [] : openDecisions(received.page, now ?? 0)
    const wanted = h.props.route.search.open
    const fromPage = wanted === undefined ? undefined : open.find((decision) => decision.id === wanted)
    const selected = wanted === undefined ? null : fromPage ?? (model.held?.id === wanted ? model.held : null)
    const missing = wanted !== undefined && received !== undefined && selected === null
    const inbox = h.queries.inbox
    const held = AsyncResult.isSuccess(inbox) ? sectionOf(inbox.value, "held_back") : undefined
    const heldCount = held !== undefined && (held.count > 0 || held.approximate) ? heldCountText(held.count, held.approximate) : undefined
    const requested = h.queries.requested
    return h.div.class("grid max-w-4xl gap-6").children(
      h.div.class("flex flex-wrap items-start gap-3").children(
        h.div.class("min-w-0 flex-1").children(
          PageHeader(h, {
            title: "Inbox",
            description: "Decisions your flows wait on you to make, soonest deadline first.",
            meta: received === undefined ? [] : [h.span.attr("aria-live", "polite").class("text-meta text-muted-foreground tabular-nums").children(received.page.total === 0 ? "None waiting" : `${badgeText(received.page)} waiting on you`)],
          }),
        ),
        h.div.class("flex flex-wrap items-center gap-2").children(
          LinkButton(h, { href: AppRoute.Rules.href({ search: { view: "held" } }), size: "sm" }).children(
            Icon(h, ShieldAlert, { class: "size-3.5" }),
            "Held by rules",
            heldCount === undefined ? null : h.span.class("text-muted-foreground tabular-nums").children(heldCount),
          ),
          Button(h, { onPress: DecisionsMessage.ClickedRefresh(), variant: "ghost", size: "sm" }).children(Icon(h, RefreshCw, { class: "size-3.5" }), "Refresh"),
        ),
      ),
      missing
        ? h.p.attr("role", "status").class("rounded-(--radius-well) border border-line bg-muted/50 px-3 py-2 text-body").children("That decision isn't waiting on you: it was resolved, it expired, or you're not one of its deciders.")
        : null,
      notServed(read)
        ? EmptyState(h, { icon: InboxIcon, title: "Not served yet", description: DECISIONS_UNAVAILABLE })
        : h.div.class("contents").children(
            ReadView(h, read, {
              label: "Reading decisions",
              onRetry: DecisionsMessage.ClickedRefresh(),
              describe: cellErrorWords,
              skeleton: "lines",
              success: () => [
                open.length === 0
                  ? h.div.class(PANEL).children(
                      EmptyState(h, {
                        icon: InboxIcon,
                        title: "Nothing waits on you",
                        description: "When a flow asks you to decide, it shows here.",
                        action: [LinkButton(h, { href: AppRoute.Workflows.href(), size: "sm" }).children(Icon(h, Workflow, { class: "size-3.5" }), "View workflows")],
                      }),
                    )
                  : h.div.class(PANEL).children(
                      h.ol.attr("aria-label", "Decisions waiting on you").class("grid gap-px p-1.5").children(
                        open.map((decision) => DecisionRow(h, decision, now ?? 0, selected?.id === decision.id, (picked) => DecisionsMessage.PickedDecision({ decision: picked }))),
                      ),
                    ),
              ],
            }),
          ),
      AsyncResult.isSuccess(requested) ? RequestedCalls(h, scope, requested.value.page, cellNow(requested.value.page.serverNowMs, requested.value.receivedAtMs, model.nowMs)) : null,
      selected === null ? null : DecideDecisionSheet(h, { key: selected.id, props: { scope, decision: selected, nowMs: now } }),
    )
  },
})

export const DecisionsPage = DecisionsPageNoDeps.pipe(Component.provide([GetDecisions.layer, GetRequested.layer, GetInbox.layer, RetryDecisions.layer]))
