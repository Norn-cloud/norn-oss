import assert from "node:assert/strict"
import { join, resolve } from "node:path"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import { adapters, studioIdentity } from "../exact/operations.ts"
import { minorUnits } from "../exact/work-items.ts"
import { runOperationsHost } from "../scripts/operations-host.ts"
import { recorder, seedPlanning, seedStaffing } from "./seed-plans.ts"
import { engine, member } from "./session.ts"
import { answers, company, costingOver, nextOrder, olderOrders, orderPage, orders, people, priceRise, suppliers } from "./story.ts"

const author = "kim"
const supplierPage = "g-supply-supplier"
const packs = join(import.meta.dir, "../packs")

type Options = { roster?: string | undefined; origins?: readonly string[] | undefined; root?: string | undefined }

export function openCompany(home: string, assets: string, port: number, { roster, origins, root }: Options = {}) {
  const used = (role: string) => !!roster || !role.startsWith("roster_")
  return runOperationsHost({ home, definitions: join(import.meta.dir, "../exact"), assets: resolve(assets), port, ...(origins ? { origins } : {}), ...(root ? { root } : {}), pages: () => [], revision: () => "demo",
    identity: { kind: "sample" }, users: people.map(({ id, name, note }) => ({ id, name, note, workspaceRoles: {} })),
    workspaces: [{ id: company.id, name: company.name, environmentId: "local", practice: true,
      sourcePaths: { supply: join(import.meta.dir, "supply.norn.ts"),
        planning: join(packs, "app-planning/src/planning.norn.ts"), staffing: join(packs, "app-staffing/src/staffing.norn.ts"),
        ...roster ? { roster: join(resolve(roster), "src/roster.norn.ts") } : {} },
      firstRoles: Object.fromEntries(people.map(({ id, roles }) => [id, roles.filter(used)])),
      studio: { members: people.map(person => person.id), authors: [author], publishers: [author], managers: [author] } }] })
}

export async function seedCompany(url: string, { roster }: Options = {}) {
  const buyer = await member(url, "sam")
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
    const act = { planner: record, approver: recorder(await engine(await member(url, "kim"))) }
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
  return rows.length
}
