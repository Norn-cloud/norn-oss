import { Component, Mount } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { Effect, Schema } from "effect"

import {
  TONE_WORDS,
  addDays,
  clockText,
  dayText,
  daysOf,
  eventsOnDay,
  isAllDay,
  overlaps,
  placeInDay,
  rangeOf,
  spanText,
  startOfDay,
  weeksOf,
  type CalendarEvent,
  type CalendarView,
  type EventTone,
  type LaneRow,
} from "#domain/Schedule"

export interface ToneStyle {
  readonly block: string
  readonly bar: string
  readonly text: string
}

export const TONE: Readonly<Record<EventTone, ToneStyle>> = {
  planned: { block: "bg-tone-blue/10 ring-tone-blue/30 hover:bg-tone-blue/16", bar: "bg-tone-blue", text: "text-foreground" },
  active: { block: "bg-tone-amber/12 ring-tone-amber/35 hover:bg-tone-amber/18", bar: "bg-tone-amber", text: "text-warning" },
  settled: { block: "bg-tone-green/10 ring-tone-green/30 hover:bg-tone-green/16", bar: "bg-tone-green", text: "text-success" },
  done: { block: "bg-tone-gray/10 ring-tone-gray/30 hover:bg-tone-gray/16", bar: "bg-tone-gray", text: "text-muted-foreground" },
  stopped: { block: "bg-destructive/8 ring-destructive/30 hover:bg-destructive/12", bar: "bg-destructive", text: "text-destructive-text" },
  plain: { block: "bg-tone-violet/10 ring-tone-violet/30 hover:bg-tone-violet/16", bar: "bg-tone-violet", text: "text-foreground" },
}

export const stateWordsOf = (event: CalendarEvent): string => event.stateWords ?? TONE_WORDS[event.tone]

export const eventLabel = (event: CalendarEvent): string => `${event.title}, ${spanText(event.start, event.end, event.zone)}, ${stateWordsOf(event)}`

export interface GhostSpec {
  readonly eventId: string
  readonly start: number
  readonly end: number
  readonly lane: string | null
  readonly phase: "proposed" | "moving" | "moved" | "waiting"
}

const GHOST_WORDS: Readonly<Record<GhostSpec["phase"], string>> = {
  proposed: "Proposed",
  moving: "Moving…",
  moved: "Moved",
  waiting: "Waiting for approval",
}

export interface Editing<M> {
  readonly ghost: GhostSpec | null
  readonly busy: string | null
  readonly hintId: string
  readonly onKey: (event: CalendarEvent, lane: string | null) => (key: Html.KeyPayload) => M | undefined
  readonly resizable: boolean
}

export interface GridOptions<M> {
  readonly view: CalendarView
  readonly anchor: number
  readonly now: number | null
  readonly events: readonly CalendarEvent[]
  readonly lanes: readonly LaneRow[]
  readonly label: string
  readonly laneTitle: string
  readonly editing: Editing<M> | null
}

const HOUR_PX = 48
const LANE_ROW_PX = 40

const EventShell = <M>(h: Html.H<M>, event: CalendarEvent, editing: Editing<M> | null, lane: string | null) => {
  const base = h.a
    .attr("href", event.href)
    .attr("aria-label", eventLabel(event))
    .attr("data-event", event.id)
  if (editing === null) return base
  const shell = base
    .attr("draggable", "false")
    .attr("data-drag-event", event.id)
    .attr("data-start", String(event.start))
    .attr("data-end", String(event.end))
    .attr("aria-describedby", editing.hintId)
    .attr("aria-keyshortcuts", "Space")
    .on("keydown", editing.onKey(event, lane), { preventDefault: true })
  return lane === null ? shell : shell.attr("data-lane", lane)
}

const busyClass = <M>(editing: Editing<M> | null, event: CalendarEvent): string | false =>
  editing !== null && editing.busy === event.id && "opacity-45"

const ResizeHandle = <M>(h: Html.H<M>, axis: "block" | "inline") =>
  h.span
    .attr("aria-hidden", "true")
    .attr("data-drag-resize", "")
    .class(axis === "block" ? "absolute inset-x-1 bottom-0 h-2 cursor-ns-resize rounded-full" : "absolute inset-y-1 end-0 w-2 cursor-ew-resize rounded-full")

