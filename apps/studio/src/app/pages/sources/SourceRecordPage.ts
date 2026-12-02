import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Box, Database, EyeOff, FileText, GitBranch, History as HistoryIcon, Link2, List, RefreshCw, Rows3, Scale, ShieldAlert, ShieldCheck, ShieldX } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { RECORDED_HINT, catalogOfModel, type Model } from "#domain/Model"
import { cellText, factLabel, maskedOf, recordName, atScale, type ObjectRecord } from "#domain/Records"
import {
  changedProperties,
  countText,
  lifecycleStates,
  lineageGraph,
  linkGroups,
  maskedWords,
  moreLinks,
  nextSteps,
  openFindings,
  words,
  type Finding,
  type LineageGraph,
  type LineageNode,
  type LinkGroup,
  type ObjectFindings,
  type ObjectHistory,
  type RecordReads,
  type SourceLineage,
} from "#domain/RecordDetail"
import type { Workspace } from "#domain/Workspace"
import { GetRecordedDefinitions } from "#queries/Model"
import { GetLinkedRecords, GetRecord, GetRecordFindings, GetRecordHistory, GetUpstreamLineages, LINKED_SHOWN, RetryRecord } from "#queries/RecordDetail"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, Button, Drawer, EmptyState, Icon, LinkButton, Panel, ReadView, Skeleton, StatusChip, Tabs, type IconData } from "#ui"
import { conceptTitle, lawHeadline, systemName, type Catalog, type Concept, type Field } from "../../../lib/catalog.ts"
import { readableTime } from "../../../lib/format.ts"
import { compared, isList, roleOf } from "../../../lib/law-values.ts"
import { modelOf, recordedArgs } from "../../components/ModelRead.ts"
import { AppRoute } from "../../routes.ts"

import { RecordActions } from "../../features/actions/RecordActions.ts"
import { HistoryPanel } from "../../features/evidence/History.ts"
import { TimeTravel } from "../../features/evidence/TimeTravel.ts"
import { FindingsPanel } from "../../features/evidence/Findings.ts"

export const RecordTab = Schema.Literals(["overview", "lineage", "rules", "history"])
export type RecordTab = typeof RecordTab.Type

export const LineageView = Schema.Literals(["graph", "list"])

export const SourceRecordMessage = UiSchema.TaggedEnum({
  SelectedTab: { tab: Schema.String },
  ToggledLinkGroup: { key: Schema.String },
  ClickedLinkedTable: { key: Schema.String },
  RequestedOpenLinkedTable: {},
  RequestedCloseLinkedTable: {},
  PickedHops: { hops: Schema.Number },
  PickedLineageView: { view: LineageView },
  ClickedReadAgain: {},
  ClickedRetryWorkspace: {},
})

const SourceRecordRoute = AppRoute.cases.SourceRecord

const HOPS = [[1, "1 hop"], [2, "2 hops"], [6, "3+ hops"]] as const
const LINKS_SHOWN = 5
const RECENT = 3
const TABS = [{ value: "overview", label: "Overview" }, { value: "lineage", label: "Lineage" }, { value: "rules", label: "Rules" }] as const

const liveScope = (workspace: AsyncResult.AsyncResult<Workspace, unknown>): Scope | undefined =>
  AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live" ? workspace.value.scope : undefined

const foundReads = (record: AsyncResult.AsyncResult<{ readonly _tag: "Found"; readonly reads: RecordReads } | { readonly _tag: "Absent" }, unknown>): RecordReads | undefined =>
  AsyncResult.isSuccess(record) && record.value._tag === "Found" ? record.value.reads : undefined

const catalogOfResult = (model: AsyncResult.AsyncResult<Model, unknown>): Catalog | undefined => (AsyncResult.isSuccess(model) ? catalogOfModel(model.value) : undefined)

const isTab = Schema.is(RecordTab)

const Note = <M>(h: Html.H<M>, text: string) => h.p.class("px-2 py-2 text-meta text-muted-foreground").children(text)

const LINK = "underline-offset-4 hover:underline"

const recordHref = (objectType: string, id: string): string => `/sources/${encodeURIComponent(objectType)}/${id}`

const DenseTable = <M>(h: Html.H<M>, head: readonly string[]) =>
  h.table
    .class("w-full border-collapse text-meta tabular-nums")
    .children(h.thead.children(h.tr.class("border-b border-(--table-border) bg-surface-subtle text-muted-foreground").children(head.map((label, index) => h.th.key(`${index}`).class("px-3 py-2 text-start font-normal").children(label)))))
    .forward((table) => h.div.class("overflow-x-auto rounded-(--radius-well) border border-(--table-border) bg-card").children(table))

const Cell = <M>(h: Html.H<M>) => h.td.class("px-3 py-2 align-top")

const HiddenTag = <M>(h: Html.H<M>, revealable: boolean) =>
  h.span
    .attr("data-hidden-tag", "")
    .attr("title", revealable ? "Masked for everyone; your role may reveal it, and the cell records a receipt" : "The server never sent this value to your role")
    .class("inline-flex h-6 shrink-0 items-center gap-1.5 rounded-md bg-foreground/[0.06] px-2 text-meta text-muted-foreground")
    .children(Icon(h, EyeOff, { class: "size-3.5" }), revealable ? "Masked · you may reveal" : "Hidden from your role")

