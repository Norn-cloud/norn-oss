import { Component, type View } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Option, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Columns3, Filter, ListFilter, RefreshCw, Rows3 } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords, type CellError } from "#domain/Cell"
import { DraftClause, blankClause, diagnosticsAt, filterable, fromPredicate, narrowedProperties, toPredicate, toggled, without, withoutClause } from "#domain/Filter"
import { markingsOf } from "#domain/Markings"
import { catalogOfModel, type Model } from "#domain/Model"
import { DATA_CHANGED, HIDDEN_FIELDS, LIMITS, PAGE_SIZES, Predicate, SERVER_QUERY_UNAVAILABLE, SortKey, cycleSort, nextCursor, recordName, totalText, type ObjectRecord, type RecordsQuery } from "#domain/Records"
import { TIMELINE_MAX_USER_CLAUSES, Zoom, offersTimeline, stepAnchor, windowOf, windowQuery } from "#domain/Timeline"
import { GetRecordedDefinitions } from "#queries/Model"
import { GetFacets, GetRecordLinks, GetRecords, RetryRecords, type Facet, type RecordsRead, type RecordsSource } from "#queries/Records"
import { GetWorkspace } from "#queries/Workspace"
import { Badge, Button, Dialog, Drawer, EmptyState, Icon, LinkButton, Panel, ReadFailed, ReadWaiting, Well } from "#ui"
import type { Concept, Field } from "../../../lib/catalog.ts"
import { modelOf, recordedArgs } from "../../components/ModelRead.ts"
import { AppRoute } from "../../routes.ts"
import { RecordsCalendar as RecordedCalendar } from "../calendar/RecordedCalendar.ts"
import { RecordsCalendar } from "../calendar/RecordsCalendar.ts"
import { FilterChips, FilterEditor } from "./FilterEditor.ts"
import { GridLayout, GridMessage, GridQuery, RecordsGridEvents } from "./GridMessage.ts"
import { DrawerBody, FacetsRail, RecordsTable, RecordsTimeline } from "./GridParts.ts"

export { GridQuery, RecordsGridEvents } from "./GridMessage.ts"

const DEFAULT_COLUMNS = 8
const RECORDED = "Replayed documents the engine produced. The cell doesn't serve live records here yet."

export const RecordsGridProps = Schema.Struct({ scope: Schema.NullOr(Scope), objectType: Schema.String, initial: Schema.NullOr(GridQuery) })

export const RecordsGridModel = Schema.Struct({
  sort: Schema.Array(SortKey),
  filter: Schema.NullOr(Predicate),
  limit: Schema.Number,
  cursors: Schema.Array(Schema.String),
  columns: Schema.NullOr(Schema.Array(Schema.String)),
  active: Schema.Number,
  opened: Schema.NullOr(Schema.String),
  notice: Schema.NullOr(Schema.String),
  layout: GridLayout,
  zoom: Zoom,
  anchor: Schema.Number,
  filterOpen: Schema.Boolean,
  columnsOpen: Schema.Boolean,
  facetsOpen: Schema.Boolean,
  draft: Schema.Array(DraftClause),
})
export type RecordsGridModel = typeof RecordsGridModel.Type

const sourceOf = (model: Model | undefined): RecordsSource | undefined =>
  model === undefined ? undefined : model._tag === "Live" ? { _tag: "Live", scope: model.scope } : { _tag: "Recorded" }

const conceptOf = (model: Model | undefined, objectType: string): Concept | undefined => (model === undefined ? undefined : catalogOfModel(model).byName.get(objectType))

export const fieldsOf = (concept: Concept | undefined): readonly Field[] => (concept?.fields ?? []).filter(({ id }) => !HIDDEN_FIELDS.has(id))

export const shownColumns = (fields: readonly Field[], columns: readonly string[] | null): readonly Field[] => {
  const byId = new Map(fields.map((field) => [field.id, field]))
  const picked = (columns ?? []).flatMap((id) => {
    const field = byId.get(id)
    return field === undefined ? [] : [field]
  })
  return picked.length > 0 ? picked : fields.slice(0, DEFAULT_COLUMNS)
}