const TimeBlock = <M>(h: Html.H<M>, placement: ReturnType<typeof placeInDay>[number], editing: Editing<M> | null) => {
  const { event } = placement
  const tone = TONE[event.tone]
  const short = placement.height < 4
  return EventShell(h, event, editing, null)
    .key(event.id)
    .class(
      "group absolute flex min-w-0 flex-col overflow-hidden rounded-[10px] py-1 ps-3 pe-1.5 text-meta ring-1 ring-inset outline-none transition-[background-color,box-shadow,opacity] focus-visible:z-20 focus-visible:outline-2 focus-visible:outline-ring data-dragging:shadow-popup data-dragging:ring-2",
      tone.block,
      editing !== null && "cursor-grab touch-none select-none data-dragging:cursor-grabbing",
      busyClass(editing, event),
    )
    .style({
      top: `${placement.top}%`,
      height: `${placement.height}%`,
      insetInlineStart: `calc(${(placement.column / placement.columns) * 100}% + 2px)`,
      width: `calc(${100 / placement.columns}% - 4px)`,
    })
    .children(
      h.span.attr("aria-hidden", "true").class("absolute inset-y-1 start-1 w-[3px] rounded-full", tone.bar),
      h.span.class("truncate text-foreground").children(event.title),
      short ? null : h.span.class("truncate text-muted-foreground tabular-nums").children(`${clockText(event.start, event.zone)} – ${clockText(event.end, event.zone)}`),
      short ? null : h.span.class("truncate", tone.text).children(stateWordsOf(event)),
      editing !== null && editing.resizable && !placement.clippedEnd ? ResizeHandle(h, "block") : null,
    )
}

const GhostBlock = <M>(h: Html.H<M>, ghost: GhostSpec, day: number, title: string) => {
  const span = { start: day, end: addDays(day, 1) }
  if (!overlaps(ghost, span)) return null
  const total = span.end - span.start
  const from = Math.max(ghost.start, span.start)
  const to = Math.min(ghost.end, span.end)
  return h.div
    .key("ghost")
    .attr("aria-hidden", "true")
    .class(
      "pointer-events-none absolute inset-x-1 z-10 flex flex-col overflow-hidden rounded-[10px] border-2 border-dashed bg-card/80 px-2 py-1 text-meta backdrop-blur-sm",
      ghost.phase === "waiting" ? "border-tone-amber" : "border-ring",
    )
    .style({ top: `${((from - span.start) / total) * 100}%`, height: `${Math.max(((to - from) / total) * 100, 1.5)}%` })
    .children(h.span.class("truncate text-foreground").children(title), h.span.class("truncate text-muted-foreground").children(`${GHOST_WORDS[ghost.phase]} · ${clockText(ghost.start, null)}`))
}

const titleFor = (events: readonly CalendarEvent[], id: string): string => events.find((event) => event.id === id)?.title ?? id

const DayHeader = <M>(h: Html.H<M>, day: number, now: number | null) => {
  const today = now !== null && startOfDay(now) === day
  const date = new Date(day)
  return h.div
    .key(String(day))
    .class("flex min-w-0 items-baseline justify-center gap-1.5 py-2 text-meta text-muted-foreground")
    .children(
      h.span.children(date.toLocaleDateString("en", { calendar: "gregory", weekday: "short" })),
      h.span
        .attr("aria-current", today ? "date" : undefined)
        .class("inline-flex size-6 items-center justify-center rounded-full tabular-nums", today ? "bg-primary font-medium text-primary-foreground" : "text-foreground")
        .children(String(date.getDate())),
    )
}

const NowLine = <M>(h: Html.H<M>, now: number, day: number) => {
  const span = { start: day, end: addDays(day, 1) }
  if (now < span.start || now >= span.end) return null
  return h.div
    .key("now")
    .attr("aria-hidden", "true")
    .class("pointer-events-none absolute inset-x-0 z-20 h-px bg-destructive")
    .style({ top: `${((now - span.start) / (span.end - span.start)) * 100}%` })
    .children(h.span.class("absolute -top-1 -start-1 size-2 rounded-full bg-destructive"))
}

const ScrollToHour = Mount.make("ScrollToHour", { args: { hour: Schema.Number } }, (node: HTMLElement, { hour }) =>
  Effect.sync(() => {
    node.scrollTop = (node.scrollHeight * hour) / 24
  }).pipe(Effect.as(Component.noop)),
)

