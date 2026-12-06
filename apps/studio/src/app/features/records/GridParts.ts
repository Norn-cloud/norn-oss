import type { View } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { AsyncResult } from "effect/reactivity"
import { ArrowDown, ArrowUp, ArrowUpDown, Check, ChevronLeft, ChevronRight, ExternalLink, Filter, ListFilter, Lock } from "lucide"

import type { CellError } from "#domain/Cell"
import type { MarkingCatalog } from "#domain/Markings"
import { chosen, countText, valueText } from "#domain/Filter"
import { NAME_PROPERTIES, WITHHELD_HINT, WITHHELD_PROPERTY_HINT, WITHHELD_ROW, alignRight, cellDisplay, cellText, factLabel, isWithheld, maskedOf, recordName, type ObjectRecord, type Predicate, type SortKey } from "#domain/Records"
import { ENDS_AT, STARTS_AT, ZOOMS, ZOOM_WORDS, geometry, instantOf, stack, ticksOf, timeText, windowTitle, type Span, type Zoom } from "#domain/Timeline"
import type { Facet, Facets, RecordLinks } from "#queries/Records"
import { Button, EmptyState, Icon, IconButton, LinkButton, Skeleton } from "#ui"
import type { Concept, Field } from "../../../lib/catalog.ts"
import { AppRoute } from "../../routes.ts"
import { MarkingChips } from "../markings/MarkingChips.ts"
import { GridMessage } from "./GridMessage.ts"

export const recordHref = (objectType: string, id: string): string => AppRoute.SourceRecord.href({ params: { concept: objectType, "*": id } })

const WithheldMark = (h: Html.H<GridMessage>, text: string, title: string) =>
  h.span.attr("title", title).class("inline-flex min-w-0 items-center gap-1.5 text-muted-foreground").children(Icon(h, Lock, { class: "size-3" }), h.span.class("truncate").children(text))

export const CellValue = (h: Html.H<GridMessage>, field: Field, record: ObjectRecord) => {
  const exact = cellText(field, record)
  const masked = maskedOf(record, field.id)
  if (exact === "Withheld") return WithheldMark(h, exact, WITHHELD_PROPERTY_HINT)
  if (masked !== undefined) return h.span.attr("title", `Masked (${masked.mode.replaceAll("-", " ")}) for your role`).class("inline-flex items-center gap-1 text-muted-foreground").children(Icon(h, Lock, { class: "size-3" }), exact)
  const shown = cellDisplay(field, record)
  if (field.scalar.kind === "enum" && exact !== "—") {
    return h.span.attr("title", exact).attr("data-enum", "").class("inline-block max-w-full truncate rounded-(--radius-chip) px-1.5 align-middle text-meta leading-[1.5] text-foreground ring-1 ring-line ring-inset").children(shown)
  }
  return h.span.attr("title", exact).class(exact === "—" ? "text-muted-foreground" : "").children(shown)
}

const SortMark = (h: Html.H<GridMessage>, key: SortKey | undefined) =>
  Icon(h, key === undefined ? ArrowUpDown : key.direction === "asc" ? ArrowUp : ArrowDown, { class: key === undefined ? "size-3 opacity-40" : "size-3" })

const STICKY = "sticky start-0 z-10 shadow-[1px_0_0_var(--table-border)] rtl:shadow-[-1px_0_0_var(--table-border)]"

export interface TableOptions {
  readonly concept: Concept
  readonly columns: readonly Field[]
  readonly records: readonly ObjectRecord[]
  readonly sort: readonly SortKey[]
  readonly canSort: boolean
  readonly off: string | undefined
  readonly active: number
  readonly busy: boolean
  readonly markings: MarkingCatalog | undefined
}

