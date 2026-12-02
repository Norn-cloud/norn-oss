import { Command, Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowRight, Blend, CircleAlert, Database, Inbox as InboxIcon, LayoutDashboard, ListChecks, Plug, ShieldAlert, ShieldCheck, Sigma } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { heldGroups, sectionOf, sourceErrors, textOf, waitingDecisions, type HeldGroup, type Inbox } from "#domain/Inbox"
import { FRESHNESS } from "#domain/Answer"
import { groupDigits } from "#domain/Format"
import { KEY_NUMBERS, metricHeading, totalable, type KeyNumber, type MetricSummary } from "#domain/Metrics"
import { isEmptyWorkspace, type Workspace } from "#domain/Workspace"
import { GetInbox, RetryInbox } from "#queries/Inbox"
import { EvaluateKeyNumber, GetMetrics } from "#queries/Metrics"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Button, EmptyState, Icon, IconBadge, LinkButton, Mascot, PageHeader, Panel, ReadView, Skeleton, StatStrip, type IconData, type IconTone } from "#ui"
import { heldRuleTitle } from "../../lib/guarantees.ts"
import { conceptTitle } from "../../lib/catalog.ts"
import { AppNavigation } from "../navigation.ts"
import { AppRoute } from "../routes.ts"

export const HomeMessage = UiSchema.TaggedEnum({
  UpdatedAsk: { text: Schema.String },
  SubmittedAsk: {},
  ClickedRetryWorkspace: {},
  ClickedRetryInbox: {},
})

const liveScope = (workspace: AsyncResult.AsyncResult<Workspace, unknown>): Scope | undefined =>
  AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live" && !isEmptyWorkspace(workspace.value.artifacts) ? workspace.value.scope : undefined

const CHECKLIST: readonly { readonly title: string; readonly description: string; readonly href: string; readonly icon: IconData; readonly tone: IconTone }[] = [
  { title: "Add a source", description: "Connect a system or upload data to bring records into this workspace.", href: AppRoute.Sources.href(), icon: Database, tone: "blue" },
  { title: "Model it", description: "Define your object types, relationships, and transforms.", href: AppRoute.Transforms.href(), icon: Blend, tone: "violet" },
  { title: "Rules", description: "Add laws, guarantees, and markings to govern every change.", href: AppRoute.Rules.href(), icon: ShieldCheck, tone: "green" },
  { title: "Dashboard", description: "Ask questions and pin live numbers from admitted metrics.", href: AppRoute.Dashboards.href(), icon: LayoutDashboard, tone: "amber" },
]

const RECORDED_SURFACES: readonly { readonly title: string; readonly sub: string; readonly href: string; readonly icon: IconData; readonly tone: IconTone }[] = [
  { title: "Sources & model", sub: "11 object types · 2 systems", href: AppRoute.Sources.href(), icon: Database, tone: "blue" },
  { title: "Metrics", sub: "Exact answers & charts", href: AppRoute.Metrics.href(), icon: Sigma, tone: "violet" },
  { title: "Rules & proofs", sub: "Model-checked invariants", href: AppRoute.Rules.href(), icon: ShieldCheck, tone: "green" },
  { title: "Semantic map", sub: "Graph of islands & links", href: AppRoute.SemanticMap.href(), icon: Blend, tone: "amber" },
]

const ROW_LINK = "group flex min-h-12 items-center gap-3 rounded-xl px-3 py-2 text-body outline-none hover:bg-muted/60 focus-visible:outline-2 focus-visible:outline-ring"

const Checklist = <M>(h: Html.H<M>) =>
  Panel(h, {
    title: "Get started",
    icon: ListChecks,
    iconTone: "violet",
    action: ["4 steps"],
    children: [
      h.ol.class("flex flex-col p-1.5").children(
        CHECKLIST.map((step) =>
          h.li.key(step.href).children(
            h.a.attr("href", step.href).class(ROW_LINK).children(
              IconBadge(h, step.icon, step.tone, "md"),
              h.span.class("min-w-0 flex-1").children(h.span.class("block text-foreground").children(step.title), h.span.class("block text-meta text-muted-foreground").children(step.description)),
              Icon(h, ArrowRight, { class: "size-4 text-subtle-foreground transition-transform group-hover:translate-x-0.5 rtl:rotate-180" }),
            ),
          ),
        ),
      ),
    ],
  })

