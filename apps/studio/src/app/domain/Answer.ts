import { Schema } from "effect"

import { DAY_MS, day, groupDigits, isoInstant, percent, period, plural, spaced, words } from "./Format.ts"

export const Freshness = Schema.Literals(["fresh", "exact", "stale", "incomplete"])
export type Freshness = typeof Freshness.Type

export const FRESHNESS: Readonly<Record<Freshness, { readonly label: string; readonly meaning: string; readonly current: boolean }>> = {
  exact: { label: "Up to date", meaning: "Every source is complete and current.", current: true },
  fresh: { label: "Up to date", meaning: "Every source is complete, within the allowed delay.", current: true },
  stale: { label: "Out of date", meaning: "Sources are complete but older than allowed.", current: false },
  incomplete: { label: "Incomplete", meaning: "Some inputs are missing or were left out.", current: false },
}

const Exact = Schema.String
const Count = Schema.NumberFromString

export const Refusal = Schema.Struct({
  code: Schema.String,
  message: Schema.String,
  category: Schema.optionalKey(Schema.String),
  explanation: Schema.optionalKey(Schema.String),
})
export type Refusal = typeof Refusal.Type

export const Finding = Schema.Struct({ code: Schema.String, message: Schema.String, pointer: Schema.NullOr(Schema.String) })
export type Finding = typeof Finding.Type

export const PathRef = Schema.Struct({ property: Schema.String, links: Schema.optionalKey(Schema.Array(Schema.String)) })
export const GroupBy = Schema.Struct({ path: PathRef, grain: Schema.optionalKey(Schema.String) })
export type GroupBy = typeof GroupBy.Type
export const Filter = Schema.Struct({ path: PathRef, operator: Schema.String, value: Schema.Unknown })
export type Filter = typeof Filter.Type
export const Window = Schema.Struct({ start: Schema.String, end: Schema.String })
export type Window = typeof Window.Type

export const Question = Schema.Struct({
  irVersion: Schema.String,
  name: Schema.String,
  objectSet: Schema.NullOr(Schema.String),
  aggregate: Schema.Array(Schema.Struct({ metric: Schema.String })),
  groupBy: Schema.optionalKey(Schema.Array(GroupBy)),
  filter: Schema.optionalKey(Schema.Array(Filter)),
  window: Window,
  calendar: Schema.String,
  freshness: Schema.Unknown,
})
export type Question = typeof Question.Type

export const MetricDeclaration = Schema.Struct({
  name: Schema.String,
  type: Schema.String,
  type_params: Schema.Struct({
    expr: Schema.optionalKey(Schema.NullOr(Schema.String)),
    numerator: Schema.optionalKey(Schema.NullOr(Schema.String)),
    denominator: Schema.optionalKey(Schema.NullOr(Schema.String)),
    metric_aggregation_params: Schema.optionalKey(Schema.NullOr(Schema.Struct({ agg: Schema.optionalKey(Schema.String) }))),
  }),
})
export type MetricDeclaration = typeof MetricDeclaration.Type

export const PropertyDeclaration = Schema.Struct({
  id: Schema.String,
  type: Schema.optionalKey(Schema.Struct({ kind: Schema.optionalKey(Schema.String), unit: Schema.optionalKey(Schema.NullOr(Schema.Struct({ code: Schema.String }))) })),
})

export const ObjectTypeDeclaration = Schema.Struct({ name: Schema.String, properties: Schema.optionalKey(Schema.Array(PropertyDeclaration)) })
export type ObjectTypeDeclaration = typeof ObjectTypeDeclaration.Type

export const Declarations = Schema.Struct({ metrics: Schema.Array(MetricDeclaration), objectType: Schema.NullOr(ObjectTypeDeclaration) })
export type Declarations = typeof Declarations.Type

export const NO_DECLARATIONS: Declarations = { metrics: [], objectType: null }

export const AnswerMember = Schema.Struct({ version: Count, amounts: Schema.NullOr(Schema.Array(Schema.NullOr(Exact))) })

