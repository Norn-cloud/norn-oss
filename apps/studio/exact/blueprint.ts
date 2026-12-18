import type { WorkDestination, WorkPage } from "./work-pages.ts"

export type AppField = {
  key: string
  label: string
  kind: "text" | "int" | "bool" | "date"
  required: boolean
}

export type AppRole = {
  key: string
  label: string
  create: boolean
  edit: boolean
}

export type Comparison = { field: string; operator: AppRule["operator"]; value: string }

export type AppTerm = { key: string; en: string; fr: string; es: string; ar: string }

export type RecordView = { key: string; label: string; stage: string; combine: "all" | "any"; conditions: Comparison[] }

export type AppRule = {
  kind?: "condition" | "different_creator" | "different_updater" | "different_both"
  combine?: "all" | "any"
  conditions?: Comparison[]
  when?: Comparison[]
  key: string
  label: string
  on: string
  field: string
  operator: "eq" | "ne" | "gt" | "ge" | "lt" | "le" | "present"
  value: string
}

export type AppStep = {
  task?: boolean
  when?: Comparison[]
  key: string
  label: string
  from: string
  to: string
  role: string
  independent: boolean
  after: WorkDestination
}

export type RecordModel = {
  fields: AppField[]
  roles: AppRole[]
  rules: AppRule[]
  initial: string
  steps: AppStep[]
}

export type FieldMap = {
  column: string
  field: string
  transform: "copy" | "trim" | "upper" | "lower" | "constant"
}

export type DataStep = {
  key: string
  label: string
  field: string
  operation: "trim" | "upper" | "lower" | "replace" | "prefix" | "suffix" | "require" | "reject" | "copy"
  value: string
  replacement: string
  when?: Comparison[]
}

export type DataPipeline = {
  steps?: DataStep[]
  name: string
  keyColumn: string
  fields: FieldMap[]
}

export type PageBlock = {
  key: string
  kind: "instruction" | "field" | "total" | "count" | "list"
  label: string
  field: string
  stage: string
  text: string
}

export type DecisionCase = { key:string; label:string; steps:ScenarioAction[] }
export type ScenarioAction = { action: string; user: string; expect: string; values: Record<string,string> }

export type RecordFeed = {
  app: string
  view: string
  columns: { column: string; field: string }[]
  inbox?: boolean
}

export type SharedPage = {
  id: string
  title: string
  space: string
  accent: WorkPage["accent"]
  icon: string
  size: number
  role: string
  view: string
  titleField: string
  summaryField: string
  blocks: string[]
}

export type AppDesign = {
  surfaces?: SharedPage[]
  feed?: RecordFeed
  history?: boolean
  icon?: string
  blocks?: PageBlock[]
  views?: RecordView[]
  vocabulary?: AppTerm[]
  sampleCsv?: string
  scenario?: ScenarioAction[]
  examples?: DecisionCase[]
  id: string
  title: string
  space: string
  accent: WorkPage["accent"]
  size: number
  titleField?: string
  summaryField?: string
  kind: "receivables" | "cash-count" | "records"
  model: RecordModel
  pipeline: DataPipeline | null
  destinations: Record<string, WorkDestination>
}

export type Assignment = { app: string; user: string; role: string }
export type Group = { key: string; label: string; members: string[]; duties: { app: string; role: string }[] }
export type Blueprint = { apps: AppDesign[]; assignments: Assignment[]; groups?: Group[] }

export function appIcon(app:Pick<AppDesign,"icon"|"kind">) {
  return app.icon ?? (app.kind === "receivables" ? "timer" : app.kind === "cash-count" ? "chart" : "list")
}

export function amountInMinorUnits(value: string) {
  if (typeof value !== "string" || !/^(?:0|[1-9]\d{0,8})(?:\.\d{1,2})?$/.test(value)) return undefined
  const [whole, fraction = ""] = value.split(".")
  return Number(whole) * 100 + Number(fraction.padEnd(2,"0"))
}

export function maximumInMinorUnits(till: boolean) {
  return till ? 100_000_000 : 10_000_000_000
}

export function templateRefusal(app: AppDesign, code: string) {
  const namespace = app.kind === "receivables" ? "receivables" : app.kind === "cash-count" ? "treasury" : ""
  if (namespace) return app.model.rules.find(rule => code === namespace + ".limit_" + rule.key)?.label
}

export function recordTargets(app:AppDesign,record:string,previous = 0):Record<string,string> {
  return app.history ? {record,event:record + "-" + (previous + 1)} : {record}
}

export const modelNamespace = (id: string) => "app_" + id.replaceAll("-", "_")
export const modelRole = (id: string, key: string) => modelNamespace(id) + "_" + key
