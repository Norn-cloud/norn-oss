import { Schema } from "effect"

export const STARTS_AT = "starts_at"
export const ENDS_AT = "ends_at"
export const TIMEZONE = "timezone"
export const WEEK_STARTS_ON = 6
export const PAGE_LIMIT = 200
export const MAX_CLAUSES = 8
export const MAX_USER_CLAUSES = MAX_CLAUSES - 2

const MINUTE = 60_000
const HOUR = 60 * MINUTE

export const CalendarView = Schema.Literals(["month", "week", "day", "resource"])
export type CalendarView = typeof CalendarView.Type

export const VIEW_WORDS: Readonly<Record<CalendarView, string>> = { month: "Month", week: "Week", day: "Day", resource: "People" }

export const Clause = Schema.Struct({
  property: Schema.String,
  op: Schema.Literals(["eq", "ne", "in", "contains", "prefix", "lt", "lte", "gt", "gte", "between", "empty", "present"]),
  value: Schema.optionalKey(Schema.Union([Schema.String, Schema.Boolean, Schema.Array(Schema.String)])),
})
export type Clause = typeof Clause.Type

export interface Span {
  readonly start: number
  readonly end: number
}

const dayParts = (at: number): readonly [number, number, number] => {
  const date = new Date(at)
  return [date.getFullYear(), date.getMonth(), date.getDate()]
}

export const startOfDay = (at: number): number => {
  const [y, m, d] = dayParts(at)
  return new Date(y, m, d).getTime()
}

export const addDays = (at: number, days: number): number => {
  const date = new Date(at)
  return new Date(date.getFullYear(), date.getMonth(), date.getDate() + days, date.getHours(), date.getMinutes(), date.getSeconds(), date.getMilliseconds()).getTime()
}

export const startOfWeek = (at: number, weekStartsOn: number = WEEK_STARTS_ON): number => {
  const day = startOfDay(at)
  const back = (new Date(day).getDay() - weekStartsOn + 7) % 7
  return addDays(day, -back)
}

export const isoDate = (at: number): string => {
  const [y, m, d] = dayParts(at)
  return `${String(y).padStart(4, "0")}-${String(m + 1).padStart(2, "0")}-${String(d).padStart(2, "0")}`
}

const DATE_ONLY = /^(\d{4})-(\d{2})-(\d{2})$/

export const dateOf = (iso: string): number | null => {
  const match = DATE_ONLY.exec(iso)
  if (match === null) return null
  const at = new Date(Number(match[1]), Number(match[2]) - 1, Number(match[3])).getTime()
  return Number.isNaN(at) ? null : at
}

export const instantOf = (value: unknown): number | null => {
  if (typeof value !== "string" || value === "") return null
  const date = dateOf(value)
  if (date !== null) return date
  const at = Date.parse(value)
  return Number.isNaN(at) ? null : at
}

export const rangeOf = (view: CalendarView, anchor: number): Span => {
  switch (view) {
    case "day": {
      const start = startOfDay(anchor)
      return { start, end: addDays(start, 1) }
    }
    case "week":
    case "resource": {
      const start = startOfWeek(anchor)
      return { start, end: addDays(start, 7) }
    }
    case "month": {
      const [y, m] = dayParts(anchor)
      const first = new Date(y, m, 1).getTime()
      const last = new Date(y, m + 1, 0).getTime()
      return { start: startOfWeek(first), end: addDays(startOfWeek(last), 7) }
    }
  }
}

export const stepAnchor = (view: CalendarView, anchor: number, by: number): number => {
  const [y, m, d] = dayParts(anchor)
  switch (view) {
    case "day":
      return new Date(y, m, d + by).getTime()
    case "week":
    case "resource":
      return new Date(y, m, d + 7 * by).getTime()
    case "month":
      return new Date(y, m + by, 1).getTime()
  }
}

export const daysOf = (span: Span): readonly number[] => {
  const days: number[] = []
  for (let at = startOfDay(span.start); at < span.end; at = addDays(at, 1)) days.push(at)
  return days
}