const ScrollArea = <M>(h: Html.H<M>) => h.div.class("relative max-h-[min(64dvh,680px)] overflow-y-auto overscroll-contain").onMount(ScrollToHour({ hour: 7 }))

export const TimeGrid = <M>(h: Html.H<M>, options: GridOptions<M>) => {
  const days = daysOf(rangeOf(options.view, options.anchor))
  const columns = `3.5rem repeat(${days.length}, minmax(0, 1fr))`
  const allDay = options.events.filter(isAllDay)
  const ghost = options.editing?.ghost ?? null
  return h.div
    .attr("role", "group")
    .attr("aria-label", options.label)
    .attr("data-calendar", options.view)
    .class("min-w-0")
    .children(
      h.div.class("grid border-b border-line").style({ gridTemplateColumns: columns }).children(h.div.key("gutter"), days.map((day) => DayHeader(h, day, options.now))),
      allDay.length === 0
        ? null
        : h.div.class("grid border-b border-line").style({ gridTemplateColumns: columns }).children(
            h.div.key("label").class("px-2 py-1.5 text-end text-meta text-muted-foreground").children("All day"),
            days.map((day) =>
              h.div.key(String(day)).attr("data-drop-kind", "day").attr("data-drop-day", String(day)).class("flex min-w-0 flex-col gap-1 border-s border-line p-1").children(
                eventsOnDay(allDay, day).map((event) => MonthChip(h, event, options.editing)),
              ),
            ),
          ),
      ScrollArea(h).children(
        h.div.class("relative grid").style({ gridTemplateColumns: columns, height: `${HOUR_PX * 24}px` }).children(
          h.div.key("hours").class("relative").children(
            Array.from({ length: 23 }, (_, index) =>
              h.span
                .key(String(index + 1))
                .class("absolute end-2 -translate-y-1/2 text-meta text-muted-foreground tabular-nums")
                .style({ top: `${((index + 1) / 24) * 100}%` })
                .children(clockText(new Date(2000, 0, 1, index + 1).getTime(), null)),
            ),
          ),
          days.map((day) =>
            h.div
              .key(String(day))
              .attr("data-drop-kind", "time")
              .attr("data-drop-day", String(day))
              .attr("aria-label", dayText(day))
              .class("relative border-s border-line bg-[repeating-linear-gradient(to_bottom,transparent_0,transparent_47px,var(--line)_47px,var(--line)_48px)]")
              .children(
                placeInDay(options.events, day).map((placement) => TimeBlock(h, placement, options.editing)),
                ghost === null ? null : GhostBlock(h, ghost, day, titleFor(options.events, ghost.eventId)),
                options.now === null ? null : NowLine(h, options.now, day),
              ),
          ),
        ),
      ),
    )
}

const MonthChip = <M>(h: Html.H<M>, event: CalendarEvent, editing: Editing<M> | null) => {
  const tone = TONE[event.tone]
  return EventShell(h, event, editing, null)
    .key(event.id)
    .class(
      "flex min-w-0 items-center gap-1.5 rounded-md px-1.5 py-0.5 text-meta ring-1 ring-inset outline-none focus-visible:outline-2 focus-visible:outline-ring data-dragging:shadow-popup",
      tone.block,
      editing !== null && "cursor-grab touch-none select-none",
      busyClass(editing, event),
    )
    .children(
      h.span.attr("aria-hidden", "true").class("h-3 w-[3px] shrink-0 rounded-full", tone.bar),
      isAllDay(event) ? null : h.span.class("shrink-0 text-muted-foreground tabular-nums").children(clockText(event.start, event.zone)),
      h.span.class("min-w-0 truncate text-foreground").children(event.title),
    )
}

const MONTH_SHOWN = 3

