import { Command, Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ArrowRight, ChevronRight, CircleCheck, CircleHelp, CircleX, Scale, ShieldAlert, ShieldCheck } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { casesOf, fieldWords, scalarWords, verdictWords, type Goal, type GuaranteesDocument, type Scenario, type Verdict } from "#domain/Guarantees"
import { heldGroups, sectionOf, type HeldGroup, type Inbox } from "#domain/Inbox"
import type { Workspace } from "#domain/Workspace"
import { GetInbox, RetryInbox } from "#queries/Inbox"
import { GetRecordedGuarantees } from "#queries/Rules"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, DataTable, EmptyState, Icon, LinkButton, PageHeader, Panel, ReadView, Stat, StatStrip, StatusChip, Tabs, type IconData } from "#ui"
import { catalogOf, conceptTitle, lawHeadline, type Concept, type Law } from "../../../lib/catalog.ts"
import { GUARANTEE_TITLES, heldCountText, heldGroupKey, heldKpiSub, heldRuleTitle, heldTabSummary, uniqueLaws, uniqueRuleCount } from "../../../lib/guarantees.ts"
import { AppNavigation } from "../../navigation.ts"
import { AppRoute } from "../../routes.ts"

export const ENFORCED = "The cell checks governing rules on every write regardless of reporting severity: a change that would break one is refused, naming the rule. A record loaded from a connected system that breaks one is held in quarantine instead of being served."

const FORM: Readonly<Record<string, string>> = { always: "must always hold", never: "must never hold", eventually: "must eventually hold", until: "must hold until" }

export const RulesMessage = UiSchema.TaggedEnum({
  SelectedTab: { tab: Schema.String },
  ToggledSystemRules: {},
  ToggledDetails: {},
  ClickedRetryWorkspace: {},
  ClickedRetryInbox: {},
})

const RulesRoute = AppRoute.cases.Rules

const ROW = "flex min-w-0 gap-3 rounded-(--radius-row) px-3 py-2.5 text-body"

const Disc = <M>(h: Html.H<M>, icon: IconData) =>
  h.span.attr("aria-hidden", "true").class("flex size-8 shrink-0 items-center justify-center rounded-(--radius-row) bg-card text-muted-foreground ring-1 ring-line").children(Icon(h, icon))

const Tag = <M>(h: Html.H<M>) => h.span.class("inline-flex h-6 items-center rounded-(--radius-chip) bg-card px-2 text-meta text-muted-foreground ring-1 ring-line ring-inset")

const heldBy = (groups: readonly HeldGroup[], law: Law, objectType: string): HeldGroup | undefined =>
  groups.find(({ ruleRef, objectType: held }) => held === objectType && ruleRef.kind === "law" && ((law.artifactId !== undefined && ruleRef.artifactId === law.artifactId) || ruleRef.lawId === law.id))

const HeldChip = <M>(h: Html.H<M>, held: HeldGroup) => StatusChip(h, "warning").attr("data-held", String(held.count)).children(`${heldCountText(held.count, held.approximate)} held back`)

const HeldRecords = <M>(h: Html.H<M>, held: HeldGroup) =>
  h.ul.class("mt-1.5 flex flex-col border-t border-(--well-border) pt-1").children(
    held.records.slice(0, 3).map((record) =>
      h.li.key(`${record.objectType}:${record.id}`).attr("data-held-record", record.id).class("flex min-h-10 flex-wrap items-center gap-x-3 gap-y-1 py-1.5 text-body").children(
        h.a.attr("href", record.target).class("underline-offset-4 hover:underline").children(record.id),
        record.finding === undefined || record.finding === null ? null : h.span.class("min-w-0 flex-1 text-muted-foreground tabular-nums").children(record.finding.words),
        record.suggestedFix === undefined || record.suggestedFix === null ? null : LinkButton(h, { href: record.target, size: "xs", variant: "secondary" }).class("ms-auto").children("Review fix"),
      ),
    ),
    h.li.key("all").class("flex items-center py-1").children(
      LinkButton(h, { href: held.target, size: "xs", variant: "ghost" }).children(held.count > Math.min(3, held.records.length) || held.approximate ? `Review all ${heldCountText(held.count, held.approximate)}` : "Review in records"),
    ),
  )