export const weeksOf = (span: Span): readonly (readonly number[])[] => {
  const days = daysOf(span)
  const weeks: number[][] = []
  for (let index = 0; index < days.length; index += 7) weeks.push(days.slice(index, index + 7))
  return weeks
}

const GREGORY = { calendar: "gregory" } as const

export const titleOf = (view: CalendarView, anchor: number, locale = "en"): string => {
  const range = rangeOf(view, anchor)
  if (view === "day") return new Date(range.start).toLocaleDateString(locale, { ...GREGORY, weekday: "long", day: "numeric", month: "long", year: "numeric" })
  if (view === "month") return new Date(anchor).toLocaleDateString(locale, { ...GREGORY, month: "long", year: "numeric" })
  const last = new Date(range.end - 1)
  return `${new Date(range.start).toLocaleDateString(locale, { ...GREGORY, day: "numeric", month: "short" })} – ${last.toLocaleDateString(locale, { ...GREGORY, day: "numeric", month: "short", year: "numeric" })}`
}

export const clockText = (at: number, zone: string | null, locale = "en"): string =>
  new Date(at).toLocaleTimeString(locale, { ...GREGORY, hour: "2-digit", minute: "2-digit", ...(zone === null ? {} : { timeZone: zone }) })

export const dayText = (at: number, locale = "en"): string => new Date(at).toLocaleDateString(locale, { ...GREGORY, weekday: "short", day: "numeric", month: "short" })

export const spanText = (start: number, end: number, zone: string | null, locale = "en"): string =>
  startOfDay(start) === startOfDay(end - 1)
    ? `${dayText(start, locale)}, ${clockText(start, zone, locale)} – ${clockText(end, zone, locale)}`
    : `${dayText(start, locale)} ${clockText(start, zone, locale)} – ${dayText(end, locale)} ${clockText(end, zone, locale)}`

export const knownZone = (zone: string): boolean => {
  try {
    new Intl.DateTimeFormat(undefined, { timeZone: zone })
    return true
  } catch {
    return false
  }
}

export const tooManyClauses = (filter: readonly Clause[]): number => Math.max(0, filter.length - MAX_USER_CLAUSES)

export const windowFilter = (span: Span, filter: readonly Clause[]): readonly Clause[] => [
  ...filter,
  { property: STARTS_AT, op: "lt", value: new Date(span.end).toISOString() },
  { property: ENDS_AT, op: "gt", value: new Date(span.start).toISOString() },
]

export const EventTone = Schema.Literals(["planned", "active", "settled", "done", "stopped", "plain"])
export type EventTone = typeof EventTone.Type

export const CalendarEvent = Schema.Struct({
  id: Schema.String,
  title: Schema.String,
  start: Schema.Number,
  end: Schema.Number,
  zone: Schema.NullOr(Schema.String),
  state: Schema.NullOr(Schema.String),
  stateWords: Schema.NullOr(Schema.String),
  tone: EventTone,
  href: Schema.String,
})
export type CalendarEvent = typeof CalendarEvent.Type

export interface LifecycleShape {
  readonly property: string
  readonly initial: readonly string[]
  readonly endings?: readonly { readonly state: string; readonly outcome?: string | null }[] | null
}

export const toneOf = (lifecycle: LifecycleShape | undefined, state: string | null): EventTone => {
  if (lifecycle === undefined || state === null) return "plain"
  const ending = (lifecycle.endings ?? []).find((entry) => entry.state === state)
  if (ending !== undefined) return ending.outcome === "resting" ? "settled" : ending.outcome === "completed" ? "done" : "stopped"
  return lifecycle.initial.includes(state) ? "planned" : "active"
}

export const TONE_WORDS: Readonly<Record<EventTone, string>> = {
  planned: "Not started",
  active: "In progress",
  settled: "Settled",
  done: "Finished",
  stopped: "Stopped",
  plain: "Scheduled",
}

export interface RecordShape {
  readonly id: string
  readonly values: Readonly<Record<string, unknown>> | null
  readonly withheld?: boolean | undefined
}

export const recordTitle = (record: RecordShape): string => {
  for (const property of ["label", "display_name", "name", "title"]) {
    const value = record.values?.[property]
    if (typeof value === "string" && value !== "") return value
  }
  return record.id
}

