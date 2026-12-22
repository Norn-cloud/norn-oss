import { readDocument } from "../src/lib/exact.ts"
import { objectPageLimit } from "./objects.ts"
import { purchasingViewIds } from "./view-sources.ts"
import { hostedTransport } from "@norn/authoring/client"
import { isCurrency } from "./work-items.ts"

export class IncompletePurchase extends Error {}

function readOrders(page: unknown, scope: string) {
  if (!object(page) || page.objectType !== "purchasing.Order" || !Array.isArray(page.records) ||
      page.next !== null || !object(page.total) || page.total.approximate !== false ||
      page.total.count !== page.records.length || page.quarantineCount !== 0 || page.records.length > objectPageLimit)
    throw new IncompletePurchase("Incomplete order page")
  const records = (page.records as unknown[]).map(row => {
    if (!object(row) || row.scope !== scope || row.objectType !== page.objectType) throw Error("Invalid order")
    return row
  })
  const seen = new Set<string>()
  const currencies = new Set<string>()
  const rows = records.map(row => {
    if (row.withheld !== false || row.suppressed || row.masked !== undefined || !Array.isArray(row.withheldProperties) ||
        row.withheldProperties.length || typeof row.id !== "string" || !/^ORD-[0-9]{1,12}$/.test(row.id) || seen.has(row.id) ||
        typeof row.version !== "number" || !Number.isSafeInteger(row.version) || row.version < 1 ||
        !object(row.values)) throw new IncompletePurchase("Invalid order")
    seen.add(row.id)
    const { customer, placed, currency, reported, reference, amount, received, flagged } = row.values
    if (typeof customer !== "string" || !customer.trim() || typeof flagged !== "boolean" ||
        typeof placed !== "string" || !/^\d{4}-\d{2}-\d{2}$/.test(placed) ||
        !Number.isFinite(Date.parse(placed)) || new Date(placed).toISOString().slice(0, 10) !== placed || !isCurrency(currency) ||
        typeof reported !== "number" || !Number.isSafeInteger(reported) || reported < 0 || reported > 100000000 ||
        typeof reference !== "string" || (reported > 0 && !reference.trim()) ||
        typeof amount !== "number" || !Number.isSafeInteger(amount) || amount <= 0 || amount > 100000000 ||
        typeof received !== "number" || !Number.isSafeInteger(received) || received < 0 || received > amount)
      throw new IncompletePurchase("Invalid purchasing projection")
    currencies.add(currency)
    return { id: row.id, version: row.version, customer, placed, reported, reference, amount, received, flagged }
  }).sort((a, b) => b.placed.localeCompare(a.placed) || a.id.localeCompare(b.id))
  if (currencies.size > 1) throw new IncompletePurchase("Orders in several currencies cannot share one total")
  return { rows, currency: [...currencies][0] ?? "USD" }
}

function totals(balances:unknown, outstanding:unknown) {
  function aggregate(response: unknown, id: string, fields:number) {
    if (!object(response) || response.viewId !== id ||
        typeof response.snapshotVersion !== "number" || !Number.isSafeInteger(response.snapshotVersion) || response.snapshotVersion < 0 ||
        !Array.isArray(response.rows) || response.rows.length !== 1 || !object(response.rows[0]) ||
        Object.keys(response.rows[0]).length !== fields)
      throw new IncompletePurchase("Missing purchasing view")
    return { row: response.rows[0], version: response.snapshotVersion }
  }
  const amounts = aggregate(balances,purchasingViewIds[0],3)
  const counts = aggregate(outstanding,purchasingViewIds[1],1)
  const { orders,total,received } = amounts.row
  const { unpaid } = counts.row
  const amount = (v:unknown):v is number => typeof v === "number" && Number.isSafeInteger(v) && v >= 0
  if (amounts.version !== counts.version || !amount(orders) || orders > objectPageLimit ||
      !amount(total) || total < orders || total > orders * 100000000 ||
      !amount(received) || received > total || !amount(unpaid) || unpaid > orders ||
      (unpaid === 0) !== (received === total))
    throw new IncompletePurchase("Inconsistent purchasing views")
  return { orders,total,received,unpaid }
}

function completeOrders(page:unknown, summary:ReturnType<typeof totals>, scope:string) {
  const { rows, currency } = readOrders(page,scope)
  const { orders,total,received,unpaid } = summary
  if (orders !== rows.length || total !== rows.reduce((n, o) => n + o.amount, 0) ||
      received !== rows.reduce((n, o) => n + o.received, 0) ||
      unpaid !== rows.filter(o => o.received < o.amount).length)
    throw new IncompletePurchase("Inconsistent purchasing views")
  return { rows,currency,total,received,unpaid }
}

