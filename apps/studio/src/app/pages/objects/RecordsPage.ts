import { Command, Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { BarChart3, ShieldAlert, Shapes } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords, type CellError } from "#domain/Cell"
import { countText } from "#domain/Filter"
import { catalogOfModel, type Model } from "#domain/Model"
import { atScale } from "#domain/Records"
import { StoredView, openedQuery } from "#domain/SavedViews"
import { GetRecordedDefinitions } from "#queries/Model"
import { GetProfile, GetQuarantined, RetryRecords, type ObjectProfile, type PropertyProfile, type Quarantined } from "#queries/Records"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, EmptyState, LinkButton, PageHeader, Panel, ReadView, StatusChip, Tabs } from "#ui"
import { conceptTitle, type Concept } from "../../../lib/catalog.ts"
import { modelOf, recordedArgs } from "../../components/ModelRead.ts"
import { TypeRules, conceptHref } from "../../features/model/TypeViews.ts"
import { GridQuery } from "../../features/records/GridMessage.ts"
import { recordHref } from "../../features/records/GridParts.ts"
import { RecordsGrid, fieldsOf, shownColumns } from "../../features/records/RecordsGrid.ts"
import { ViewsBar } from "../../features/records/ViewsBar.ts"
import { AppNavigation } from "../../navigation.ts"
import { AppRoute, RecordsTab } from "../../routes.ts"

export const RecordsMessage = UiSchema.TaggedEnum({
  SelectedTab: { tab: Schema.String },
  OpenedView: { view: Schema.NullOr(StoredView) },
  ChangedQuery: { query: GridQuery },
  ClickedRetryWorkspace: {},
  ClickedRetryRecords: {},
})

const RecordsRoute = AppRoute.cases.Records

export const tabOf = (route: typeof RecordsRoute.Type): RecordsTab => route.search.tab ?? (route.search.population === "held_back" ? "quarantine" : "records")

const liveScope = (model: AsyncResult.AsyncResult<Model, CellError>): Scope | undefined => (AsyncResult.isSuccess(model) && model.value._tag === "Live" ? model.value.scope : undefined)

const shownText = (value: unknown, scale: number | undefined, numeric: boolean): string => {
  if (value === null || value === undefined) return "—"
  const text = typeof value === "string" ? value : JSON.stringify(value) ?? ""
  return numeric ? atScale(text, scale) : text
}

const percent = (part: number, whole: number): string => (whole === 0 ? "—" : `${((part / whole) * 100).toFixed(part === 0 || part === whole ? 0 : 1)}%`)

const Bars = <M>(h: Html.H<M>, property: PropertyProfile) => {
  const bins = property.histogram?.bins ?? []
  const most = Math.max(1, ...bins.map(({ count }) => count))
  return h.div.attr("role", "img").attr("aria-label", `${bins.length} bins`).class("flex h-8 w-40 items-end gap-px").children(
    bins.map((bin, index) =>
      h.div
        .key(String(index))
        .attr("title", `${shownText(bin.lower, undefined, false)} to ${shownText(bin.upper, undefined, false)}: ${bin.count}`)
        .class("min-w-1 flex-1 rounded-t-sm bg-tone-blue/60")
        .style({ height: `${Math.max(4, (bin.count / most) * 100)}%` }),
    ),
  )
}