const LawRow = <M>(h: Html.H<M>, law: Law, held: HeldGroup | undefined) => {
  const headline = lawHeadline(law)
  return h.li.key(law.id).attr("data-law", law.id).class(ROW).children(
    Disc(h, ShieldCheck),
    h.div.class("min-w-0 flex-1 space-y-1.5").children(
      h.p.class("text-pretty").children(headline),
      headline === law.rationale ? null : h.p.class("text-meta text-pretty text-muted-foreground").children(law.rationale),
      h.div.class("flex flex-wrap items-center gap-1.5").children(
        StatusChip(h, law.severity === "error" ? "danger" : "warning").attr("title", "Declared reporting severity; does not change how the cell enforces this rule").children(law.severity === "error" ? "Error severity" : "Warning severity"),
        Tag(h).children(FORM[law.modality] ?? law.modality),
        law.inheritedFrom === undefined ? null : Tag(h).children(`from ${conceptTitle(law.inheritedFrom)}`),
        held === undefined ? null : HeldChip(h, held),
      ),
      held === undefined || held.records.length === 0 ? null : HeldRecords(h, held),
    ),
  )
}

const HeldRuleRow = <M>(h: Html.H<M>, held: HeldGroup) =>
  h.li.key(heldGroupKey(held)).attr("data-rule", heldGroupKey(held)).class(ROW).children(
    Disc(h, ShieldAlert),
    h.div.class("min-w-0 flex-1 space-y-1.5").children(
      h.p.class("text-pretty").children(heldRuleTitle(held)),
      h.div.class("flex flex-wrap items-center gap-1.5").children(
        held.ruleRef.kind === "builtin" ? Tag(h).children("Built-in") : held.ruleRef.kind === "invariant" ? Tag(h).children("Invariant") : null,
        HeldChip(h, held),
      ),
      held.records.length === 0 ? null : HeldRecords(h, held),
    ),
  )

const TypeTitle = (concept: Concept | undefined, objectType: string): string => concept?.title ?? conceptTitle(objectType)

const LawsPanel = <M>(h: Html.H<M>, options: { readonly objectType: string; readonly concept: Concept | undefined; readonly groups: readonly HeldGroup[]; readonly heldOnly: boolean }) => {
  const { concept, objectType, groups, heldOnly } = options
  const laws = (concept?.laws ?? []).map((law) => ({ law, held: heldBy(groups, law, objectType) }))
  const matched = new Set(laws.flatMap(({ held }) => (held === undefined ? [] : [held])))
  const extra = groups.filter((group) => group.objectType === objectType && !matched.has(group))
  const shown = heldOnly ? laws.filter(({ held }) => held !== undefined) : laws
  const invariants = heldOnly || concept === undefined ? [] : concept.rules.filter((rule) => !concept.laws.some(({ rationale }) => rationale === rule))
  const empty = shown.length === 0 && invariants.length === 0 && extra.length === 0
  return h.div.key(objectType).attr("data-rules-type", objectType).children(
    Panel(h, {
      title: TypeTitle(concept, objectType),
      icon: Scale,
      action: [h.a.attr("href", AppRoute.Records.href({ params: { type: objectType } })).class("underline-offset-4 hover:text-foreground hover:underline").children("Records")],
      children: [
        empty
          ? h.p.attr("data-empty", "").class("px-4 py-3 text-body text-muted-foreground").children(heldOnly ? "No rule is holding back records of this type." : "No rules on this type.")
          : h.ul.class("flex flex-col gap-0.5 p-1.5").children(
              shown.map(({ law, held }) => LawRow(h, law, held)),
              extra.map((held) => HeldRuleRow(h, held)),
              invariants.map((rule) => h.li.key(rule).class(ROW).children(Disc(h, ShieldCheck), h.p.class("min-w-0 flex-1 self-center text-pretty").children(rule))),
            ),
      ],
    }),
  )
}

const governs = (concept: Concept): boolean => (concept.laws.length > 0 || concept.rules.length > 0) && concept.definition === "object type"

