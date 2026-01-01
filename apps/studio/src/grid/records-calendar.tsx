import { useMemo } from "react"
import { EventCalendar } from "@/components/reui/event-calendar/event-calendar"
import { EventCalendarContent } from "@/components/reui/event-calendar/event-calendar-content"
import { EventCalendarNav } from "@/components/reui/event-calendar/event-calendar-nav"
import type { CalendarEvent } from "@/components/reui/event-calendar/event-calendar-types"
import type { Concept } from "../lib/catalog.ts"
import { stateOf, stateWord, toneOf } from "../lib/lifecycle-tone.ts"
import { recordName } from "../lib/objects.ts"
import { ENDS_AT, STARTS_AT, instantOf } from "../lib/timeline.ts"
import { isWithheld, type GridRow } from "./cells.tsx"

const TONE_COLOUR = { live: "var(--dot-live)", held: "var(--dot-held)", bad: "var(--dot-bad)", quiet: "var(--muted-foreground)", accent: "var(--foreground)" } as const

export interface CalendarRange { readonly start: number; readonly end: number }

export function RecordsCalendar({ concept, rows, loading, anchor, onAnchor, onRange, onOpen }: {
  readonly concept: Concept
  readonly rows: readonly GridRow[]
  readonly loading: boolean
  readonly anchor: Date
  readonly onAnchor: (at: Date) => void
  readonly onRange: (range: CalendarRange) => void
  readonly onOpen: (row: GridRow) => void
}) {
  const lifecycle = concept.lifecycles[0]
  const events = useMemo(() => rows.flatMap((row): CalendarEvent<GridRow>[] => {
    if (isWithheld(row)) return []
    const start = instantOf(row.record.values?.[STARTS_AT])
    const end = instantOf(row.record.values?.[ENDS_AT])
    if (start === null || end === null || end < start) return []
    const state = stateOf(row.record, lifecycle)
    const tone = toneOf(lifecycle, state)
    const title = lifecycle === undefined || state === undefined ? recordName(row.record) : `${recordName(row.record)} · ${stateWord(concept, lifecycle, state)}`
    return [{ id: row.record.id, title, start: new Date(start), end: new Date(end), color: TONE_COLOUR[tone as keyof typeof TONE_COLOUR] ?? "var(--muted-foreground)", data: row, readOnly: true }]
  }), [rows, lifecycle, concept])
  return (
    <section data-slot="records-calendar" aria-label={`${concept.title} calendar`} className="overflow-hidden rounded-(--radius-panel) border border-(--panel-border) bg-card shadow-(--panel-shadow)">
      <EventCalendar<GridRow>
        events={events}
        defaultView="week"
        date={anchor}
        onDateChange={onAnchor}
        onRangeChange={(info) => onRange({ start: info.range.start.getTime(), end: info.range.end.getTime() })}
        loading={loading}
        renderNoEvents={() => loading ? <p role="status" className="text-body text-muted-foreground">Reading the records in view…</p> : null}
        weekStartsOn={6}
        interactions={{ drag: false, resize: false, selectSlot: false }}
        onEventClick={(occurrence) => { const row = occurrence.event.data; if (row !== undefined) onOpen(row) }}
        className="h-[min(72dvh,760px)] min-h-[520px] w-full"
      >
        <div className="flex flex-wrap items-center gap-2 border-b border-line p-2">
          <EventCalendarNav className="min-w-0 flex-1" />
          <span className="pe-2 text-meta text-muted-foreground">Open a record to act on it.</span>
        </div>
        <EventCalendarContent />
      </EventCalendar>
    </section>
  )
}
