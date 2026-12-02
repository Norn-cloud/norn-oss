import { Option, Schema } from "effect"

import { Declarations, NO_DECLARATIONS, Window, type Filter, type Finding, type Question } from "./Answer.ts"
import { sentence, spaced } from "./Format.ts"
import type { MetricWindow } from "./Metrics.ts"

export const CatalogProperty = Schema.Struct({ name: Schema.String, kind: Schema.String, unit: Schema.NullOr(Schema.String) })
export type CatalogProperty = typeof CatalogProperty.Type

export const CatalogMetric = Schema.Struct({ name: Schema.String, label: Schema.String, display: Schema.optionalKey(Schema.NullOr(Schema.String)), type: Schema.String })
export type CatalogMetric = typeof CatalogMetric.Type

export const QuestionCatalog = Schema.Struct({
  objectSet: Schema.NullOr(Schema.String),
  properties: Schema.Array(CatalogProperty),
  metrics: Schema.Array(CatalogMetric),
  grains: Schema.Array(Schema.String),
  operators: Schema.Array(Schema.String),
  example: Schema.Struct({ irVersion: Schema.String, calendar: Schema.String, freshness: Schema.Unknown }),
  declarations: Schema.Unknown,
})
export type QuestionCatalog = typeof QuestionCatalog.Type

export const declarationsOf = (catalog: QuestionCatalog): Declarations =>
  Option.getOrElse(Schema.decodeUnknownOption(Declarations)(catalog.declarations), () => NO_DECLARATIONS)

export const DraftCondition = Schema.Struct({ property: Schema.String, operator: Schema.String, value: Schema.String })
export type DraftCondition = typeof DraftCondition.Type

export const Draft = Schema.Struct({
  title: Schema.String,
  measures: Schema.Array(Schema.String),
  by: Schema.String,
  grain: Schema.String,
  filters: Schema.Array(DraftCondition),
  start: Schema.String,
  end: Schema.String,
})
export type Draft = typeof Draft.Type

export const OPERATOR_WORDS: Readonly<Record<string, string>> = { eq: "is", ne: "is not", lt: "is below", le: "is at most", gt: "is above", ge: "is at least" }

export const measureText = (metric: Pick<CatalogMetric, "label" | "display">): string => sentence(metric.display ?? metric.label)
export const fieldText = (name: string): string => sentence(spaced(name))

const slug = (title: string): string => title.trim().toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "") || "untitled"

const NUMERIC: ReadonlySet<string> = new Set(["decimal", "integer"])

export const buildQuestion = (draft: Draft, catalog: QuestionCatalog): Question => {
  const kind = (property: string) => catalog.properties.find(({ name }) => name === property)?.kind
  const valueOf = (property: string, text: string): string | number => (NUMERIC.has(kind(property) ?? "") && text.trim() !== "" && Number.isFinite(Number(text)) ? Number(text) : text)
  return {
    irVersion: catalog.example.irVersion,
    name: /^studio\.[a-z0-9_]+$/.test(draft.title) ? draft.title : `studio.${slug(draft.title)}`,
    objectSet: catalog.objectSet,
    aggregate: draft.measures.map((metric) => ({ metric })),
    groupBy: draft.by === "" ? [] : [kind(draft.by) === "timestamp" && draft.grain !== "" ? { path: { property: draft.by }, grain: draft.grain } : { path: { property: draft.by } }],
    filter: draft.filters.map(({ property, operator, value }) => ({ path: { property }, operator, value: valueOf(property, value) })),
    window: { start: `${draft.start}T00:00:00Z`, end: `${draft.end}T00:00:00Z` },
    calendar: catalog.example.calendar,
    freshness: catalog.example.freshness,
  }
}

const dayOf = (iso: string | undefined): string => (iso === undefined ? "" : iso.slice(0, 10))

export const draftOf = (question: Question, title?: string): Draft => {
  const by = question.groupBy?.[0]
  return {
    title: title ?? spaced(question.name.replace(/^studio\./, "")),
    measures: question.aggregate.map(({ metric }) => metric),
    by: by?.path.property ?? "",
    grain: by?.grain ?? "week",
    filters: (question.filter ?? []).map(({ path, operator, value }) => ({ property: path.property, operator, value: typeof value === "string" ? value : String(value) })),
    start: dayOf(question.window.start),
    end: dayOf(question.window.end),
  }
}

export const initialDraft = (catalog: QuestionCatalog, window: MetricWindow): Draft => {
  const first = catalog.metrics[0]
  return {
    title: "",
    measures: first === undefined ? [] : [first.name],
    by: catalog.properties.find(({ kind }) => kind === "timestamp")?.name ?? "",
    grain: catalog.grains.includes("week") ? "week" : catalog.grains[0] ?? "",
    filters: [],
    start: dayOf(window.start),
    end: dayOf(window.end),
  }
}

const canonical = (value: unknown): string =>
  JSON.stringify(value, (_key, inner: unknown) =>
    inner !== null && typeof inner === "object" && !Array.isArray(inner) ? Object.fromEntries(Object.entries(inner).toSorted(([a], [b]) => a.localeCompare(b))) : inner,
  )

const withoutName = ({ name: _name, ...rest }: Question) => rest

export const windowFitsDraft = (window: Window): boolean => [window.start, window.end].every((iso) => iso === `${iso.slice(0, 10)}T00:00:00Z`)

export const questionFitsDraft = (question: Question, catalog: QuestionCatalog): boolean =>
  windowFitsDraft(question.window) && canonical(withoutName(buildQuestion(draftOf(question), catalog))) === canonical(withoutName(question))

export const sameQuestion = (left: Question, right: Question): boolean => canonical(left) === canonical(right)

export const UNEDITABLE = "This question cannot be edited without changing it."