const LiveRules = <M>(h: Html.H<M>, options: { readonly concepts: readonly Concept[]; readonly byName: ReadonlyMap<string, Concept>; readonly inbox: AsyncResult.AsyncResult<Inbox, unknown>; readonly held: boolean; readonly system: boolean; readonly messages: { readonly select: (tab: string) => M; readonly toggleSystem: M } }) => {
  const all = options.concepts.filter(governs)
  const governed = all.filter(({ name }) => !name.startsWith("core."))
  const system = all.filter(({ name }) => name.startsWith("core."))
  const inbox = AsyncResult.isSuccess(options.inbox) ? options.inbox.value : undefined
  const groups = inbox === undefined ? [] : heldGroups(inbox)
  const section = inbox === undefined ? undefined : sectionOf(inbox, "held_back")
  const known = new Set(all.map(({ name }) => name))
  const heldTypes = [...new Set(groups.map(({ objectType }) => objectType))]
  const extraTypes = heldTypes.filter((type) => !known.has(type))
  const laws = uniqueLaws(governed)
  const heldBadge = section !== undefined && (section.count > 0 || section.approximate) ? heldCountText(section.count, section.approximate) : undefined
  return h.div.class("flex flex-col gap-5").children(
    StatStrip(h).children(
      Stat(h, { icon: Scale, label: "Rules in force", value: String(uniqueRuleCount(governed)), sub: `over ${governed.length} ${governed.length === 1 ? "type" : "types"}` }),
      Stat(h, { icon: ShieldCheck, label: "Reporting severity", value: `${laws.filter(({ severity }) => severity === "error").length} error`, sub: `${laws.filter(({ severity }) => severity === "warning").length} warning · separate from enforcement` }),
      section === undefined ? null : Stat(h, { icon: ShieldAlert, label: "Held back (per rule)", value: heldCountText(section.count, section.approximate), sub: heldKpiSub(section, groups, inbox?.scanLimit), tone: section.count > 0 ? "warning" : "success" }),
    ),
    Tabs(h, {
      label: "Which rules",
      value: options.held ? "held" : "all",
      tabs: [{ value: "all", label: "All rules" }, heldBadge === undefined ? { value: "held", label: "Held back" } : { value: "held", label: "Held back", count: heldBadge }],
      onSelect: options.messages.select,
      panel: (tab) =>
        tab === "all"
          ? [
              h.div.class("flex flex-col gap-5").children(
                all.length === 0 && extraTypes.length === 0
                  ? h.div.class("rounded-(--radius-well) border border-line").children(EmptyState(h, { icon: Scale, title: "No rules admitted", description: "No admitted rule governs a type in this cell." }))
                  : null,
                h.p.class("flex items-start gap-2 text-meta text-muted-foreground").children(Icon(h, ShieldCheck, { class: "mt-0.5 size-3.5" }), ENFORCED),
                governed.map((concept) => LawsPanel(h, { objectType: concept.name, concept, groups, heldOnly: false })),
                extraTypes.map((type) => LawsPanel(h, { objectType: type, concept: options.byName.get(type), groups, heldOnly: false })),
                system.length === 0
                  ? null
                  : h.div.class("flex flex-col gap-4").children(
                      h.button
                        .attr("type", "button")
                        .attr("aria-expanded", options.system ? "true" : "false")
                        .on("click", options.messages.toggleSystem)
                        .class("flex w-fit items-center gap-1.5 rounded-md text-body text-muted-foreground outline-none hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring")
                        .children(Icon(h, ChevronRight, { class: options.system ? "size-4 rotate-90 transition-transform" : "size-4 transition-transform rtl:rotate-180" }), `System rules (${uniqueRuleCount(system)}): how the platform keeps its own records`),
                      options.system ? system.map((concept) => LawsPanel(h, { objectType: concept.name, concept, groups, heldOnly: false })) : null,
                    ),
              ),
            ]
          : [
              h.div.class("flex flex-col gap-5").children(
                AsyncResult.isInitial(options.inbox) ? h.div.class("h-28 animate-pulse rounded-(--radius-well) bg-muted") : null,
                AsyncResult.isFailure(options.inbox) ? h.div.class("rounded-(--radius-well) border border-line").children(EmptyState(h, { icon: ShieldAlert, title: "Not served yet", description: "This cell does not serve held-back work yet." })) : null,
                inbox !== undefined && heldTypes.length === 0
                  ? h.div.class("rounded-(--radius-well) border border-line").children(
                      section?.approximate === true
                        ? EmptyState(h, { icon: ShieldAlert, title: "None found within the scan bound", description: `No held-back record was found within the first ${inbox.scanLimit.toLocaleString("en-US")} scanned rows. More records were not scanned, so other records may still be held back.` })
                        : EmptyState(h, { icon: ShieldCheck, title: "Nothing held back", description: "No rule is holding back records right now." }),
                    )
                  : null,
                inbox !== undefined && section !== undefined && groups.length > 0 ? h.p.class("text-meta text-muted-foreground tabular-nums").children(heldTabSummary(section, groups, inbox.scanLimit)) : null,
                heldTypes.map((type) => LawsPanel(h, { objectType: type, concept: options.byName.get(type), groups, heldOnly: true })),
              ),
            ],
    }),
  )
}

