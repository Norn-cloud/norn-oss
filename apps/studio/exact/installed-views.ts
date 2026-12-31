import { member, readDocument } from "../src/lib/exact.ts"
import { requirePresentation } from "./cardinality.ts"
import { dashboardIndex, workspace } from "./dashboard.ts"
import { IncompletePurchase, purchasingRead, purchasingSummary, scopedPath } from "./installed.ts"
import { admittedCatalog, objectPageLimit } from "./objects.ts"
import { purchasingIssue, purchasingViewIds, viewSource } from "./view-sources.ts"
import { caseView, caseObject, reportDuties, reviewBinding, reviewPermissions, reviewProjection } from "./review-binding.ts"
import { formatBoolean, formatDate, formatInstant, formatMoney, formatNumber, humanize } from "./record-model.ts"
import { hideProtected } from "./work-session.ts"
import { reportKeeper, shownReport } from "./shown-reports.ts"
import {
  activeLocale,
  enumCatalogLabel,
  fetchLabelCatalog,
  humanizeIdentifier,
  mergePresentations,
  objectCatalogLabel,
  parsePresentation,
  propertyCatalogLabel,
  type LabelCatalog,
  type ViewPresentation,
} from "./labels.ts"
import { decodeEnvelope } from "@norn/authoring/client"

type Transport = Parameters<typeof workspace>[0]
type Column = { name: string; kind: string; nullable: boolean; schema: Record<string, unknown>; source: ReturnType<typeof viewSource> }
type View = { id: string; from: string; columns: Column[]; limit: number; orderBy: unknown; access: unknown; purchasing: boolean; presentation?: ViewPresentation }
const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v)
const integer = (v: unknown): v is number => typeof v === "number" && Number.isSafeInteger(v) && v > 0
const name = (v: unknown): v is string => typeof v === "string" && /^[A-Za-z_][\w-]*$/.test(v)
const qualified = (v: unknown): v is string => typeof v === "string" && v.includes(".") && v.split(".").every(name)
export function viewLabel(id: string) {
  return humanizeIdentifier(id)
}

function column(raw: unknown, from: string): Column {
  if (!record(raw) || !name(raw.name) || !record(raw.ty)) throw Error("Invalid view column")
  const nullable = raw.ty.kind === "option"
  const type = nullable ? raw.ty.inner : raw.ty
  if (!record(type) || typeof type.kind !== "string") throw Error("Missing view column type")
  return { name: raw.name, kind: type.kind, nullable, schema: type, source: viewSource(raw, from) }
}