export const titleOf = (draft: Draft, catalog: QuestionCatalog): string => {
  const named = draft.title.trim()
  if (named !== "") return named
  const only = draft.measures.length === 1 ? catalog.metrics.find(({ name }) => name === draft.measures[0]) : undefined
  return only === undefined ? "Answer" : measureText(only)
}

export const fieldOf = (pointer: string | null): string | null => {
  const parts = (pointer ?? "").split("/").slice(1)
  const [section, index] = parts[0] === "questions" ? parts.slice(2) : parts[0] === "question" ? parts.slice(1) : parts
  if (section === "aggregate" || section === "metrics") return index === undefined ? "measures" : `measure.${index}`
  if (section === "groupBy" || section === "dimensions") return "by"
  if (section === "filter" || section === "filters") return index === undefined ? "filters" : `filter.${index}`
  if (section === "window") return "window"
  if (section === "name") return "title"
  return null
}

export interface Issue {
  readonly code: string
  readonly message: string
  readonly field: string | null
}

export const issuesOf = (findings: readonly Finding[], place: (pointer: string | null) => string | null): readonly Issue[] =>
  findings.map(({ code, message, pointer }) => ({ code, message, field: place(pointer) }))

export const VerdictFinding = Schema.Struct({ code: Schema.String, message: Schema.String, pointer: Schema.optionalKey(Schema.NullOr(Schema.String)) })

export const Words = Schema.Struct({ text: Schema.String, sha256: Schema.String })
export type Words = typeof Words.Type

export const QuestionVerdict = Schema.Struct({
  kind: Schema.Literal("question"),
  admitted: Schema.Boolean,
  findings: Schema.Array(VerdictFinding),
  restatement: Schema.optionalKey(Schema.NullOr(Words)),
  restatementError: Schema.optionalKey(Schema.String),
})
export type QuestionVerdict = typeof QuestionVerdict.Type

export const verdictFindings = (verdict: QuestionVerdict): readonly Finding[] => verdict.findings.map(({ code, message, pointer }) => ({ code, message, pointer: pointer ?? null }))

export const Choice = Schema.Struct({
  id: Schema.String,
  label: Schema.String,
  detail: Schema.String,
  recommended: Schema.Boolean,
  value: Schema.Record(Schema.String, Schema.Unknown),
})
export type Choice = typeof Choice.Type

export const Recommendations = Schema.Struct({
  basis: Schema.String,
  measures: Schema.Array(Choice),
  groupBy: Schema.Array(Choice),
  grains: Schema.Record(Schema.String, Schema.Array(Choice)),
  conditions: Schema.Array(Choice),
  filterable: Schema.Array(Schema.Struct({ name: Schema.String, kind: Schema.String, unit: Schema.NullOr(Schema.String), values: Schema.Array(Schema.String) })),
  windows: Schema.Array(Choice),
})
export type Recommendations = typeof Recommendations.Type

const ChoiceFilters = Schema.Array(Schema.Struct({ path: Schema.Struct({ property: Schema.String }), operator: Schema.String, value: Schema.Unknown }))
const ChoiceWindow = Schema.Struct({ start: Schema.optionalKey(Schema.String), end: Schema.optionalKey(Schema.String) })

export const conditionsOf = (choice: Choice): readonly DraftCondition[] =>
  Option.getOrElse(Schema.decodeUnknownOption(ChoiceFilters)(choice.value["filter"] ?? []), (): readonly Filter[] => []).map(({ path, operator, value }) => ({
    property: path.property,
    operator,
    value: typeof value === "string" ? value : String(value),
  }))

export const choiceWindow = (choice: Choice | undefined): { readonly start: string; readonly end: string } | undefined => {
  if (choice === undefined) return undefined
  const window = Schema.decodeUnknownOption(ChoiceWindow)(choice.value["window"])
  return window._tag === "None" ? undefined : { start: dayOf(window.value.start), end: dayOf(window.value.end) }
}

const pick = (choices: readonly Choice[]): Choice | undefined => choices.find(({ recommended }) => recommended) ?? choices[0]

export const recommendedGrain = (tree: Recommendations, by: string): string => pick(tree.grains[by] ?? [])?.id ?? ""

export const recommendedDraft = (tree: Recommendations): Draft => {
  const measure = pick(tree.measures)
  const by = pick(tree.groupBy)?.id ?? ""
  const condition = pick(tree.conditions)
  const window = choiceWindow(pick(tree.windows))
  return {
    title: measure?.label ?? "Question",
    measures: measure === undefined ? [] : [measure.id],
    by,
    grain: recommendedGrain(tree, by),
    filters: condition === undefined ? [] : conditionsOf(condition),
    start: window?.start ?? "",
    end: window?.end ?? "",
  }
}

const sameConditions = (left: readonly DraftCondition[], right: readonly DraftCondition[]): boolean =>
  left.length === right.length && left.every((condition, index) => condition.property === right[index]?.property && condition.operator === right[index]?.operator && condition.value === right[index]?.value)

export interface TreeSelection {
  readonly measure: string | undefined
  readonly by: string
  readonly grain: string
  readonly condition: string
  readonly window: string
}

export const selection = (tree: Recommendations, draft: Draft, customCondition: boolean): TreeSelection => ({
  measure: draft.measures[0],
  by: draft.by,
  grain: draft.grain,
  condition: customCondition ? "custom" : tree.conditions.find((choice) => sameConditions(conditionsOf(choice), draft.filters))?.id ?? (draft.filters.length > 0 ? "custom" : "every"),
  window: tree.windows.find((choice) => {
    const window = choiceWindow(choice)
    return window !== undefined && window.start === draft.start && window.end === draft.end
  })?.id ?? "custom",
})