export const queryOf = (grid: RecordsGridModel, timeline: boolean): RecordsQuery | { readonly overflow: number } => {
  if (grid.layout !== "table" && timeline) {
    const window = windowOf(grid.layout === "calendar" ? "month" : grid.zoom, new Date(grid.anchor))
    const windowed = windowQuery(window, grid.filter)
    if (windowed.kind === "too_many") return { overflow: windowed.overflow }
    return { sort: windowed.sort, filter: windowed.filter, limit: LIMITS.maxPageSize }
  }
  const after = grid.cursors.at(-1)
  return { sort: grid.sort, filter: grid.filter, limit: grid.limit, ...(after === undefined ? {} : { after }) }
}

const restart = { cursors: [], active: 0, opened: null } as const

const loadedModel = (workspace: Parameters<typeof modelOf>[0], recorded: Parameters<typeof modelOf>[1]): Model | undefined => {
  const result = modelOf(workspace, recorded)
  return AsyncResult.isSuccess(result) ? result.value : undefined
}

const pageOf = (result: AsyncResult.AsyncResult<RecordsRead, CellError>) =>
  AsyncResult.isSuccess(result) && result.value._tag === "Page" ? result.value : undefined

export const RecordsGridNoDeps = Html.component({
  name: "RecordsGrid",
  props: RecordsGridProps,
  model: RecordsGridModel,
  message: GridMessage,
  events: RecordsGridEvents,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => recordedArgs(queries.workspace) },
    records: {
      query: GetRecords,
      onChange: (result) => (AsyncResult.isSuccess(result) && result.value._tag === "Restart" ? GridMessage.RestartedRecords() : undefined),
      args: ({ props, model, queries }) => {
        const loaded = loadedModel(queries.workspace, queries.recorded)
        const source = sourceOf(loaded)
        const concept = conceptOf(loaded, props.objectType)
        if (source === undefined || loaded === undefined || concept === undefined) return undefined
        const query = queryOf(model, offersTimeline(catalogOfModel(loaded), concept))
        return "overflow" in query ? undefined : { source, objectType: props.objectType, query }
      },
    },
    facets: {
      query: GetFacets,
      args: ({ props, model, queries }) => {
        const loaded = loadedModel(queries.workspace, queries.recorded)
        return loaded?._tag === "Live" ? { scope: loaded.scope, objectType: props.objectType, filter: model.filter, property: null } : undefined
      },
    },
    narrowed: {
      queryMany: GetFacets,
      args: ({ props, model, queries }) => {
        const loaded = loadedModel(queries.workspace, queries.recorded)
        if (loaded?._tag !== "Live") return []
        return narrowedProperties(model.filter).map((property) => ({ scope: loaded.scope, objectType: props.objectType, filter: without(model.filter, property), property }))
      },
    },
    links: {
      query: GetRecordLinks,
      args: ({ props, model, queries }) => {
        const source = sourceOf(loadedModel(queries.workspace, queries.recorded))
        return source === undefined || model.opened === null ? undefined : { source, objectType: props.objectType, id: model.opened }
      },
    },
  },
}).make({
  init: ({ props }) => ({
    sort: props.initial?.sort ?? [],
    filter: props.initial?.filter ?? null,
    limit: LIMITS.pageSize,
    cursors: [],
    columns: props.initial === null || props.initial.columns.length === 0 ? null : props.initial.columns,
    active: 0,
    opened: null,
    notice: null,
    layout: "table",
    zoom: "week",
    anchor: Date.now(),
    filterOpen: false,
    columnsOpen: false,
    facetsOpen: false,
    draft: fromPredicate(props.initial?.filter ?? null),
  }),
  update: ($, message) => {
    const concept = conceptOf(loadedModel($.queries.workspace, $.queries.recorded), $.props.objectType)
    const fields = fieldsOf(concept)
    const report = (next: { readonly sort?: readonly SortKey[]; readonly filter?: Predicate | null; readonly columns?: readonly string[] | null }) =>
      RecordsGridEvents.ChangedQuery({
        query: {
          sort: next.sort ?? $.model.sort,
          filter: next.filter === undefined ? $.model.filter : next.filter,
          columns: shownColumns(fields, next.columns === undefined ? $.model.columns : next.columns).map(({ id }) => id),
        },
      })
    const refilter = (filter: Predicate | null) => $.evolve({ ...restart, filter, draft: fromPredicate(filter), notice: null, filterOpen: false }).emit(report({ filter }))
    const draftAt = (index: number, change: (clause: DraftClause) => DraftClause) => $.evolve({ draft: (draft) => draft.map((clause, at) => (at === index ? change(clause) : clause)) })
    return GridMessage.match(message, {
      ClickedSort: ({ property, add }) => {
        const sort = cycleSort($.model.sort, property, add)
        return $.evolve({ ...restart, sort, notice: null }).emit(report({ sort }))
      },
      ClickedClearSort: () => $.evolve({ ...restart, sort: [], notice: null }).emit(report({ sort: [] })),
      PickedPageSize: ({ size }) => $.evolve({ ...restart, limit: size, notice: null }),
      ClickedNextPage: ({ cursor }) => $.evolve({ cursors: (cursors) => [...cursors, cursor], active: 0, opened: null }),
      ClickedPreviousPage: () => $.evolve({ cursors: (cursors) => cursors.slice(0, -1), active: 0, opened: null }),
      ClickedRow: ({ index, id }) => $.evolve({ active: index, opened: id }),
      PressedGridKey: ({ key, ids }) => {
        const last = Math.max(0, ids.length - 1)
        const step = ({ ArrowDown: 1, ArrowUp: -1, PageDown: 10, PageUp: -10 } as const satisfies Readonly<Record<string, number>>)
        const by = key === "ArrowDown" || key === "ArrowUp" || key === "PageDown" || key === "PageUp" ? step[key] : undefined
        if (by !== undefined) return $.evolve({ active: (active) => Math.max(0, Math.min(last, active + by)) })
        if (key === "Home") return $.evolve({ active: 0 })
        if (key === "End") return $.evolve({ active: last })
        const id = ids[$.model.active]
        return id === undefined ? $.model : $.evolve({ opened: id })
      },
      RequestedOpenDrawer: () => $.model,
      RequestedCloseDrawer: () => $.evolve({ opened: null }),
      ToggledColumn: ({ id }) => {
        const current = shownColumns(fields, $.model.columns).map((field) => field.id)
        const next = current.includes(id) ? (current.length === 1 ? current : current.filter((column) => column !== id)) : [...current, id]
        return $.evolve({ columns: next }).emit(report({ columns: next }))
      },
      RequestedOpenColumns: () => $.evolve({ columnsOpen: true }),
      RequestedCloseColumns: () => $.evolve({ columnsOpen: false }),
      RequestedOpenFilter: () => {
        const first = filterable(fields)[0]
        return $.evolve({ filterOpen: true, draft: (draft) => (draft.length === 0 && $.model.filter === null && first !== undefined ? [blankClause(first)] : draft) })
      },
      RequestedCloseFilter: () => $.evolve({ filterOpen: false }),
      ClickedAddCondition: () => {
        const first = filterable(fields)[0]
        return first === undefined ? $.model : $.evolve({ draft: (draft) => [...draft, blankClause(first)] })
      },
      ClickedRemoveCondition: ({ index }) => $.evolve({ draft: (draft) => draft.filter((_, at) => at !== index) }),
      PickedConditionProperty: ({ index, property }) => {
        const field = filterable(fields).find(({ id }) => id === property)
        return field === undefined ? $.model : draftAt(index, () => blankClause(field))
      },
      PickedConditionOp: ({ index, op }) => draftAt(index, (clause) => ({ ...clause, op, value: (op === "in") === (clause.op === "in") ? clause.value : "", values: op === "in" ? clause.values : [] })),
      UpdatedConditionValue: ({ index, value }) => draftAt(index, (clause) => ({ ...clause, value })),
      UpdatedConditionHigh: ({ index, value }) => draftAt(index, (clause) => ({ ...clause, high: value })),
      ToggledConditionChoice: ({ index, value }) => draftAt(index, (clause) => ({ ...clause, values: clause.values.includes(value) ? clause.values.filter((held) => held !== value) : [...clause.values, value] })),
      SubmittedFilter: () => refilter(toPredicate($.model.draft, fields)),
      ClickedClearFilter: () => refilter(null),
      ClickedRemoveChip: ({ index }) => refilter(withoutClause($.model.filter, index)),
      ClickedFacetValue: ({ property, value }) => refilter(toggled($.model.filter, property, value)),
      ToggledFacets: () => $.evolve({ facetsOpen: (open) => !open }),
      ClickedResetQuery: () => $.evolve({ ...restart, sort: [], filter: null, draft: [], notice: null }).emit(report({ sort: [], filter: null })),
      ClickedRetry: () => $.run(RetryRecords.make()),
      PickedLayout: ({ layout }) => $.evolve({ ...restart, layout, notice: null }),
      PickedZoom: ({ zoom }) => $.evolve({ zoom, opened: null }),
      ClickedStep: ({ by }) => $.evolve({ anchor: (anchor) => stepAnchor($.model.layout === "calendar" ? "month" : $.model.zoom, new Date(anchor), by).getTime(), opened: null }),
      ClickedToday: () => $.evolve({ anchor: Date.now(), opened: null }),
      ClickedBar: ({ id }) => $.evolve({ opened: id }),
      OpenedCalendarRecord: ({ id }) => $.evolve({ opened: id }),
      RestartedRecords: () => $.evolve({ ...restart, notice: DATA_CHANGED }),
    })
  },
  view: (h, grid) => {
    const loaded = loadedModel(h.queries.workspace, h.queries.recorded)
    const modelResult = modelOf(h.queries.workspace, h.queries.recorded)
    const concept = conceptOf(loaded, h.props.objectType)
    if (loaded === undefined || concept === undefined) {
      return GridShell(h, [
        AsyncResult.isFailure(modelResult)
          ? ReadFailed(h, { message: "The workspace could not be read, so its records are not shown.", onRetry: GridMessage.ClickedRetry() })
          : AsyncResult.isSuccess(modelResult)
            ? EmptyState(h, { icon: Rows3, title: "Type not found", description: `No object type named ${h.props.objectType} is installed.` })
            : ReadWaiting(h, "Reading the records", "table"),
      ])
    }
    const live = loaded._tag === "Live"
    const timeline = offersTimeline(catalogOfModel(loaded), concept)
    const fields = fieldsOf(concept)
    const columns = shownColumns(fields, grid.columns)
    const records = h.queries.records
    const page = pageOf(records)
    const refused = AsyncResult.isSuccess(records) && records.value._tag === "Refused" ? records.value : undefined
    const rows: readonly ObjectRecord[] = page?.page.records ?? []
    const canQuery = page !== undefined ? page.page.query !== undefined && page.page.query !== null : refused !== undefined && !refused.code.startsWith("studio.")
    const off = canQuery ? undefined : SERVER_QUERY_UNAVAILABLE
    const query = queryOf(grid, timeline)
    const overflow = "overflow" in query ? query.overflow : 0
    const shownTable = grid.layout === "table" || !timeline
    const failure = AsyncResult.isFailure(records) ? Option.getOrUndefined(AsyncResult.error(records)) : undefined
    const filterCount = grid.filter?.all.length ?? 0
    const opened = grid.opened === null ? undefined : rows.find(({ id }) => id === grid.opened)
    const next = page === undefined ? undefined : nextCursor(page.page)
    const own = new Map<string, Facet>(
      h.queries.narrowed.flatMap((entry) => {
        const first = AsyncResult.isSuccess(entry.result) ? entry.result.value.facets[0] : undefined
        return first === undefined ? [] : [[first.property, first] as const]
      }),
    )
    const facets = live ? FacetsRail(h, { facets: h.queries.facets, own, fields, filter: grid.filter }) : null
    return GridShell(h, [
      h.div.class("grid gap-4", live && "xl:grid-cols-[15rem_minmax(0,1fr)]").children(
        live ? h.aside.class("hidden max-h-[70vh] overflow-y-auto xl:block").children(Panel(h, { title: "Narrow by", icon: ListFilter, children: [h.div.class("p-1.5").children(facets)] })) : null,
        h.div.class("grid min-w-0 content-start gap-3").children(
          live
            ? h.div.class("xl:hidden").children(
                Button(h, { onPress: GridMessage.ToggledFacets(), size: "sm", variant: "ghost" }).attr("aria-expanded", grid.facetsOpen ? "true" : "false").children(Icon(h, ListFilter, { class: "size-3.5" }), "Narrow by"),
                grid.facetsOpen ? Well(h).class("mt-2 rounded-(--radius-well) border border-line p-1.5").children(facets) : null,
              )
            : null,
          refused === undefined
            ? null
            : h.div.attr("role", "alert").class("flex flex-wrap items-center gap-x-3 gap-y-1 rounded-(--radius-well) border border-(--panel-border) bg-card px-3 py-2 text-body").children(
                h.span.class("text-destructive-text").children(refused.message),
                diagnosticsAt(refused.diagnostics, "/sort").map((problem, at) => h.span.key(`${problem.code}:${at}`).class("text-meta").children(problem.message)),
                h.span.class("flex-1"),
                Button(h, { onPress: GridMessage.ClickedResetQuery(), size: "sm" }).children("Reset sort and filter"),
              ),
          failure === undefined
            ? null
            : failure._tag === "NotServed"
              ? EmptyState(h, { icon: Rows3, title: "Not served", description: "Records for this object type are not served by this cell." })
              : ReadFailed(h, { message: cellErrorWords(failure), onRetry: GridMessage.ClickedRetry() }),
          Toolbar(h, { grid, concept, timeline, canQuery, off, fields, columns, page: page?.page, recorded: page?.recorded === true, rows: rows.length, filterCount }),
          off !== undefined && page !== undefined && !page.recorded ? h.p.class("text-meta text-muted-foreground").children(off) : null,
          FilterChips(h, grid.filter, fields),
          grid.notice === null ? null : h.p.attr("role", "status").class("flex items-center gap-1 text-meta text-muted-foreground").children(Icon(h, RefreshCw, { class: "size-3" }), grid.notice),
          page !== undefined && (page.page.quarantineCount ?? 0) > 0
            ? h.p.class("text-meta text-muted-foreground").children(`${page.page.quarantineCount ?? 0} held back on this page for review${live ? "; the Quarantine tab names them" : ""}.`)
            : null,
          shownTable
            ? [
                AsyncResult.isInitial(records) && failure === undefined ? ReadWaiting(h, "Reading records", "table") : null,
                page !== undefined && rows.length === 0
                  ? h.div.class("rounded-(--radius-panel) border border-(--table-border) bg-card").children(
                      filterCount > 0
                        ? EmptyState(h, { icon: Filter, title: "No matches", description: "No records match this filter.", action: [Button(h, { onPress: GridMessage.ClickedClearFilter(), size: "sm" }).children("Clear filter")] })
                        : EmptyState(h, { icon: Rows3, title: "No records yet", description: `No ${concept.title.toLowerCase()} records are stored yet.`, action: [LinkButton(h, { href: AppRoute.Connections.href(), size: "sm" }).children("Connect a source or upload a CSV")] }),
                    )
                  : null,
                rows.length > 0 ? RecordsTable(h, { concept, columns, records: rows, sort: grid.sort, canSort: canQuery, off, active: grid.active, busy: AsyncResult.isWaiting(records), markings: markingsOf(loaded.artifacts) }) : null,
                h.nav.attr("aria-label", "Pages").class("flex items-center justify-end gap-2 text-meta text-muted-foreground").children(
                  Button(h, { onPress: GridMessage.ClickedPreviousPage(), size: "sm", disabled: grid.cursors.length === 0 }).children("Previous"),
                  h.span.class("tabular-nums").children(`Page ${grid.cursors.length + 1}`),
                  Button(h, { onPress: GridMessage.ClickedNextPage({ cursor: next ?? "" }), size: "sm", disabled: next === undefined || AsyncResult.isWaiting(records) }).children("Next"),
                ),
              ]
            : grid.layout === "timeline"
              ? RecordsTimeline(h, { concept, records: AsyncResult.isWaiting(records) ? [] : rows, window: windowOf(grid.zoom, new Date(grid.anchor)), zoom: grid.zoom, loading: overflow === 0 && (AsyncResult.isInitial(records) || AsyncResult.isWaiting(records)), overflow })
              : overflow > 0
                ? EmptyState(h, {
                    icon: Filter,
                    title: "This filter is too long for the calendar",
                    description: `The calendar adds two conditions for the dates in view, and the cell takes at most ${LIMITS.clauses}. Remove ${overflow} ${overflow === 1 ? "condition" : "conditions"} to see these records here, or read them in the table.`,
                  })
                : loaded._tag === "Live"
                  ? RecordsCalendar(h, { key: h.props.objectType, props: { scope: loaded.scope, objectType: h.props.objectType, filter: grid.filter?.all ?? [] } })
                  : (() => {
                    const window = windowOf("month", new Date(grid.anchor))
                    return h.div.class("flex flex-col gap-2").children(
                      RecordedCalendar(h, {
                        key: `${h.props.objectType}:calendar`,
                        props: { title: concept.title, records: rows, start: window.start, end: window.end, loading: AsyncResult.isInitial(records) || AsyncResult.isWaiting(records) },
                        onEmit: { OpenedRecord: ({ id }) => GridMessage.OpenedCalendarRecord({ id }) },
                      }),
                      next === undefined ? null : h.p.attr("role", "status").class("text-meta text-muted-foreground").children(`The calendar shows the first ${LIMITS.maxPageSize} records in view, in start order; more fall in this span. Narrow the filter to see the rest.`),
                    )
                  })(),
        ),
      ),
      Dialog(h, {
        key: "filter",
        open: grid.filterOpen,
        title: "Filter records",
        description: "The cell applies the filter and points at any condition it refuses.",
        onRequestOpen: GridMessage.RequestedOpenFilter(),
        onRequestClose: GridMessage.RequestedCloseFilter(),
        children: [FilterEditor(h, { fields, draft: grid.draft, applied: fromPredicate(grid.filter), diagnostics: refused?.diagnostics ?? [], maxClauses: grid.layout === "table" ? LIMITS.clauses : TIMELINE_MAX_USER_CLAUSES })],
      }),
      Dialog(h, {
        key: "columns",
        open: grid.columnsOpen,
        title: "Show columns",
        onRequestOpen: GridMessage.RequestedOpenColumns(),
        onRequestClose: GridMessage.RequestedCloseColumns(),
        children: [
          h.ul.class("flex max-h-80 flex-col gap-0.5 overflow-y-auto").children(
            fields.map((field) => {
              const on = columns.some(({ id }) => id === field.id)
              return h.li.key(field.id).children(
                h.label.class("flex min-h-8 items-center gap-2 rounded-(--radius-row) px-2 text-body hover:bg-well-hover").children(
                  h.input.attr("type", "checkbox").checked(on).attr(on && columns.length === 1 ? "disabled" : "data-column", "").on("change", GridMessage.ToggledColumn({ id: field.id })),
                  field.label ?? field.id.replaceAll("_", " "),
                ),
              )
            }),
          ),
        ],
      }),
      Drawer(h, {
        key: "record",
        open: opened !== undefined,
        title: opened === undefined ? "Record" : recordName(opened),
        description: opened === undefined ? concept.title : `${concept.title} · ${opened.id}`,
        onRequestOpen: GridMessage.RequestedOpenDrawer(),
        onRequestClose: GridMessage.RequestedCloseDrawer(),
        children: [opened === undefined ? null : DrawerBody(h, { concept, fields, record: opened, links: h.queries.links, live })],
      }),
    ])
  },
})