export const AnswerRow = Schema.Struct({
  bucket: Schema.Unknown,
  value: Schema.NullOr(Exact),
  totals: Schema.Array(Schema.NullOr(Exact)),
  suppressed: Schema.optionalKey(Schema.Boolean),
  members: Schema.Record(Schema.String, AnswerMember),
})

export const Answer = Schema.Struct({
  freshness: Freshness,
  rows: Schema.Record(Schema.String, AnswerRow),
  watermarks: Schema.optionalKey(Schema.Record(Schema.String, Schema.Record(Schema.String, Schema.Struct({ complete: Schema.Boolean })))),
  lineageRef: Schema.String,
  nowMs: Count,
  knownAsOf: Count,
  engine: Schema.optionalKey(Schema.String),
})
export type Answer = typeof Answer.Type

export const HistoricalAnswer = Schema.Struct({ knowledgeTimeMs: Count, result: Answer })
export type HistoricalAnswer = typeof HistoricalAnswer.Type

export const Contribution = Schema.Struct({
  fact: Schema.Struct({ objectType: Schema.String, key: Schema.String, version: Count }),
  amounts: Schema.NullOr(Schema.Array(Schema.NullOr(Exact))),
  receiptHash: Schema.NullOr(Schema.String),
  commitSeq: Count,
  restricted: Schema.Boolean,
  source: Schema.optionalKey(
    Schema.Struct({
      status: Schema.String,
      provenance: Schema.optionalKey(Schema.NullOr(Schema.Struct({ sourceRecordRef: Schema.optionalKey(Schema.NullOr(Schema.Struct({ system: Schema.String, record: Schema.String }))) }))),
    }),
  ),
})
export type Contribution = typeof Contribution.Type

export const Trace = Schema.Struct({ bucket: Schema.String, contributions: Schema.Array(Contribution) })
export type Trace = typeof Trace.Type

export const Evaluation = Schema.TaggedUnion({
  Answered: { answer: Answer },
  NotAQuestion: { findings: Schema.Array(Finding) },
  Refused: { refusal: Refusal },
  TooLarge: { code: Schema.String, message: Schema.String },
  BadRequest: { message: Schema.String },
  Unanswered: { status: Schema.Number },
})
export type Evaluation = typeof Evaluation.Type

export const TraceRead = Schema.TaggedUnion({
  Traced: { trace: Trace },
  Moved: {},
  Refused: { refusal: Refusal },
  Unanswered: { status: Schema.Number },
})
export type TraceRead = typeof TraceRead.Type

export const MOVED_CODES: ReadonlySet<string> = new Set(["core.projection.answer_moved", "core.projection.lineage_incomplete"])

const BOUNDS: Readonly<Record<string, string>> = {
  "core.compute.bound_exceeded": "it would read more records than the cell allows",
  "question.bucket_bound_exceeded": "it would answer with more buckets than the cell allows",
  "request.too_large": "the question is larger than the cell accepts",
}

export const notRunWords = (evaluation: Evaluation): string => {
  switch (evaluation._tag) {
    case "Answered":
      return ""
    case "NotAQuestion":
      return "The cell refused this question."
    case "Refused":
      return evaluation.refusal.message
    case "TooLarge":
      return `Too large to run: ${evaluation.message === "" ? BOUNDS[evaluation.code] ?? "over the cell's bounds" : evaluation.message}.`
    case "BadRequest":
      return `Not run: the cell refused the request${evaluation.message === "" ? "" : ` (${evaluation.message})`}.`
    case "Unanswered":
      return evaluation.status === 404 || evaluation.status === 0 ? "Not run: the evaluate route isn't connected yet." : evaluation.status === 401 ? "Not run: sign in again." : `Not run: the cell did not answer (${evaluation.status}).`
  }
}