const RecordedOverview = <M>(h: Html.H<M>) =>
  h.div.class("grid gap-3 sm:grid-cols-2 lg:grid-cols-4").children(
    RECORDED_SURFACES.map((surface) =>
      h.a
        .key(surface.href)
        .attr("href", surface.href)
        .class("group flex flex-col justify-between gap-4 rounded-2xl border border-(--panel-border) bg-card p-4 shadow-(--panel-shadow) transition-colors hover:border-input")
        .children(
          h.div.class("flex items-center justify-between").children(
            IconBadge(h, surface.icon, surface.tone, "md"),
            Icon(h, ArrowRight, { class: "size-4 text-subtle-foreground transition-transform group-hover:translate-x-0.5 rtl:rotate-180" }),
          ),
          h.div.class("flex flex-col gap-0.5").children(
            h.span.class("text-body text-foreground").children(surface.title),
            h.span.class("text-meta text-muted-foreground").children(surface.sub),
          ),
        ),
    ),
  )

const GroupHead = <M>(h: Html.H<M>, options: { readonly icon: IconData; readonly title: string; readonly count: string; readonly href?: string }) =>
  h.div.class("flex items-center gap-3 px-4 pt-3 pb-1.5").children(
    Icon(h, options.icon, { class: "size-4 text-muted-foreground" }),
    h.h3.class("flex min-w-0 flex-1 flex-wrap items-baseline gap-x-2 text-body text-foreground").children(h.span.children(options.title), h.span.class("text-muted-foreground tabular-nums").children(options.count)),
    options.href === undefined ? null : LinkButton(h, { href: options.href, size: "sm" }).children("Review"),
  )

const LINE = "flex items-center gap-3 px-4 py-1.5 ps-11 text-body hover:bg-well-hover max-sm:min-h-[44px]"

const HeldBack = <M>(h: Html.H<M>, group: HeldGroup) =>
  h.div.key(`${group.ruleRef.kind}:${group.title}:${group.objectType}`).attr("data-held-group", group.objectType).children(
    GroupHead(h, { icon: ShieldAlert, title: `${heldRuleTitle(group)} · ${conceptTitle(group.objectType)}`, count: `${group.count}${group.approximate ? "+" : ""} held back`, href: group.target }),
    h.div.class("pb-1.5").children(
      group.records.slice(0, 3).map((record) =>
        h.a.key(`${record.objectType}:${record.id}`).attr("href", record.target).class(LINE).children(
          h.span.class("min-w-0 truncate text-foreground").children(textOf(record.values?.["label"]) ?? record.id),
          record.finding === undefined || record.finding === null ? null : h.span.class("min-w-0 flex-1 truncate text-muted-foreground tabular-nums").children(record.finding.words),
        ),
      ),
    ),
  )

const NeedsAttention = <M>(h: Html.H<M>, inbox: Inbox) => {
  const groups = heldGroups(inbox)
  const decisions = waitingDecisions(inbox)
  const sources = sourceErrors(inbox)
  if (groups.length + decisions.length + sources.length === 0) {
    const approximate = inbox.sections.some((section) => section.approximate)
    return h.div.class("rounded-(--radius-well) border border-line bg-card").children(
      approximate
        ? EmptyState(h, { icon: ShieldAlert, title: "None found within the scan bound", description: `Nothing was found before the scan bound (${inbox.scanLimit.toLocaleString("en-US")} rows) was reached. More records were not scanned.` })
        : EmptyState(h, {
            icon: InboxIcon,
            title: "Nothing needs you",
            description: "No record is held back, no decision waits on you, and every source synced.",
            action: [LinkButton(h, { href: AppRoute.Sources.href(), size: "sm" }).children("Browse sources and records")],
          }),
    )
  }
  return h.div.class("divide-y divide-line overflow-hidden rounded-(--radius-well) border border-line bg-card").children(
    groups.map((group) => HeldBack(h, group)),
    decisions.length === 0
      ? null
      : h.div.key("decisions").children(
          GroupHead(h, { icon: CircleAlert, title: "Decisions waiting on you", count: String(sectionOf(inbox, "decision")?.count ?? decisions.length) }),
          h.div.class("pb-1").children(
            decisions.map(({ decision, target }) =>
              h.a.key(decision.id).attr("href", target).class(LINE).children(
                h.span.class("min-w-0 flex-1 truncate").children(decision.question),
                h.span.class("shrink-0 text-meta text-muted-foreground").children(decision.flow.title ?? decision.step.label ?? ""),
              ),
            ),
          ),
        ),
    sources.length === 0
      ? null
      : h.div.key("sources").children(
          GroupHead(h, { icon: Plug, title: "Sources that did not sync", count: String(sectionOf(inbox, "source_error")?.count ?? sources.length) }),
          h.div.class("pb-1").children(
            sources.map((source) =>
              h.a.key(source.id).attr("href", source.target).class(LINE).children(
                h.span.class("min-w-0 flex-1 truncate").children(textOf(source.values["label"]) ?? source.id),
                h.span.class("min-w-0 max-w-[50%] truncate text-meta text-muted-foreground").children(textOf(source.values["last_error_message"]) ?? textOf(source.values["status"]) ?? ""),
              ),
            ),
          ),
        ),
  )
}