export const recordHref = (objectType: string, id: string): string =>
  `/sources/${encodeURIComponent(objectType)}/${id.split("/").map(encodeURIComponent).join("/")}`

export const eventsOf = (
  objectType: string,
  records: readonly RecordShape[],
  options: { readonly lifecycle?: LifecycleShape | undefined; readonly stateWords?: (state: string) => string },
): readonly CalendarEvent[] =>
  records.flatMap((record): CalendarEvent[] => {
    if (record.withheld === true || record.values === null) return []
    const start = instantOf(record.values[STARTS_AT])
    const end = instantOf(record.values[ENDS_AT])
    if (start === null || end === null || end <= start) return []
    const zoneValue = record.values[TIMEZONE]
    const zone = typeof zoneValue === "string" && zoneValue !== "" && knownZone(zoneValue) ? zoneValue : null
    const stateValue = options.lifecycle === undefined ? undefined : record.values[options.lifecycle.property]
    const state = typeof stateValue === "string" && stateValue !== "" ? stateValue : null
    const words = state === null ? null : (options.stateWords?.(state) ?? state.replaceAll("_", " "))
    return [{ id: record.id, title: recordTitle(record), start, end, zone, state, stateWords: words, tone: toneOf(options.lifecycle, state), href: recordHref(objectType, record.id) }]
  })

export const overlaps = (event: Span, span: Span): boolean => event.start < span.end && event.end > span.start

export const isAllDay = (event: Span): boolean => event.end - event.start >= 24 * HOUR

export interface DayPlacement {
  readonly event: CalendarEvent
  readonly top: number
  readonly height: number
  readonly column: number
  readonly columns: number
  readonly clippedStart: boolean
  readonly clippedEnd: boolean
}

export const placeInDay = (events: readonly CalendarEvent[], day: number): readonly DayPlacement[] => {
  const span = { start: day, end: addDays(day, 1) }
  const minutes = (span.end - span.start) / MINUTE
  const inDay = events
    .filter((event) => !isAllDay(event) && overlaps(event, span))
    .map((event) => ({ event, from: Math.max(event.start, span.start), to: Math.min(event.end, span.end) }))
    .sort((a, b) => a.from - b.from || b.to - a.to || a.event.id.localeCompare(b.event.id))
  const placed: DayPlacement[] = []
  let cluster: { readonly event: CalendarEvent; readonly from: number; readonly to: number; readonly column: number }[] = []
  let clusterEnd = -Infinity
  const flush = () => {
    const columns = Math.max(1, ...cluster.map(({ column }) => column + 1))
    for (const { event, from, to, column } of cluster) {
      placed.push({
        event,
        top: ((from - span.start) / MINUTE / minutes) * 100,
        height: Math.max(((to - from) / MINUTE / minutes) * 100, (15 / minutes) * 100),
        column,
        columns,
        clippedStart: event.start < span.start,
        clippedEnd: event.end > span.end,
      })
    }
    cluster = []
  }
  for (const entry of inDay) {
    if (entry.from >= clusterEnd && cluster.length > 0) flush()
    const taken = new Set(cluster.filter(({ to }) => to > entry.from).map(({ column }) => column))
    let column = 0
    while (taken.has(column)) column += 1
    cluster.push({ ...entry, column })
    clusterEnd = cluster.length === 1 ? entry.to : Math.max(clusterEnd, entry.to)
  }
  if (cluster.length > 0) flush()
  return placed
}

export const eventsOnDay = (events: readonly CalendarEvent[], day: number): readonly CalendarEvent[] =>
  events.filter((event) => overlaps(event, { start: day, end: addDays(day, 1) })).toSorted((a, b) => a.start - b.start || a.id.localeCompare(b.id))

export const LaneTarget = Schema.TaggedUnion({
  Target: { id: Schema.String },
  Reading: {},
  Unavailable: {},
  Unlinked: {},
})
export type LaneTarget = typeof LaneTarget.Type