export function purchaseSnapshot(page:unknown, balances:unknown, outstanding:unknown, scope:string) {
  return completeOrders(page,totals(balances,outstanding),scope)
}

export function scopedPath(path:string, query:string) {
  return path + (path.includes("?") ? "&" : "?") + query
}

type Read = (path:string)=>Promise<string>
async function purchaseData(get:Read,path:string) {
  const raw = await get(path)
  try {
    const { document, numbers } = readDocument(raw, "live")
    for (const value of numbers.values()) {
      if (!/^(0|[1-9]\d*)$/.test(value) || !Number.isSafeInteger(Number(value)))
        throw new IncompletePurchase("Invalid purchasing number")
    }
    return document
  } catch (error) {
    if (error instanceof IncompletePurchase) throw error
    throw new IncompletePurchase("Invalid purchasing response", {cause:error})
  }
}

export async function purchasingSummary(get:Read) {
  const [balances,open] = await Promise.all(purchasingViewIds.map(async id => {
    const view = await purchaseData(get,"/v1/views/"+id+"?limit=1")
    if (!object(view) || view.limit !== 1) throw new IncompletePurchase("Unexpected purchasing limit")
    return view
  }))
  return totals(balances,open)
}

export async function purchasingRead(get:Read, scope:string) {
  const summary = await purchasingSummary(get)
  return completeOrders(await purchaseData(get,"/v1/objects/purchasing.Order?limit="+objectPageLimit),summary,scope)
}

type Send = (path: string, init: RequestInit) => Promise<Response>
const object = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v)
const hostedBase = "https://studio.example.invalid"

function v2Transport(send: Send) {
  let uncertain = false
  const client = hostedTransport(hostedBase, async (target, init) => {
    const url = new URL(target)
    if (url.origin !== hostedBase || url.search || url.hash || !init || init.method !== "POST" ||
        !/^\/v2\/actions\/[A-Za-z0-9._~-]+(?:\/preflight)?$/.test(url.pathname))
      throw Error("Invalid V2 action route")
    const response = await send(url.pathname, { ...init, credentials: "same-origin", cache: "no-store", redirect: "error" })
    uncertain = response.status === 408 || response.status >= 500
    return response
  })
  return { client, uncertain: () => uncertain }
}
export type ActionTransport = ReturnType<typeof v2Transport>

type Value = string | number | boolean | null | readonly Value[] | { readonly [name: string]: Value }
type Input = Record<string, Value>

function actionBody(action: string, ids: Record<string, string>, input: Input, idempotencyKey: string) {
  if (!/^[a-zA-Z][\w.-]*$/.test(action) || !idempotencyKey || !Object.keys(ids).length) throw Error("Invalid action binding")
  return { ids, input, idempotencyKey }
}

function unknownCode(code: string) {
  return code === "action.receipt_unavailable" || code === "norn.submit.unknown" ||
    code === "transport.unreachable" || code === "transport.malformed_refusal" ||
    code === "host.timeout" || code === "host.unreachable"
}

function actionSnapshotRequest(action: string, body: ReturnType<typeof actionBody>) {
  const path = "/v2/actions/" + encodeURIComponent(action)
  const init: RequestInit = { method: "POST", cache: "no-store", credentials: "same-origin", redirect: "error",
    headers: { "content-type": "application/json" }, body: JSON.stringify(body) }
  return { path, init }
}

