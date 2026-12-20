import { readDocument } from "../src/lib/exact.ts"
import { hostedTransport } from "@norn/authoring/client"

function readOrders(page: unknown, scope: string) {
  if (!object(page) || page.objectType !== "purchasing.Order" || !Array.isArray(page.records) ||
      page.next !== null || !object(page.total) || page.total.approximate !== false ||
      page.total.count !== page.records.length || page.quarantineCount !== 0 || page.records.length > 200)
    throw Error("Incomplete order page")
  const seen = new Set<string>()
  return page.records.map((row: unknown) => {
    if (!object(row) || row.scope !== scope || row.objectType !== page.objectType ||
        row.withheld !== false || row.suppressed || row.masked !== undefined || !Array.isArray(row.withheldProperties) || row.withheldProperties.length ||
        typeof row.id !== "string" || !/^ORD-[0-9]{1,12}$/.test(row.id) || seen.has(row.id) ||
        typeof row.version !== "number" || !Number.isSafeInteger(row.version) || row.version < 1 ||
        !object(row.values)) throw Error("Invalid order")
    seen.add(row.id)
    const { customer, placed, currency, reported, reference, amount, received, flagged } = row.values
    if (typeof customer !== "string" || !customer.trim() || typeof flagged !== "boolean" ||
        typeof placed !== "string" || !/^\d{4}-\d{2}-\d{2}$/.test(placed) ||
        !Number.isFinite(Date.parse(placed)) || new Date(placed).toISOString().slice(0, 10) !== placed || currency !== "USD" ||
        typeof reported !== "number" || !Number.isSafeInteger(reported) || reported < 0 || reported > 100000000 ||
        typeof reference !== "string" || (reported > 0 && !reference.trim()) ||
        typeof amount !== "number" || !Number.isSafeInteger(amount) || amount <= 0 || amount > 100000000 ||
        typeof received !== "number" || !Number.isSafeInteger(received) || received < 0 || received > amount)
      throw Error("Invalid purchasing projection")
    return { id: row.id, version: row.version, customer, placed, reported, reference, amount, received, flagged }
  }).sort((a, b) => b.placed.localeCompare(a.placed) || a.id.localeCompare(b.id))
}

export function purchaseSnapshot(page: unknown, balances: unknown, outstanding: unknown, scope: string) {
  function aggregate(response: unknown, id: string) {
    if (!object(response) || response.viewId !== "purchasing." + id ||
        typeof response.snapshotVersion !== "number" || !Number.isSafeInteger(response.snapshotVersion) || response.snapshotVersion < 0 || !Array.isArray(response.rows) ||
        response.rows.length !== 1 || !object(response.rows[0])) throw Error("Missing purchasing view")
    return { row: response.rows[0], version: response.snapshotVersion }
  }
  const rows = readOrders(page, scope)
  const { row: amounts, version } = aggregate(balances, "balances")
  const counts = aggregate(outstanding, "outstanding")
  const { total, received } = amounts
  const { unpaid } = counts.row
  if (version !== counts.version || amounts.orders !== rows.length ||
      typeof total !== "number" || total !== rows.reduce((n, o) => n + o.amount, 0) ||
      typeof received !== "number" || received !== rows.reduce((n, o) => n + o.received, 0) ||
      typeof unpaid !== "number" || unpaid !== rows.filter(o => o.received < o.amount).length)
    throw Error("Inconsistent purchasing views")
  return { rows, total, received, unpaid }
}

export function scopedPath(path:string, query:string) {
  return path + (path.includes("?") ? "&" : "?") + query
}

export async function purchasingRead(get: (path: string) => Promise<string>, scope: string) {
  async function read(path: string) {
    const { document, numbers } = readDocument(await get(path), "live")
    for (const raw of numbers.values()) {
      if (!/^(0|[1-9]\d*)$/.test(raw) || !Number.isSafeInteger(Number(raw))) throw Error("Invalid purchasing number")
    }
    return document
  }
  const [page, balances, outstanding] = await Promise.all([
    read("/v1/objects/purchasing.Order?limit=200"), read("/v1/views/purchasing.balances"), read("/v1/views/purchasing.outstanding"),
  ])
  return purchaseSnapshot(page, balances, outstanding, scope)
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

async function checkAction(transport: ReturnType<typeof v2Transport>, action: string, body: ReturnType<typeof actionBody>) {
  const result = await transport.client.preflight(action, body)
  if (transport.uncertain()) return { kind: "unknown" as const, code: result.ok ? "host.unreachable" : result.refusal.code }
  if (result.ok) return { kind: "ready" as const, replay: false }
  if (result.refusal.code === "commit.v2.replayed") return { kind: "ready" as const, replay: true }
  if (unknownCode(result.refusal.code)) return { kind: "unknown" as const, code: result.refusal.code }
  return { kind: "refused" as const, code: result.refusal.code }
}

export async function preflightAction(send: Send, action: string, ids: Record<string, string>,
  input: Input, idempotencyKey: string) {
  return checkAction(v2Transport(send), action, actionBody(action, ids, input, idempotencyKey))
}

export async function installedAction(send: Send, action: string, ids: Record<string, string>,
  input: Input, idempotencyKey: string) {
  const body = actionBody(action, ids, input, idempotencyKey)
  const transport = v2Transport(send)
  const check = await checkAction(transport, action, body)
  if (check.kind !== "ready") return check
  const submitted = await transport.client.submit(action, body, { idempotencyKey })
  if (transport.uncertain()) return { kind: "unknown" as const, code: submitted.ok ? "norn.submit.unknown" : submitted.refusal.code }
  if (!submitted.ok) {
    if (unknownCode(submitted.refusal.code)) return { kind: "unknown" as const, code: submitted.refusal.code }
    return { kind: "refused" as const, code: submitted.refusal.code }
  }
  if (!object(submitted.output) || !/^sha256:[a-f0-9]{64}$/.test(submitted.receiptHash))
    return { kind: "unknown" as const, code: "norn.submit.unknown" }
  const { path, init } = actionSnapshotRequest(action, body)
  return { kind: "committed" as const, receipt: submitted.receiptHash, output: submitted.output,
    snapshot: () => send(path + "/snapshot", init) }
}

export async function openDrawer(send: Send, drawer: string, currency: string) {
  if (!/^[A-Za-z0-9_-]{1,36}$/.test(drawer) || !["USD", "EGP"].includes(currency))
    return { status: "invalid" }
  const result = await installedAction(send, "treasury.open_drawer", { drawer }, { id: drawer, currency }, "open-" + drawer)
  if (result.kind === "unknown") {
    if (result.code === "norn.submit.unknown" || result.code === "transport.unreachable") throw Error("Missing receipt")
    return { status: "unconfirmedDetails" }
  }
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
