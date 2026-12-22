import { join } from "node:path"
import { type StudioPanel } from "../exact/studio-view.ts"
import type { PastReport } from "../exact/rule-table.ts"
import type { OperationsWorkspace } from "../scripts/operations-host.ts"
import { recorder } from "./seed-plans.ts"
import { engine, member } from "./session.ts"
import { costingOver, olderOrders, orders, people } from "./story.ts"

const author = "kim"
export const app = "purchase-orders"
export const source = "company_purchase_orders"
export const limit = 40_000
export const definitions = join(import.meta.dir, "../exact")
export const rulesWorkspace: OperationsWorkspace = { id: "rules", name: "Juniper Foods rules", environmentId: "local", practice: true, sourcePaths: {},
  studio: { members: people.map(person => person.id), authors: [author], publishers: [author], managers: [author] } }

const fields = [
  { key: "supplier", label: "Supplier", kind: "text" },
  { key: "order_cost", label: "Order cost", kind: "int" },
  { key: "units", label: "Units", kind: "int" },
  { key: "ordered", label: "Ordered", kind: "date" },
]
export const costOf = (order: { units: number, cost: number }) => Math.ceil(order.units * order.cost / 100)

type Reply = { ok: boolean, message: string, past?: PastReport }

async function studio(url: string) {
  const send = await member(url, author, rulesWorkspace.id)
  const at = (section: string, item: string, of: string) => "/api/studio?" + new URLSearchParams({ section, item, app: of })
  const pins = async () => {
    const now = await (await send("/api/me", {})).json() as { sessionPin: string, revision: string }
    return { "content-type": "application/json", "sec-fetch-site": "same-origin", "x-norn-session": now.sessionPin, "x-norn-revision": now.revision }
  }
  const read = async (section: string, item = "", of = app) => {
    const response = await send(at(section, item, of), { headers: await pins() })
    if (!response.ok) throw Error(`${section} ${item}: ${await response.text()}`)
    return await response.json() as StudioPanel
  }
  const run = async (section: string, item: string, command: string, given: Record<string, string> = {}, of = app) => {
    const panel = await read(section, item, of)
    for (const key of Object.keys(given)) if (!panel.fields.some(field => field.key === key)) throw Error(`${section} ${item} has no ${key}`)
    const response = await send(at(panel.section, panel.item, panel.app), { method: "POST", headers: await pins(),
      body: JSON.stringify({ stamp: panel.stamp, input: { command, digest: panel.review, values: panel.fields.map(field => given[field.key] ?? field.value) } }) })
    const reply = await response.json() as Reply
    if (!response.ok || !reply.ok) throw Error(`${section} ${item} ${command}: ${reply.message}`)
    return reply
  }
  const publish = async () => { await run("releases", "@", "review"); await run("releases", "@", "publish") }
  return { read, run, publish }
}

export async function seedRules(url: string) {
  const { read, run, publish } = await studio(url)
  await run("apps", "+records", "create", { title: "Purchase orders", space: "Purchasing", objectName: "Purchase order", objectKey: "purchase_orders", id: app, firstField: "Product", workflow: "simple" }, "")
  for (const field of fields) await run("model", "+", "save", field)
  await run("vocabulary", "record", "save", { en: "order", ar: "طلب" })
  for (const person of people) await run("access", "person:" + person.id, "change", { duty: source + "_editor" })
  const edit = { "edit.row": "all", "edit.column": "order_cost", "edit.part": "", "edit.label": "" }
  await run("rules", "", "add", { ...edit, "edit.operator": "gt", "edit.value": String(limit), "edit.label": "Over the order limit" })
  for (const [column, label] of [["units", "Units must be 1 or more"], ["order_cost", "Order cost must be 1 or more"]] as const)
    await run("rules", "", "add", { ...edit, "edit.column": column, "edit.operator": "lt", "edit.value": "1", "edit.label": label })
  await publish()

  const record = recorder(await engine(await member(url, "sam", rulesWorkspace.id), rulesWorkspace.id))
  const past = [...olderOrders, ...orders]
  for (let at = 0; at < past.length; at += 8) await Promise.all(past.slice(at, at + 8).map(order => record(source + ".create", { record: order.reference, event: order.reference + "-1" },
    { reference: order.reference, name: order.product, supplier: order.supplier, units: order.units, order_cost: costOf(order), ordered: order.ordered }, "create-" + order.reference)))

  const { key } = (await read("rules")).sheet!.rows[0]!
  const timings: number[] = []
  for (const amount of [25_000, limit]) {
    await run("rules", "", "cell", { ...edit, "edit.row": key, "edit.part": "need0", "edit.operator": "gt", "edit.value": String(amount) })
    const started = performance.now(), report = (await run("rules", "", "past")).past!
    timings.push(Math.round(performance.now() - started))
    const expected = costingOver(amount * 100)
    const counted = [report.checked, report.refused, report.missing, report.broken, report.silent, report.skipped].join()
    if (counted !== [past.length, expected.length, 0, 0, 0, 0].join()) throw Error(`limit ${amount} checked ${counted}`)
    if (expected.length <= 50 && report.records.map(item => item.id).sort().join() !== [...expected].sort().join()) throw Error(`limit ${amount} names other orders`)
  }
  await run("releases", "@", "discard", { discard: "confirm" })
  return { orders: past.length, timings }
}