export const Lane = Schema.Struct({
  key: Schema.String,
  label: Schema.String,
  kind: Schema.Literals(["target", "reading", "unavailable", "unlinked", "all"]),
})
export type Lane = typeof Lane.Type

export interface LanePlacement {
  readonly event: CalendarEvent
  readonly offset: number
  readonly width: number
  readonly row: number
  readonly overlapping: boolean
  readonly clippedStart: boolean
  readonly clippedEnd: boolean
}

export interface LaneRow {
  readonly lane: Lane
  readonly rows: number
  readonly placed: readonly LanePlacement[]
  readonly overlapping: number
}

const SPECIAL: Readonly<Record<Exclude<Lane["kind"], "target" | "all">, string>> = { reading: "\u0000reading", unavailable: "\u0000unavailable", unlinked: "\u0000unlinked" }

export const laneOf = (target: LaneTarget | undefined, linkWords: string): Lane => {
  if (target === undefined || target._tag === "Reading") return { key: SPECIAL.reading, label: "Reading links…", kind: "reading" }
  if (target._tag === "Unavailable") return { key: SPECIAL.unavailable, label: "Link unavailable", kind: "unavailable" }
  if (target._tag === "Unlinked") return { key: SPECIAL.unlinked, label: `No ${linkWords}`, kind: "unlinked" }
  return { key: target.id, label: target.id, kind: "target" }
}

export const lanesOf = (events: readonly CalendarEvent[], laneFor: (event: CalendarEvent) => Lane, span: Span): readonly LaneRow[] => {
  const groups = new Map<string, { lane: Lane; events: CalendarEvent[] }>()
  for (const event of events) {
    if (!overlaps(event, span)) continue
    const lane = laneFor(event)
    const group = groups.get(lane.key) ?? { lane, events: [] }
    group.events.push(event)
    groups.set(lane.key, group)
  }
  const total = span.end - span.start
  return [...groups.values()]
    .sort((a, b) => Number(a.lane.kind !== "target" && a.lane.kind !== "all") - Number(b.lane.kind !== "target" && b.lane.kind !== "all") || a.lane.label.localeCompare(b.lane.label))
    .map(({ lane, events: laneEvents }) => {
      const ordered = laneEvents.toSorted((a, b) => a.start - b.start || a.end - b.end || a.id.localeCompare(b.id))
      const rowEnds: number[] = []
      const rows = ordered.map((event) => {
        let row = rowEnds.findIndex((end) => end <= event.start)
        if (row < 0) {
          row = rowEnds.length
          rowEnds.push(event.end)
        } else rowEnds[row] = event.end
        return { event, row }
      })
      const shared = lane.kind === "target"
      const placed = rows.map(({ event, row }): LanePlacement => {
        const from = Math.max(event.start, span.start)
        const to = Math.min(event.end, span.end)
        return {
          event,
          row,
          offset: ((from - span.start) / total) * 100,
          width: Math.max(((to - from) / total) * 100, 0.5),
          overlapping: shared && rows.some((other) => other.event !== event && overlaps(other.event, event)),
          clippedStart: event.start < span.start,
          clippedEnd: event.end > span.end,
        }
      })
      return { lane, rows: Math.max(1, rowEnds.length), placed, overlapping: placed.filter(({ overlapping }) => overlapping).length }
    })
}

export const snap = (at: number, minutes: number, origin = 0): number => origin + Math.round((at - origin) / (minutes * MINUTE)) * minutes * MINUTE

export const SNAP_MINUTES: Readonly<Record<CalendarView, number>> = { month: 24 * 60, week: 15, day: 15, resource: 30 }

export interface Proposal {
  readonly start: number
  readonly end: number
  readonly lane: string | null
}