const VerdictText = <M>(h: Html.H<M>, verdict: Verdict) =>
  h.span
    .class("inline-flex items-center gap-1.5", verdict.kind === "refuted" ? "text-destructive-text" : verdict.kind === "bounded-pass" ? "text-success" : "text-muted-foreground")
    .children(Icon(h, verdict.kind === "bounded-pass" ? CircleCheck : verdict.kind === "refuted" ? CircleX : CircleHelp), verdictWords(verdict))

const stateWords = (scenario: Scenario, state: Scenario["states"][number] | undefined): string =>
  state?.exists === true ? Object.entries(state.values).map(([name, value]) => `${fieldWords(name)} ${scalarWords(value)}`).join(" · ") : `No ${scenario.identity} yet`

const Hero = <M>(h: Html.H<M>, declared: GuaranteesDocument, broken: GuaranteesDocument) => {
  const counterexample = broken.goals.find((goal) => goal.scenario?.kind === "counterexample")?.scenario ?? undefined
  const unknown = declared.goals.filter(({ verdict }) => verdict.kind === "unknown").length
  const cases = casesOf(declared.boundsJson)
  return h.div.class("grid gap-3 lg:grid-cols-[minmax(0,2fr)_minmax(0,3fr)]").children(
    Panel(h, {
      title: GUARANTEE_TITLES["original"] ?? "As declared",
      icon: ShieldCheck,
      iconTone: "green",
      children: [
        h.div.class("flex flex-col gap-5 px-5 py-5").children(
          h.div.class("flex items-baseline gap-3").children(
            Icon(h, CircleCheck, { class: "size-8 self-center text-success" }),
            h.span.class("text-figure leading-none tabular-nums").children(String(declared.discharged), h.span.class("text-muted-foreground").children(` of ${declared.eligible}`)),
          ),
          h.p.class("text-heading font-medium").children("supported checks proven"),
          h.ul.class("divide-y divide-line rounded-md border border-line").children(
            declared.goals.filter(({ verdict }) => verdict.kind !== "unknown").map((goal) =>
              h.li.key(String(goal.index)).class("flex items-center gap-2.5 px-3 py-2 text-body").children(VerdictText(h, goal.verdict), h.span.class("first-letter:uppercase").children(fieldWords(goal.goalKind))),
            ),
            unknown === 0 ? null : h.li.key("unknown").class("px-3 py-2 text-body text-muted-foreground").children(`${unknown} of ${declared.total} goals unknown: outside what this checker supports`),
          ),
          h.p.class("text-body text-muted-foreground").children(VerdictText(h, declared.verdict), cases === undefined ? "" : ` · ${cases} cases checked`, ` · rule ${declared.lawId}`),
        ),
      ],
    }),
    counterexample === undefined
      ? null
      : Panel(h, {
          title: "A deliberately broken copy is caught",
          icon: CircleX,
          iconTone: "rose",
          children: [
            h.div.class("flex flex-col gap-4 px-5 py-5").children(
              h.p.class("text-body text-pretty").children("With the loss rule removed, the model checker finds a case that breaks the rule:"),
              h.div.class("grid items-stretch gap-2 sm:grid-cols-[minmax(0,1fr)_auto_minmax(0,1.4fr)]").children(
                h.div.class("flex min-h-24 flex-col justify-center rounded-lg border border-dashed border-line px-4 py-3 text-center").children(h.div.class("text-meta text-muted-foreground").children("Before"), h.div.class("pt-1").children(stateWords(counterexample, counterexample.states[0]))),
                Icon(h, ArrowRight, { class: "mx-auto size-5 self-center text-muted-foreground max-sm:rotate-90", label: `then ${counterexample.writerArtifactId} runs` }),
                h.div.class("rounded-lg border border-destructive/40 bg-destructive/5 px-4 py-3").children(h.div.class("text-meta text-muted-foreground").children("After"), h.div.class("pt-1 tabular-nums").children(stateWords(counterexample, counterexample.states.at(-1)))),
              ),
              h.p.class("text-meta text-muted-foreground").children(VerdictText(h, broken.verdict), ` · ${broken.discharged} of ${broken.eligible} supported checks proven · written by ${counterexample.writerArtifactId}`),
            ),
          ],
        }),
  )
}

