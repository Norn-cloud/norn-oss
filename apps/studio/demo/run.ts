import assert from "node:assert/strict"
import { mkdtempSync, rmSync } from "node:fs"
import { join, resolve } from "node:path"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import type { Send } from "../exact/work-session.ts"
import { adapters, studioIdentity } from "../exact/operations.ts"
import { runOperationsHost } from "../scripts/operations-host.ts"
import { answers, company, nextOrder, orders, people, priceRise, suppliers } from "./story.ts"

const [scratch, assets, port = "8791"] = process.argv.slice(2)
if (!scratch || !assets) throw Error("Usage: bun demo/run.ts <scratch directory> <built Studio> [port]")
const home = mkdtempSync(join(resolve(scratch), "demo-story-"))
const page = "g-supply-record"
const supplierPage = "g-supply-supplier"
const host = await runOperationsHost({ home, assets: resolve(assets), port: Number(port), pages: () => [], revision: () => "demo",
  identity: { kind: "sample" }, users: people.map(({ id, name, role }) => ({ id, name, workspaceRoles: { [company.id]: [role] } })),
  workspaces: [{ id: company.id, name: company.name, environmentId: "local", practice: true,
    sourcePaths: { supply: join(import.meta.dir, "supply.norn.ts") } }] })
async function stop(code: number) {
  await host.close()
  rmSync(home, { recursive: true, force: true })
  process.exit(code)
}
for (const signal of ["SIGINT", "SIGTERM"] as const) process.once(signal, () => { void stop(0) })
for (const problem of ["uncaughtException", "unhandledRejection"] as const) process.once(problem, error => { console.error(error); void stop(1) })

async function member(id: string): Promise<Send> {
  const headers = (extra = {}) => ({ origin: host.url, "sec-fetch-site": "same-origin", "content-type": "application/json", ...extra })
  const signed = await fetch(host.url + "/api/demo/actors/" + id, { method: "POST", headers: headers(), body: "{}" })
  const cookie = signed.headers.get("set-cookie")!.split(";")[0]!
  const me = await (await fetch(host.url + "/api/me", { headers: { cookie } })).json() as { sessionPin: string }
  await fetch(`${host.url}/api/workspaces/${company.id}/activate`, { method: "POST", headers: headers({ cookie, "x-norn-session": me.sessionPin }), body: "{}" })
  return (path, init) => fetch(host.url + path, { ...init, headers: { ...init?.headers as Record<string, string>, cookie, origin: host.url } })
}

const buyer = await member("sam")
const pin = (await studioIdentity(buyer)).workPin!
async function perform(offer: string, record: string, values: Record<string, string>, on = page) {
  const form = (entries: Record<string, string>) => ({ value: "", answers: Object.entries(entries).map(([key, value]) => ({ key, value })) })
  const before = await loadQueue(buyer, adapters, on, pin, record, "", 0, "all")
  const ready = await prepareStep(buyer, adapters, on, pin, record, offer, form(values), before.stamp)
  assert.equal(ready.status, "ready", `${offer}: ${ready.message}`)
  const done = await submitStep(buyer, adapters, on, pin, record, offer, form({ ...values, ...Object.fromEntries(ready.filled.map(field => [field.key, field.value])) }), ready.proof)
  assert.equal(done.status, "confirmed", `${offer}: ${done.message}`)
}
const numberOf = (name: string) => suppliers.find(supplier => supplier.display_name === name)!.reference
const money = (minor: number) => (minor / 100).toFixed(2)
for (const supplier of suppliers) await perform("supply-add_supplier", "", { ...supplier, currency: company.currency }, supplierPage)
for (const order of orders) await perform("supply-bring_in", numberOf(order.supplier), { reference: order.reference, currency: company.currency,
  product: order.product, units: String(order.units), unit_cost_minor: money(order.cost), unit_price_minor: money(order.price), ordered_on: order.ordered,
  promised_on: order.promised, received_on: order.received, approval_asked_on: order.asked, approval_given_on: order.approved }, supplierPage)
const { supplier: nextSupplier, ...next } = nextOrder
await perform("supply-create", "", { ...next, x_ref_supplier: numberOf(nextSupplier), currency: company.currency })

const stored = await (await buyer(`/api/host/v1/objects/supply.Record?limit=200&orgId=${company.id}&environmentId=local`, {})).json() as { records: { values: Record<string, unknown> }[] }
const rows = stored.records.map(record => record.values)
const past = rows.filter(row => row.stage === "received").sort((a, b) => String(a.reference).localeCompare(String(b.reference)))
const margins = (after: boolean) => past.filter(row => row.supplier === "Cedar Oils" && (String(row.ordered_on) >= priceRise) === after).map(row => row.unit_margin_minor)
assert.deepEqual(margins(false), answers.usualMargin)
assert.deepEqual(margins(true), answers.marginAfterRise)
assert.deepEqual(past.filter(row => String(row.received_on) > String(row.promised_on)).map(row => row.reference), answers.late)
console.log("ready", host.url, `${rows.length} orders`, JSON.stringify(answers))
setInterval(() => {}, 1e6)