const Header = <M>(h: Html.H<M>, options: {
  readonly name: string
  readonly id: string
  readonly concept: Concept | undefined
  readonly reads: RecordReads | undefined
  readonly findings: ObjectFindings | undefined
  readonly history: ObjectHistory | undefined
  readonly refreshing: boolean
  readonly onReadAgain: M
}) => {
  const { reads, findings } = options
  const broken = openFindings(findings)
  const masked = reads?.object.masked
  const maskedCount = masked === undefined ? 0 : Object.keys(masked).length
  const entry = reads === undefined ? undefined : options.history?.versions.find((version) => String(version.version) === reads.object.version)
  const live = reads?.origin === "live"
  return h.header.class("flex flex-wrap items-start justify-between gap-x-6 gap-y-3").children(
    h.div.class("min-w-0 flex-1 basis-96 space-y-1.5").children(
      h.div.class("flex flex-wrap items-center gap-2").children(
        h.h1.class("min-w-0 text-title leading-tight tracking-tight [overflow-wrap:break-word]").children(reads === undefined ? options.id : recordName(reads.object)),
        reads?.origin === "recorded" ? Badge(h).attr("title", RECORDED_HINT).children("Recorded") : null,
        findings?.quarantined === true ? StatusChip(h, "danger").attr("data-fact-status", "quarantined").children("Quarantined") : null,
        masked !== undefined && maskedCount > 0 ? StatusChip(h, "neutral").attr("data-fact-status", "withheld").children(maskedWords(masked)) : null,
        broken.length > 0 ? StatusChip(h, "danger").children(`${broken.length} ${broken.length === 1 ? "rule broken" : "rules broken"}`) : null,
      ),
      h.div.class("flex flex-wrap items-center gap-x-3 gap-y-1 text-meta text-muted-foreground").children(
        h.a.attr("href", AppRoute.Records.href({ params: { type: options.name } })).class("inline-flex items-center gap-1.5 text-foreground", LINK).children(Icon(h, Box, { class: "size-3.5" }), options.concept?.title ?? conceptTitle(options.name)),
        reads?.source === null || reads?.source === undefined ? null : Badge(h, "info").attr("title", "The connected system this record was read from").children(systemName(reads.source.sourceRecordRef.system)),
        reads === undefined ? null : h.code.class("font-mono").children(options.id),
        reads === undefined ? null : h.span.class("tabular-nums").children(`version ${reads.object.version}`),
        entry === undefined ? null : h.span.class("tabular-nums").attr("title", "The commit that wrote this version, and its logical time").children(`commit ${entry.commit} · as of ${readableTime(new Date(entry.logicalTime).toISOString())}`),
      ),
    ),
    live
      ? Button(h, { onPress: options.onReadAgain, variant: "ghost", size: "sm", busy: options.refreshing }).attr("title", "Read this record from the cell again").children(Icon(h, RefreshCw, { class: options.refreshing ? "animate-spin" : "size-4" }), "Read again")
      : null,
  )
}

const brokenPair = (concept: Concept, object: ObjectRecord, finding: Finding) => {
  const ref = finding.ruleRef
  const law = ref.kind === "law" ? concept.laws.find(({ id }) => id === ref.lawId) : undefined
  const fieldOf = (id: string): Field | undefined => concept.fields.find((field) => field.id === id)
  const compares = law?.compares
  if (compares === undefined) return { law, pair: undefined }
  const read = finding.values
  const scale = fieldOf(compares[0])?.decimal?.scale
  if (read !== undefined && compares.every((path) => Object.hasOwn(read, path))) {
    return {
      law,
      pair: compares.map((path) => {
        const field = fieldOf(path)
        const value = compared(read[path])
        return {
          key: path,
          label: field === undefined ? (isList(read[path]) ? `Sum of ${words(roleOf(path))}` : words(path.replaceAll(".", " "))) : factLabel(field),
          text: atScale(value.text, field?.decimal?.scale ?? scale),
          parts: value.parts?.map((part) => atScale(part, scale)),
        }
      }),
    }
  }
  const fields = compares.map(fieldOf).filter((field): field is Field => field !== undefined)
  return fields.length === compares.length ? { law, pair: fields.map((field) => ({ key: field.id, label: factLabel(field), text: cellText(field, object), parts: undefined })) } : { law, pair: undefined }
}

const Broken = <M>(h: Html.H<M>, concept: Concept, object: ObjectRecord, finding: Finding, heldBack: boolean) => {
  const { law, pair } = brokenPair(concept, object, finding)
  return h.section.attr("aria-label", "The rule this record breaks").class("rounded-(--radius-panel) border border-(--panel-border) bg-card p-5 shadow-(--panel-shadow) sm:px-6").children(
    pair === undefined
      ? h.p.class("text-heading text-pretty").children(law?.rationale ?? finding.message)
      : h.div.class("grid items-center gap-4 sm:grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] sm:gap-6").children(
          pair.flatMap((side, index) => [
            index === 1 ? h.span.key("neq").attr("aria-label", "does not equal").class("flex size-11 items-center justify-center rounded-full bg-(--well) text-heading text-destructive-text ring-1 ring-line").children("≠") : null,
            h.div.key(side.key).class("min-w-0").children(
              h.div.class("text-meta text-muted-foreground").children(side.label),
              h.div.class("truncate pt-2 text-figure tabular-nums", index === 0 && "text-destructive-text").children(side.text),
              side.parts !== undefined && side.parts.length > 1 ? h.div.attr("aria-label", "The lines it summed").class("truncate pt-1.5 text-meta text-muted-foreground tabular-nums").children(side.parts.join(" + ")) : null,
            ),
          ]),
        ),
    h.div.class("mt-5 flex flex-wrap items-start gap-x-3 gap-y-2 border-t border-line pt-4").children(
      StatusChip(h, "danger").children(Icon(h, ShieldX, { class: "size-3.5" }), heldBack ? "Kept out of answers" : "Rule broken"),
      h.p.class("min-w-0 flex-1 text-pretty").children(
        pair !== undefined && law !== undefined ? law.rationale : finding.message,
        pair === undefined ? null : h.span.class("block pt-1 text-meta text-muted-foreground").children(finding.message),
      ),
    ),
  )
}

