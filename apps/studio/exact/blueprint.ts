import type { AppMark } from "./navigation.ts"
import type { AppDesign, CompanyObject } from "./studio-schema.ts"

export type {
  AppField, AppRole, Comparison, AppTerm, RecordView, AppRule, AppStep, RecordModel,
  FieldMap, DataStep, DataPipeline, PageBlock, DecisionCase, ScenarioAction,
  RecordFeed, LegacyAppDesign, AppDesign, Assignment, Group, Blueprint,
  AppProjection, CompanyObject, CompanyDuty, LegacyBlueprint, SharedPage,
} from "./studio-schema.ts"

const templateMarks:Partial<Record<string,AppMark>> = {receivables:"collections","cash-count":"treasury"}

export function appMark(app:Pick<AppDesign,"mark"|"kind">):AppMark {
  return app.mark ?? templateMarks[app.kind] ?? "app"
}

export const spaceKey = (name:string) => name.trim().toLowerCase().replaceAll(/[^\p{L}\p{N}]+/gu,"-")

export function tileOf(page:{space:string;place?:string | undefined;app?:string | undefined},company:{spaces:readonly {id:string}[];apps:readonly {id:string;space:string}[]}) {
  const joined=company.apps.find(app => app.id === page.app)
  if (joined) return {id:joined.id,space:joined.space}
  const first=company.spaces[0]?.id ?? "work", space=company.spaces.find(item => item.id === page.place)?.id ?? first
  return {id:"desk-" + (space === first ? "" : space + "-") + spaceKey(page.space),space}
}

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

export const modelNamespace = (object: Pick<CompanyObject,"source">) => object.source

export function modelRole(object: Pick<CompanyObject,"bindings">, key: string) {
  const id = Object.hasOwn(object.bindings,key) && object.bindings[key]
  if (!id) throw Error("Choose a company role for " + key + ".")
  return id
}
