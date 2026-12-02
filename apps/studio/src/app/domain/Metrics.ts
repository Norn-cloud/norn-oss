import { Schema } from "effect"

import { Scope } from "./Account.ts"
import { Freshness, type Question } from "./Answer.ts"
import { DAY_MS, isoInstant, sentence, spaced, words } from "./Format.ts"

export const Additivity = Schema.Union([
  Schema.Struct({ kind: Schema.Literal("additive") }),
  Schema.Struct({ kind: Schema.Literal("semi_additive"), over: Schema.Literal("time"), aggregate: Schema.Literals(["first", "last", "min", "max"]) }),
  Schema.Struct({ kind: Schema.Literal("non_additive") }),
])
export type Additivity = typeof Additivity.Type

export const MetricSummary = Schema.Struct({
  name: Schema.String,
  label: Schema.String,
  display: Schema.optionalKey(Schema.NullOr(Schema.String)),
  kind: Schema.String,
  objectType: Schema.NullOr(Schema.String),
  expression: Schema.NullOr(Schema.String),
  timeProperty: Schema.NullOr(Schema.String),
  timeLinks: Schema.optionalKey(Schema.Array(Schema.String)),
  numerator: Schema.NullOr(Schema.String),
  unitPartition: Schema.optionalKey(Schema.Array(Schema.String)),
  additivity: Schema.optionalKey(Additivity),
})
export type MetricSummary = typeof MetricSummary.Type
export type TypedMetric = MetricSummary & { readonly objectType: string }

export const MetricList = Schema.Struct({ metrics: Schema.Array(MetricSummary) })
export type MetricList = typeof MetricList.Type

export const isTyped = (metric: MetricSummary): metric is TypedMetric => metric.objectType !== null

export const AnswerDocument = Schema.Struct({
  freshness: Freshness,
  rows: Schema.Record(Schema.String, Schema.Struct({ value: Schema.optionalKey(Schema.NullOr(Schema.String)) })),
})

export const KeyNumber = Schema.TaggedUnion({
  Answered: { value: Schema.NullOr(Schema.String), freshness: Freshness },
  Refused: { reason: Schema.String },
})
export type KeyNumber = typeof KeyNumber.Type

export const KeyNumberArgs = Schema.Struct({ scope: Scope, metric: Schema.String, objectType: Schema.String })
export type KeyNumberArgs = typeof KeyNumberArgs.Type

export const KEY_NUMBERS = 4

export const totalable = (metric: MetricSummary): metric is TypedMetric =>
  metric.objectType !== null && metric.timeProperty !== null && (metric.unitPartition ?? []).length === 0 && metric.numerator === null && metric.additivity?.kind !== "non_additive"

export const additivityOf = (metric: Pick<MetricSummary, "additivity" | "label">): Additivity | undefined => {
  if (metric.additivity !== undefined) return metric.additivity
  if (metric.label.startsWith("sum(") && !metric.label.includes(" / ")) return { kind: "additive" }
  if (/, as of [^;]+; last value/.test(metric.label)) return { kind: "semi_additive", over: "time", aggregate: "last" }
  return undefined
}

const REDUCTION: Readonly<Record<"first" | "last" | "min" | "max", (grain: string) => string>> = {
  first: (grain) => `start of ${grain}`,
  last: (grain) => `end of ${grain}`,
  min: (grain) => `lowest in the ${grain}`,
  max: (grain) => `highest in the ${grain}`,
}

export const plainMetricLabel = (label: string): string => {
  const text = label.trim()
  const declaredRatio = /^sum\(([^)]+)\)\s*\/\s*sum\(([^)]+)\);\s*sum\(([^)]+)\)(?:;\s*conservation\s*\[[^\]]*\])?$/i.exec(text)
  if (declaredRatio !== null) {
    const [, num = "", den = "", prop = ""] = declaredRatio
    return `${sentence(spaced(prop))} (${spaced(num)} ÷ ${spaced(den)})`
  }
  const conservedRatio = /^sum\(([^)]+)\)\s*\/\s*sum\(([^)]+)\)(?:;\s*(?:law|conservation)\b.*)?$/i.exec(text)
  if (conservedRatio !== null) {
    const [, num = "", den = ""] = conservedRatio
    return `${sentence(spaced(num))} ÷ ${spaced(den)}`
  }
  const simpleSum = /^sum\(([^)]+)\)(?:;\s*conservation\s*\[[^\]]*\])?$/i.exec(text)
  if (simpleSum !== null) return `Total ${spaced(simpleSum[1] ?? "")}`
  const snapshot = /^([a-z0-9_]+),\s*as of\s+([a-z0-9_]+);\s*last value per\s+([^\s]+)\s+at each period's end$/i.exec(text)
  if (snapshot !== null) {
    const [, prop = "", time = "", type = ""] = snapshot
    return `${sentence(spaced(prop))} at period end (as of ${spaced(time)}, per ${words(type)})`
  }
  return label
}

