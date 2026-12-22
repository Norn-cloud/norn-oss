import { typeIdentity } from "./identity.ts"
import type { AppDesign, CompanyObject } from "./studio-schema.ts"

export type {
  AppField, AppRole, Comparison, AppTerm, RecordView, AppRule, AppStep, RecordModel,
  FieldMap, DataStep, DataPipeline, PageBlock, DecisionCase, ScenarioAction,
  RecordFeed, LegacyAppDesign, AppDesign, Assignment, Group, Blueprint,
  AppProjection, CompanyObject, CompanyDuty, LegacyBlueprint, SharedPage,
} from "./studio-schema.ts"

const mainTypes: Partial<Record<CompanyObject["kind"], string>> = { receivables: "receivables.Receivable", "cash-count": "treasury.CashCount" }
type Shown = Pick<AppDesign,"kind"> & Partial<Pick<AppDesign,"source"|"name"|"icon"|"identity">>

export const objectType = (object: Pick<CompanyObject,"source"|"kind">) => mainTypes[object.kind] ?? modelNamespace(object) + ".Record"

export function objectIcon(app: Shown) {
  return typeIdentity({ type: objectType({ kind: app.kind, source: app.source ?? "" }), label: app.name ?? "", identity: app.identity }).icon
}

export const appIcon = (app: Shown) => app.icon || objectIcon(app)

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

export const modelNamespace = (object: Pick<CompanyObject,"source">) => object.source

export function modelRole(object: Pick<CompanyObject,"bindings">, key: string) {
  const id = Object.hasOwn(object.bindings,key) && object.bindings[key]
  if (!id) throw Error("Choose a company role for " + key + ".")
  return id
}