const PLAIN: Readonly<Record<string, string>> = {
  "metric.validation.invalid_currency": "This metric's currency setup isn't valid, so its amounts can't be combined safely.",
  "metric.validation.mixed_currency": "These amounts are in more than one currency. Break the answer out by currency, or pick one currency, to add them up.",
  "metric.validation.mixed_unit": "These quantities are in more than one unit. Break the answer out by unit, or pick one unit, to add them up.",
  "metric.validation.undeclared_additivity": "Nobody has said whether this number can be added up, so it isn't summed. Declare it as a total or a balance in its definition.",
  "metric.validation.ratio_aggregation": "A ratio can't be averaged. Add up its top and bottom separately, then divide.",
  "metric.validation.invalid_time": "This number has no single date to place it in time, so it can't be shown by week or month.",
  "metric.validation.unknown_metric": "This question asks for a number the workspace doesn't define (it may have been renamed or removed).",
  "question.validation.non_additive_rollup": "This number can't be added up across groups, so there's no overall total.",
  "question.validation.semi_additive_time": "This is a balance: it isn't summed across time, and instead reduces each period using its declared rule.",
  "question.validation.invalid_window": "The time range is empty or backwards. Pick a start before the end.",
  "authz.denied": "Your role doesn't have permission for this.",
  "scope.denied": "This request doesn't belong to the active workspace.",
  "route.not_found": "This feature isn't available on this workspace yet.",
}

export const plainRefusal = (refusal: Refusal): { readonly plain: string; readonly reason: string | undefined } => {
  const plain = PLAIN[refusal.code]
  const explanation = refusal.explanation === undefined || refusal.explanation === "" ? undefined : refusal.explanation
  const reason = explanation ?? (plain !== undefined && refusal.message !== "" && refusal.message !== plain && refusal.message !== refusal.code ? refusal.message : undefined)
  return { plain: plain ?? refusal.message, reason }
}

const ENGINES: Readonly<Record<string, string>> = {
  datafusion: "Computed by DataFusion",
  duckdb: "Computed by DuckDB",
  cell: "Computed by the cell's exact engine",
  ivm: "Read from the cell's maintained totals",
}

export const engineWords = (answer: Answer): string | undefined => (answer.engine === undefined ? undefined : ENGINES[answer.engine] ?? `Computed by ${answer.engine}`)

const OPERATOR: Readonly<Record<string, string>> = { eq: "is", ne: "is not", lt: "below", le: "at most", gt: "above", ge: "at least" }

export const valueWords = (value: unknown): string => (value === null || value === undefined ? "empty" : typeof value === "string" ? value : JSON.stringify(value))

export const questionHeadline = (question: Question): string => {
  const metric = question.aggregate.map(({ metric }) => words(metric)).join(", ")
  const grain = question.groupBy?.[0]?.grain
  return grain === undefined ? metric : `${metric} by ${grain}`
}

export const questionScope = (question: Question): string =>
  [
    `${words(question.objectSet ?? "record")} records`,
    ...(question.filter ?? []).filter(({ value }) => value !== null).map(({ path, operator, value }) => `${words(path.property)} ${OPERATOR[operator] ?? operator} ${valueWords(value)}`),
  ].join(" · ")

export const questionPeriod = (question: Question): string => period(question.window)

export const bucketLabel = (bucket: unknown, question: Question): string => {
  if (bucket === null) return "All"
  const grain = question.groupBy?.[0]?.grain
  if (grain !== undefined && typeof bucket === "string") return `${words(grain)} of ${day(bucket.length === 10 ? `${bucket}T00:00:00Z` : bucket)}`
  return typeof bucket === "string" ? bucket : JSON.stringify(bucket)
}

export const shortLabel = (label: string): string => label.replace(/^\w+ of /, "")

export const operandUnits = (question: Question, declarations: Declarations): readonly (string | undefined)[] => {
  const named = (name: string | null | undefined) => declarations.metrics.find((metric) => metric.name === name)
  const selected = named(question.aggregate[0]?.metric)
  if (selected === undefined) return []
  const operands = selected.type === "ratio" ? [named(selected.type_params.numerator), named(selected.type_params.denominator)] : [selected]
  return operands.map((operand) => {
    const agg = operand?.type_params.metric_aggregation_params?.agg
    if (agg === "count" || agg === "count_distinct") return undefined
    const property = declarations.objectType?.properties?.find(({ id }) => id === operand?.type_params.expr)
    return property?.type?.unit?.code
  })
}