function said(value: unknown, code: string) {
  if (typeof value !== "string") return ""
  const words = value.trim()
  return !words || words === code || words.length > 400 || /[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/.test(words) ? "" : words
}

function refusedBy(refusal: { code: string; message?: unknown; explanation?: unknown }) {
  const message = said(refusal.message, refusal.code)
  const explanation = said(refusal.explanation, refusal.code)
  return { kind: "refused" as const, code: refusal.code, message, explanation: explanation === message ? "" : explanation }
}

async function checkAction(transport: ActionTransport, action: string, body: ReturnType<typeof actionBody>) {
  const result = await transport.client.preflight(action, body)
  if (transport.uncertain()) return { kind: "unknown" as const, code: result.ok ? "host.unreachable" : result.refusal.code }
  if (result.ok) return { kind: "ready" as const, replay: false }
  if (result.refusal.code === "commit.v2.replayed") return { kind: "ready" as const, replay: true }
  if (unknownCode(result.refusal.code)) return { kind: "unknown" as const, code: result.refusal.code }
  return refusedBy(result.refusal)
}

export async function preflightAction(send: Send, action: string, ids: Record<string, string>,
  input: Input, idempotencyKey: string) {
  return checkAction(v2Transport(send), action, actionBody(action, ids, input, idempotencyKey))
}

export async function installedAction(send: Send, action: string, ids: Record<string, string>,
  input: Input, idempotencyKey: string, transport: ActionTransport = v2Transport(send)) {
  const body = actionBody(action, ids, input, idempotencyKey)
  const check = await checkAction(transport, action, body)
  if (check.kind !== "ready") return check
  const submitted = await transport.client.submit(action, body, { idempotencyKey })
  if (transport.uncertain()) return { kind: "unknown" as const, code: submitted.ok ? "norn.submit.unknown" : submitted.refusal.code }
  if (!submitted.ok) {
    if (unknownCode(submitted.refusal.code)) return { kind: "unknown" as const, code: submitted.refusal.code }
    return refusedBy(submitted.refusal)
  }
  if (submitted.output === null && /^[a-f0-9]{64}$/.test(submitted.receiptHash)) return { kind: "sent" as const }
  if (!object(submitted.output) || !/^sha256:[a-f0-9]{64}$/.test(submitted.receiptHash))
    return { kind: "unknown" as const, code: "norn.submit.unknown" }
  const { path, init } = actionSnapshotRequest(action, body)
  return { kind: "committed" as const, replayed: check.replay, receipt: submitted.receiptHash, output: submitted.output,
    snapshot: () => send(path + "/snapshot", init) }
}

export type CapacityChoice = { viewId: string; certificateId: string; goal: { readonly [name: string]: unknown }; index: number }

function capacityTransport(send: Send, path: string) {
  let uncertain = false
  const client = hostedTransport(hostedBase, async (target, init) => {
    const url = new URL(target)
    if (url.origin !== hostedBase || url.pathname !== path || url.search || url.hash || init?.method !== "POST") throw Error("Invalid plan route")
    const response = await send(path, { ...init, credentials: "same-origin", cache: "no-store", redirect: "error" })
    uncertain = response.status === 408 || response.status >= 500
    return response
  })
  return { client, uncertain: () => uncertain }
}

export async function capacityDecision(send: Send, viewId: string, goal: CapacityChoice["goal"]): Promise<unknown> {
  if (!/^[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$/.test(viewId)) throw Error("Invalid plan view")
  const { client } = capacityTransport(send, "/v1/views/" + viewId + "/decision")
  if (!client.decision) throw Error("Planning is unavailable")
  return client.decision(viewId, goal)
}

export async function applyCapacity(send: Send, action: string, ids: Record<string, string>, input: Input, idempotencyKey: string, choice: CapacityChoice) {
  const body = actionBody(action, ids, input, idempotencyKey)
  const { client, uncertain } = capacityTransport(send, "/v2/actions/" + encodeURIComponent(action) + "/apply-capacity")
  if (!client.applyCapacity) throw Error("Planning is unavailable")
  const result = await client.applyCapacity(action, body, { idempotencyKey }, choice)
  if (uncertain()) return { kind: "unknown" as const, code: result.ok ? "norn.submit.unknown" : result.refusal.code }
  if (!result.ok) return unknownCode(result.refusal.code) ? { kind: "unknown" as const, code: result.refusal.code } : refusedBy(result.refusal)
  if (!object(result.output) || !/^sha256:[a-f0-9]{64}$/.test(result.receiptHash)) return { kind: "unknown" as const, code: "norn.submit.unknown" }
  return { kind: "committed" as const, receipt: result.receiptHash }
}

export async function openDrawer(send: Send, drawer: string, currency: string) {
  if (!/^[A-Za-z0-9_-]{1,36}$/.test(drawer) || !["USD", "EGP"].includes(currency))
    return { status: "invalid" }
  const result = await installedAction(send, "treasury.open_drawer", { drawer }, { id: drawer, currency }, "open-" + drawer)
  if (result.kind === "unknown") {
    if (result.code === "norn.submit.unknown" || result.code === "transport.unreachable") throw Error("Missing receipt")
    return { status: "unconfirmedDetails" }
  }
  if (result.kind === "sent") return { status: "unconfirmedDetails" }
  if (result.kind === "refused") {
    if (result.code === "action.idempotency_conflict" || result.code === "commit.v2.replay_mismatch") return { status: "conflict" }
    if (result.code === "action.permission_denied" || result.code.startsWith("authz.")) return { status: "denied" }
    return { status: "refused" }
  }
  try {
    const response = await result.snapshot()
    const row: unknown = await response.json()
    if (response.ok && object(row) && row.currency === currency && typeof row.version === "number" &&
        Number.isSafeInteger(row.version) && row.version > 0 && object(result.output.drawer) && result.output.drawer.currency === currency)
      return { status: "opened" }
  } catch { }
  return { status: "unconfirmedDetails" }
}
