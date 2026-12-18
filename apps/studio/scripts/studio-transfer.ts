import type { AppDesign } from "../exact/blueprint.ts"
import { checkBlueprint, makeDesign, safeName, type Person } from "./studio-project.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import { adapters } from "../exact/operations.ts"
import { recordPage } from "../exact/records.ts"
import { modules } from "./work-admission.ts"

const VERSION = 1
const MAX_BYTES = 128_000
const MAX_NODES = 12_000
const MAX_DEPTH = 32
const forbidden = new Set(["__proto__", "prototype", "constructor"])

type PortableApp = Omit<AppDesign, "id" | "title" | "space" | "sampleCsv" | "scenario" | "examples" | "surfaces" | "feed">
type Envelope = { format: "norn-studio-app"; version: 1; app: PortableApp }

function object(value: unknown, path: string, allowed: readonly string[], required: readonly string[] = []) {
  if (!value || typeof value !== "object" || Array.isArray(value) || Object.getPrototypeOf(value) !== Object.prototype)
    throw Error(`${path} must be a plain object.`)
  const keys = Object.keys(value)
  if (keys.some(key => forbidden.has(key) || !allowed.includes(key)) || required.some(key => !Object.hasOwn(value,key)))
    throw Error(`${path} contains an unsupported or missing property.`)
  return value as Record<string, unknown>
}

function list(value: unknown, path: string, max: number) {
  if (!Array.isArray(value) || value.length > max) throw Error(`${path} must be a list of at most ${max} items.`)
  return value as unknown[]
}

function validateInputTree(root: unknown) {
  let count = 0
  const visit = (value: unknown, depth: number) => {
    if (++count > MAX_NODES || depth > MAX_DEPTH) throw Error("The app file is too complex.")
    if (typeof value === "string" && new TextEncoder().encode(value).length > MAX_BYTES)
      throw Error("A value in the app file is too large.")
    if (Array.isArray(value)) for (const item of value) visit(item,depth+1)
    else if (value && typeof value === "object") {
      if (Object.getPrototypeOf(value) !== Object.prototype) throw Error("The app file must contain plain data only.")
      for (const [key,item] of Object.entries(value)) {
        if (forbidden.has(key)) throw Error("The app file contains an unsupported property.")
        visit(item,depth+1)
      }
    }
  }
  visit(root,0)
}

function validatePortable(app: unknown): PortableApp {
  const row = object(app,"app",["kind","accent","size","titleField","summaryField","history","icon","blocks","views","vocabulary","model","pipeline","destinations"],
    ["kind","accent","size","model","pipeline","destinations"])
  if (row.kind !== "records" && row.kind !== "receivables" && row.kind !== "cash-count") throw Error("Choose a supported app template.")
  if (row.kind !== "records" && ["titleField","summaryField","history","blocks","views","vocabulary"].some(key => Object.hasOwn(row,key)))
    throw Error("This app template does not support record app page settings.")
  const model = object(row.model,"model",["fields","roles","rules","initial","steps"],["fields","roles","rules","initial","steps"])
  if (row.kind !== "records" && (model.initial !== "" || list(model.fields,"model.fields",0).length ||
      list(model.roles,"model.roles",0).length || list(model.steps,"model.steps",0).length))
    throw Error("The template defines its own fields, duties and steps.")
  if ((row.kind === "cash-count") !== (row.pipeline === null) && row.kind !== "records") throw Error("Use the import settings of the supplied template.")
  for (const key of ["summaryField","titleField"]) if (row[key] !== undefined && typeof row[key] !== "string")
    throw Error("Choose a record field by key.")
  list(model.fields,"model.fields",32).forEach((value,index) => object(value,`model.fields[${index}]`,["key","label","kind","required"],["key","label","kind","required"]))
  list(model.roles,"model.roles",16).forEach((value,index) => object(value,`model.roles[${index}]`,["key","label","create","edit"],["key","label","create","edit"]))
  list(model.rules,"model.rules",64).forEach((value,index) => {
    const rule=object(value,`model.rules[${index}]`,["kind","combine","conditions","when","key","label","on","field","operator","value"],["key","label","on","field","operator","value"])
    for (const name of ["conditions","when"]) if (rule[name] !== undefined)
      list(rule[name],`model.rules[${index}].${name}`,8).forEach((item,ci) => object(item,`model.rules[${index}].${name}[${ci}]`,["field","operator","value"],["field","operator","value"]))
  })
  list(model.steps,"model.steps",32).forEach((value,index) => {
    const step=object(value,`model.steps[${index}]`,["when","task","key","label","from","to","role","independent","after"],["key","label","from","to","role","independent","after"])
    if (step.when !== undefined) list(step.when,`model.steps[${index}].when`,8).forEach((item,ci) => object(item,`model.steps[${index}].when[${ci}]`,["field","operator","value"],["field","operator","value"]))
  })
  const allowedDestinations=row.kind === "records"
    ? new Set(["create","edit",...list(model.steps,"model.steps",32).flatMap(step => {
      const item=step as Record<string,unknown>
      return typeof item.key === "string" ? [item.key] : []
    })])
    : new Set(adapters.find(adapter=>adapter.id===row.kind)!.actions)
  const destinations=object(row.destinations,"destinations",[...allowedDestinations])
  for (const [key,value] of Object.entries(destinations)) {
    if (!allowedDestinations.has(key) || (value !== "record" && value !== "queue")) throw Error("Choose valid workflow destinations.")
  }
  if (row.pipeline !== null) {
    const pipeline=object(row.pipeline,"pipeline",["steps","name","keyColumn","fields"],["name","keyColumn","fields"])
    list(pipeline.fields,"pipeline.fields",64).forEach((value,index) => object(value,`pipeline.fields[${index}]`,["column","field","transform"],["column","field","transform"]))
    if (pipeline.steps !== undefined) list(pipeline.steps,"pipeline.steps",32).forEach((value,index) => {
      const step=object(value,`pipeline.steps[${index}]`,["when","key","label","field","operation","value","replacement"],["key","label","field","operation","value","replacement"])
      if (step.when !== undefined) list(step.when,`pipeline.steps[${index}].when`,6).forEach((item,ci) => object(item,`pipeline.steps[${index}].when[${ci}]`,["field","operator","value"],["field","operator","value"]))
    })
  }
  if (row.blocks !== undefined) list(row.blocks,"blocks",24).forEach((value,index) => object(value,`blocks[${index}]`,["key","kind","label","field","stage","text"],["key","kind","label","field","stage","text"]))
  if (row.views !== undefined) list(row.views,"views",12).forEach((value,index) => {
    const view=object(value,`views[${index}]`,["key","label","stage","combine","conditions"],["key","label","stage","combine","conditions"])
    list(view.conditions,`views[${index}].conditions`,8).forEach((item,ci) => object(item,`views[${index}].conditions[${ci}]`,["field","operator","value"],["field","operator","value"]))
  })
  if (row.vocabulary !== undefined) list(row.vocabulary,"vocabulary",64).forEach((value,index) => object(value,`vocabulary[${index}]`,["key","en","fr","es","ar"],["key","en","fr","es","ar"]))
  return structuredClone(row) as PortableApp
}