const ProfileView = <M>(h: Html.H<M>, concept: Concept, profile: ObjectProfile) => {
  const scales = new Map(concept.fields.flatMap(({ id, decimal }) => (decimal?.scale === undefined ? [] : [[id, decimal.scale] as const])))
  const TH = "px-3 py-2 text-start font-normal text-muted-foreground whitespace-nowrap"
  const TD = "px-3 py-2 align-middle"
  return Panel(h, {
    title: "Profile",
    icon: BarChart3,
    action: [`computed by the ${profile.engine} engine`],
    children: [
      h.div.class("flex flex-wrap items-baseline gap-x-6 gap-y-1 border-b border-(--well-border) px-4 py-3 text-body tabular-nums").children(
        h.span.children(h.span.children(String(profile.rows)), " records profiled"),
        profile.withheldRows > 0 ? h.span.children(h.span.children(String(profile.withheldRows)), " withheld from you, not counted") : null,
        h.span.children(h.span.children(String(profile.quarantinedRows)), " in quarantine"),
        profile.approximate ? Badge(h).attr("title", `The cell profiles at most ${profile.scanLimit} visible records; past that the figures cover only the first ${profile.scanLimit}.`).children(`First ${profile.scanLimit} records`) : null,
      ),
      profile.properties.length === 0
        ? EmptyState(h, { icon: BarChart3, title: "Nothing to profile", description: "This type declares no properties to profile." })
        : h.div.attr("role", "region").attr("aria-label", "Profile by property").attr("tabindex", "0").class("overflow-x-auto").children(
            h.table.class("w-full text-meta tabular-nums").children(
              h.thead.class("border-b border-(--table-border) bg-surface-subtle").children(
                h.tr.children(
                  ["Property", "Values", "Empty", "Distinct", "Min", "Median", "Max", "Distribution"].map((label) => h.th.key(label).class(TH, label !== "Property" && label !== "Distribution" && "text-end").children(label)),
                ),
              ),
              h.tbody.class("divide-y divide-(--table-border)").children(
                profile.properties.map((property) => {
                  const ranged = property.kind === "numeric" || property.kind === "temporal"
                  const numeric = property.kind === "numeric"
                  const scale = scales.get(property.property)
                  const median = property.quantiles.find(({ percent: at }) => at === 50)
                  return h.tr.key(property.property).attr("data-property", property.property).children(
                    h.td.class(TD).children(h.div.class("text-body").children(property.property.replaceAll("_", " ")), h.div.class("text-muted-foreground").children(property.kind)),
                    h.td.class(TD, "text-end").children(String(property.count)),
                    h.td.class(TD, "text-end").attr("title", `${property.nulls} of ${property.count + property.nulls}`).children(percent(property.nulls, property.count + property.nulls)),
                    h.td.class(TD, "text-end").children(String(property.distinct)),
                    h.td.class(TD, "text-end font-mono").children(ranged ? shownText(property.min, scale, numeric) : ""),
                    h.td.class(TD, "text-end font-mono").children(ranged ? shownText(median?.value, scale, numeric) : ""),
                    h.td.class(TD, "text-end font-mono").children(ranged ? shownText(property.max, scale, numeric) : ""),
                    h.td.class(TD).children(
                      property.histogram !== null && property.histogram.bins.length > 0 ? Bars(h, property) : h.span.class("text-muted-foreground").children(ranged ? "—" : `${property.distinct} distinct`),
                    ),
                  )
                }),
              ),
            ),
          ),
    ],
  })
}

const QuarantineView = <M>(h: Html.H<M>, objectType: string, held: Quarantined) =>
  Panel(h, {
    title: "In quarantine",
    icon: ShieldAlert,
    children: [
      held.items.length === 0
        ? held.approximate
          ? EmptyState(h, {
              icon: ShieldAlert,
              title: "None found within the scan bound",
              description: `No quarantined record was found within the first ${countText(held.scanLimit, false)} scanned rows. More records were not scanned, so other records may still be held back.`,
            })
          : EmptyState(h, { icon: ShieldAlert, title: "Nothing held back", description: "No record of this type is in quarantine." })
        : h.ul.class("divide-y divide-line").children(
            held.items.map(({ id, openFindings }) =>
              h.li.key(id).attr("data-held", id).class("flex items-center justify-between gap-3 px-4 py-2.5 text-body").children(
                h.a.attr("href", recordHref(objectType, id)).class("font-mono underline-offset-4 hover:underline").children(id),
                StatusChip(h, openFindings > 0 ? "danger" : "neutral").children(`${openFindings} open ${openFindings === 1 ? "finding" : "findings"}`),
              ),
            ),
          ),
      held.approximate && held.items.length > 0 ? h.p.class("px-4 py-2 text-meta text-muted-foreground").children(`Only the first ${held.scanLimit} records were scanned.`) : null,
    ],
  })

const TABS = [
  { value: "records", label: "Records" },
  { value: "profile", label: "Profile" },
  { value: "quarantine", label: "Quarantine" },
  { value: "rules", label: "Rules" },
] as const