const MonthCell = <M>(h: Html.H<M>, options: GridOptions<M>, day: number, month: number) => {
  const events = eventsOnDay(options.events, day)
  const shown = events.slice(0, MONTH_SHOWN)
  const rest = events.slice(MONTH_SHOWN)
  const today = options.now !== null && startOfDay(options.now) === day
  const ghost = options.editing?.ghost ?? null
  const ghostHere = ghost !== null && overlaps(ghost, { start: day, end: addDays(day, 1) }) && startOfDay(ghost.start) === day
  return h.div
    .key(String(day))
    .attr("data-drop-kind", "day")
    .attr("data-drop-day", String(day))
    .attr("aria-label", `${dayText(day)}: ${events.length === 0 ? "nothing scheduled" : `${events.length} scheduled`}`)
    .class("flex min-h-28 min-w-0 flex-col gap-1 border-s border-t border-line p-1.5", new Date(day).getMonth() !== month && "bg-(--well)")
    .children(
      h.span
        .attr("aria-current", today ? "date" : undefined)
        .class(
          "inline-flex size-6 items-center justify-center self-end rounded-full text-meta tabular-nums",
          today ? "bg-primary font-medium text-primary-foreground" : new Date(day).getMonth() === month ? "text-foreground" : "text-muted-foreground",
        )
        .children(String(new Date(day).getDate())),
      shown.map((event) => MonthChip(h, event, options.editing)),
      ghostHere
        ? h.div.key("ghost").attr("aria-hidden", "true").class("truncate rounded-md border border-dashed border-ring px-1.5 py-0.5 text-meta text-muted-foreground").children(`${GHOST_WORDS[ghost.phase]}: ${titleFor(options.events, ghost.eventId)}`)
        : null,
      rest.length === 0
        ? null
        : h.details.key("more").class("group/more relative").children(
            h.summary.class("cursor-pointer list-none rounded-md px-1.5 text-meta text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring").children(`+${rest.length} more`),
            h.div.class("absolute start-0 top-full z-30 mt-1 flex w-60 flex-col gap-1 rounded-(--radius-row) border border-(--panel-border) bg-popover p-2 shadow-popup").children(
              h.p.class("px-1 pb-1 text-meta text-muted-foreground").children(dayText(day)),
              events.map((event) => MonthChip(h, event, null)),
            ),
          ),
    )
}

export const MonthGrid = <M>(h: Html.H<M>, options: GridOptions<M>) => {
  const weeks = weeksOf(rangeOf("month", options.anchor))
  const month = new Date(options.anchor).getMonth()
  const first = weeks[0] ?? []
  return h.div
    .attr("role", "group")
    .attr("aria-label", options.label)
    .attr("data-calendar", "month")
    .class("min-w-0")
    .children(
      h.div.class("grid grid-cols-7").children(
        first.map((day) => h.div.key(String(day)).class("py-2 text-center text-meta text-muted-foreground").children(new Date(day).toLocaleDateString("en", { calendar: "gregory", weekday: "short" }))),
      ),
      h.div.class("grid grid-cols-7 border-e border-b border-line").children(weeks.flatMap((week) => week.map((day) => MonthCell(h, options, day, month)))),
    )
}

const LaneBar = <M>(h: Html.H<M>, row: LaneRow, placement: LaneRow["placed"][number], editing: Editing<M> | null) => {
  const { event } = placement
  const tone = TONE[event.tone]
  return EventShell(h, event, editing, row.lane.key)
    .key(event.id)
    .class(
      "absolute flex h-8 min-w-0 items-center gap-1.5 overflow-hidden rounded-[10px] ps-2.5 pe-2 text-meta ring-1 ring-inset outline-none focus-visible:z-20 focus-visible:outline-2 focus-visible:outline-ring data-dragging:shadow-popup data-dragging:ring-2",
      tone.block,
      placement.overlapping && "ring-2 ring-tone-amber",
      editing !== null && "cursor-grab touch-none select-none",
      busyClass(editing, event),
    )
    .style({ top: `${placement.row * LANE_ROW_PX + 4}px`, insetInlineStart: `${placement.offset}%`, width: `${placement.width}%` })
    .children(
      h.span.attr("aria-hidden", "true").class("absolute inset-y-1.5 start-1 w-[3px] rounded-full", tone.bar),
      h.span.class("min-w-0 truncate text-foreground").children(event.title),
      h.span.class("hidden shrink-0 truncate sm:inline", tone.text).children(stateWordsOf(event)),
      editing !== null && editing.resizable && !placement.clippedEnd ? ResizeHandle(h, "inline") : null,
    )
}