const measured = (amount: string, unit: string | undefined): string => (unit === undefined ? amount : `${amount} ${unit}`)

export const SUPPRESSED = "Suppressed: fewer than 3 records"

export interface BucketMember {
  readonly id: string
  readonly version: number
  readonly amounts: readonly (string | null)[] | null
}

export interface Bucket {
  readonly key: string
  readonly bucket: unknown
  readonly label: string
  readonly value: string
  readonly suppressed: boolean
  readonly totals: readonly string[]
  readonly members: readonly BucketMember[]
}

export const buckets = (question: Question, declarations: Declarations, answer: Answer): readonly Bucket[] => {
  const units = operandUnits(question, declarations)
  const operand = (text: string | null, index: number) => measured(text ?? "unavailable", units[index])
  return Object.entries(answer.rows).map(([key, row]) => {
    const suppressed = row.suppressed === true
    return {
      key,
      bucket: row.bucket,
      label: bucketLabel(row.bucket, question),
      value: suppressed ? SUPPRESSED : row.value ?? "unavailable",
      suppressed,
      totals: suppressed ? [] : row.totals.map(operand),
      members: Object.entries(row.members).map(([id, member]) => ({
        id,
        version: member.version,
        amounts: member.amounts === null ? null : member.amounts.map((amount, index) => (amount === null ? null : operand(amount, index))),
      })),
    }
  })
}

export const fraction = (totals: readonly (string | null)[] | null): string => (totals === null ? "Values withheld" : totals.map((total) => total ?? "left out").join(" / "))

export const contribution = (amounts: readonly (string | null)[] | null): string => (amounts === null ? "Withheld" : fraction(amounts))

export const shown = (bucket: Pick<Bucket, "value" | "totals">): string => (bucket.totals.length > 1 ? percent(bucket.value) : bucket.value)

export const figure = (bucket: Pick<Bucket, "value" | "totals" | "suppressed">, unit?: string | null): string =>
  bucket.suppressed || bucket.totals.length > 1 ? shown(bucket) : `${groupDigits(bucket.value)}${unit === undefined || unit === null || unit === "" ? "" : ` ${unit}`}`

export const exactly = (bucket: Pick<Bucket, "value" | "totals" | "suppressed">): string =>
  bucket.suppressed || bucket.totals.length < 2 ? "" : `${bucket.totals.map(groupDigits).join(" / ")} = ${groupDigits(bucket.value)}`

const GRAIN_DAYS: Readonly<Record<string, number>> = { day: 1, week: 7 }

const startOf = (bucket: unknown): number => (typeof bucket === "string" ? Date.parse(bucket.length === 10 ? `${bucket}T00:00:00Z` : bucket) : Number.NaN)

export const openPeriod = (bucket: Pick<Bucket, "bucket">, grain: string | undefined, nowMs: number): boolean => {
  const days = grain === undefined ? undefined : GRAIN_DAYS[grain]
  const start = startOf(bucket.bucket)
  return days !== undefined && !Number.isNaN(start) && start + days * DAY_MS > nowMs
}

const lower = (label: string): string => label.charAt(0).toLowerCase() + label.slice(1)

export interface Headline {
  readonly bucket: Bucket | undefined
  readonly label: string
  readonly sentence: string
}