const Facts = <M>(h: Html.H<M>, concept: Concept, reads: RecordReads, onLineage: M) => {
  const lineage = reads.source
  const systemOf = (field: string): string | undefined => lineage?.fieldProvenance[field]?.source.system
  const fields = concept.fields
  const systems = [...new Set(fields.flatMap((field) => systemOf(field.id) ?? []))]
  return Panel(h, {
    title: "Facts",
    icon: Rows3,
    action: systems.length === 0 ? [] : [h.span.attr("aria-label", "Read from").class("flex flex-wrap items-center gap-1.5").children(systems.map((system) => Badge(h, "info").key(system).children(systemName(system))))],
    children: [
      h.dl.attr("aria-label", "Facts").class("divide-y divide-line px-1.5 text-body").children(
        fields.map((field) => {
          const masked = maskedOf(reads.object, field.id)
          const system = systemOf(field.id)
          const text = cellText(field, reads.object)
          const empty = text === "—"
          return h.div.key(field.id).attr("data-fact", field.id).class("grid min-h-10 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1.5 px-3 py-2 sm:grid-cols-[minmax(0,11rem)_minmax(0,1fr)_auto]").children(
            h.dt.attr("title", field.id).class("min-w-0 truncate text-muted-foreground").children(factLabel(field)),
            h.dd.class("col-span-2 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1.5 sm:col-span-1", field.decimal !== undefined && "tabular-nums").children(
              empty || masked !== undefined || system === undefined
                ? h.span.class("min-w-0 truncate", empty && "text-muted-foreground").children(text)
                : h.button.attr("type", "button").attr("title", `Read from ${systemName(system)}: open the record's lineage`).on("click", onLineage).class("min-w-0 truncate text-start underline decoration-dotted underline-offset-4").children(text),
              masked === undefined ? null : HiddenTag(h, masked.revealable),
            ),
            h.dd.class("col-start-2 row-start-1 flex justify-end sm:col-start-3 sm:row-start-auto").children(system === undefined ? null : Badge(h, "info").children(systemName(system))),
          )
        }),
      ),
      lineage === null ? h.p.class("px-4 pt-1 pb-3 text-meta text-muted-foreground").children("No source record is kept for this version: it was written in Norn, or your role may not see its source.") : null,
    ],
  })
}

const Lifecycles = <M>(h: Html.H<M>, concept: Concept, object: ObjectRecord) =>
  concept.lifecycles.map((lifecycle) => {
    const field = concept.fields.find((candidate) => candidate.id === lifecycle.property)
    const value = object.values?.[lifecycle.property]
    const state = typeof value === "string" ? value : undefined
    const states = lifecycleStates(lifecycle, field, state)
    const next = nextSteps(lifecycle, state)
    const label = (name: string) => field?.valueLabels?.get(name) ?? words(name)
    return h.div.key(lifecycle.property).children(
      Panel(h, {
        title: `Lifecycle · ${field === undefined ? words(lifecycle.property) : factLabel(field)}`,
        icon: GitBranch,
        action: [h.a.attr("href", `${AppRoute.Records.href({ params: { type: concept.name } })}#lifecycle`).class(LINK).children("Type-wide view")],
        children: [
          h.div.class("flex flex-col gap-3 px-4 py-3").children(
            h.ol.attr("aria-label", "States").class("flex flex-wrap items-center gap-1.5").children(
              states.map((name) =>
                h.li.key(name).attr("aria-current", name === state ? "step" : "false").class(
                  "rounded-(--radius-chip) px-2 py-0.5 text-meta ring-1 ring-inset",
                  name === state ? "bg-primary text-primary-foreground ring-primary" : next.includes(name) ? "text-foreground ring-line" : "text-muted-foreground ring-line",
                ).children(label(name)),
              ),
            ),
            h.p.class("text-meta text-muted-foreground").children(
              state === undefined ? "This record has no state yet." : next.length === 0 ? `${label(state)}: no further step is declared.` : `${label(state)}: next ${next.map(label).join(" or ")}.`,
            ),
          ),
        ],
      }),
    )
  })

const RulesKept = <M>(h: Html.H<M>, concept: Concept) => {
  const invariants = concept.rules.filter((rule) => !concept.laws.some(({ rationale }) => rationale === rule))
  const items = [...concept.laws.map((law) => ({ key: law.id, text: lawHeadline(law) })), ...invariants.map((rule) => ({ key: rule, text: rule }))]
  return Panel(h, {
    title: "Rules it keeps",
    icon: Scale,
    iconTone: "green",
    action: [h.a.attr("href", AppRoute.Rules.href()).class(LINK).children("All rules")],
    children: [
      h.div.class("px-4 py-3").children(
        items.length === 0
          ? Note(h, `No rule is declared over ${concept.title.toLowerCase()} records.`)
          : h.ul.class("space-y-2").children(items.map((item) => h.li.key(item.key).class("flex gap-2 text-body leading-snug text-pretty").children(Icon(h, ShieldCheck, { class: "mt-0.5 size-3.5 text-tone-green" }), item.text))),
      ),
    ],
  })
}