export const metricHeading = (metric: Pick<MetricSummary, "additivity" | "label" | "display" | "expression" | "kind">, grain = "period"): string => {
  const property = spaced(metric.expression ?? "")
  if (metric.kind !== "simple" || property === "") {
    const display = (metric.display ?? "").trim()
    return display === "" ? plainMetricLabel(metric.label) : sentence(display)
  }
  const additivity = additivityOf(metric)
  if (additivity?.kind === "additive") return property === "total" ? "Total" : `Total ${property}`
  if (additivity?.kind === "semi_additive") return `${sentence(property)}, ${REDUCTION[additivity.aggregate](grain)}`
  return sentence(property)
}

export const timeLabel = (metric: Pick<MetricSummary, "timeProperty" | "timeLinks">): string =>
  metric.timeProperty === null ? "" : [...(metric.timeLinks ?? []).map((link) => `${spaced(link)}'s`), spaced(metric.timeProperty)].join(" ")

const Count = Schema.NumberFromString

export const PropertyProfile = Schema.Struct({
  property: Schema.String,
  kind: Schema.String,
  min: Schema.optionalKey(Schema.Unknown),
  max: Schema.optionalKey(Schema.Unknown),
})

export const ObjectProfile = Schema.Struct({
  objectType: Schema.String,
  rows: Count,
  withheldRows: Count,
  quarantinedRows: Count,
  properties: Schema.Array(PropertyProfile),
})
export type ObjectProfile = typeof ObjectProfile.Type

export const ProfileRead = Schema.TaggedUnion({
  Profiled: { profile: ObjectProfile, atMs: Schema.Number },
  Late: { atMs: Schema.Number },
})
export type ProfileRead = typeof ProfileRead.Type

export const PROFILE_BUDGET = "5 seconds"

export const hiddenWords = (profile: Pick<ObjectProfile, "withheldRows" | "quarantinedRows">): string =>
  [profile.withheldRows > 0 ? `${profile.withheldRows} withheld from you` : "", profile.quarantinedRows > 0 ? `${profile.quarantinedRows} held in quarantine` : ""].filter((part) => part !== "").join(", ")

export interface MetricWindow {
  readonly start: string
  readonly end: string
  readonly grain: "day" | "week"
}

const monday = (at: number): number => at - (((Math.floor(at / DAY_MS) + 3) % 7) * DAY_MS) - (at % DAY_MS)

const instantOf = (value: unknown): number | undefined => {
  if (typeof value === "number") return Number.isFinite(value) ? value : undefined
  if (typeof value !== "string") return undefined
  if (/^-?\d+(\.\d+)?$/.test(value)) return Number(value)
  const at = Date.parse(value.length === 10 ? `${value}T00:00:00Z` : value)
  return Number.isNaN(at) ? undefined : at
}

export const windowOf = (profile: ObjectProfile, property: string): MetricWindow | undefined => {
  const profiled = profile.properties.find((candidate) => candidate.property === property)
  const first = instantOf(profiled?.min)
  const last = instantOf(profiled?.max)
  if (first === undefined || last === undefined) return undefined
  return { start: isoInstant(monday(first)), end: isoInstant(monday(last) + 7 * DAY_MS), grain: "week" }
}

export const recentWindow = (nowMs: number): MetricWindow => {
  const end = monday(nowMs) + 7 * DAY_MS
  return { start: isoInstant(end - 52 * 7 * DAY_MS), end: isoInstant(end), grain: "week" }
}

export const Condition = Schema.Struct({ property: Schema.String, value: Schema.NullOr(Schema.String) })
export type Condition = typeof Condition.Type

export const metricQuestion = (metric: TypedMetric, window: MetricWindow, conditions: readonly Condition[]): Question => ({
  irVersion: "0.1",
  name: "studio.metric",
  objectSet: metric.objectType,
  aggregate: [{ metric: metric.name }],
  ...(metric.timeProperty === null
    ? {}
    : { groupBy: [{ path: (metric.timeLinks ?? []).length > 0 ? { links: metric.timeLinks ?? [], property: metric.timeProperty } : { property: metric.timeProperty }, grain: window.grain }] }),
  ...(conditions.length === 0 ? {} : { filter: conditions.map(({ property, value }) => ({ path: { property }, operator: "eq", value })) }),
  window: { start: window.start, end: window.end },
  freshness: { kind: "live", maxAgeMs: 60_000 },
  calendar: "iso_utc",
})

export const editConditions = {
  add: (conditions: readonly Condition[], property: string): readonly Condition[] => [...conditions, { property, value: "" }],
  set: (conditions: readonly Condition[], index: number, patch: Partial<Condition>): readonly Condition[] => conditions.map((condition, at) => (at === index ? { ...condition, ...patch } : condition)),
}