export const RecordsPageNoDeps = Html.component({
  name: "RecordsPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope), route: RecordsRoute }),
  model: Schema.Struct({ view: Schema.NullOr(StoredView), query: Schema.NullOr(GridQuery) }),
  message: RecordsMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => recordedArgs(queries.workspace) },
    profile: {
      query: GetProfile,
      args: ({ props, queries }) => {
        const scope = liveScope(modelOf(queries.workspace, queries.recorded))
        return scope === undefined || tabOf(props.route) !== "profile" ? undefined : { scope, objectType: props.route.params.type }
      },
    },
    quarantined: {
      query: GetQuarantined,
      args: ({ props, queries }) => {
        const scope = liveScope(modelOf(queries.workspace, queries.recorded))
        return scope === undefined || tabOf(props.route) !== "quarantine" ? undefined : { scope, objectType: props.route.params.type }
      },
    },
  },
}).make({
  init: () => ({ view: null, query: null }),
  update: ($, message) =>
    RecordsMessage.match(message, {
      SelectedTab: ({ tab }) => {
        const picked = TABS.find(({ value }) => value === tab)?.value ?? "records"
        return $.run(AppNavigation.Records.replace({ params: { type: $.props.route.params.type }, search: picked === "records" ? {} : { tab: picked } }).pipe(Command.asNoop))
      },
      OpenedView: ({ view }) => $.evolve({ view, query: null }),
      ChangedQuery: ({ query }) => $.evolve({ query }),
      ClickedRetryWorkspace: () => $.run(RetryWorkspace.make()),
      ClickedRetryRecords: () => $.run(RetryRecords.make()),
    }),
  head: ($) => {
    const model = modelOf($.queries.workspace, $.queries.recorded)
    const concept = AsyncResult.isSuccess(model) ? catalogOfModel(model.value).byName.get($.props.route.params.type) : undefined
    return [Head.title(concept?.title ?? conceptTitle($.props.route.params.type))]
  },
  view: (h, state) => {
    const type = h.props.route.params.type
    const tab = tabOf(h.props.route)
    return h.section.attr("data-page", "records").class("flex flex-col gap-4").children(
      ReadView(h, modelOf(h.queries.workspace, h.queries.recorded), {
        label: "Reading records",
        onRetry: RecordsMessage.ClickedRetryWorkspace(),
        describe: cellErrorWords,
        skeleton: "table",
        class: "flex flex-col gap-4",
        success: (loaded: Model) => {
          const concept = catalogOfModel(loaded).byName.get(type)
          if (concept === undefined) {
            return [EmptyState(h, { icon: Shapes, title: "Type not found", description: `No object type named ${type} is installed.`, action: [LinkButton(h, { href: AppRoute.Sources.href(), size: "sm" }).children("See all types")] })]
          }
          if (concept.definition !== "object type") {
            return [
              EmptyState(h, {
                icon: Shapes,
                title: "Shared interface",
                description: `${concept.title} is a shared interface; it has no records of its own.`,
                action: [LinkButton(h, { href: conceptHref(concept.name), size: "sm" }).children("View definition")],
              }),
            ]
          }
          const scopeKey = loaded._tag === "Live" ? `${loaded.scope.orgId}:${loaded.scope.environmentId}` : "recorded"
          const grid = (initial: GridQuery | null) =>
            RecordsGrid(h, {
              key: `${concept.name}:${scopeKey}:${state.view?.id ?? "all"}:${state.view?.version ?? 0}`,
              props: { scope: h.props.scope, objectType: concept.name, initial },
              onEmit: { ChangedQuery: ({ query }) => RecordsMessage.ChangedQuery({ query }) },
            })
          const header = h.div.class("flex flex-wrap items-start gap-3").children(
            h.div.class("min-w-0 flex-1").children(PageHeader(h, { title: concept.title, meta: [h.span.class("font-mono text-meta text-muted-foreground").children(concept.name)] })),
            LinkButton(h, { href: conceptHref(concept.name), size: "sm", variant: "ghost" }).children("Definition"),
          )
          if (loaded._tag === "Recorded") return [header, grid(null)]
          const scope = loaded.scope
          const opened = state.view === null ? null : openedQuery(state.view)
          const shown: GridQuery = state.query ?? { filter: opened?.filter ?? null, sort: opened?.sort ?? [], columns: shownColumns(fieldsOf(concept), opened?.columns ?? null).map(({ id }) => id) }
          return [
            header,
            Tabs(h, {
              key: "records-tabs",
              label: "Records sections",
              value: tab,
              tabs: TABS,
              onSelect: (value) => RecordsMessage.SelectedTab({ tab: value }),
              panel: (value) => {
                if (value !== tab) return []
                switch (tab) {
                  case "records":
                    return [
                      h.div.class("flex flex-col gap-3 pt-1").children(
                        ViewsBar(h, {
                          key: `${concept.name}:${scopeKey}`,
                          props: { scope, objectType: concept.name, open: state.view, query: shown },
                          onEmit: { OpenedView: ({ view }) => RecordsMessage.OpenedView({ view }) },
                        }),
                        grid(opened),
                      ),
                    ]
                  case "profile":
                    return [ReadView(h, h.queries.profile, { label: "Profiling the records", onRetry: RecordsMessage.ClickedRetryRecords(), describe: cellErrorWords, skeleton: "table", success: (profile) => [ProfileView(h, concept, profile)] })]
                  case "quarantine":
                    return [ReadView(h, h.queries.quarantined, { label: "Reading what the cell holds back", onRetry: RecordsMessage.ClickedRetryRecords(), describe: cellErrorWords, skeleton: "lines", success: (held) => [QuarantineView(h, concept.name, held)] })]
                  case "rules":
                    return [TypeRules(h, concept, "Rules its records must keep")]
                }
              },
            }),
          ]
        },
      }),
    )
  },
})

export const RecordsPage = RecordsPageNoDeps.pipe(
  Component.provide([GetWorkspace.layer, GetRecordedDefinitions.layer, GetProfile.layer, GetQuarantined.layer, RetryWorkspace.layer, RetryRecords.layer]),
)