function portable(app: AppDesign): PortableApp {
  const destinations=app.kind === "records"
    ? Object.fromEntries(Object.entries(app.destinations).map(([key,value]) => {
      const prefix=modelNamespace(app.id)+"."
      if (!key.startsWith(prefix)) throw Error("A saved destination does not belong to this app.")
      return [key.slice(prefix.length),value]
    }))
    : app.destinations
  return structuredClone({
    kind:app.kind, accent:app.accent, size:app.size, ...(app.titleField === undefined ? {} : {titleField:app.titleField}),
    ...(app.summaryField === undefined ? {} : {summaryField:app.summaryField}), ...(app.history === undefined ? {} : {history:app.history}),
    ...(app.icon === undefined ? {} : {icon:app.icon}), ...(app.blocks === undefined ? {} : {blocks:app.blocks}),
    ...(app.views === undefined ? {} : {views:app.views}), ...(app.vocabulary === undefined ? {} : {vocabulary:app.vocabulary}),
    model:app.model, pipeline:app.pipeline, destinations,
  }) as PortableApp
}

export function exportStudioApp(app: AppDesign): string {
  const candidate=portable(app)
  validatePortable(candidate)
  const canonical=(value:unknown):unknown => Array.isArray(value) ? value.map(canonical) : value && typeof value === "object"
    ? Object.fromEntries(Object.entries(value).sort(([a],[b]) => a.localeCompare(b,"en")).map(([key,item]) => [key,canonical(item)])) : value
  const output=JSON.stringify(canonical({format:"norn-studio-app",version:VERSION,app:candidate} satisfies Envelope),null,2)+"\n"
  if (new TextEncoder().encode(output).length > MAX_BYTES) throw Error("The app file must be 128 KB or smaller.")
  return output
}

export function importStudioApp(source: string, identity: { id: string; title: string; space: string; existingIds: readonly string[] }, people: Person[] = []): AppDesign {
  if (typeof source !== "string" || new TextEncoder().encode(source).length > MAX_BYTES) throw Error("Choose an app file under 128 KB.")
  let input: unknown
  try { input=JSON.parse(source) } catch { throw Error("The app file is not valid JSON.") }
  validateInputTree(input)
  const envelope=object(input,"file",["format","version","app"],["format","version","app"])
  if (envelope.format !== "norn-studio-app" || envelope.version !== VERSION) throw Error("This app file version is not supported.")
  const id=safeName(identity.id,"app address",24)
  const title=safeName(identity.title,"title")
  const space=safeName(identity.space,"space name",32)
  if (!/^[a-z][a-z0-9-]{0,23}$/.test(id) || id.endsWith("-") || id.includes("--")) throw Error("Choose a new app address using lowercase letters, digits and hyphens.")
  if (!Array.isArray(identity.existingIds) || identity.existingIds.some(existing => typeof existing !== "string")) throw Error("Check existing app addresses.")
  const template=validatePortable(envelope.app)
  if (identity.existingIds.includes(id)) throw Error("Choose an app address that is not already in use.")
  if (template.kind !== "records" && id !== template.kind) throw Error("This definition belongs to a different installed template.")
  const destinations=template.kind === "records"
    ? Object.fromEntries(Object.entries(template.destinations).map(([key,value]) => [modelNamespace(id)+"."+key,value]))
    : template.destinations
  const app: AppDesign={...makeDesign(template.kind,title,space,id),...template,id,title,space,destinations}
  checkBlueprint({apps:[app],assignments:[],groups:[]},people,true)
  const destinationsAllowed = template.kind === "records"
    ? recordPage(app,"0".repeat(64)).bindings.filter(b => b.scope === "record").map(b => b.action)
    : adapters.find(a => a.id === template.kind)!.actions.filter(action => {
      const schema = modules[template.kind]!
      return ![...schema.imports,...schema.setup].includes(action.split(".")[1]!)
    })
  if (Object.keys(app.destinations).some(key => !destinationsAllowed.includes(key)))
    throw Error("Set destinations only for actions on the selected record.")
  return app
}