export const RecordsTable = (h: Html.H<GridMessage>, options: TableOptions) => {
  const { concept, columns, records, sort, canSort, off, active, busy, markings } = options
  const template = `minmax(14rem,1.4fr) ${columns.map((field) => (alignRight(field) ? "minmax(10.5rem,1fr)" : "minmax(11rem,1fr)")).join(" ")}`
  const width = `calc(14rem + ${columns.map((field) => (alignRight(field) ? "10.5rem" : "11rem")).join(" + ") || "0rem"})`
  const ids = records.map(({ id }) => id)
  return h.div.attr("data-slot", "records-table-frame").class("relative overflow-hidden rounded-2xl border border-(--table-border) bg-card shadow-(--panel-shadow)").children(
    h.div
      .attr("role", "grid")
      .attr("tabindex", "0")
      .attr("aria-label", `${concept.title} records`)
      .attr("aria-rowcount", String(records.length + 1))
      .attr("aria-colcount", String(columns.length + 1))
      .attr("aria-busy", busy ? "true" : "false")
      .attr("aria-activedescendant", records.length > 0 ? `records-row-${active}` : "")
      .on("keydown", ({ key }) => (["ArrowDown", "ArrowUp", "PageDown", "PageUp", "Home", "End", "Enter", " "].includes(key) ? GridMessage.PressedGridKey({ key, ids }) : undefined), { preventDefault: true })
      .class("max-h-[60vh] overflow-x-auto overflow-y-auto text-body outline-none focus-visible:outline-2 focus-visible:outline-ring", busy && "opacity-70")
      .children(
        h.div.class("pe-3").style({ minWidth: width }).children(
          h.div.attr("role", "row").attr("aria-rowindex", "1").class("sticky top-0 z-20 grid border-b border-(--table-border) bg-surface-subtle text-meta text-muted-foreground").style({ gridTemplateColumns: template }).children(
            h.div.attr("role", "columnheader").class(STICKY, "flex items-center gap-1.5 bg-surface-subtle px-3 py-2").children("Record"),
            columns.map((field) => {
              const key = sort.find(({ property }) => property === field.id)
              const label = factLabel(field)
              const can = canSort && field.scalar.kind !== "record" && field.scalar.kind !== "json-ext" && field.scalar.kind !== "unresolved" && field.scalar.kind !== "decimal-binding"
              return h.div
                .key(field.id)
                .attr("role", "columnheader")
                .attr("aria-sort", key === undefined ? "none" : key.direction === "asc" ? "ascending" : "descending")
                .class("flex min-w-0 items-center px-3 py-2", alignRight(field) && "justify-end")
                .children(
                  h.button
                    .attr("type", "button")
                    .attr("title", can ? `${label}: sort (Shift adds a key)` : `${label}: ${off ?? "this kind of value can't be sorted"}`)
                    .attr(can ? "data-sortable" : "disabled", "")
                    .class("inline-flex min-w-0 items-center gap-1 whitespace-nowrap rounded-sm outline-none focus-visible:outline-2 focus-visible:outline-ring disabled:cursor-default")
                    .on("click", ({ shift }) => (can ? GridMessage.ClickedSort({ property: field.id, add: shift }) : undefined))
                    .children(
                      h.span.class("truncate").children(label),
                      can ? SortMark(h, key) : null,
                      sort.length > 1 && key !== undefined ? h.sup.attr("aria-hidden", "true").class("tabular-nums").children(String(sort.indexOf(key) + 1)) : null,
                    ),
                  h.span.class("ms-1 inline-flex shrink-0").children(MarkingChips(h, field.markings, markings)),
                )
            }),
          ),
          records.map((record, index) => {
            const withheld = isWithheld(record)
            return h.div
              .key(`${record.objectType}:${record.id}`)
              .attr("id", `records-row-${index}`)
              .attr("role", "row")
              .attr("aria-rowindex", String(index + 2))
              .attr("aria-selected", index === active ? "true" : "false")
              .attr("data-record", record.id)
              .class("grid min-h-8 cursor-pointer items-center border-b border-(--table-border)/70 last:border-b-0", index === active ? "bg-[color-mix(in_oklab,var(--accent)_75%,var(--card))]" : "bg-card hover:bg-well-hover")
              .style({ gridTemplateColumns: template })
              .on("click", GridMessage.ClickedRow({ index, id: record.id }))
              .children(
                h.div.attr("role", "gridcell").class(STICKY, "truncate bg-inherit px-3 py-1.5").children(withheld ? record.id : recordName(record)),
                withheld
                  ? h.div.attr("role", "gridcell").attr("aria-colspan", String(columns.length)).class("min-w-0 px-3").style({ gridColumn: "2 / -1" }).children(WithheldMark(h, WITHHELD_ROW, WITHHELD_HINT))
                  : columns.map((field) => h.div.key(field.id).attr("role", "gridcell").class("min-w-0 truncate px-3 py-1.5", alignRight(field) && "text-end tabular-nums").children(CellValue(h, field, record))),
              )
          }),
        ),
      ),
  )
}

