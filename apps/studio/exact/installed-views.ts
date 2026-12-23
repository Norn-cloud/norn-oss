import { member, readDocument } from "../src/lib/exact.ts"
import { requirePresentation } from "./cardinality.ts"
import { dashboardIndex, workspace } from "./dashboard.ts"
import { IncompletePurchase, purchasingRead, purchasingSummary, scopedPath } from "./installed.ts"
import { admittedCatalog, objectPageLimit } from "./objects.ts"
import { currencyOf, mixedCurrencies, purchasingIssue, purchasingViewIds, viewSource } from "./view-sources.ts"
import { pageWidgets } from "./view-surfaces.ts"
import { caseView, caseObject, reportDuties, reviewBinding, reviewPermissions, reviewProjection } from "./review-binding.ts"
import { formatBoolean, formatMoney, formatNumber, humanize, localDate, localInstant, signedText } from "./record-model.ts"
import { decodeEnvelope } from "@norn/authoring/client"

type Transport = Parameters<typeof workspace>[0]
type Column = { name: string; label: string; kind: string; nullable: boolean; schema: Record<string, unknown>; source: ReturnType<typeof viewSource>; currency: string | null }
type View = { id: string; title: string; from: string; columns: Column[]; limit: number; orderBy: unknown; access: unknown; purchasing:boolean }
const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v)
const integer = (v: unknown): v is number => typeof v === "number" && Number.isSafeInteger(v) && v > 0
const name = (v: unknown): v is string => typeof v === "string" && /^[A-Za-z_][\w-]*$/.test(v)
const qualified = (v: unknown): v is string => typeof v === "string" && v.includes(".") && v.split(".").every(name)
export function viewLabel(id: string) {
  return id.replace(/([a-z0-9])([A-Z])/g, "$1 $2").replace(/[_-]+/g, " ")
    .replace(/^[a-z]/, c => c.toUpperCase()).replace(/\bid\b/gi, "ID")
}

function column(raw: unknown, from: string, shown: unknown, properties: unknown): Column {
  if (!record(raw) || !name(raw.name) || !record(raw.ty)) throw Error("Invalid view column")
  const nullable = raw.ty.kind === "option"
  const type = nullable ? raw.ty.inner : raw.ty
  if (!record(type) || typeof type.kind !== "string") throw Error("Missing view column type")
  const entry = record(shown) ? shown[raw.name] : undefined
  const label = record(entry) ? entry.label : undefined
  const source = viewSource(raw, from)
  return { name: raw.name, label: typeof label === "string" && label.trim() ? label : viewLabel(raw.name), kind: type.kind, nullable, schema: type, source, currency: currencyOf(source, properties) }
}

export function installedCatalog(text: string, org: string, env: string) {
  const {document:doc} = readDocument<unknown>(text, "live")
  const catalog = admittedCatalog(doc,org,env)
  const views = new Map<string, View>()
  const definitions: Array<{scope:unknown;ext:unknown}> = []
  for (const raw of catalog.artifacts) {
    const artifact = record(raw.artifact) ? raw.artifact : raw
    const payload = artifact.payload
    if (!record(payload) || !record(payload.extensions)) continue
    const ext = payload.extensions["norn.v2/1.0.0"]
    if (!record(ext)) continue
    const scope = artifact.scope
    if (ext.action || ext.access) definitions.push({scope,ext})
    if (ext.views === undefined) continue
    if (!record(scope)) throw Error("View outside workspace")
    if (!record(payload.objectType) || !qualified(payload.objectType.name) || !Array.isArray(ext.views) ||
        !record(ext.object) || ext.object.name !== payload.objectType.name)
      throw Error("Invalid view owner")
    for (const v of ext.views) {
      if (!record(v) || !qualified(v.viewId) || views.has(v.viewId) || v.from !== payload.objectType.name ||
          !integer(v.defaultLimit) || !integer(v.maxLimit) || v.defaultLimit > v.maxLimit ||
          !Array.isArray(v.select) || !v.select.length) throw Error("Invalid installed view")
      const from = v.from
      const shown: Record<string, unknown> = record(v.presentation) ? v.presentation : {}
      const properties = payload.objectType.properties
      const columns = v.select.map((item: unknown) => column(item, from, shown.fields, properties))
      if (new Set(columns.map(c => c.name)).size !== columns.length) throw Error("Ambiguous view column")
      const title = typeof shown.title === "string" && shown.title.trim() ? shown.title : viewLabel(v.viewId.slice(v.viewId.lastIndexOf(".") + 1))
      views.set(v.viewId, { id: v.viewId, title, from: v.from, columns, limit: Math.min(objectPageLimit, v.defaultLimit), orderBy: v.orderBy, access: v.access,
        purchasing: !purchasingIssue(v) })
    }
  }
  const caseStatus = views.get(caseView)
  const review = !!caseStatus && reviewProjection(caseStatus) && reviewBinding(definitions,org,env)
  return { ...catalog, views, review }
}