const KeyNumberCard = <M>(h: Html.H<M>, metric: MetricSummary & { readonly objectType: string }, result: AsyncResult.AsyncResult<KeyNumber, unknown>) => {
  const label = metricHeading(metric)
  const answered = AsyncResult.isSuccess(result) && result.value._tag === "Answered" ? result.value : undefined
  return h.section.key(metric.name).attr("data-kpi", metric.name).class("flex h-full min-w-0 flex-col rounded-(--radius-panel) border border-(--panel-border) bg-card p-(--panel-inset) shadow-(--panel-shadow)").children(
    h.h3.attr("title", label).class("flex h-9 min-w-0 items-center px-3.5 text-body text-foreground").children(h.span.class("truncate").children(label)),
    h.div.class("flex flex-1 flex-col justify-between gap-1.5 rounded-(--radius-well) border border-(--well-border) bg-(--well) px-4 pt-3.5 pb-3").children(
      AsyncResult.isInitial(result) ? Skeleton(h, "h-7 w-24") : null,
      answered === undefined ? null : h.p.class("text-figure tabular-nums [overflow-wrap:anywhere]").children(answered.value === null ? "—" : groupDigits(answered.value)),
      AsyncResult.isFailure(result) ? h.p.class("text-body text-muted-foreground").children("Couldn't read this number.") : null,
      h.p.class("flex min-w-0 items-center gap-1.5 text-meta text-muted-foreground").children(
        h.span.class("truncate").children(conceptTitle(metric.objectType)),
        answered === undefined ? null : h.span.children(`· ${FRESHNESS[answered.freshness].label}`),
        h.a.attr("href", AppRoute.Metrics.href()).class("ms-auto inline-flex shrink-0 items-center gap-0.5 text-foreground underline-offset-4 hover:underline").children("Why", Icon(h, ArrowRight, { class: "size-3.5 rtl:rotate-180" })),
      ),
    ),
  )
}