const GoalTable = <M>(h: Html.H<M>, name: string, document: GuaranteesDocument) =>
  h.section.key(name).attr("id", `guarantee-${name}`).class("flex flex-col gap-3").children(
    h.div.class("flex flex-wrap items-center gap-2").children(h.h2.class("text-heading font-medium").children(GUARANTEE_TITLES[name] ?? name), Badge(h).children("Recorded")),
    h.p.class("text-meta text-muted-foreground").children(`Rule ${document.lawId} ${document.lawVersion} · `, VerdictText(h, document.verdict)),
    DataTable<M, Goal>(h, {
      key: name,
      label: `Each goal of ${GUARANTEE_TITLES[name] ?? name}`,
      rows: document.goals,
      rowKey: (goal) => String(goal.index),
      columns: [
        { id: "goal", header: "Goal", cell: (goal) => fieldWords(goal.goalKind) },
        { id: "result", header: "Result", cell: (goal) => VerdictText(h, goal.verdict) },
        { id: "evidence", header: "Evidence", hideBelow: "sm", cell: (goal) => (goal.level.kind === "unknown" ? "No evidence" : "Proved on the model") },
      ],
    }),
  )

export const RulesPageNoDeps = Html.component({
  name: "RulesPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), route: RulesRoute }),
  model: Schema.Struct({ system: Schema.Boolean, details: Schema.Boolean }),
  message: RulesMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    inbox: {
      query: GetInbox,
      args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Live" ? queries.workspace.value.scope : undefined),
    },
    recorded: {
      query: GetRecordedGuarantees,
      args: ({ queries }) => (AsyncResult.isSuccess(queries.workspace) && queries.workspace.value._tag === "Recorded" ? {} : undefined),
    },
  },
}).make({
  init: () => ({ system: false, details: false }),
  update: ($, message) =>
    RulesMessage.match(message, {
      SelectedTab: ({ tab }) => $.run(AppNavigation.Rules.replace({ search: tab === "held" ? { view: "held" } : {} }).pipe(Command.asNoop)),
      ToggledSystemRules: () => $.evolve({ system: (open) => !open }),
      ToggledDetails: () => $.evolve({ details: (open) => !open }),
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
      ClickedRetryInbox: () => $.run(RetryInbox.make()),
    }),
  head: () => [Head.title("Rules")],
  view: (h, model) =>
    h.section.class("flex flex-col gap-5").children(
      ReadView(h, h.queries.workspace, {
        label: "Connecting to workspace",
        onRetry: RulesMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: (workspace: Workspace) =>
          workspace._tag === "Live"
            ? [
                PageHeader(h, { title: "Rules", description: "What each rule protects, the records it is holding back right now and the fix the server suggests for each. A change that would break a rule is refused, naming it." }),
                (() => {
                  const catalog = catalogOf(workspace.artifacts)
                  return LiveRules(h, {
                    concepts: catalog.concepts,
                    byName: catalog.byName,
                    inbox: h.queries.inbox,
                    held: h.props.route.search.view === "held",
                    system: model.system,
                    messages: { select: (tab) => RulesMessage.SelectedTab({ tab }), toggleSystem: RulesMessage.ToggledSystemRules() },
                  })
                })(),
              ]
            : [
                PageHeader(h, {
                  title: "Rules",
                  description: "The recorded rule, and how strongly it is checked. The model checker explores every case within stated bounds; a broken copy of the definition shows it catches a real mistake.",
                  meta: [Badge(h).attr("title", "A document the model checker produced, replayed exactly. Not a live connection.").children("Recorded")],
                }),
                ReadView(h, h.queries.recorded, {
                  label: "Reading rules",
                  onRetry: RulesMessage.ClickedRetryWorkspace(),
                  describe: cellErrorWords,
                  skeleton: "cards",
                  success: (recorded) => [
                    Hero(h, recorded.declared, recorded.broken),
                    h.button
                      .attr("type", "button")
                      .attr("aria-expanded", model.details ? "true" : "false")
                      .on("click", RulesMessage.ToggledDetails())
                      .class("flex w-fit items-center gap-1.5 rounded-md text-body text-muted-foreground outline-none hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring")
                      .children(Icon(h, ChevronRight, { class: model.details ? "size-4 rotate-90" : "size-4 rtl:rotate-180" }), "Technical details: each goal and its result"),
                    model.details ? h.div.class("flex flex-col gap-8").children(GoalTable(h, "original", recorded.declared), GoalTable(h, "mutant", recorded.broken)) : null,
                  ],
                }),
              ],
      }),
    ),
})

export const RulesPage = RulesPageNoDeps.pipe(Component.provide([GetWorkspace.layer, GetInbox.layer, GetRecordedGuarantees.layer, RetryWorkspace.layer, RetryInbox.layer]))