function labels(raw: unknown, columns: Column[]) {
  const result = new Map<string, string>()
  if (raw === undefined) return result
  if (!record(raw)) throw Error("Invalid column labels")
  for (const [key, values] of Object.entries(raw)) {
    if (!columns.some(c => c.name === key) || !Array.isArray(values) ||
        !values.every(v => typeof v === "string" && v.trim())) throw Error("Invalid column label")
    result.set(key, values.join(", "))
  }
  return result
}

type Numbers = ReadonlyMap<string, string>
const integerText = /^-?(0|[1-9]\d*)$/
const decimalText = /^-?(0|[1-9]\d*)(\.\d+)?$/
const textKinds = ["text","enum","currency","date","instant","duration"]
const compositeKinds = ["list","record","json-ext"]
export const renderedKinds = ["bool","int","decimal","quantity",...textKinds,"option",...compositeKinds] as const

function scalar(value: unknown, kind: string, exact: string | undefined) {
  if (kind === "bool") return typeof value === "boolean" ? String(value) : undefined
  if (kind === "int" || kind === "decimal" || kind === "quantity") {
    const number = typeof value === "string" ? value : typeof value === "number" ? exact : undefined
    return number !== undefined && (kind === "int" ? integerText : decimalText).test(number) ? number : undefined
  }
  return typeof value === "string" && textKinds.includes(kind) ? value : undefined
}

function exactJson(value: unknown, pointer: string, numbers: Numbers): string {
  if (typeof value === "number") return numbers.get(pointer) ?? String(value)
  if (Array.isArray(value)) return "[" + value.map((item, i) => exactJson(item, pointer + "/" + i, numbers)).join(",") + "]"
  if (record(value)) return "{" + Object.entries(value).map(([key, item]) =>
    JSON.stringify(key) + ":" + exactJson(item, pointer + "/" + member(key), numbers)).join(",") + "}"
  return JSON.stringify(value)
}

function unitOf(schema: Record<string, unknown>) {
  const unit = schema.unit
  return record(unit) && typeof unit.code === "string" && unit.code ? unit.code.replace(/^unit:/, "") : undefined
}

const labelled = /(?:^|_)(?:status|state|stage|phase|outcome|decision|kind|category|priority|severity)$/

function formatted(value: string, kind: string, schema: Record<string, unknown>, name: string, locale: string, currency?: string) {
  if (kind === "bool") return formatBoolean(value === "true")
  if (kind === "int") return signedText(formatNumber(value), locale)
  if (kind === "decimal" || kind === "quantity") {
    const unit = unitOf(schema)
    if (unit) return signedText(formatNumber(value) + "\u00a0" + unit, locale)
    return signedText(kind === "decimal" && currency ? formatMoney(value, currency) : formatNumber(value), locale)
  }
  if (kind === "date") return localDate(value, locale)
  if (kind === "instant") return localInstant(value, locale)
  return kind === "enum" || (kind === "text" && labelled.test(name)) ? humanize(value) : value
}

function nested(value: unknown, type: unknown, name: string, pointer: string, numbers: Numbers, locale: string): string {
  if (!record(type) || typeof type.kind !== "string") throw Error("Unsupported view value")
  if (type.kind === "option") return value === null ? "" : nested(value, type.inner, name, pointer, numbers, locale)
  if (type.kind === "json-ext") return exactJson(value, pointer, numbers)
  if (type.kind === "list" && Array.isArray(value) && (!Number.isSafeInteger(type.maxLen) || value.length <= Number(type.maxLen)))
    return value.map((item, i) => nested(item, type.elem, name, pointer + "/" + i, numbers, locale)).join(", ")
  const members = type.members
  if (type.kind === "record" && record(value) && record(members) &&
      Object.keys(value).length === Object.keys(members).length && Object.keys(members).every(key => Object.hasOwn(value, key)))
    return Object.entries(members).map(([key, inner]) =>
      viewLabel(key) + ": " + nested(value[key], inner, key, pointer + "/" + member(key), numbers, locale)).join("; ")
  const raw = scalar(value, type.kind, numbers.get(pointer))
  if (raw === undefined) throw Error("Unsupported view value")
  return formatted(raw, type.kind, type, name, locale)
}