export function installedCatalog(text: string, org: string, env: string) {
  const {document:doc} = readDocument<unknown>(text, "live")
  const catalog = admittedCatalog(doc,org,env)
  const views = new Map<string, View>()
  const definitions: Array<{scope:unknown;ext:unknown}> = []
  let hasLabels = false
  for (const raw of catalog.artifacts) {
    const artifact = record(raw.artifact) ? raw.artifact : raw
    if (artifact.kind === "labels") {
      hasLabels = true
      continue
    }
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
    const objectPresentation = parsePresentation(ext.object.presentation)
    for (const v of ext.views) {
      if (!record(v) || !qualified(v.viewId) || views.has(v.viewId) || v.from !== payload.objectType.name ||
          !integer(v.defaultLimit) || !integer(v.maxLimit) || v.defaultLimit > v.maxLimit ||
          !Array.isArray(v.select) || !v.select.length) throw Error("Invalid installed view")
      const from = v.from
      const columns = v.select.map((item: unknown) => column(item, from))
      if (new Set(columns.map(c => c.name)).size !== columns.length) throw Error("Ambiguous view column")
      const presentation = mergePresentations(objectPresentation, parsePresentation(v.presentation))
      views.set(v.viewId, { id: v.viewId, from: v.from, columns, limit: Math.min(objectPageLimit, v.defaultLimit), orderBy: v.orderBy, access: v.access,
        purchasing: !purchasingIssue(v), ...(presentation ? { presentation } : {}) })
    }
  }
  const caseStatus = views.get(caseView)
  const review = !!caseStatus && reviewProjection(caseStatus) && reviewBinding(definitions,org,env)
  return { ...catalog, views, review, hasLabels }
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

function formatted(
  value: string,
  kind: string,
  schema: Record<string, unknown>,
  name: string,
  currency?: string,
  authoredValueLabel?: string,
) {
  if (kind === "bool") return formatBoolean(value === "true")
  if (kind === "int") return formatNumber(value)
  if (kind === "decimal" || kind === "quantity") {
    const unit = unitOf(schema)
    if (unit) return formatNumber(value) + "\u00a0" + unit
    return kind === "decimal" && currency ? formatMoney(value, currency) : formatNumber(value)
  }
  if (kind === "date") return formatDate(value)
  if (kind === "instant") return formatInstant(value)
  if (authoredValueLabel) return authoredValueLabel
  return kind === "enum" || (kind === "text" && labelled.test(name)) ? humanize(value) : value
}

function nested(value: unknown, type: unknown, name: string, pointer: string, numbers: Numbers): string {
  if (!record(type) || typeof type.kind !== "string") throw Error("Unsupported view value")
  if (type.kind === "option") return value === null ? "" : nested(value, type.inner, name, pointer, numbers)
  if (type.kind === "json-ext") return exactJson(value, pointer, numbers)
  if (type.kind === "list" && Array.isArray(value) && (!Number.isSafeInteger(type.maxLen) || value.length <= Number(type.maxLen)))
    return value.map((item, i) => nested(item, type.elem, name, pointer + "/" + i, numbers)).join(", ")
  const members = type.members
  if (type.kind === "record" && record(value) && record(members) &&
      Object.keys(value).length === Object.keys(members).length && Object.keys(members).every(key => Object.hasOwn(value, key)))
    return Object.entries(members).map(([key, inner]) =>
      viewLabel(key) + ": " + nested(value[key], inner, key, pointer + "/" + member(key), numbers)).join("; ")
  const raw = scalar(value, type.kind, numbers.get(pointer))
  if (raw === undefined) throw Error("Unsupported view value")
  return formatted(raw, type.kind, type, name)
}

function display(value: unknown, c: Column, pointer: string, numbers: Numbers) {
  if (value === null && c.nullable) return { value: "", missing: true }
  if (compositeKinds.includes(c.kind))
    return { value: exactJson(value, pointer, numbers), missing: false, text: nested(value, c.schema, c.name, pointer, numbers) }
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

function closedColumns(doc: Record<string, unknown>, view: View) {
  const names = doc.withheld ?? []
  if (!Array.isArray(names) || !names.every(name => view.columns.some(c => c.name === name)) || new Set(names).size !== names.length ||
      names.length === view.columns.length) throw Error("Invalid withheld columns")
  return new Set<unknown>(names)
}

function projection(doc: unknown, numbers: Numbers, view: View, catalog?: LabelCatalog) {
  if (!record(doc) || doc.viewId !== view.id || doc.limit !== view.limit ||
      !Number.isSafeInteger(doc.snapshotVersion) || Number(doc.snapshotVersion) < 0 ||
      !Array.isArray(doc.rows) || doc.rows.length > view.limit) throw Error("Invalid view response")
  const closed = closedColumns(doc, view)
  const columns = view.columns.filter(c => !closed.has(c.name))
  const markings = labels(doc.fieldMarkings, view.columns)
  const purposes = labels(doc.revealPurposes, view.columns)
  const currencies = new Map(columns.map(c => [c.name, currencyColumn(c, columns)]))
  const fieldSpecs = view.presentation?.fields
  const rows = doc.rows.map((row: unknown, i) => {
    if (!record(row) || Object.keys(row).length !== columns.length) throw Error("Invalid view row")
    const raw = columns.map(c => {
      if (!Object.hasOwn(row, c.name)) throw Error("Missing view field")
      const fieldSpec = fieldSpecs?.[c.name]
      const catalogProp = c.source.kind === "field" ? propertyCatalogLabel(catalog, view.from, c.source.field) : undefined
      return { id: c.name, label: fieldSpec?.label ?? catalogProp ?? viewLabel(c.name), type: c.kind, source: c.source,
        ...display(row[c.name], c, "/rows/" + i + "/" + member(c.name), numbers),
        markings: markings.get(c.name) ?? "", purposes: purposes.get(c.name) ?? "" }
    })
    const fields = raw.flatMap(({ text, ...field }, index) => {
      const c = columns[index]!
      const fieldSpec = fieldSpecs?.[c.name]
      if (fieldSpec?.hidden) return []
      const bound = currencies.get(field.id)
      const code = bound === undefined ? undefined : raw.find(other => other.id === bound && !other.missing)?.value
      const valueLabel = field.missing ? undefined : (
        fieldSpec?.values[field.value]?.label ??
        (c.source.kind === "field" ? enumCatalogLabel(catalog, view.from, c.source.field, field.value) : undefined)
      )
      return [{ ...field, display: field.missing ? "" : text ?? formatted(field.value, c.kind, c.schema, c.name, code, valueLabel) }]
    })
    return { id: String(i), fields }
  })
  return { snapshot: String(doc.snapshotVersion), rows, limit: view.limit, atLimit: rows.length === view.limit,
    locked: !closed.size ? "" : doc.revealable === true ? "columns" : "hidden" }
}

const host = "/api/host/v1/"

type Installed = ReturnType<typeof installedCatalog>

export function requireCurrentViews(defs:Installed, current:Installed, ids:readonly string[]) {
  if (current.version !== defs.version || current.receipt !== defs.receipt || current.review !== defs.review ||
      ids.some(id => JSON.stringify(current.views.get(id)) !== JSON.stringify(defs.views.get(id)))) throw Error("View definitions changed")
}

export async function catalogSession(send: Transport, expected: string, requested:readonly string[] = [], optional = false) {
  const denied = Error("View read denied")
  const locked = Error("View has protected values")
  const { active, query, request, pin, confirm, duties } = await workspace(async (path, init) => {
    const response = await send(path, init)
    const dataRead = path.startsWith(host + "views/") || path.startsWith(host + "objects/")
    if ((dataRead && (response.status === 403 || (optional && [409,413,422].includes(response.status)))) ||
        (optional && path.startsWith(host) && [403,404,501].includes(response.status))) {
      const refusal: unknown = path.startsWith(host + "views/") ? await response.json().catch(() => null) : await response.body?.cancel()
      throw record(refusal) && refusal.code === "view.reveal_required" ? locked : denied
    }
    return response
  }, expected, requested)
  const read = async () => installedCatalog(await request(host + "definitions?" + query), active.org, active.env)
  async function recheck(defs:Installed, ids: readonly string[]) {
    requireCurrentViews(defs,await read(),ids)
    await confirm()
  }
  return { active, query, request, pin, confirm, read, denied, locked, recheck, duties }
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
  const { active, query, request, confirm, read, denied, locked, recheck } = await catalogSession(send,expected,[],true)
  const unavailable = (error:unknown) => {
    if (error !== denied && error !== locked && !(error instanceof IncompletePurchase)) throw error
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

export const reportPage = "installed-report"

const shownAs = (status: "confirmed" | "denied" | "long") => ({ status, message: "", proof: "", receipt: "", after: "" })

export async function showReport(send: Transport, expected: string, id: string, key: string, purpose: string) {
  const reason = purpose.trim()
  const pin: unknown = JSON.parse(expected)
  if (!qualified(id) || !Array.isArray(pin) || pin.length !== 3 || typeof pin[0] !== "string" || !pin[0] || key !== "reason" || !reason) throw Error("Missing view selection")
  if (Array.from(reason).length > 500) return shownAs("long")
  const keep = reportKeeper()
  const { query, request, read, denied, recheck } = await catalogSession(send, pin[0])
  const defs = await read()
  const view = defs.views.get(id)
  if (!view || JSON.stringify([pin[0], defs.version, defs.receipt]) !== expected) throw Error("View selection changed")
  const text = await request(host + "views/reveal?" + query, {
    method: "POST", headers: { "content-type": "application/json" },
    body: JSON.stringify({ views: [{ viewId: id, limit: view.limit }], purpose: reason, idempotencyKey: crypto.randomUUID() }),
  }).catch((error: unknown) => {
    if (error !== denied) throw error
    return null
  })
  if (text === null) return shownAs("denied")
  const { page, numbers } = openedPage(text)
  if (projection(page, numbers, view).locked) throw Error("Incomplete opened view")
  await recheck(defs, [id])
  keep(JSON.stringify([expected, id]), text)
  return shownAs("confirmed")
}

function openedPage(text: string) {
  const { document: doc, numbers } = readDocument<unknown>(text, "live")
  if (!record(doc) || !record(doc.receipt) || typeof doc.receipt.receiptHash !== "string" || !/^[a-f0-9]{64}$/.test(doc.receipt.receiptHash) ||
      !Array.isArray(doc.views) || doc.views.length !== 1) throw Error("Invalid opened view")
  const at = "/views/0"
  return { page: doc.views[0] as unknown,
    numbers: new Map(Array.from(numbers).flatMap(([path, value]) => path.startsWith(at + "/") ? [[path.slice(at.length), value] as const] : [])) }
}

export async function installedViews(...args: Parameters<typeof readViews>) {
  try {
    return await readViews(...args)
  } catch (error) {
    hideProtected()
    throw error
  }
}

async function readViews(send: Transport, id: string, expected: string, identity: string, workspacePin = "", locale?: string) {
  if (id ? (!expected && !workspacePin) || !qualified(id) : !!expected) throw Error("Missing view selection")
  const selection: unknown = expected ? JSON.parse(expected) : [workspacePin]
  if (!Array.isArray(selection) || typeof selection[0] !== "string" ||
      (expected && (selection.length !== 3 || !selection[0]))) throw Error("Invalid view selection")
  if (workspacePin && workspacePin !== selection[0]) throw Error("Workspace changed")
  const route = host + "views/" + encodeURIComponent(id) + "?"
  const { active, query, request, pin, confirm, read, denied, locked, recheck, duties } =
    await catalogSession(send, selection[0], id === caseView ? reportDuties : [])
  if (identity !== JSON.stringify([active.user, active.org])) throw Error("Session changed")
  const defs = await read()
  const scope = JSON.stringify([pin, defs.version, defs.receipt])
  if (expected && expected !== scope) throw Error("View selection changed")
  const versionNumber = /^\d+$/.test(defs.version) ? Number(defs.version) : undefined
  const labelCatalog = defs.hasLabels ? await fetchLabelCatalog(send, "/api/host", query, activeLocale(locale), versionNumber) : undefined
  if (!id) {
    const choices = Array.from(defs.views.values(), v => {
      const objectTitle = objectCatalogLabel(labelCatalog, v.from)
      const label = v.presentation?.title ?? objectTitle ?? viewLabel(v.id.slice(v.id.lastIndexOf(".") + 1))
      return {
        id: v.id,
        from: v.from,
        label,
        ...(v.presentation?.description ? { description: v.presentation.description } : {}),
        ...(objectTitle ? { objectLabel: objectTitle } : {}),
      }
    })
    choices.sort((a, b) => a.id.localeCompare(b.id))
    await confirm()
    return [{ id, pin: scope, version: defs.version, denied: false, choices, from: "", snapshot: "", rows: [], limit: 0, atLimit: false, locked: "", until: "", hideAfter: 0 }]
  }
  const view = defs.views.get(id)
  if (!view) throw Error("View unavailable")
  requirePresentation({ kind: "collection" }, "list-detail")
  const closed = { snapshot: "", rows: [], limit: 0, atLimit: false, locked: "" }
  const held = shownReport(JSON.stringify([scope, id]))
  let refused = false
  const readPage = async () => {
    const text = await request(route + query + "&limit=" + view.limit)
    const { document: doc, numbers } = readDocument<unknown>(text, "live")
    return projection(doc, numbers, view, labelCatalog)
  }
  const shown = held && openedPage(held.text)
  const result = shown ? projection(shown.page, shown.numbers, view, labelCatalog) : await readPage().catch((error: unknown) => {
    if (error === locked) return { ...closed, locked: "report" }
    if (error !== denied) throw error
    refused = true
    return closed
  })
  await recheck(defs,[id])
  const objectHeading = objectCatalogLabel(labelCatalog, view.from)
  const viewHeading = view.presentation?.title
  return [{ id, pin: scope, version: defs.version, denied: refused, choices: [], from: view.from, ...result,
    until: held ? String(held.until) : "", hideAfter: held ? Math.max(1, held.until - Date.now()) : 0,
    ...(view.presentation ? { presentation: view.presentation } : {}),
    ...(viewHeading ? { viewHeading } : {}),
    ...(objectHeading ? { objectHeading } : {}),
    ...(refused ? {} : { bound: id === caseView && defs.review && !!active.revision }),
    ...(id === caseView && reviewProjection(view) ? {
      report: true, ...reviewPermissions(!refused && defs.review && active.revision ? duties : []),
    } : {}) }]
}