const RecentChanges = <M>(h: Html.H<M>, history: AsyncResult.AsyncResult<ObjectHistory, unknown>) => {
  const versions = AsyncResult.isSuccess(history) ? history.value.versions : []
  return Panel(h, {
    title: versions.length === 1 ? "Last change" : `Last ${Math.min(RECENT, versions.length) || RECENT} changes`,
    icon: HistoryIcon,
    children: [
      h.div.class("px-3.5 py-2").children(
        AsyncResult.match(history, {
          onInitial: () => Note(h, "Reading the history…"),
          onFailure: () => h.p.attr("data-history-unavailable", "").class("px-2 py-2 text-meta text-muted-foreground").children("History unavailable"),
          onSuccess: ({ value }) =>
            value.versions.length === 0
              ? Note(h, "No version of this record is stored.")
              : h.ol.attr("aria-label", "Recent changes").class("space-y-3").children(
                  value.versions.slice(0, RECENT).map((version, index) => {
                    const last = index === value.versions.length - 1 && !value.truncated
                    const changed = last ? [] : changedProperties(value, index)
                    const { writer } = version
                    const what = writer.kind === "action" ? "Ran an action" : writer.kind === "mapping" ? `Imported from ${systemName(writer.lineage.sourceRecordRef.system)}` : "Written by the cell"
                    const when = readableTime(new Date(version.logicalTime).toISOString())
                    const change = version.values === null ? " · deleted" : last ? " · created" : changed.length > 0 ? ` · changed ${changed.slice(0, 2).map(words).join(", ")}${changed.length > 2 ? ` and ${changed.length - 2} more` : ""}` : " · no value changed"
                    return h.li.key(String(version.version)).attr("data-version", String(version.version)).class("text-body leading-snug").children(
                      h.div.class("[overflow-wrap:anywhere]").children(what),
                      h.div.class("text-meta text-muted-foreground [overflow-wrap:anywhere]").children(`${writer.kind === "action" ? `${writer.actor} · ` : ""}${when}${change}`),
                    )
                  }),
                ),
        }),
      ),
    ],
  })
}

const LinksRail = <M>(h: Html.H<M>, options: { readonly concept: Concept; readonly concepts: readonly Concept[]; readonly reads: RecordReads; readonly id: string; readonly expanded: readonly string[]; readonly live: boolean; readonly toggle: (key: string) => M; readonly table: (key: string) => M }) => {
  const page = options.reads.links
  const declared = linkGroups(options.concept, options.concepts, options.id, page)
  const groups = declared.filter((group) => group.ids.length > 0 || (group.count ?? 0) > 0)
  const empty = declared.length - groups.length
  const more = moreLinks(page)
  const none = more ? "None on the first page the cell returned" : "None stored"
  const counts = page.counts ?? undefined
  return Panel(h, {
    title: "Links",
    icon: Link2,
    action: counts === undefined ? [] : [counts.complete ? "Counted by the cell" : `Counted to ${counts.bound.toLocaleString("en-US")}`],
    children: [
      h.div.class("p-1.5").children(
        declared.length === 0 || (groups.length === 0 && counts?.complete === true && !more)
          ? h.p.class("p-2 text-body text-muted-foreground").children(declared.length > 0 || counts !== undefined ? "No link touches this record." : "This type declares no relationships.")
          : h.ul.class("divide-y divide-line").children(
              groups.map((group) => {
                const all = options.expanded.includes(group.key)
                const shown = all ? group.ids : group.ids.slice(0, LINKS_SHOWN)
                return h.li.key(group.key).attr("data-link-group", group.key).class("space-y-1 px-2 py-2").children(
                  h.div.class("flex min-w-0 items-center gap-2 text-body").children(
                    h.span.attr("aria-hidden", "true").class("text-muted-foreground").children(group.direction === "out" ? "→" : "←"),
                    h.span.class("min-w-0 flex-1 truncate").children(group.label),
                    group.count === null ? null : h.span.attr("title", group.atLeast ? "At least this many: the cell stopped counting" : "Counted by the cell").class("shrink-0 rounded-md bg-muted px-1.5 text-meta text-muted-foreground tabular-nums").children(countText(group)),
                  ),
                  shown.length === 0
                    ? h.p.class("ps-5 text-meta text-muted-foreground").children(none)
                    : h.ul.class("space-y-0.5 ps-5 text-body").children(shown.map((other) => h.li.key(other).class("truncate").children(h.a.attr("href", recordHref(group.otherType, other)).class(LINK).children(other)))),
                  h.div.class("flex flex-wrap items-center gap-x-3 ps-5 text-meta text-muted-foreground").children(
                    group.ids.length > LINKS_SHOWN ? h.button.attr("type", "button").on("click", options.toggle(group.key)).class(LINK).children(all ? "Show fewer" : `Show all ${group.ids.length} on this page`) : null,
                    group.count !== null && group.ids.length < group.count ? h.span.children(`${group.ids.length} of ${countText(group)} on the first page`) : null,
                    options.live && group.direction === "in" && group.ids.length > 0 ? h.button.attr("type", "button").on("click", options.table(group.key)).class(LINK).children("See them fact by fact") : null,
                  ),
                )
              }),
              empty > 0 ? h.li.key("empty").attr("data-links-empty", String(empty)).class("px-2 py-2 text-meta text-muted-foreground").children(`${groups.length === 0 ? `${empty} link ${empty === 1 ? "type" : "types"}` : `${empty} more`}, ${none.charAt(0).toLowerCase()}${none.slice(1)}`) : null,
            ),
      ),
    ],
  })
}

const NODE_ICON: Readonly<Record<LineageNode["kind"], IconData>> = { record: Box, fact: Rows3, source: Database, document: FileText }
const WIDTH = 220
const GAP_X = 72
const ROW = 84
const HEIGHT = 56
const PAD = 24

const factsLabel = (names: readonly string[]): string => (names.length === 0 ? "" : names.length === 1 ? words(names[0] ?? "") : `${names.length} facts`)