const GridShell = <C extends View.Children<GridMessage>>(h: Html.H<GridMessage>, children: C) =>
  h.section.attr("aria-label", "Records").class("min-w-0").children(
    h.h2.class("flex items-center gap-2 pb-3 text-heading").children(Icon(h, Rows3, { class: "size-4 text-muted-foreground" }), "Records"),
    children,
  )

interface ToolbarOptions {
  readonly grid: RecordsGridModel
  readonly concept: Concept
  readonly timeline: boolean
  readonly canQuery: boolean
  readonly off: string | undefined
  readonly fields: readonly Field[]
  readonly columns: readonly Field[]
  readonly page: { readonly total?: { readonly count: number; readonly approximate: boolean } | null | undefined } | undefined
  readonly recorded: boolean
  readonly rows: number
  readonly filterCount: number
}

const LAYOUT_WORDS: Readonly<Record<GridLayout, string>> = { table: "Table", timeline: "Timeline", calendar: "Calendar" }

const Toolbar = (h: Html.H<GridMessage>, options: ToolbarOptions) => {
  const { grid, timeline, canQuery, off, fields, page, recorded, rows, filterCount } = options
  const table = grid.layout === "table" || !timeline
  const total = page?.total
  return h.div.class("flex flex-wrap items-center gap-2").children(
    timeline
      ? h.div.attr("role", "radiogroup").attr("aria-label", "Show as").class("inline-flex items-center gap-1 rounded-full bg-muted p-1").children(
          (["table", "timeline", "calendar"] as const).map((layout) => {
            const disabled = layout !== "table" && !canQuery && grid.layout !== layout
            return h.button
              .key(layout)
              .attr("type", "button")
              .attr("role", "radio")
              .attr("aria-checked", grid.layout === layout ? "true" : "false")
              .attr(disabled ? "disabled" : "data-layout", "")
              .attr("title", disabled ? (off ?? "") : "")
              .class("h-7 rounded-full px-3 text-body outline-none focus-visible:outline-2 focus-visible:outline-ring disabled:opacity-45", grid.layout === layout ? "bg-card text-foreground shadow-control" : "text-muted-foreground hover:text-foreground")
              .on("click", GridMessage.PickedLayout({ layout }))
              .children(LAYOUT_WORDS[layout])
          }),
        )
      : null,
    h.div.attr("role", "toolbar").attr("aria-label", "Records").class("flex flex-wrap items-center gap-1").children(
      Button(h, { onPress: GridMessage.RequestedOpenFilter(), size: "sm", variant: "ghost", disabled: !canQuery || filterable(fields).length === 0 }).attr("title", off ?? "").children(
        Icon(h, Filter, { class: "size-3.5" }),
        "Filter",
        filterCount > 0 ? h.span.class("ms-0.5 rounded-full bg-(--well) px-1.5 text-meta text-foreground tabular-nums ring-1 ring-line ring-inset").children(String(filterCount)) : null,
      ),
      table
        ? [
            Button(h, { onPress: GridMessage.RequestedOpenColumns(), size: "sm", variant: "ghost" }).children(Icon(h, Columns3, { class: "size-3.5" }), "Columns"),
            h.label.class("flex items-center gap-1.5 px-1.5 text-meta text-muted-foreground").children(
              "Per page",
              h.select
                .attr("title", off ?? "")
                .attr(canQuery ? "data-page-size" : "disabled", "")
                .class("h-7 rounded-md border border-line bg-background px-1.5 text-body text-foreground disabled:opacity-50")
                .value(String(grid.limit))
                .on("change", ({ value }) => GridMessage.PickedPageSize({ size: Number(value) }))
                .children(PAGE_SIZES.map((size) => h.option.key(String(size)).attr("value", String(size)).children(String(size)))),
            ),
            grid.sort.length > 0 ? Button(h, { onPress: GridMessage.ClickedClearSort(), size: "sm", variant: "ghost" }).children("Clear sort") : null,
          ]
        : null,
    ),
    h.span.class("flex-1"),
    recorded ? Badge(h).attr("title", RECORDED).children("Recorded") : null,
    table ? h.span.attr("aria-live", "polite").class("text-meta text-muted-foreground tabular-nums").children(total !== undefined && total !== null ? totalText(total) : page !== undefined ? `${rows} on this page` : "") : null,
  )
}

export const RecordsGrid = RecordsGridNoDeps.pipe(
  Component.provide([GetWorkspace.layer, GetRecordedDefinitions.layer, GetRecords.layer, GetFacets.layer, GetRecordLinks.layer, RetryRecords.layer]),
)