export const HomePageNoDeps = Html.component({
  name: "HomePage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({ ask: Schema.String }),
  message: HomeMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    inbox: { query: GetInbox, args: ({ queries }) => liveScope(queries.workspace) },
    metrics: { query: GetMetrics, args: ({ queries }) => liveScope(queries.workspace) },
    keyNumbers: {
      queryMany: EvaluateKeyNumber,
      args: ({ queries }) => {
        const scope = liveScope(queries.workspace)
        if (scope === undefined || !AsyncResult.isSuccess(queries.metrics)) return []
        return queries.metrics.value.metrics.filter(totalable).slice(0, KEY_NUMBERS).map((metric) => ({ scope, metric: metric.name, objectType: metric.objectType }))
      },
    },
  },
}).make({
  init: () => ({ ask: "" }),
  update: ($, message) =>
    HomeMessage.match(message, {
      UpdatedAsk: ({ text }) => $.evolve({ ask: text }),
      SubmittedAsk: () => $.evolve({ ask: "" }).run(AppNavigation.Metrics.push().pipe(Command.asNoop)),
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
      ClickedRetryInbox: () => $.run(RetryInbox.make()),
    }),
  head: () => [Head.title("Home")],
  view: (h, model) => {
    const workspace = h.queries.workspace
    const empty = AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live" && isEmptyWorkspace(workspace.value.artifacts)
    const live = liveScope(workspace) !== undefined
    return h.section.attr("data-home", "").class("mx-auto flex w-full max-w-5xl flex-col gap-8").children(
      PageHeader(h, {
        title: "Home",
        description: empty
          ? "Your workspace is ready. Follow these steps to bring data in and build your first dashboard."
          : "What needs you, and the numbers that matter. Every item opens where you act on it.",
      }),
      h.form.attr("aria-label", "Ask Norn").on("submit", HomeMessage.SubmittedAsk()).class("flex min-h-12 items-center gap-2 rounded-2xl border border-(--panel-border) bg-card px-3 py-1.5 shadow-(--panel-shadow)").children(
        Mascot(h, { size: 24, state: "idle" }),
        h.input
          .attr("aria-label", "Ask or tell Norn anything")
          .attr("placeholder", "Ask or tell Norn anything")
          .class("min-w-0 flex-1 bg-transparent px-2 text-body outline-none placeholder:text-muted-foreground")
          .value(model.ask)
          .on("input", ({ value }) => HomeMessage.UpdatedAsk({ text: value })),
        Button(h, { onPress: HomeMessage.SubmittedAsk(), variant: "primary", size: "sm", submit: true }).children("Ask"),
      ),
      ReadView(h, workspace, {
        label: "Connecting to workspace",
        onRetry: HomeMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: () =>
          empty
            ? [Checklist(h)]
            : live
              ? [h.div.class("flex flex-col gap-8").children(
                  h.section.attr("aria-labelledby", "needs-attention").class("flex flex-col gap-3").children(
                    h.div.class("flex flex-wrap items-baseline gap-2").children(
                      h.h2.attr("id", "needs-attention").class("text-heading").children("Needs attention"),
                      h.a.attr("href", AppRoute.Rules.href({ search: { view: "held" } })).class("ms-auto text-meta text-muted-foreground underline-offset-4 hover:text-foreground hover:underline").children("Held by rules"),
                    ),
                    ReadView(h, h.queries.inbox, {
                      label: "Reading what needs attention",
                      onRetry: HomeMessage.ClickedRetryInbox(),
                      describe: cellErrorWords,
                      skeleton: "lines",
                      success: (inbox) => [NeedsAttention(h, inbox)],
                    }),
                  ),
                  h.section.attr("aria-labelledby", "key-numbers").class("flex flex-col gap-3").children(
                    h.h2.attr("id", "key-numbers").class("text-heading").children("Key numbers"),
                    ReadView(h, h.queries.metrics, {
                      label: "Reading key numbers",
                      onRetry: HomeMessage.ClickedRetryWorkspace(),
                      describe: cellErrorWords,
                      skeleton: "cards",
                      success: (list) => {
                        const picked = list.metrics.filter(totalable).slice(0, KEY_NUMBERS)
                        if (picked.length === 0) {
                          return [
                            h.div.class("rounded-(--radius-well) border border-line bg-card").children(
                              EmptyState(h, {
                                icon: Sigma,
                                title: "No key numbers yet",
                                description: "No admitted measure adds up on its own yet.",
                                action: [LinkButton(h, { href: AppRoute.Sources.href(), size: "sm" }).children("Connect a source or upload a CSV")],
                              }),
                            ),
                          ]
                        }
                        return [
                          StatStrip(h).children(
                            picked.map((metric) =>
                              KeyNumberCard(h, metric, h.queries.keyNumbers.find((entry) => entry.args.metric === metric.name)?.result ?? AsyncResult.initial(true)),
                            ),
                          ),
                        ]
                      },
                    }),
                  ),
                )]
              : [RecordedOverview(h)],
      }),
    )
  },
})

export const HomePage = HomePageNoDeps.pipe(
  Component.provide([GetWorkspace.layer, GetInbox.layer, GetMetrics.layer, EvaluateKeyNumber.layer, RetryWorkspace.layer, RetryInbox.layer]),
)