const Graph = <M>(h: Html.H<M>, graph: LineageGraph) => {
  const deepest = Math.max(0, ...graph.nodes.map(({ hop }) => hop))
  const rows = new Map<number, number>()
  const placed = new Map(
    graph.nodes.map((node) => {
      const row = rows.get(node.hop) ?? 0
      rows.set(node.hop, row + 1)
      return [node.id, { node, x: PAD + (deepest - node.hop) * (WIDTH + GAP_X), y: PAD + row * ROW }] as const
    }),
  )
  const tallest = Math.max(1, ...rows.values())
  const width = 2 * PAD + (deepest + 1) * WIDTH + deepest * GAP_X
  const height = 2 * PAD + (tallest - 1) * ROW + HEIGHT
  return h.div.class("overflow-x-auto rounded-md border border-line bg-surface-subtle").children(
    h.div.class("relative mx-auto").style({ width: `${width}px`, height: `${height}px`, minHeight: "160px" }).children(
      h.svg.attrs({ "aria-hidden": "true", width: String(width), height: String(height) }).class("absolute inset-0 overflow-visible").children(
        graph.edges.flatMap((edge) => {
          const from = placed.get(edge.from)
          const to = placed.get(edge.to)
          if (from === undefined || to === undefined) return []
          const x1 = from.x + WIDTH
          const y1 = from.y + HEIGHT / 2
          const x2 = to.x - 2
          const y2 = to.y + HEIGHT / 2
          const middle = (x1 + x2) / 2
          const label = factsLabel(edge.facts)
          return [
            h.g.key(`${edge.from}→${edge.to}`).children(
              h.path.attrs({ d: `M${x1},${y1} C${middle},${y1} ${middle},${y2} ${x2},${y2}`, fill: "none", "stroke-width": "1.25" }).class("stroke-muted-foreground/70"),
              h.path.attrs({ d: `M${x2 - 7},${y2 - 4} L${x2},${y2} L${x2 - 7},${y2 + 4} z` }).class("fill-muted-foreground"),
              label === "" ? null : h.svgText.attrs({ x: String(middle), y: String((y1 + y2) / 2 - 6), "text-anchor": "middle" }).class("fill-muted-foreground text-meta").children(label),
            ),
          ]
        }),
      ),
      [...placed.values()].map(({ node, x, y }) => {
        const body = h.div.class("h-full w-full rounded-(--radius-row) border border-(--panel-border) bg-card px-3 py-2 shadow-(--panel-shadow)", node.kind === "record" && "ring-2 ring-ring/30").children(
          h.div.class("flex min-w-0 items-center gap-2").children(Icon(h, NODE_ICON[node.kind], { class: "size-4 text-muted-foreground" }), h.span.attr("title", node.title).class("truncate text-body").children(node.title)),
          h.div.attr("title", node.detail).class("truncate ps-6 font-mono text-meta text-muted-foreground").children(node.detail),
        )
        const ref = node.ref
        return h.div.key(node.id).attr("data-lineage-node", node.kind).class("absolute").style({ left: `${x}px`, top: `${y}px`, width: `${WIDTH}px`, height: `${HEIGHT}px` }).children(
          node.kind === "fact" && ref !== undefined ? h.a.attr("href", recordHref(ref.objectType, ref.key)).class("block h-full").children(body) : body,
        )
      }),
    ),
  )
}

const EdgeList = <M>(h: Html.H<M>, graph: LineageGraph) => {
  const byId = new Map(graph.nodes.map((node) => [node.id, node]))
  const end = (id: string) => {
    const node = byId.get(id)
    return node === undefined ? [id] : [h.div.children(node.title), h.div.attr("title", node.detail).class("truncate font-mono text-meta text-muted-foreground").children(node.detail)]
  }
  return DenseTable(h, ["From", "To", "Rules", "Facts"]).children(
    h.tbody.children(
      graph.edges.map((edge) =>
        h.tr.key(`${edge.from}→${edge.to}`).class("border-b border-(--table-border) last:border-b-0").children(
          Cell(h).class("max-w-56").children(end(edge.from)),
          Cell(h).class("max-w-56").children(end(edge.to)),
          Cell(h).class("font-mono").children(edge.rules.join(", ") || "—"),
          Cell(h).children(edge.facts.map(words).join(", ") || "—"),
        ),
      ),
    ),
  )
}

const LineagePanel = <M>(h: Html.H<M>, options: {
  readonly reads: RecordReads
  readonly lineage: SourceLineage
  readonly id: string
  readonly hops: number
  readonly view: "graph" | "list"
  readonly upstream: AsyncResult.AsyncResult<Readonly<Record<string, SourceLineage | null>>, unknown>
  readonly pickHops: (hops: number) => M
  readonly pickView: (view: "graph" | "list") => M
}) => {
  const root = { objectType: options.reads.object.objectType, key: options.id, version: Number(options.reads.object.version) }
  const lineages = AsyncResult.isSuccess(options.upstream) ? options.upstream.value : {}
  const graph = lineageGraph(root, options.lineage, lineages, options.hops)
  const reachable = (depth: number) => depth === 1 || lineageGraph(root, options.lineage, lineages, depth - 1).further
  const pending = options.reads.origin === "live" && options.hops > 1 && (AsyncResult.isInitial(options.upstream) || AsyncResult.isWaiting(options.upstream))
  const toggle = (pressed: boolean) => h.button.attr("type", "button").attr("aria-pressed", pressed ? "true" : "false").class("inline-flex h-7 items-center gap-1 rounded-md px-2.5 text-meta ring-1 ring-line ring-inset disabled:opacity-45", pressed ? "bg-accent text-foreground" : "text-muted-foreground hover:text-foreground")
  return Panel(h, {
    title: "Lineage",
    icon: GitBranch,
    action: [
      h.div.class("flex flex-wrap items-center gap-2").children(
        h.div.attr("role", "group").attr("aria-label", "How far back").class("flex gap-1").children(
          HOPS.map(([depth, label]) => {
            const button = toggle(options.hops === depth).key(String(depth)).children(label)
            return reachable(depth) ? button.on("click", options.pickHops(depth)) : button.attr("disabled", "")
          }),
        ),
        h.div.attr("role", "group").attr("aria-label", "Show as").class("flex gap-1").children(
          toggle(options.view === "graph").key("graph").attr("aria-label", "Graph").on("click", options.pickView("graph")).children(Icon(h, GitBranch, { class: "size-3.5" })),
          toggle(options.view === "list").key("list").attr("aria-label", "List").on("click", options.pickView("list")).children(Icon(h, List, { class: "size-3.5" })),
        ),
      ),
    ],
    children: [
      h.div.class("flex flex-col gap-2 p-3").children(
        graph.edges.length === 0 ? EmptyState(h, { icon: GitBranch, title: "The cell names no source for this record's facts." }) : options.view === "graph" ? Graph(h, graph) : EdgeList(h, graph),
        h.p.class("text-meta text-muted-foreground").children(
          `${graph.nodes.length - 1} ${graph.nodes.length === 2 ? "input" : "inputs"} within ${options.hops === 6 ? "every hop the cell names" : `${options.hops} ${options.hops === 1 ? "hop" : "hops"}`}`,
          graph.further ? "; the lineage goes further back." : "; nothing further back.",
          pending ? " Reading further back…" : "",
          AsyncResult.isFailure(options.upstream) ? " An upstream read failed." : "",
        ),
      ),
    ],
  })
}

