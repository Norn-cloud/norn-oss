import { member, readDocument } from "../src/lib/exact.ts"
import { requirePresentation } from "./cardinality.ts"
import { workspace } from "./dashboard.ts"
import { purchasingRead, scopedPath } from "./installed.ts"
import { objectPageLimit } from "./objects.ts"

type Transport = Parameters<typeof workspace>[0]
type Column = { name: string; kind: string; nullable: boolean }
type View = { id: string; from: string; columns: Column[]; limit: number }
const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v)
const integer = (v: unknown): v is number => typeof v === "number" && Number.isSafeInteger(v) && v > 0
const name = (v: unknown): v is string => typeof v === "string" && /^[A-Za-z_][\w-]*$/.test(v)
const qualified = (v: unknown): v is string => typeof v === "string" && v.includes(".") && v.split(".").every(name)
const label = (id: string) => id.replace(/[_-]+/g, " ").replace(/^[a-z]/, c => c.toUpperCase())

function column(raw: unknown): Column {
  if (!record(raw) || !name(raw.name) || !record(raw.ty)) throw Error("Invalid view column")
  const nullable = raw.ty.kind === "option"
  const type = nullable ? raw.ty.inner : raw.ty
  if (!record(type) || typeof type.kind !== "string") throw Error("Missing view column type")
  return { name: raw.name, kind: type.kind, nullable }
}

