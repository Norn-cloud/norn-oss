import { FormRefusal } from "./studio-form-errors.ts"
import type { AppDesign } from "../exact/blueprint.ts"
import { checkBlueprint, makeDesign, safeName, type Person } from "./studio-project.ts"
import { bindNewObject, projectOf, separateDestinations } from "./studio-ontology.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import { adapters } from "../exact/operations.ts"
import { recordPage } from "../exact/records.ts"
import { workModule } from "./work-sources.ts"
import { decodePortableApp, decodePortableEnvelope, type PortableApp, type PortableEnvelope } from "../exact/studio-schema.ts"

const VERSION = 1
const MAX_BYTES = 128_000
const MAX_NODES = 12_000
const MAX_DEPTH = 32
const forbidden = new Set(["__proto__", "prototype", "constructor"])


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
  let row:PortableApp
  try { row=decodePortableApp(app) }
  catch { throw Error("The app file contains fields with the wrong shape, missing values, or unsupported properties.") }
  if (row.kind !== "records" && ["titleField","summaryField","history","blocks","views","vocabulary"].some(key => Object.hasOwn(row,key)))
    throw Error("This app template does not support record app page settings.")
  const model = row.model
  if (row.kind !== "records" && (model.initial !== "" || list(model.fields,"model.fields",0).length ||
      list(model.roles,"model.roles",0).length || list(model.steps,"model.steps",0).length))
    throw Error("Keep the pack’s fields, permissions and steps. Bind company roles in Studio.")
  if ((row.kind === "cash-count") !== (row.pipeline === null) && row.kind !== "records") throw Error("Use the import settings of the supplied template.")
  const allowedDestinations=row.kind === "records"
    ? new Set(["create","edit",...model.steps.map(step => step.key)])
    : new Set(adapters.find(adapter=>adapter.id===row.kind)!.actions)
  for (const key of Object.keys(row.destinations)) if (!allowedDestinations.has(key)) throw Error("Choose valid workflow destinations.")
  return structuredClone(row)
}

function portable(app: AppDesign): PortableApp {
  const destinations=app.kind === "records"
    ? Object.fromEntries(Object.entries(app.destinations).map(([key,value]) => {
      const prefix=modelNamespace(app)+"."
      if (!key.startsWith(prefix)) throw Error("A saved destination does not belong to this app.")
      return [key.slice(prefix.length),value]
    }))
    : app.destinations
  return structuredClone({
    kind:app.kind, accent:app.accent, size:app.size, ...(app.identity === undefined ? {} : {identity:app.identity}), ...(app.titleField === undefined ? {} : {titleField:app.titleField}),
    ...(app.summaryField === undefined ? {} : {summaryField:app.summaryField}), ...(app.history === undefined ? {} : {history:app.history}),
    ...(app.icon === undefined ? {} : {icon:app.icon}), ...(app.blocks === undefined ? {} : {blocks:app.blocks}),
    ...(app.views === undefined ? {} : {views:app.views}), ...(app.vocabulary === undefined ? {} : {vocabulary:app.vocabulary}),
    model:{...app.model,steps:app.model.steps.map(step=>({...step,after:destinations[step.key] ?? "record"}))},
    pipeline:app.pipeline, destinations,
  })
}

export function exportStudioApp(app: AppDesign): string {
  const candidate=portable(app)
  validatePortable(candidate)
  const canonical=(value:unknown):unknown => Array.isArray(value) ? value.map(canonical) : value && typeof value === "object"
    ? Object.fromEntries(Object.entries(value).sort(([a],[b]) => a.localeCompare(b,"en")).map(([key,item]) => [key,canonical(item)])) : value
  const output=JSON.stringify(canonical({format:"norn-studio-app",version:VERSION,app:candidate} satisfies PortableEnvelope),null,2)+"\n"
  if (new TextEncoder().encode(output).length > MAX_BYTES) throw Error("The app file must be 128 KB or smaller.")
  return output
}

export function importStudioApp(source: string, identity: { id: string; title: string; space: string; objectKey?: string; existingIds: readonly string[]; existingSources?: readonly string[] }, people: Person[] = [], dir?: string): AppDesign {
  if (typeof source !== "string" || new TextEncoder().encode(source).length > MAX_BYTES) throw Error("Choose an app file under 128 KB.")
  let input: unknown
  try { input=JSON.parse(source) } catch { throw Error("The app file is not valid JSON.") }
  validateInputTree(input)
  let envelope:PortableEnvelope
  try { envelope=decodePortableEnvelope(input) }
  catch { throw Error("The app file envelope is invalid or contains unsupported properties.") }
  if (envelope.format !== "norn-studio-app" || envelope.version !== VERSION) throw Error("This app file version is not supported.")
  const id=safeName(identity.id,"app address",24)
  const title=safeName(identity.title,"title")
  const space=safeName(identity.space,"space name",32)
  const objectKey=identity.objectKey === undefined ? undefined : safeName(identity.objectKey,"object key",24)
  if (objectKey !== undefined && !/^[a-z][a-z0-9_]{0,23}$/.test(objectKey)) throw Error("Use a lowercase object key with letters, digits and underscores.")
  if (!/^[a-z][a-z0-9-]{0,23}$/.test(id) || id.endsWith("-") || id.includes("--")) throw Error("Choose a new app address using lowercase letters, digits and hyphens.")
  if (!Array.isArray(identity.existingIds) || identity.existingIds.some(existing => typeof existing !== "string")) throw Error("Check existing app addresses.")
  if (identity.existingSources !== undefined && (!Array.isArray(identity.existingSources) || identity.existingSources.some(existing => typeof existing !== "string"))) throw Error("Check existing company objects.")
  const template=validatePortable(envelope.app)
  if (identity.existingIds.includes(id)) throw new FormRefusal("Another app already uses this address.","id")
  if (template.kind !== "records" && id !== template.kind) throw Error("This definition belongs to a different installed template.")
  const starter=makeDesign(template.kind,title,space,id,objectKey===undefined?undefined:{label:"Name",review:true,objectKey})
  const objectSource=starter.source
  if (identity.existingSources?.includes(objectSource)) throw new FormRefusal("Another object already uses this ID.","objectKey")
  const destinations=template.kind === "records"
    ? Object.fromEntries(Object.entries(template.destinations).map(([key,value]) => [objectSource+"."+key,value]))
    : template.destinations
  const app: AppDesign={...starter,...template,id,title,space,
    source:objectSource,
    name:title,bindings:{},...separateDestinations(objectSource,template.model,destinations)}
  bindNewObject(app)
  checkBlueprint(projectOf([app]),people,true)
  const destinationsAllowed = template.kind === "records"
    ? recordPage(app,"0".repeat(64)).bindings.filter(b => b.scope === "record").map(b => b.action)
    : (() => {
      if (!dir) throw Error("Specify the installed Studio definitions directory for template imports.")
      const schema = workModule(dir,template.kind)
      return adapters.find(a => a.id === template.kind)!.actions.filter(action =>
        ![...schema.imports,...schema.setup].includes(action.split(".")[1]!))
    })()
  if (Object.keys(app.destinations).some(key => !destinationsAllowed.includes(key)))
    throw Error("Set destinations only for actions on the selected record.")
  return app
}