const SourcePanel = <M>(h: Html.H<M>, lineage: SourceLineage | null) =>
  Panel(h, {
    title: "Where it came from",
    icon: Database,
    children: [
      h.div.class("flex flex-col gap-3 p-3").children(
        lineage === null
          ? EmptyState(h, { icon: Database, title: "No source record is retained for this record." })
          : [
              h.div.key("system").children(
                h.div.class("text-body").children(systemName(lineage.sourceRecordRef.system)),
                h.p.class("text-meta text-muted-foreground").children("Source record ", h.code.children(lineage.documentRef.record), ", mapped by ", h.code.children(lineage.mappingPin.artifactId), ` version ${lineage.mappingPin.version}`),
              ),
              DenseTable(h, ["Fact", "Read from", "Rule", "Recorded"]).key("table").children(
                h.tbody.children(
                  Object.entries(lineage.fieldProvenance).map(([fact, provenance]) =>
                    h.tr.key(fact).class("border-b border-(--table-border) last:border-b-0").children(
                      Cell(h).children(words(fact)),
                      Cell(h).children(h.code.children((provenance.sourceFields ?? []).join(", ") || "—")),
                      Cell(h).children(h.code.children(provenance.transform ?? "—")),
                      Cell(h).children(provenance.recordedAt),
                    ),
                  ),
                ),
              ),
              h.p.key("digest").class("text-meta text-muted-foreground").children(
                "The source record's own field values are not served yet.",
                lineage.documentDigest === undefined || lineage.documentDigest === null ? "" : ` The cell keeps its digest, ${lineage.documentDigest.slice(0, 16)}…, so a copy of the row can be checked against it.`,
              ),
            ],
      ),
    ],
  })

const RulesTab = <M>(h: Html.H<M>, concept: Concept) => {
  const invariants = concept.rules.filter((rule) => !concept.laws.some(({ rationale }) => rationale === rule))
  return Panel(h, {
    title: "Rules over this object type",
    icon: ShieldCheck,
    action: [h.a.attr("href", AppRoute.Rules.href()).class(LINK).children("All rules")],
    children: [
      concept.laws.length === 0 && concept.rules.length === 0
        ? EmptyState(h, { icon: ShieldCheck, title: `No rule is declared over ${concept.title.toLowerCase()} records.`, action: [LinkButton(h, { href: AppRoute.Rules.href(), size: "sm" }).children("See every rule")] })
        : h.div.class("divide-y divide-line").children(
            concept.laws.map((law) => {
              const headline = lawHeadline(law)
              return h.div.key(law.id).attr("data-law", law.id).class("flex gap-3 px-4 py-3 text-body").children(
                Icon(h, ShieldCheck, { class: "mt-0.5 size-4 text-success" }),
                h.div.class("min-w-0 flex-1 space-y-1").children(h.p.class("text-pretty").children(headline), headline === law.rationale ? null : h.p.class("text-meta text-pretty text-muted-foreground").children(law.rationale)),
              )
            }),
            invariants.map((rule) => h.div.key(rule).class("flex gap-3 px-4 py-3 text-body").children(Icon(h, ShieldCheck, { class: "mt-0.5 size-4 text-success" }), h.p.class("min-w-0 flex-1 text-pretty").children(rule))),
          ),
    ],
  })
}

const LinkedTable = <M>(h: Html.H<M>, from: Concept | undefined, group: LinkGroup, parent: string, records: AsyncResult.AsyncResult<readonly ObjectRecord[], unknown>) =>
  AsyncResult.match(records, {
    onInitial: () => h.p.class("text-body text-muted-foreground").children(`Reading ${group.ids.length} ${(from?.title ?? conceptTitle(group.otherType)).toLowerCase()} records…`),
    onFailure: () => h.p.attr("role", "alert").class("text-body text-destructive-text").children("The linked records could not be read."),
    onSuccess: ({ value }) => {
      const fields = (from?.fields ?? []).filter((field) => !value.every((record) => record.values?.[field.id] === record.id || record.values?.[field.id] === parent))
      return h.div.class("flex flex-col gap-1").children(
        DenseTable(h, ["Record", ...fields.map(factLabel)]).children(
          h.tbody.children(
            value.map((record) =>
              h.tr.key(record.id).class("border-b border-(--table-border) last:border-b-0").children(
                Cell(h).class("font-mono").children(h.a.attr("href", recordHref(group.otherType, record.id)).class(LINK).children(record.id)),
                fields.map((field) => Cell(h).key(field.id).class(field.decimal !== undefined && "text-end").children(cellText(field, record))),
              ),
            ),
          ),
        ),
        group.ids.length > LINKED_SHOWN ? h.p.class("text-meta text-muted-foreground").children(`The first ${LINKED_SHOWN} of ${group.ids.length} are shown in full.`) : null,
      )
    },
  })