const LaneGhost = <M>(h: Html.H<M>, ghost: GhostSpec, span: { readonly start: number; readonly end: number }, title: string) => {
  if (!overlaps(ghost, span)) return null
  const total = span.end - span.start
  const from = Math.max(ghost.start, span.start)
  const to = Math.min(ghost.end, span.end)
  return h.div
    .key("ghost")
    .attr("aria-hidden", "true")
    .class("pointer-events-none absolute bottom-1 z-10 flex h-8 items-center overflow-hidden rounded-[10px] border-2 border-dashed bg-card/80 px-2 text-meta backdrop-blur-sm", ghost.phase === "waiting" ? "border-tone-amber" : "border-ring")
    .style({ insetInlineStart: `${((from - span.start) / total) * 100}%`, width: `${Math.max(((to - from) / total) * 100, 1)}%` })
    .children(h.span.class("truncate").children(`${GHOST_WORDS[ghost.phase]}: ${title}`))
}

export const ResourceGrid = <M>(h: Html.H<M>, options: GridOptions<M>) => {
  const span = rangeOf("resource", options.anchor)
  const days = daysOf(span)
  const ghost = options.editing?.ghost ?? null
  const nowAt = options.now !== null && options.now >= span.start && options.now < span.end ? ((options.now - span.start) / (span.end - span.start)) * 100 : null
  return h.div
    .attr("role", "group")
    .attr("aria-label", options.label)
    .attr("data-calendar", "resource")
    .class("min-w-0 overflow-x-auto")
    .children(
      h.div.class("min-w-[48rem]").children(
        h.div.class("grid grid-cols-[12rem_minmax(0,1fr)] border-b border-line").children(
          h.div.key("label").class("truncate px-3 py-2 text-meta text-muted-foreground first-letter:uppercase").children(options.laneTitle),
          h.div.key("days").class("grid").style({ gridTemplateColumns: `repeat(${days.length}, minmax(0, 1fr))` }).children(days.map((day) => DayHeader(h, day, options.now))),
        ),
        options.lanes.length === 0
          ? h.p.class("px-4 py-10 text-center text-body text-muted-foreground").children("Nothing scheduled this week.")
          : options.lanes.map((row) =>
              h.div.key(row.lane.key).attr("data-lane-row", row.lane.key).class("grid grid-cols-[12rem_minmax(0,1fr)] border-b border-line last:border-b-0").children(
                h.div.class("flex min-w-0 flex-col justify-center gap-0.5 px-3 py-2").children(
                  h.span.class("truncate text-body", row.lane.kind === "target" || row.lane.kind === "all" ? "text-foreground" : "text-muted-foreground").children(row.lane.label),
                  h.span.class("flex flex-wrap items-center gap-1.5 text-meta text-muted-foreground tabular-nums").children(
                    `${row.placed.length} scheduled`,
                    row.overlapping > 0 ? h.span.class("inline-flex items-center gap-1 rounded-(--radius-chip) bg-tone-amber/14 px-1.5 text-warning ring-1 ring-tone-amber/30 ring-inset").children(`${row.overlapping} overlap`) : null,
                  ),
                ),
                h.div
                  .attr("data-drop-kind", "lane")
                  .attr("data-lane", row.lane.key)
                  .attr("data-span-start", String(span.start))
                  .attr("data-span-end", String(span.end))
                  .class("relative border-s border-line")
                  .style({ height: `${(row.rows + (ghost !== null && ghost.lane === row.lane.key ? 1 : 0)) * LANE_ROW_PX + 8}px` })
                  .children(
                    days.slice(1).map((day, index) =>
                      h.span.key(`line-${day}`).attr("aria-hidden", "true").class("absolute inset-y-0 w-px bg-line").style({ insetInlineStart: `${((index + 1) / days.length) * 100}%` }),
                    ),
                    nowAt === null ? null : h.span.key("now").attr("aria-hidden", "true").class("absolute inset-y-0 z-20 w-px bg-destructive").style({ insetInlineStart: `${nowAt}%` }),
                    row.placed.map((placement) => LaneBar(h, row, placement, options.editing)),
                    ghost !== null && ghost.lane === row.lane.key ? LaneGhost(h, ghost, span, titleFor(options.events, ghost.eventId)) : null,
                  ),
              ),
            ),
      ),
    )
}

export const CalendarGrid = <M>(h: Html.H<M>, options: GridOptions<M>) =>
  options.view === "month" ? MonthGrid(h, options) : options.view === "resource" ? ResourceGrid(h, options) : TimeGrid(h, options)
