import assert from "node:assert/strict"
import { mkdtempSync, rmSync } from "node:fs"
import { join, resolve } from "node:path"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import { adapters, studioIdentity } from "../exact/operations.ts"
import { minorUnits } from "../exact/work-items.ts"
import { runOperationsHost } from "../scripts/operations-host.ts"
import { recorder, seedPlanning, seedStaffing } from "./seed-plans.ts"
import { definitions, rulesWorkspace, seedRules } from "./seed-rules.ts"
import { engine, member } from "./session.ts"
import { answers, company, costingOver, nextOrder, olderOrders, orderPage, orders, people, priceRise, suppliers } from "./story.ts"

const [scratch, assets, port = "8791", roster] = process.argv.slice(2)
if (!scratch || !assets) throw Error("Usage: bun demo/run.ts <scratch directory> <built Studio> [port] [shift pack directory]")
const home = mkdtempSync(join(resolve(scratch), "demo-story-"))
const supplierPage = "g-supply-supplier"
const packs = join(import.meta.dir, "../packs")
const host = await runOperationsHost({ home, definitions, assets: resolve(assets), port: Number(port), pages: () => [], revision: () => "demo",
  identity: { kind: "sample" }, users: people.map(({ id, name, roles }) => ({ id, name, workspaceRoles: { [company.id]: roles } })),
  workspaces: [{ id: company.id, name: company.name, environmentId: "local", practice: true,
    sourcePaths: { supply: join(import.meta.dir, "supply.norn.ts"),
      planning: join(packs, "app-planning/src/planning.norn.ts"), staffing: join(packs, "app-staffing/src/staffing.norn.ts"),
      ...roster ? { roster: join(resolve(roster), "src/roster.norn.ts") } : {} } }, rulesWorkspace] })
async function stop(code: number) {
  await host.close()
  rmSync(home, { recursive: true, force: true })
  process.exit(code)
}
for (const signal of ["SIGINT", "SIGTERM"] as const) process.once(signal, () => { void stop(0) })
for (const problem of ["uncaughtException", "unhandledRejection"] as const) process.once(problem, error => { console.error(error); void stop(1) })

const buyer = await member(host.url, "sam")
const pin = (await studioIdentity(buyer)).workPin!
async function perform(offer: string, record: string, values: Record<string, string>, on = orderPage) {
  const form = (entries: Record<string, string>) => ({ value: "", answers: Object.entries(entries).map(([key, value]) => ({ key, value })) })
  const before = await loadQueue(buyer, adapters, on, pin, record, "", 0, "all")
  const ready = await prepareStep(buyer, adapters, on, pin, record, offer, form(values), before.stamp)
  assert.equal(ready.status, "ready", `${offer}: ${ready.message}`)
  const done = await submitStep(buyer, adapters, on, pin, record, offer, form({ ...values, ...Object.fromEntries(ready.filled.map(field => [field.key, field.value])) }), ready.proof)
  assert.equal(done.status, "confirmed", `${offer}: ${done.message}`)
}
const numberOf = (name: string) => suppliers.find(supplier => supplier.display_name === name)!.reference
const money = (minor: number) => (minor / 100).toFixed(2)
const cents = (amount: unknown) => Number(minorUnits(amount, company.currency))
for (const supplier of suppliers) await perform("supply-add_supplier", "", { ...supplier, currency: company.currency }, supplierPage)
for (const order of orders) await perform("supply-bring_in", numberOf(order.supplier), { reference: order.reference,
  product: order.product, units: String(order.units), unit_cost: money(order.cost), unit_price: money(order.price), ordered_on: order.ordered,
  promised_on: order.promised, received_on: order.received, approval_asked_on: order.asked, approval_given_on: order.approved }, supplierPage)
const direct = await engine(buyer), record = recorder(direct)
for (const { reference, supplier, product, units, cost, price, ordered, promised, received, asked, approved } of olderOrders)
  await record("supply.bring_in", { supplier: numberOf(supplier), record: reference, event: "event-" + reference }, { reference, currency: company.currency, product, units, unit_cost: money(cost),
    unit_price: money(price), ordered_on: ordered, promised_on: promised, received_on: received, approval_asked_on: asked, approval_given_on: approved }, "bring-in-" + reference)
const started = new Date()
await Promise.all([seedPlanning(direct, started), seedStaffing(direct, Math.floor(started.getTime() / 86_400_000))])
if (roster) {
  const act = { planner: record, approver: recorder(await engine(await member(host.url, "kim"))) }
  const { seed } = await import(join(resolve(roster), "sample/seed.ts")) as { seed: (perform: (who: keyof typeof act, ...step: Parameters<typeof record>) => Promise<void>) => Promise<void> }
  await seed((who, ...step) => act[who](...step))
}
const { supplier: nextSupplier, ...next } = nextOrder
await perform("supply-new_order", "", { ...next, x_ref_supplier: numberOf(nextSupplier) })

const stored = await (await buyer(`/api/host/v1/objects/supply.PurchaseOrder?limit=200&orgId=${company.id}&environmentId=local`, {})).json() as { records: { values: Record<string, unknown> }[] }
const rows = stored.records.map(record => record.values)
const known = new Set(orders.map(order => order.reference))
const past = rows.filter(row => row.stage === "received" && known.has(String(row.reference))).sort((a, b) => String(a.reference).localeCompare(String(b.reference)))
const margins = (after: boolean) => past.filter(row => row.supplier === "Cedar Oils" && (String(row.ordered_on) >= priceRise) === after).map(row => cents(row.unit_margin))
assert.deepEqual(margins(false), answers.usualMargin)
assert.deepEqual(margins(true), answers.marginAfterRise)
assert.deepEqual(past.filter(row => String(row.received_on) > String(row.promised_on)).map(row => row.reference), answers.late)
assert.deepEqual(rows.filter(row => cents(row.order_total) > 2_500_000).map(row => row.reference).sort(), costingOver(2_500_000).sort())
const checked = await seedRules(host.url)
console.log("rules", JSON.stringify(checked))
console.log("ready", host.url, `${rows.length} orders`, JSON.stringify(answers))
setInterval(() => {}, 1e6)