const Absent = <M>(h: Html.H<M>, options: { readonly name: string; readonly concept: Concept | undefined; readonly live: boolean; readonly findings: AsyncResult.AsyncResult<ObjectFindings, unknown> }) => {
  const back = [LinkButton(h, { href: AppRoute.Records.href({ params: { type: options.name } }), size: "sm" }).children(`Back to ${options.concept?.title ?? conceptTitle(options.name)}`)]
  const unavailable = EmptyState(h, { icon: Rows3, title: "Record not available", description: "It does not exist, or you may not read it.", action: back })
  if (!options.live) return h.div.attr("data-record-read", "absent").children(EmptyState(h, { icon: Rows3, title: "Record not available", description: "This record is not in the recording.", action: back }))
  return h.div.attr("data-record-read", "absent").children(
    AsyncResult.match(options.findings, {
      onInitial: () => Skeleton(h, "h-16 w-full"),
      onFailure: () => unavailable,
      onSuccess: ({ value }) =>
        value.quarantined
          ? h.div.attr("role", "status").attr("aria-label", "Why this record is not served").attr("data-quarantine-statement", "").class("flex items-start gap-3 rounded-(--radius-well) border border-line bg-card px-4 py-3 text-body").children(
              Icon(h, ShieldAlert, { class: "mt-[3px] size-4 text-muted-foreground" }),
              h.p.class("min-w-0 flex-1 text-pretty").children(
                StatusChip(h, "danger").class("me-2").children("Not served"),
                h.span.class("text-muted-foreground").children("The cell loaded this record but keeps it out of every answer and total: it breaks a law. It stays out until a correction satisfies the law."),
              ),
              h.ul.class("sr-only").children(openFindings(value).map((finding) => h.li.key(finding.id).children(finding.message))),
            )
          : unavailable,
    }),
  )
}

const tableGroup = (catalog: Catalog | undefined, reads: RecordReads | undefined, name: string, id: string, key: string | null): LinkGroup | undefined => {
  const concept = catalog?.byName.get(name)
  if (concept === undefined || reads === undefined || key === null || catalog === undefined) return undefined
  return linkGroups(concept, catalog.concepts, id, reads.links).find((group) => group.key === key)
}