function display(value: unknown, c: Column, pointer: string, numbers: Numbers, locale: string) {
  if (value === null && c.nullable) return { value: "", missing: true }
  if (compositeKinds.includes(c.kind))
    return { value: exactJson(value, pointer, numbers), missing: false, text: nested(value, c.schema, c.name, pointer, numbers, locale) }
  const raw = scalar(value, c.kind, numbers.get(pointer))
  if (raw === undefined) throw Error("Unsupported view value")
  return { value: raw, missing: false }
}

function currencyColumn(c: Column, columns: Column[]) {
  const source = c.kind === "decimal" ? c.schema.currencySource : undefined
  if (!record(source) || typeof source.property !== "string" || (Array.isArray(source.links) && source.links.length)) return undefined
  return columns.find(other => other.source.kind === "field" && other.source.field === source.property &&
    (other.kind === "currency" || other.kind === "text" || other.kind === "enum"))?.name
}

function projection(text: string, view: View, locale: string) {
  const { document: doc, numbers } = readDocument<unknown>(text, "live")
  if (!record(doc) || doc.viewId !== view.id || doc.limit !== view.limit ||
      !Number.isSafeInteger(doc.snapshotVersion) || Number(doc.snapshotVersion) < 0 ||
      !Array.isArray(doc.rows) || doc.rows.length > view.limit) throw Error("Invalid view response")
  const markings = labels(doc.fieldMarkings, view.columns)
  const purposes = labels(doc.revealPurposes, view.columns)
  const currencies = new Map(view.columns.map(c => [c.name, currencyColumn(c, view.columns)]))
  const rows = doc.rows.map((row: unknown, i) => {
    if (!record(row) || Object.keys(row).length !== view.columns.length) throw Error("Invalid view row")
    const raw = view.columns.map(c => {
      if (!Object.hasOwn(row, c.name)) throw Error("Missing view field")
      return { id: c.name, label: c.label, type: c.kind, source: c.source,
        ...display(row[c.name], c, "/rows/" + i + "/" + member(c.name), numbers, locale),
        markings: markings.get(c.name) ?? "", purposes: purposes.get(c.name) ?? "" }
    })
    const fields = raw.map(({ text, ...field }, index) => {
      const c = view.columns[index]!
      const bound = currencies.get(field.id)
      const code = bound === undefined ? undefined : raw.find(other => other.id === bound && !other.missing)?.value
      const money = c.currency === null ? {} : { currency: raw.find(other => !other.missing && other.source.kind === "field" && other.source.field === c.currency)?.value ?? "" }
      return { ...field, ...money, display: field.missing ? "" : money.currency === "" && c.source.kind !== "field" ? mixedCurrencies : text ?? formatted(field.value, c.kind, c.schema, c.name, locale, code) }
    })
    return { id: String(i), fields }
  })
  return { snapshot: String(doc.snapshotVersion), rows, limit: view.limit, atLimit: rows.length === view.limit }
}

const host = "/api/host/v1/"

type Installed = ReturnType<typeof installedCatalog>

export function requireCurrentViews(defs:Installed, current:Installed, ids:readonly string[]) {
  if (current.version !== defs.version || current.receipt !== defs.receipt || current.review !== defs.review ||
      ids.some(id => JSON.stringify(current.views.get(id)) !== JSON.stringify(defs.views.get(id)))) throw Error("View definitions changed")
}

async function catalogSession(send: Transport, expected: string, requested:readonly string[] = [], optional = false) {
  const denied = Error("View read denied")
  let profile: unknown
  const { active, query, request, pin, confirm, duties } = await workspace(async (path, init) => {
    const response = await send(path, init)
    if (path === "/api/me" && profile === undefined && response.status === 200) profile = await response.clone().json().catch(() => null)
    const dataRead = path.startsWith(host + "views/") || path.startsWith(host + "objects/")
    if ((dataRead && (response.status === 403 || (optional && [409,413,422].includes(response.status)))) ||
        (optional && path.startsWith(host) && [403,404,501].includes(response.status))) {
      await response.body?.cancel()
      throw denied
    }
    return response
  }, expected, requested)
  const read = async () => installedCatalog(await request(host + "definitions?" + query), active.org, active.env)
  async function recheck(defs:Installed, ids: readonly string[]) {
    requireCurrentViews(defs,await read(),ids)
    await confirm()
  }
  return { active, query, request, pin, confirm, read, denied, recheck, duties, profile: () => profile }
}