export interface FacetsOptions {
  readonly facets: AsyncResult.AsyncResult<Facets, CellError>
  readonly own: ReadonlyMap<string, Facet>
  readonly fields: readonly Field[]
  readonly filter: Predicate | null
}

const FacetValues = (h: Html.H<GridMessage>, facet: Facet, field: Field | undefined, filter: Predicate | null, lowerBound: boolean) => {
  const held = chosen(filter, facet.property)
  const most = Math.max(1, ...facet.values.map(({ count }) => count))
  return h.section.key(facet.property).class("flex flex-col gap-0.5").children(
    h.h3.class("px-2 pb-0.5 text-meta text-muted-foreground").children(field?.label ?? facet.property.replaceAll("_", " ")),
    facet.values.map(({ value, count }) => {
      const on = held.includes(value)
      return h.button
        .key(String(value))
        .attr("type", "button")
        .attr("aria-pressed", on ? "true" : "false")
        .on("click", GridMessage.ClickedFacetValue({ property: facet.property, value }))
        .class("relative flex h-8 items-center gap-2 overflow-hidden rounded-(--radius-row) px-2 text-start text-body outline-none hover:bg-well-hover focus-visible:outline-2 focus-visible:outline-ring max-sm:min-h-[44px]", on && "bg-card ring-1 ring-(--panel-border)")
        .children(
          h.span.attr("aria-hidden", "true").class("absolute start-2 bottom-0.5 h-px bg-foreground/20").style({ width: `calc((100% - 1rem) * ${count / most})` }),
          h.span.class("relative flex size-3.5 shrink-0 items-center justify-center rounded-[3px] border border-line bg-card").children(on ? Icon(h, Check, { class: "size-3" }) : null),
          h.span.attr("title", String(value)).class("relative min-w-0 flex-1 truncate").children(valueText(field, value)),
          h.span.class("relative shrink-0 text-meta text-muted-foreground tabular-nums").children(countText(count, lowerBound)),
        )
    }),
    facet.otherRows > 0 || facet.nulls > 0
      ? h.p.class("px-2 pt-0.5 text-meta text-muted-foreground").children(
          [facet.otherRows > 0 ? `${facet.otherRows.toLocaleString("en-US")} with other values` : "", facet.nulls > 0 ? `${facet.nulls.toLocaleString("en-US")} with none` : ""].filter((part) => part !== "").join(" · "),
        )
      : null,
  )
}

export const FacetsRail = (h: Html.H<GridMessage>, options: FacetsOptions) => {
  const byId = new Map(options.fields.map((field) => [field.id, field]))
  return AsyncResult.match(options.facets, {
    onInitial: () => h.p.class("px-2.5 py-2.5 text-meta text-muted-foreground").children("Counting values…"),
    onFailure: () =>
      h.div.attr("role", "status").class("flex flex-col gap-1.5 px-2.5 py-2.5 text-body").children(
        h.p.class("text-foreground").children("Counts aren't available right now."),
        h.p.class("text-meta text-muted-foreground").children("The records are still listed."),
        h.div.children(Button(h, { onPress: GridMessage.ClickedRetry(), size: "xs" }).children("Count again")),
      ),
    onSuccess: ({ value }) => {
      const shown = value.facets.filter(({ values }) => values.length > 0)
      if (shown.length === 0) return h.p.class("px-2.5 py-2.5 text-meta text-muted-foreground").children("No text, choice or yes/no values to narrow by.")
      return h.div.attr("aria-label", "Narrow by").class("flex flex-col gap-4 py-1").children(
        h.div.class("flex items-center gap-2 px-2 text-meta text-muted-foreground").children(
          Icon(h, ListFilter, { class: "size-3.5" }),
          h.span.class("flex-1").children(`${countText(value.rows, value.lowerBound)} ${value.rows === 1 ? "record" : "records"}, counted by the cell`),
        ),
        shown.map((facet) => FacetValues(h, options.own.get(facet.property) ?? facet, byId.get(facet.property), options.filter, value.lowerBound)),
      )
    },
  })
}

export interface DrawerOptions {
  readonly concept: Concept
  readonly fields: readonly Field[]
  readonly record: ObjectRecord
  readonly links: AsyncResult.AsyncResult<RecordLinks | null, CellError>
  readonly live: boolean
}