export const SourceRecordPageNoDeps = Html.component({
  name: "SourceRecordPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), route: SourceRecordRoute }),
  model: Schema.Struct({ tab: RecordTab, hops: Schema.Number, lineageView: LineageView, expanded: Schema.Array(Schema.String), table: Schema.NullOr(Schema.String) }),
  message: SourceRecordMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => recordedArgs(queries.workspace) },
    record: {
      query: GetRecord,
      args: ({ props, queries }) => {
        const id = props.route.params["*"]
        if (id === "" || !AsyncResult.isSuccess(queries.workspace)) return undefined
        return { scope: liveScope(queries.workspace) ?? null, objectType: props.route.params.concept, id }
      },
    },
    findings: {
      query: GetRecordFindings,
      args: ({ props, queries }) => {
        const scope = liveScope(queries.workspace)
        const id = props.route.params["*"]
        return scope === undefined || id === "" ? undefined : { scope, objectType: props.route.params.concept, id }
      },
    },
    history: {
      query: GetRecordHistory,
      args: ({ props, queries }) => {
        const scope = liveScope(queries.workspace)
        const id = props.route.params["*"]
        return scope === undefined || id === "" ? undefined : { scope, objectType: props.route.params.concept, id }
      },
    },
    linked: {
      query: GetLinkedRecords,
      args: ({ props, model, queries }) => {
        const scope = liveScope(queries.workspace)
        const group = tableGroup(catalogOfResult(modelOf(queries.workspace, queries.recorded)), foundReads(queries.record), props.route.params.concept, props.route.params["*"], model.table)
        return scope === undefined || group === undefined ? undefined : { scope, objectType: group.otherType, ids: group.ids }
      },
    },
    upstream: {
      query: GetUpstreamLineages,
      args: ({ props, model, queries }) => {
        const scope = liveScope(queries.workspace)
        const reads = foundReads(queries.record)
        if (scope === undefined || reads === undefined || reads.source === null || model.tab !== "lineage" || model.hops < 2) return undefined
        return { scope, root: { objectType: reads.object.objectType, key: props.route.params["*"], version: Number(reads.object.version) }, lineage: reads.source, hops: model.hops }
      },
    },
  },
}).make({
  init: () => ({ tab: "overview" as const, hops: 1, lineageView: "graph" as const, expanded: [], table: null }),
  update: ($, message) =>
    SourceRecordMessage.match(message, {
      SelectedTab: ({ tab }) => (isTab(tab) ? $.evolve({ tab }) : $.model),
      ToggledLinkGroup: ({ key }) => $.evolve({ expanded: (open) => (open.includes(key) ? open.filter((item) => item !== key) : [...open, key]) }),
      ClickedLinkedTable: ({ key }) => $.evolve({ table: key }),
      RequestedOpenLinkedTable: () => $.model,
      RequestedCloseLinkedTable: () => $.evolve({ table: null }),
      PickedHops: ({ hops }) => $.evolve({ hops }),
      PickedLineageView: ({ view }) => $.evolve({ lineageView: view }),
      ClickedReadAgain: () => $.run(RetryRecord.make()),
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()).run(RetryRecord.make()),
    }),
  head: ($) => [Head.title($.props.route.params["*"] === "" ? conceptTitle($.props.route.params.concept) : $.props.route.params["*"])],
  view: (h, model) => {
    const name = h.props.route.params.concept
    const id = h.props.route.params["*"]
    if (id === "") {
      return h.section.class("mx-auto w-full max-w-3xl pt-10").children(
        EmptyState(h, { icon: Rows3, title: conceptTitle(name), description: "No record is named in this address.", action: [LinkButton(h, { href: AppRoute.SourceConcept.href({ params: { concept: name } }), size: "sm" }).children("Open the type")] }),
      )
    }
    return h.section.attr("data-record-page", "").class("flex flex-col gap-6").children(
      ReadView(h, modelOf(h.queries.workspace, h.queries.recorded), {
        label: "Reading the record",
        onRetry: SourceRecordMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: (loaded: Model) => {
          const catalog = catalogOfModel(loaded)
          const concept = catalog.byName.get(name)
          const live = loaded._tag === "Live"
          const findings = AsyncResult.isSuccess(h.queries.findings) ? h.queries.findings.value : undefined
          const history = AsyncResult.isSuccess(h.queries.history) ? h.queries.history.value : undefined
          return [
            ReadView(h, h.queries.record, {
              label: "Reading the record",
              onRetry: SourceRecordMessage.ClickedReadAgain(),
              describe: cellErrorWords,
              skeleton: "cards",
              class: "flex flex-col gap-6",
              success: (read, waiting) => {
                const reads = read._tag === "Found" ? read.reads : undefined
                const evidence = loaded._tag === "Live" && reads?.origin === "live" ? { scope: loaded.scope, objectType: name, objectId: id } : null
                const header = Header(h, { name, id, concept, reads, findings, history, refreshing: waiting, onReadAgain: SourceRecordMessage.ClickedReadAgain() })
                if (reads === undefined) return [header, Absent(h, { name, concept, live, findings: h.queries.findings })]
                if (concept === undefined) return [header, EmptyState(h, { icon: Rows3, title: "Type not found", description: `No object type named ${name} is installed.` })]
                const broken = openFindings(findings)[0]
                const group = tableGroup(catalog, reads, name, id, model.table)
                return [
                  header,
                  broken === undefined ? null : Broken(h, concept, reads.object, broken, findings?.quarantined === true),
                  evidence === null ? null : RecordActions(h, { props: evidence }),
                  Tabs(h, {
                    label: "Record sections",
                    value: model.tab,
                    tabs: evidence === null ? TABS : [...TABS, { value: "history", label: "History" }],
                    onSelect: (tab) => SourceRecordMessage.SelectedTab({ tab }),
                    panel: (tab) =>
                      tab === "overview"
                        ? [
                            h.div.class("grid gap-6 xl:grid-cols-[minmax(0,1fr)_24rem]").children(
                              h.div.class("flex min-w-0 flex-col gap-6").children(
                                Facts(h, concept, reads, SourceRecordMessage.SelectedTab({ tab: "lineage" })),
                                Lifecycles(h, concept, reads.object),
                                live
                                  ? null
                                  : Panel(h, { title: "History", icon: HistoryIcon, children: [EmptyState(h, { icon: HistoryIcon, title: `A recorded snapshot keeps no change history. Version ${reads.object.version} is the one stored.` })] }),
                              ),
                              h.aside.attr("aria-label", "Rules, changes and links").class("flex min-w-0 flex-col gap-6").children(
                                RulesKept(h, concept),
                                live ? RecentChanges(h, h.queries.history) : null,
                                LinksRail(h, {
                                  concept,
                                  concepts: catalog.concepts,
                                  reads,
                                  id,
                                  expanded: model.expanded,
                                  live,
                                  toggle: (key) => SourceRecordMessage.ToggledLinkGroup({ key }),
                                  table: (key) => SourceRecordMessage.ClickedLinkedTable({ key }),
                                }),
                              ),
                            ),
                          ]
                        : tab === "lineage"
                          ? [
                              h.div.class("flex flex-col gap-6").children(
                                reads.source === null
                                  ? null
                                  : LineagePanel(h, {
                                      reads,
                                      lineage: reads.source,
                                      id,
                                      hops: model.hops,
                                      view: model.lineageView,
                                      upstream: h.queries.upstream,
                                      pickHops: (hops) => SourceRecordMessage.PickedHops({ hops }),
                                      pickView: (view) => SourceRecordMessage.PickedLineageView({ view }),
                                    }),
                                SourcePanel(h, reads.source),
                              ),
                            ]
                          : tab === "history" && evidence !== null
                            ? [HistoryPanel(h, { props: evidence }), TimeTravel(h, { props: evidence })]
                            : [RulesTab(h, concept), evidence === null ? null : FindingsPanel(h, { props: evidence })],
                  }),
                  Drawer(h, {
                    open: group !== undefined,
                    title: group?.label ?? "Linked records",
                    description: "The records on the first page the cell returned, read one by one.",
                    onRequestOpen: SourceRecordMessage.RequestedOpenLinkedTable(),
                    onRequestClose: SourceRecordMessage.RequestedCloseLinkedTable(),
                    children: [group === undefined ? null : LinkedTable(h, catalog.byName.get(group.otherType), group, id, h.queries.linked)],
                  }),
                ]
              },
            }),
          ]
        },
      }),
    )
  },
})

export const SourceRecordPage = SourceRecordPageNoDeps.pipe(
  Component.provide([
    GetWorkspace.layer,
    GetRecordedDefinitions.layer,
    GetRecord.layer,
    GetRecordFindings.layer,
    GetRecordHistory.layer,
    GetLinkedRecords.layer,
    GetUpstreamLineages.layer,
    RetryWorkspace.layer,
    RetryRecord.layer,
  ]),
)
