import { Schema } from "effect"

import type { Catalog, Concept } from "../../lib/catalog.ts"
import { LIMITS, type Clause, type Predicate, type SortKey } from "./Records.ts"

export const TIME_INTERVAL = "core.TimeInterval"
export const STARTS_AT = "starts_at"
export const ENDS_AT = "ends_at"
export const TIMELINE_MAX_USER_CLAUSES = LIMITS.clauses - 2

export const Zoom = Schema.Literals(["day", "week", "month"])
export type Zoom = typeof Zoom.Type
export const ZOOMS: readonly Zoom[] = ["day", "week", "month"]
export const ZOOM_WORDS: Readonly<Record<Zoom, string>> = { day: "Day", week: "Week", month: "Month" }

export interface Span {
  readonly start: number
  readonly end: number
}

export const descendsFrom = (catalog: Catalog, name: string, ancestor: string): boolean => {
  const seen = new Set<string>()
  const pending = [...(catalog.byName.get(name)?.parents ?? [])]
  for (let next = pending.pop(); next !== undefined; next = pending.pop()) {
    if (next === ancestor) return true
    if (seen.has(next)) continue
    seen.add(next)
    pending.push(...(catalog.byName.get(next)?.parents ?? []))
  }
  return false
}

export const offersTimeline = (catalog: Catalog, concept: Concept): boolean => concept.definition === "object type" && descendsFrom(catalog, concept.name, TIME_INTERVAL)

export const windowOf = (zoom: Zoom, anchor: Date): Span => {
  const y = anchor.getFullYear()
  const m = anchor.getMonth()
  const d = anchor.getDate()
  if (zoom === "day") return { start: new Date(y, m, d).getTime(), end: new Date(y, m, d + 1).getTime() }
  if (zoom === "week") {
    const monday = d - ((anchor.getDay() + 6) % 7)
    return { start: new Date(y, m, monday).getTime(), end: new Date(y, m, monday + 7).getTime() }
  }
  return { start: new Date(y, m, 1).getTime(), end: new Date(y, m + 1, 1).getTime() }
}

export const stepAnchor = (zoom: Zoom, anchor: Date, by: number): Date => {
  const y = anchor.getFullYear()
  const m = anchor.getMonth()
  const d = anchor.getDate()
  if (zoom === "day") return new Date(y, m, d + by)
  if (zoom === "week") return new Date(y, m, d + 7 * by)
  return new Date(y, m + by, 1)
}

export interface Tick {
  readonly at: number
  readonly label: string
}

export const ticksOf = (zoom: Zoom, window: Span): readonly Tick[] => {
  const ticks: Tick[] = []
  if (zoom === "day") {
    for (let at = window.start; at < window.end; at += 3 * 3_600_000) {
      ticks.push({ at, label: new Date(at).toLocaleTimeString(undefined, { calendar: "gregory", hour: "numeric" }) })
    }
    return ticks
  }
  const start = new Date(window.start)
  for (let i = 0; ; i += 1) {
    const at = new Date(start.getFullYear(), start.getMonth(), start.getDate() + i).getTime()
    if (at >= window.end) break
    const label = zoom === "week"
      ? new Date(at).toLocaleDateString(undefined, { calendar: "gregory", weekday: "short", day: "numeric" })
      : new Date(at).toLocaleDateString(undefined, { calendar: "gregory", day: "numeric" })
    if (zoom === "week" || i % 5 === 0) ticks.push({ at, label })
  }
  return ticks
}

export type WindowQuery =
  | { readonly kind: "ok"; readonly filter: Predicate; readonly sort: readonly SortKey[] }
  | { readonly kind: "too_many"; readonly overflow: number }

export const windowQuery = (window: Span, filter: Predicate | null): WindowQuery => {
  const actual = filter?.all.length ?? 0
  if (actual > TIMELINE_MAX_USER_CLAUSES) return { kind: "too_many", overflow: actual - TIMELINE_MAX_USER_CLAUSES }
  const clauses: readonly Clause[] = [
    { property: STARTS_AT, op: "lt", value: new Date(window.end).toISOString() },
    { property: ENDS_AT, op: "gt", value: new Date(window.start).toISOString() },
  ]
  return { kind: "ok", filter: { all: [...(filter?.all ?? []), ...clauses] }, sort: [{ property: STARTS_AT, direction: "asc" }] }
}

const DATE_ONLY = /^(\d{4})-(\d{2})-(\d{2})$/

export const instantOf = (value: unknown): number | null => {
  if (typeof value !== "string" || value === "") return null
  const date = DATE_ONLY.exec(value)
  if (date !== null) return new Date(Number(date[1]), Number(date[2]) - 1, Number(date[3])).getTime()
  const at = Date.parse(value)
  return Number.isNaN(at) ? null : at
}

export interface Placed<T> {
  readonly item: T
  readonly start: number
  readonly end: number
  readonly row: number
}

export const stack = <T>(spans: readonly { readonly item: T; readonly start: number; readonly end: number }[]): { readonly placed: readonly Placed<T>[]; readonly rows: number } => {
  const order = [...spans].sort((a, b) => a.start - b.start || a.end - b.end)
  const rowEnds: number[] = []
  const placed = order.map((span) => {
    const free = rowEnds.findIndex((end) => end <= span.start)
    const row = free < 0 ? rowEnds.length : free
    rowEnds[row] = span.end
    return { ...span, row }
  })
  return { placed, rows: rowEnds.length }
}

export const geometry = (span: Span, window: Span): { readonly offset: number; readonly width: number } => {
  const total = window.end - window.start
  const start = Math.max(span.start, window.start)
  const end = Math.min(span.end, window.end)
  return { offset: ((start - window.start) / total) * 100, width: Math.max(0, ((end - start) / total) * 100) }
}

export const windowTitle = (zoom: Zoom, window: Span): string => {
  const start = new Date(window.start)
  if (zoom === "day") return start.toLocaleDateString(undefined, { calendar: "gregory", weekday: "long", day: "numeric", month: "long", year: "numeric" })
  if (zoom === "month") return start.toLocaleDateString(undefined, { calendar: "gregory", month: "long", year: "numeric" })
  const last = new Date(window.end - 1)
  return `${start.toLocaleDateString(undefined, { calendar: "gregory", day: "numeric", month: "short" })} – ${last.toLocaleDateString(undefined, { calendar: "gregory", day: "numeric", month: "short", year: "numeric" })}`
}

export const timeText = (at: number): string => new Date(at).toLocaleString(undefined, { calendar: "gregory", dateStyle: "medium", timeStyle: "short" })
