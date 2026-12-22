import { sampleOrders } from "../exact/samples.ts"
import { previewOrigin } from "./preview-origin.ts"
import { installedAction, purchasingRead, scopedPath } from "../exact/installed.ts"
import { existsSync } from "node:fs"
import { join } from "node:path"
import { start } from "./local-cell-process.ts"

type PurchasingCell = Awaited<ReturnType<typeof start>>
export function createSnapshotFanout<T>(encode:(snapshot:T)=>Uint8Array) {
  const subscribers = new Set<ReadableStreamDefaultController<Uint8Array>>()
  function publish(snapshot:T) {
    const update = encode(snapshot)
    for (const listener of subscribers) {
      try { listener.enqueue(update) } catch { subscribers.delete(listener) }
    }
  }
  return {
    add: (listener:ReadableStreamDefaultController<Uint8Array>) => subscribers.add(listener),
    remove: (listener:ReadableStreamDefaultController<Uint8Array>) => subscribers.delete(listener),
    publish,
    disconnect() {
      for (const listener of subscribers) listener.error(Error("Purchasing read-back unavailable"))
      subscribers.clear()
    },
  }
}
function buyer(cell: PurchasingCell) {
  return (path: string, init: RequestInit) => fetch(cell.base + scopedPath(path,"orgId=local&environmentId=dev"), {
    ...init, redirect: "error", signal: AbortSignal.timeout(6000),
    headers: { "content-type": "application/json", "x-norn-dev-token": cell.token,
      "x-norn-actor": "studio-preview", "x-norn-roles": "buyer" },
  })
}

async function orderSnapshot(cell: PurchasingCell) {
  const get = async (path: string) => {
    const response = await buyer(cell)(path, {})
    if (!response.ok) throw Error("Purchasing read refused")
    return response.text()
  }
  return purchasingRead(get, "local/dev")
}

export async function provisionOrders(dir: string) {
  const cell = await start(dir, "purchasing")
  try {
    for (const { id, day, ...fields } of sampleOrders) {
      const input = { id, ...fields, placed: "2026-12-" + String(day).padStart(2, "0"),
        reported: id === "ORD-1045" ? 20000 : 0, reference: id === "ORD-1045" ? "Email and purchase order 7781" : "" }
      const result = await installedAction(buyer(cell), "purchasing.record_order", { order: id }, input, "sample-" + id)
      if (result.kind !== "committed") throw Error("Could not provision " + id)
    }
    const { rows } = await orderSnapshot(cell)
    if (!sampleOrders.every(o => rows.some(r => r.id === o.id))) throw Error("Incomplete order fixture")
    return rows.length
  } finally { cell.child.kill(); await cell.child.exited }
}