function catalog(text: string, org: string, env: string) {
  const doc: unknown = JSON.parse(text)
  if (!record(doc) || doc.admitted !== true || !integer(doc.version) || !Array.isArray(doc.artifacts) ||
      typeof doc.receiptSha256 !== "string" || !/^[a-f0-9]{64}$/.test(doc.receiptSha256))
    throw Error("Installed catalog unavailable")
  const views = new Map<string, View>()
  for (const raw of doc.artifacts) {
    if (!record(raw)) throw Error("Invalid artifact")
    const artifact = record(raw.artifact) ? raw.artifact : raw
    const payload = artifact.payload
    if (!record(payload) || !record(payload.extensions)) continue
    const ext = payload.extensions["norn.v2/1.0.0"]
    if (!record(ext) || ext.views === undefined) continue
    const scope = artifact.scope
    if (!record(scope) || (scope.orgId !== undefined && scope.orgId !== org) ||
        (scope.environmentId !== undefined && scope.environmentId !== env)) throw Error("View outside workspace")
    if (!record(payload.objectType) || !qualified(payload.objectType.name) || !Array.isArray(ext.views) ||
        !record(ext.object) || ext.object.name !== payload.objectType.name)
      throw Error("Invalid view owner")
    for (const v of ext.views) {
      if (!record(v) || !qualified(v.viewId) || views.has(v.viewId) || v.from !== payload.objectType.name ||
          !integer(v.defaultLimit) || !integer(v.maxLimit) || v.defaultLimit > v.maxLimit ||
          !Array.isArray(v.select) || !v.select.length) throw Error("Invalid installed view")
      const columns = v.select.map(column)
      if (new Set(columns.map(c => c.name)).size !== columns.length) throw Error("Ambiguous view column")
      views.set(v.viewId, { id: v.viewId, from: v.from, columns, limit: Math.min(objectPageLimit, v.defaultLimit) })
    }
  }
  return { views, version: String(doc.version), receipt: doc.receiptSha256 }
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

function display(value: unknown, c: Column, exact: string | undefined) {
  if (value === null && c.nullable) return { value: "", missing: true }
  if (c.kind === "bool" && typeof value === "boolean") return { value: String(value), missing: false }
  if (c.kind === "int" || c.kind === "decimal" || c.kind === "quantity") {
    const number = typeof value === "string" ? value : typeof value === "number" ? exact : undefined
    const format = c.kind === "int" ? /^-?(0|[1-9]\d*)$/ : /^-?(0|[1-9]\d*)(\.\d+)?$/
    if (number && format.test(number)) return { value: number, missing: false }
  }
  if (typeof value === "string" && ["text","enum","currency","date","instant","duration"].includes(c.kind))
    return { value, missing: false }
  throw Error("Unsupported view value")
}

function projection(text: string, view: View) {
  const { document: doc, numbers } = readDocument<unknown>(text, "live")
  if (!record(doc) || doc.viewId !== view.id || doc.limit !== view.limit ||
      !Number.isSafeInteger(doc.snapshotVersion) || Number(doc.snapshotVersion) < 0 ||
      !Array.isArray(doc.rows) || doc.rows.length > view.limit) throw Error("Invalid view response")
  const markings = labels(doc.fieldMarkings, view.columns)
  const purposes = labels(doc.revealPurposes, view.columns)
  const rows = doc.rows.map((row: unknown, i) => {
    if (!record(row) || Object.keys(row).length !== view.columns.length) throw Error("Invalid view row")
    const fields = view.columns.map(c => {
      if (!Object.hasOwn(row, c.name)) throw Error("Missing view field")
      const number = numbers.get("/rows/" + i + "/" + member(c.name))
      return { id: c.name, label: label(c.name), ...display(row[c.name], c, number),
        markings: markings.get(c.name) ?? "", purposes: purposes.get(c.name) ?? "" }
    })
    return { id: String(i), fields }
  })
  return { snapshot: String(doc.snapshotVersion), rows, limit: view.limit, atLimit: rows.length === view.limit }
}

const host = "/api/host/v1/"

async function openCatalog(send: Transport, identity: string, expected: string) {
  const denied = Error("View read denied")
  const { active, query, request, pin, confirm } = await workspace(async (path, init) => {
    const response = await send(path, init)
    if (response.status === 403 && (path.startsWith(host + "views/") || path.startsWith(host + "objects/"))) {
      await response.body?.cancel()
      throw denied
    }
    return response
  }, expected)
  if (identity !== JSON.stringify([active.user, active.org])) throw Error("Session changed")
  const read = async () => catalog(await request(host + "definitions?" + query), active.org, active.env)
  const defs = await read()
  async function recheck(ids: string[]) {
    const current = await read()
    if (current.version !== defs.version || current.receipt !== defs.receipt ||
        ids.some(id => JSON.stringify(current.views.get(id)) !== JSON.stringify(defs.views.get(id)))) throw Error("View definitions changed")
    await confirm()
  }
  return { active, query, request, pin, confirm, defs, denied, recheck }
}

export async function installedPurchases(send: Transport, identity: string) {
  const { active, query, request, confirm, defs, denied, recheck } = await openCatalog(send, identity, "")
  const required = { "purchasing.balances": ["orders", "total", "received"], "purchasing.outstanding": ["unpaid"] }
  const available = Object.entries(required).every(([id, fields]) => {
    const view = defs.views.get(id)
    return view?.from === "purchasing.Order" && fields.every(field =>
      view.columns.some(c => c.name === field && c.kind === "int" && !c.nullable))
  })
  if (!available) {
    await confirm()
    return undefined
  }
  const snapshot = await purchasingRead(path => request("/api/host" + scopedPath(path, query)), active.org + "/" + active.env)
    .catch((error: unknown) => {
      if (error !== denied) throw error
      return undefined
    })
  await recheck(Object.keys(required))
  return snapshot
}

export async function installedViews(send: Transport, id: string, expected: string, identity: string) {
  if (!!id !== !!expected || (id && !qualified(id))) throw Error("Missing view selection")
  const selection: unknown = expected ? JSON.parse(expected) : [""]
  if (!Array.isArray(selection) || typeof selection[0] !== "string" ||
      (expected && (selection.length !== 3 || !selection[0]))) throw Error("Invalid view selection")
  const route = host + "views/" + encodeURIComponent(id) + "?"
  const { query, request, pin, confirm, defs, denied, recheck } = await openCatalog(send, identity, selection[0])
  const scope = JSON.stringify([pin, defs.version, defs.receipt])
  if (expected && expected !== scope) throw Error("View selection changed")
  if (!id) {
    const choices = Array.from(defs.views.values(), v => ({ id: v.id, from: v.from, label: label(v.id.slice(v.id.lastIndexOf(".") + 1)) }))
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
  const result = text === null ? { snapshot: "", rows: [], limit: 0, atLimit: false } : projection(text, view)
  await recheck([id])
  return [{ id, pin: scope, version: defs.version, denied: text === null, choices: [], from: view.from, ...result }]
}