export async function installedReport(send:Transport, pin:string, id:string) {
  if (!/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,119}$/.test(id)) throw Error("Invalid report identifier")
  const [expected] = JSON.parse(pin)
  if (typeof expected !== "string" || !expected) throw Error("Missing workspace")
  const { active, query, request, confirm } = await workspace(send,expected)
  const {document:body} = readDocument<unknown>(await request(host + "objects/" + caseObject + "/" +
    encodeURIComponent(id) + "?" + query), "live")
  if (!record(body) || body.scope !== active.org + "/" + active.env || body.objectType !== caseObject || body.id !== id ||
      body.withheld !== false || body.suppressed || !Array.isArray(body.withheldProperties) ||
      body.withheldProperties.length || body.masked !== undefined) throw Error("Report evidence unavailable")
  const envelope = decodeEnvelope(body,caseObject,id)
  if (!envelope?.values || !envelope.version || envelope.values.id !== id) throw Error("Missing report evidence")
  await confirm()
  return envelope.values
}

export function purchasingViews(defs:Installed) {
  return purchasingViewIds.every(id=>defs.views.get(id)?.purchasing) ? purchasingViewIds : undefined
}

export async function purchasingAvailable(get:(path:string)=>Promise<string>, defs:Installed) {
  return !!purchasingViews(defs) && await purchasingSummary(get).then(()=>true,()=>false)
}

export async function installedWork(send:Transport, expected:string, dashboardSupport:boolean, details = true) {
  if (!expected) throw Error("Missing workspace scope")
  const { active, query, request, confirm, read, denied, recheck } = await catalogSession(send,expected,[],true)
  const unavailable = (error:unknown) => {
    if (error !== denied && !(error instanceof IncompletePurchase)) throw error
    return undefined
  }
  const defs = await read().catch(unavailable)
  const saved = dashboardSupport && await dashboardIndex(request,query).then(index=>index.choices.length > 0,()=>false)
  const required = defs && purchasingViews(defs)
  if (!defs || !required) {
    await confirm()
    return {catalog:!!defs,saved,snapshot:undefined}
  }
  const get = (path:string) => request("/api/host" + scopedPath(path, query))
  if (!details) {
    const purchases = await purchasingAvailable(get,defs)
    await recheck(defs,required)
    return {catalog:true,saved,snapshot:undefined,purchases}
  }
  const snapshot = await purchasingRead(get,active.org + "/" + active.env).catch(unavailable)
  await recheck(defs,required)
  return {catalog:true,saved,snapshot}
}

export async function installedViews(send: Transport, id: string, expected: string, identity: string, workspacePin = "", locale = "en") {
  if (id ? (!expected && !workspacePin) || !qualified(id) : !!expected) throw Error("Missing view selection")
  const selection: unknown = expected ? JSON.parse(expected) : [workspacePin]
  if (!Array.isArray(selection) || typeof selection[0] !== "string" ||
      (expected && (selection.length !== 3 || !selection[0]))) throw Error("Invalid view selection")
  if (workspacePin && workspacePin !== selection[0]) throw Error("Workspace changed")
  const route = host + "views/" + encodeURIComponent(id) + "?"
  const { active, query, request, pin, confirm, read, denied, recheck, duties, profile } =
    await catalogSession(send, selection[0], id === caseView ? reportDuties : [])
  if (identity !== JSON.stringify([active.user, active.org])) throw Error("Session changed")
  const defs = await read()
  const scope = JSON.stringify([pin, defs.version, defs.receipt])
  if (expected && expected !== scope) throw Error("View selection changed")
  if (!id) {
    const choices = Array.from(defs.views.values(), v => ({ id: v.id, from: v.from, label: v.title }))
    choices.sort((a, b) => a.id.localeCompare(b.id))
    await confirm()
    return [{ id, pin: scope, version: defs.version, denied: false, choices, from: "", snapshot: "", rows: [], limit: 0, atLimit: false }]
  }
  const view = defs.views.get(id)
  if (!view) throw Error("View unavailable")
  requirePresentation({ kind: "collection" }, "list-detail")
  const text = await request(route + query + "&limit=" + view.limit).catch((error: unknown) => {
    if (error !== denied) throw error
    return null
  })
  const result = text === null ? { snapshot: "", rows: [], limit: 0, atLimit: false } : projection(text, view, locale)
  await recheck(defs,[id])
  return [{ id, pin: scope, version: defs.version, denied: text === null, choices: [], from: view.from, title: view.title,
    widgets: text === null ? [] : pageWidgets(profile(), id), ...result,
    ...(text === null ? {} : { bound: id === caseView && defs.review && !!active.revision }),
    ...(id === caseView && reviewProjection(view) ? {
      report: true, ...reviewPermissions(text !== null && defs.review && active.revision ? duties : []),
    } : {}) }]
}