export function purchasingCell(home: string) {
  const dir = join(home, "cell", "purchasing-v2")
  let pending: ReturnType<typeof start> | undefined
  const headers = { "cache-control": "no-store", "cross-origin-resource-policy": "same-origin" }
  const reply = (status: number, result: string) => Response.json({ status: result }, { status, headers })
  const encode = (snapshot: Awaited<ReturnType<typeof purchasingRead>>) => new TextEncoder().encode("data: " + JSON.stringify(snapshot) + "\n\n")
  const subscribers = createSnapshotFanout(encode)
  let tail = Promise.resolve()
  async function handle(request: Request, action: unknown) {
    if (!existsSync(join(dir, "ready")) || !existsSync(join(dir, "purchasing.ts")) || !existsSync(join(dir, "purchasing.sqlite")))
      return reply(503, "unavailable")
    pending ??= start(dir, "purchasing")
    const cell = await pending
    if (cell.child.exitCode !== null) { pending = undefined; return reply(503, "unavailable") }
    const snapshot = await orderSnapshot(cell)
    if (request.method === "GET") {
      let listener: ReadableStreamDefaultController<Uint8Array>
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          listener = controller
          controller.enqueue(encode(snapshot))
          subscribers.add(listener)
        },
        cancel() { subscribers.remove(listener) },
      })
      return new Response(stream, { headers: { ...headers, "content-type": "text/event-stream" } })
    }
    if (!action || typeof action !== "object" || !("flagged" in action) || !("id" in action) || !("version" in action) ||
        Object.keys(action).sort().join() !== "flagged,id,version" ||
        typeof action.flagged !== "boolean" || !Number.isSafeInteger(action.version)) return reply(400, "invalid")
    const order = snapshot.rows.find(o => o.id === action.id)
    if (!order) return reply(403, "refused")
    if (order.version !== action.version || order.flagged === action.flagged) return reply(409, "changed")
    const result = await installedAction(buyer(cell), "purchasing.set_flag", { order: order.id },
      { flagged: action.flagged }, "review-" + order.id + "-" + order.version)
    if (result.kind === "refused") return reply(403, "refused")
    let latest: Awaited<ReturnType<typeof purchasingRead>>
    try { latest = await orderSnapshot(cell) }
    catch { subscribers.disconnect(); return reply(503, "unavailable") }
    subscribers.publish(latest)
    if (!latest.rows.some(o => o.id === order.id && o.version > order.version && o.flagged === action.flagged))
      return reply(409, "changed")
    return reply(200, "confirmed")
  }
  return async (request: Request) => {
    const origin = request.headers.get("origin")
    const local = previewOrigin()
    if (request.headers.get("host") !== new URL(local).host || (origin && origin !== local) ||
        (request.method !== "GET" && (request.method !== "POST" || origin !== local ||
          request.headers.get("content-type") !== "application/json" || Number(request.headers.get("content-length") ?? Infinity) > 512)))
      return Promise.resolve(reply(403, "refused"))
    const action = request.method === "POST" ? await request.json().catch(() => null) : null
    const response = tail.then(() => handle(request, action)).catch(() => {
      if (pending) void pending.catch(() => { pending = undefined })
      return reply(503, "unavailable")
    })
    tail = response.then(() => {})
    return response
  }
}

export function previewCell(home: string) {
  const dir = join(home, "cell")
  let pending: ReturnType<typeof start> | undefined
  return async (req: Request, verb: string) => {
    const deny = (status: number) => new Response(null, { status })
    if (!existsSync(join(dir, "cash-desk.ts"))) return deny(503)
    if (req.method !== "POST" || req.headers.get("origin") !== previewOrigin() ||
        req.headers.get("content-type") !== "application/json" || Number(req.headers.get("content-length") ?? Infinity) > 1024 ||
        !["", "/preflight", "/snapshot"].includes(verb)) return deny(403)
    const raw = await req.json().catch(() => null)
    const drawer = raw?.ids?.drawer
    const currency = raw?.input?.currency
    if (typeof drawer !== "string" || raw.input?.id !== drawer || !/^[a-zA-Z0-9_-]{1,36}$/.test(drawer) ||
        !["USD", "EGP"].includes(currency) || raw.idempotencyKey !== "open-" + drawer) return deny(400)
    try {
      pending ??= start(dir)
      const local = await pending
      if (local.child.exitCode !== null) { pending = undefined; return deny(503) }
      const result = await fetch(local.base + "/v2/actions/treasury.open_drawer" + verb + "?orgId=local&environmentId=dev", {
        method: "POST", redirect: "error", signal: AbortSignal.timeout(6000),
        headers: { "content-type": "application/json", "x-norn-dev-token": local.token,
          "x-norn-actor": "studio-preview", "x-norn-roles": "cashier" },
        body: JSON.stringify({ ids: { drawer }, input: { id: drawer, currency }, idempotencyKey: raw.idempotencyKey }),
      })
      const value = await result.json()
      const headers = { "cache-control": "no-store" }
      if (verb === "/snapshot" && result.ok) {
        const found = value.rows?.find((r: { key: string; objectType: string }) =>
          r.key === drawer && r.objectType === "treasury.Float")
        return Response.json({ version: found?.version ?? null, currency: found?.values?.currency ?? null }, { headers })
      }
      return Response.json(value, { status: result.status, headers })
    } catch {
      if (pending) void pending.catch(() => { pending = undefined })
      return deny(503)
    }
  }
}