export const nudge = (
  view: CalendarView,
  proposal: Proposal,
  key: { readonly key: string; readonly shift: boolean },
  lanes: readonly string[],
): Proposal | null => {
  const step = SNAP_MINUTES[view] * MINUTE
  const current: Proposal = { start: proposal.start, end: proposal.end, lane: proposal.lane }
  const shift = (by: number): Proposal => ({ ...current, start: current.start + by, end: current.end + by })
  const resize = (by: number): Proposal | null => (current.end + by - current.start < step ? null : { ...current, end: current.end + by })
  const moveDays = (by: number): Proposal => ({ ...current, start: addDays(current.start, by), end: addDays(current.end, by) })
  const lane = (by: number): Proposal | null => {
    const at = current.lane === null ? -1 : lanes.indexOf(current.lane)
    const next = lanes[at + by]
    return at < 0 || next === undefined ? null : { ...current, lane: next }
  }
  switch (view) {
    case "month":
      return key.key === "ArrowLeft" ? moveDays(-1) : key.key === "ArrowRight" ? moveDays(1) : key.key === "ArrowUp" ? moveDays(-7) : key.key === "ArrowDown" ? moveDays(7) : null
    case "week":
    case "day":
      if (key.key === "ArrowUp") return key.shift ? resize(-step) : shift(-step)
      if (key.key === "ArrowDown") return key.shift ? resize(step) : shift(step)
      if (key.key === "ArrowLeft") return moveDays(-1)
      if (key.key === "ArrowRight") return moveDays(1)
      return null
    case "resource":
      if (key.key === "ArrowLeft") return key.shift ? resize(-step) : shift(-step)
      if (key.key === "ArrowRight") return key.shift ? resize(step) : shift(step)
      if (key.key === "ArrowUp") return lane(-1)
      if (key.key === "ArrowDown") return lane(1)
      return null
  }
}

export const RescheduleAction = Schema.Struct({
  actionId: Schema.String,
  title: Schema.String,
  idField: Schema.String,
  laneFields: Schema.Array(Schema.Struct({ field: Schema.String, objectKind: Schema.String })),
  timezone: Schema.Boolean,
})
export type RescheduleAction = typeof RescheduleAction.Type

const Summary = Schema.Struct({
  actionId: Schema.String,
  title: Schema.String,
  objectKind: Schema.String,
  objectIdField: Schema.String,
  effect: Schema.String,
  inputSchema: Schema.Struct({
    properties: Schema.optionalKey(Schema.Record(Schema.String, Schema.Unknown)),
    required: Schema.optionalKey(Schema.Array(Schema.String)),
  }),
  inputLinks: Schema.optionalKey(Schema.NullOr(Schema.Array(Schema.Struct({ field: Schema.String, objectKind: Schema.String })))),
})

export const rescheduleActionOf = (items: readonly unknown[], objectType: string): RescheduleAction | null => {
  const found = items.flatMap((item): RescheduleAction[] => {
    const decoded = Schema.decodeUnknownOption(Summary)(item)
    if (decoded._tag === "None") return []
    const summary = decoded.value
    if (summary.objectKind !== objectType || summary.effect !== "upsert_input_object") return []
    const properties = Object.keys(summary.inputSchema.properties ?? {})
    const needed = new Set([summary.objectIdField, STARTS_AT, ENDS_AT])
    if (![...needed].every((field) => properties.includes(field))) return []
    if (!(summary.inputSchema.required ?? []).every((field) => needed.has(field))) return []
    return [{
      actionId: summary.actionId,
      title: summary.title,
      idField: summary.objectIdField,
      laneFields: (summary.inputLinks ?? []).filter(({ field }) => properties.includes(field) && !needed.has(field)),
      timezone: properties.includes(TIMEZONE),
    }]
  })
  return found.toSorted((a, b) => Number(!a.actionId.endsWith("reschedule")) - Number(!b.actionId.endsWith("reschedule")) || a.actionId.localeCompare(b.actionId))[0] ?? null
}

export interface MoveInput {
  readonly idField: string
  readonly id: string
  readonly start: number
  readonly end: number
  readonly laneField: string | null
  readonly lane: string | null
  readonly zone: string | null
}

export const moveInput = (move: MoveInput): Readonly<Record<string, string>> => ({
  [move.idField]: move.id,
  [STARTS_AT]: new Date(move.start).toISOString(),
  [ENDS_AT]: new Date(move.end).toISOString(),
  ...(move.laneField === null || move.lane === null ? {} : { [move.laneField]: move.lane }),
  ...(move.zone === null ? {} : { [TIMEZONE]: move.zone }),
})