const PropRow = <C extends View.Children<GridMessage>>(h: Html.H<GridMessage>, key: string, label: string, value: C) =>
  h.div.key(key).class("grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-3 px-2.5 py-1.5 text-body").children(h.dt.class("text-muted-foreground").children(label), h.dd.class("min-w-0 [overflow-wrap:anywhere]").children(value))

export const DrawerBody = (h: Html.H<GridMessage>, options: DrawerOptions) => {
  const { concept, fields, record, links, live } = options
  const withheld = isWithheld(record)
  const named = withheld ? [] : concept.fields.filter((field) => NAME_PROPERTIES.includes(field.id) && maskedOf(record, field.id) !== undefined)
  return h.div.class("flex flex-col gap-5").children(
    h.section.attr("aria-label", "What Norn found").class("flex flex-col gap-1").children(
      h.h3.class("px-2.5 text-meta text-muted-foreground").children("What Norn found"),
      withheld
        ? h.p.class("px-2.5 py-2.5 text-body").children(WithheldMark(h, WITHHELD_ROW, WITHHELD_HINT))
        : h.dl.class("divide-y divide-line rounded-(--radius-well) border border-line").children(
            named.map((field) => PropRow(h, `name:${field.id}`, factLabel(field), [CellValue(h, field, record)])),
            fields.map((field) => PropRow(h, field.id, factLabel(field), [CellValue(h, field, record)])),
            PropRow(h, "version", "version", [h.span.class("tabular-nums").children(record.version)]),
          ),
    ),
    withheld
      ? null
      : h.section.attr("aria-label", "Linked records").class("flex flex-col gap-1").children(
          h.h3.class("px-2.5 text-meta text-muted-foreground").children("Linked records"),
          h.div.class("px-2.5 py-1").children(
            AsyncResult.match(links, {
              onInitial: () => Skeleton(h, "h-5 w-full"),
              onFailure: () => h.p.class("text-meta text-muted-foreground").children("The links of this record could not be read."),
              onSuccess: ({ value }) =>
                value === null
                  ? h.p.class("text-meta text-muted-foreground").children(live ? "This cell doesn't serve a record's links yet." : "No recorded links for this record.")
                  : value.items.length === 0
                    ? h.p.class("text-meta text-muted-foreground").children("Nothing links to or from this record.")
                    : h.ul.class("flex flex-col gap-1 text-body").children(
                        value.items.map((link) => {
                          const outgoing = link.source === record.id
                          const type = outgoing ? link.targetType : link.sourceType
                          const id = outgoing ? link.target : link.source
                          return h.li.key(`${link.link}:${link.source}:${link.target}`).children(
                            h.span.class("text-muted-foreground").children(`${link.link.replaceAll("_", " ")} `, h.span.class("inline-block rtl:rotate-180").children(outgoing ? "→" : "←"), " "),
                            h.a.attr("href", recordHref(type, id)).class("underline-offset-4 hover:underline").children(h.bdi.children(id)),
                          )
                        }),
                      ),
            }),
          ),
        ),
    h.div.class("flex justify-end border-t border-line pt-4").children(
      LinkButton(h, { href: recordHref(record.objectType, record.id), size: "sm", variant: "primary" }).children(Icon(h, ExternalLink, { class: "size-3.5" }), "Open full record"),
    ),
  )
}

export interface TimelineOptions {
  readonly concept: Concept
  readonly records: readonly ObjectRecord[]
  readonly window: Span
  readonly zoom: Zoom
  readonly loading: boolean
  readonly overflow: number
}

const BAR = 26