export const headlineOf = (title: string, question: Pick<Question, "groupBy">, rows: readonly Bucket[], nowMs: number, unit?: string | null): Headline => {
  const by = question.groupBy?.[0]
  const latest = rows.at(-1)
  if (latest === undefined) return { bucket: undefined, label: "", sentence: `${title}: the cell answered with no buckets.` }
  if (by !== undefined && by.grain === undefined) return { bucket: undefined, label: "", sentence: `${title} by ${spaced(by.path.property)}, in ${plural(rows.length, "group")}.` }
  const label = openPeriod(latest, by?.grain, nowMs) ? `${latest.label}, so far` : latest.label
  const value = latest.suppressed ? lower(latest.value) : `${figure(latest, unit)}, from ${plural(latest.members.length, "record")}`
  const head = by === undefined ? `${title} is ${value}.` : `${title} for the ${lower(label)} is ${value}.`
  const before = rows.at(-2)
  if (by === undefined || before === undefined) return { bucket: latest, label, sentence: head }
  return { bucket: latest, label, sentence: `${head} The ${lower(before.label)}: ${before.suppressed ? lower(before.value) : figure(before, unit)}.` }
}

export interface UnitGroup {
  readonly key: string
  readonly values: Readonly<Record<string, unknown>>
  readonly unit: string | null
  readonly bucket: Bucket
}

export const unitGroups = (sources: readonly string[], rows: readonly Bucket[]): readonly UnitGroup[] =>
  rows
    .map((bucket, order) => {
      const parts: readonly unknown[] = sources.length === 1 ? [bucket.bucket] : Array.isArray(bucket.bucket) ? bucket.bucket : []
      const values = Object.fromEntries(sources.map((source, index) => [source, parts[index] ?? null]))
      const named = parts.find((part): part is string => typeof part === "string" && part !== "")
      return { group: { key: bucket.key, values, unit: named ?? null, bucket }, order }
    })
    .toSorted((a, b) => b.group.bucket.members.length - a.group.bucket.members.length || a.order - b.order)
    .map(({ group }) => group)

export const groupQuestion = (asked: Question, sources: readonly string[], group: UnitGroup): Question => ({
  ...asked,
  filter: [
    ...(asked.filter ?? []).filter(({ path }) => !sources.includes(path.property)),
    ...sources.map((property) => ({ path: { property }, operator: "eq", value: group.values[property] ?? null })),
  ],
})

export interface CatalogProperty {
  readonly id: string
  readonly kind: string | undefined
}

export interface Drill {
  readonly label: string
  readonly property: string
  readonly question: Question
}

const BREAKS: ReadonlySet<string> = new Set(["text", "enum", "boolean"])

export const breakOuts = (question: Question, bucket: Pick<Bucket, "bucket">, properties: readonly CatalogProperty[]): readonly Drill[] => {
  const by = question.groupBy?.[0]
  const fixed = new Set([...(question.filter ?? []).map(({ path }) => path.property), ...(by === undefined ? [] : [by.path.property])])
  let window = question.window
  let filter: readonly Filter[] = question.filter ?? []
  if (by !== undefined && by.grain !== undefined) {
    const days = GRAIN_DAYS[by.grain]
    const start = startOf(bucket.bucket)
    if (days === undefined || Number.isNaN(start)) return []
    window = { start: isoInstant(Math.max(start, Date.parse(question.window.start))), end: isoInstant(Math.min(start + days * DAY_MS, Date.parse(question.window.end))) }
  } else if (by !== undefined) {
    filter = [...filter, { path: { property: by.path.property }, operator: "eq", value: bucket.bucket }]
  }
  return properties
    .filter(({ id, kind }) => !fixed.has(id) && kind !== undefined && BREAKS.has(kind))
    .map(({ id }) => ({ label: `Break out by ${spaced(id)}`, property: id, question: { ...question, name: "studio.drill", groupBy: [{ path: { property: id } }], filter, window } }))
}

export interface ChartPoint {
  readonly label: string
  readonly position: number | null
  readonly shown: string
  readonly exact: string
}

export interface ChartFrame {
  readonly points: readonly ChartPoint[]
  readonly scale: readonly [number, number]
  readonly unit: "%" | ""
}

export const chartEmpty = (rows: readonly Pick<Bucket, "suppressed">[]): string => {
  if (rows.length === 0) return "No records yet: the cell has nothing loaded for this window, so it returned no answers."
  if (rows.every(({ suppressed }) => suppressed)) return "Every period in this window is suppressed, because too few records stand behind it. There is nothing to plot; the table lists each period."
  return "No period in this window has a value to plot."
}