export const RecordsTimeline = (h: Html.H<GridMessage>, options: TimelineOptions) => {
  const { concept, records, window, zoom, loading, overflow } = options
  const spans = records.flatMap((record) => {
    if (isWithheld(record)) return []
    const start = instantOf(record.values?.[STARTS_AT])
    const end = instantOf(record.values?.[ENDS_AT])
    return start === null || end === null || end <= start ? [] : [{ item: record, start, end }]
  })
  const { placed, rows } = stack(spans)
  const unplaced = records.length - spans.length
  return h.section.attr("aria-label", `${concept.title} timeline`).attr("data-slot", "records-timeline").class("flex flex-col gap-3 rounded-(--radius-panel) border border-(--panel-border) bg-card p-3 shadow-(--panel-shadow)").children(
    h.div.class("flex flex-wrap items-center gap-2").children(
      h.h3.class("min-w-0 flex-1 text-heading").children(windowTitle(zoom, window)),
      IconButton(h, { icon: ChevronLeft, label: "Earlier", onPress: GridMessage.ClickedStep({ by: -1 }), size: "sm", variant: "outline" }),
      Button(h, { onPress: GridMessage.ClickedToday(), size: "sm" }).children("Today"),
      IconButton(h, { icon: ChevronRight, label: "Later", onPress: GridMessage.ClickedStep({ by: 1 }), size: "sm", variant: "outline" }),
      h.div.attr("role", "radiogroup").attr("aria-label", "Zoom").class("inline-flex items-center gap-1 rounded-full bg-muted p-1").children(
        ZOOMS.map((option) =>
          h.button
            .key(option)
            .attr("type", "button")
            .attr("role", "radio")
            .attr("aria-checked", option === zoom ? "true" : "false")
            .class("h-7 rounded-full px-3 text-body outline-none focus-visible:outline-2 focus-visible:outline-ring", option === zoom ? "bg-card text-foreground shadow-control" : "text-muted-foreground hover:text-foreground")
            .on("click", GridMessage.PickedZoom({ zoom: option }))
            .children(ZOOM_WORDS[option]),
        ),
      ),
    ),
    overflow > 0
      ? EmptyState(h, {
          icon: Filter,
          title: "This filter is too long for the timeline",
          description: `The timeline adds two conditions for its window. Remove ${overflow} ${overflow === 1 ? "condition" : "conditions"} to see these records here, or read them in the table.`,
          action: [Button(h, { onPress: GridMessage.PickedLayout({ layout: "table" }), size: "sm" }).children("Show as table")],
        })
      : loading
        ? h.div.attr("role", "status").attr("aria-label", "Reading the records in this window").class("flex flex-col gap-2").children(Skeleton(h, "h-6 w-2/3"), Skeleton(h, "h-6 w-1/2"), Skeleton(h, "h-6 w-3/4"))
        : placed.length === 0
          ? EmptyState(h, { icon: ListFilter, title: "Nothing in this window", description: "No record of this type starts or ends in the dates shown. Step to another window or show the records as a table.", action: [Button(h, { onPress: GridMessage.PickedLayout({ layout: "table" }), size: "sm" }).children("Show as table")] })
          : h.div.class("flex flex-col gap-1").children(
              h.div.attr("aria-hidden", "true").class("relative h-5 border-b border-line text-meta text-muted-foreground").children(
                ticksOf(zoom, window).map((tick) =>
                  h.span.key(String(tick.at)).class("absolute top-0 whitespace-nowrap ps-1").style({ insetInlineStart: `${geometry({ start: tick.at, end: tick.at + 1 }, window).offset}%` }).children(tick.label),
                ),
              ),
              h.div.attr("role", "list").attr("aria-label", "Records in this window").class("relative").style({ height: `${rows * (BAR + 4)}px` }).children(
                placed.map((bar) => {
                  const at = geometry(bar, window)
                  const name = recordName(bar.item)
                  return h.button
                    .key(bar.item.id)
                    .attr("type", "button")
                    .attr("role", "listitem")
                    .attr("title", `${name}: ${timeText(bar.start)} to ${timeText(bar.end)}`)
                    .attr("data-bar", bar.item.id)
                    .class("absolute flex items-center overflow-hidden rounded-(--radius-row) bg-tone-blue/15 px-2 text-start text-meta text-foreground ring-1 ring-tone-blue/30 outline-none ring-inset hover:bg-tone-blue/25 focus-visible:outline-2 focus-visible:outline-ring")
                    .style({ insetInlineStart: `${at.offset}%`, width: `max(${at.width}%, 1.5rem)`, top: `${bar.row * (BAR + 4)}px`, height: `${BAR}px` })
                    .on("click", GridMessage.ClickedBar({ id: bar.item.id }))
                    .children(h.span.class("truncate").children(name))
                }),
              ),
            ),
    unplaced > 0 && !loading && overflow === 0 ? h.p.class("text-meta text-muted-foreground").children(`${unplaced} ${unplaced === 1 ? "record has" : "records have"} no readable start and end, so ${unplaced === 1 ? "it is" : "they are"} only in the table.`) : null,
  )
}