export const chartFrame = (rows: readonly Pick<Bucket, "label" | "value" | "totals" | "suppressed">[]): ChartFrame | undefined => {
  const answered = rows.filter(({ suppressed }) => !suppressed)
  const ratio = answered.length > 0 && answered.every(({ totals }) => totals.length > 1)
  const points = rows
    .map(({ label, value, suppressed }): ChartPoint => (suppressed ? { label, position: null, shown: value, exact: value } : { label, position: Number(value) * (ratio ? 100 : 1), shown: ratio ? percent(value) : groupDigits(value), exact: value }))
    .filter(({ position }) => position === null || Number.isFinite(position))
  const positions = points.flatMap(({ position }) => (position === null ? [] : [position]))
  if (positions.length === 0) return undefined
  const pad = ratio ? 1 : 0
  return { points, scale: [Math.floor(Math.min(...positions)) - pad, Math.ceil(Math.max(...positions)) + pad], unit: ratio ? "%" : "" }
}

export interface PieSlice {
  readonly label: string
  readonly value: number
  readonly exact: string
  readonly share: string
}

export const pieSlices = (rows: readonly Pick<Bucket, "label" | "value" | "suppressed">[]): readonly PieSlice[] | string => {
  if (rows.length === 0) return "No records yet: the cell has nothing loaded for this window, so it returned no answers."
  if (rows.some(({ suppressed }) => suppressed)) return "A part is suppressed, so the whole is not known; the table lists each part."
  const values = rows.map(({ value }) => Number(value))
  if (values.some((value) => !Number.isFinite(value) || value < 0)) return "A part is negative or has no value, so it is not a share of a whole; the table lists each part."
  const total = values.reduce((sum, value) => sum + value, 0)
  if (total <= 0) return "The parts sum to zero, so there are no shares to draw."
  return rows.map(({ label, value: exact }, index) => {
    const value = values[index] ?? 0
    return { label, value, exact, share: `${((value / total) * 100).toFixed(1)}%` }
  })
}

export interface Restated {
  readonly key: string
  readonly label: string
  readonly published: Bucket | undefined
  readonly corrected: Bucket | undefined
  readonly asOf: Bucket | undefined
  readonly records: readonly { readonly id: string; readonly published: BucketMember | undefined; readonly corrected: BucketMember | undefined }[]
}

export const sameAnswer = (left: Bucket, right: Bucket): boolean => left.value === right.value && left.totals.join("\0") === right.totals.join("\0")

export const restated = (published: readonly Bucket[], corrected: readonly Bucket[], asOf: readonly Bucket[]): readonly Restated[] =>
  [...new Set([...published, ...corrected].map(({ key }) => key))].flatMap((key) => {
    const before = published.find((bucket) => bucket.key === key)
    const after = corrected.find((bucket) => bucket.key === key)
    const ids = [...new Set([...(before?.members ?? []), ...(after?.members ?? [])].map(({ id }) => id))]
    const records = ids.flatMap((id) => {
      const was = before?.members.find((member) => member.id === id)
      const is = after?.members.find((member) => member.id === id)
      return was !== undefined && was.version === is?.version ? [] : [{ id, published: was, corrected: is }]
    })
    if (before !== undefined && after !== undefined && sameAnswer(before, after) && records.length === 0) return []
    return [{ key, label: (after ?? before)?.label ?? key, published: before, corrected: after, asOf: asOf.find((bucket) => bucket.key === key), records }]
  })

export const knownAfter = (answer: Answer): string => `${plural(answer.knownAsOf, "committed change")}`

export const watermarkWords = (answer: Answer, systemName: (system: string) => string): readonly string[] =>
  Object.entries(answer.watermarks ?? {}).flatMap(([source, partitions]) => Object.values(partitions).map(({ complete }) => `${systemName(source)} ${complete ? "complete" : "incomplete"}`))
