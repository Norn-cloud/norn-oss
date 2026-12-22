import { beforeAll, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import { detailLimits, type DetailLayers } from "../exact/generated-detail.ts"
import { appletSpec, memberModel, projectModel, stateField, withDesks, type AppletSpec, type MemberModel } from "../exact/generated-model.ts"
import { generatedPages } from "../exact/work-generated.ts"
import type { CellRow } from "../exact/work-items.ts"
import { nativeCli } from "../scripts/native-cli.ts"

const studio = resolve(import.meta.dir, "..")
const clock = { date: "2026-12-22", timezone: "UTC", asOf: "2026-12-22T08:00:00.000Z" }
const sources = { treasury: "packs/app-cash-count/src/cash-desk.norn.ts", receivables: "packs/app-receivables/src/receivables.norn.ts", supply: "demo/supply.norn.ts" }
const demo = new Map<string, { artifacts: unknown[]; specs: AppletSpec[] }>()

beforeAll(() => {
  for (const [domain, file] of Object.entries(sources)) {
    const run = Bun.spawnSync([nativeCli(), "compile", "--no-cache", resolve(studio, file), "--org", "local", "--env", "dev"], { cwd: studio, timeout: 30_000 })
    if (run.exitCode !== 0) throw Error(run.stderr.toString() || run.stdout.toString())
    const artifacts = JSON.parse(run.stdout.toString()) as unknown[]
    demo.set(domain, { artifacts, specs: domain === "supply" ? [] : [appletSpec(JSON.parse(readFileSync(resolve(studio, file, "../../applet.json"), "utf8")), artifacts)] })
  }
}, 120_000)

const member = (domain: string, roles: string[]) => withDesks(memberModel(demo.get(domain)!.artifacts, roles, "r1", demo.get(domain)!.specs), [])

async function detail(model: MemberModel, roles: string[], actor: string, type: string, id: string, rows: Record<string, CellRow[]>) {
  const { adapter } = generatedPages(model).find(({ page }) => page.source === type)!
  const list = await adapter.load({ actor, roles, practice: false, clock, read: async name => rows[name] ?? [] })
  const record = list.rows.find(row => row.id === id)!
  return { record, layers: await record.layers!() }
}

const filled = (model: MemberModel, type: string, state: string, at: number): CellRow => {
  const object = model.objects.find(item => item.type === type)!, status = stateField(object)
  const id = type + "-" + state + "-" + at
  const value = (kind: string, key: string): unknown => kind === "date" ? "2026-12-" + String(24 + at) : kind === "instant" ? "2026-12-0" + (at + 1) + "T09:00:00Z" : kind === "int" ? 1000 + at : kind === "decimal" ? "10.50"
    : kind === "bool" ? true : kind === "currency" ? "USD" : key + "-" + at
  return { id, version: 1, state, values: { ...Object.fromEntries(object.fields.map(field => [field.key, field.person ? "user:sam" : Object.keys(field.values)[0] ?? value(field.type.kind === "option" ? field.type.inner.kind : field.type.kind, field.key)])),
    id, ...status ? { [status]: state } : {} } }
}

const within = (layers: DetailLayers) => {
  expect(layers.facts.length).toBeLessThanOrEqual(detailLimits.facts)
  expect(layers.events.count).toBeLessThanOrEqual(detailLimits.events)
  expect(layers.lines.items.length).toBeLessThanOrEqual(detailLimits.lines)
  expect([layers.visual, layers.lines.items.length ? "lines" : ""].filter(Boolean).length).toBeLessThanOrEqual(detailLimits.visuals)
  expect(layers.onward.length).toBeLessThanOrEqual(detailLimits.primary)
  expect([layers.limit.ready, layers.parts.ready, layers.marks.ready].filter(Boolean).length).toBeLessThanOrEqual(detailLimits.visuals)
  expect(new Set(layers.facts.map(fact => fact.id)).size).toBe(layers.facts.length)
  expect(layers.facts.every(fact => fact.icon && fact.label && (fact.value || fact.kind === "protected"))).toBe(true)
}

test("every generated record page keeps to the limits for every role and state", async () => {
  const checked = new Map<string, number>()
  for (const [domain, { artifacts, specs }] of demo) {
    const { access } = projectModel(artifacts, specs)
    for (const role of new Set([...access.grants.values(), ...access.reads.values()].flatMap(set => [...set]))) {
      const model = member(domain, [role])
      const stock = Object.fromEntries(model.objects.map(object => {
        const status = stateField(object), states = status ? Object.keys(object.fields.find(field => field.key === status)!.values) : ["open"]
        return [object.type, states.flatMap(state => [0, 1, 2].map(at => filled(model, object.type, state, at)))]
      }))
      for (const { adapter } of generatedPages(model)) {
        const list = await adapter.load({ actor: "user:kim", roles: [role], practice: false, clock, read: async name => stock[name] ?? [] })
        for (const row of list.rows) {
          expect(row.offers.filter(offer => offer.primary).length).toBeLessThanOrEqual(detailLimits.primary)
          within(await row.layers!())
          checked.set(domain, (checked.get(domain) ?? 0) + 1)
        }
      }
    }
  }
  expect([...checked.keys()].sort()).toEqual([...demo.keys()].sort())
  expect([...checked.values()].every(count => count >= 6)).toBe(true)
})

test("a purchase order shows its cost against the limit, the price trend and who moved it", async () => {
  const order = (id: string, day: string, cost: number, stage: string): CellRow => ({ id, version: 1, state: "", values: { id, code: id, label: "Olive oil", reference: id, supplier: "Cedar Oils", supplier_record_ref: "cedar", product: "Olive oil", units: 1000,
    unit_cost_minor: cost, unit_price_minor: 900, ordered_on: day, promised_on: "2027-01-01", currency: "USD", order_total_minor: cost * 1000, unit_margin_minor: 900 - cost, stage, revision: 1, created_by: "user:sam", updated_by: "user:sam", updated_at: day + "T09:00:00Z" } })
  const rows = { "supply.Record": [order("PO-1", "2026-10-01", 420, "received"), order("PO-2", "2026-11-01", 480, "received"), order("PO-3", "2026-12-01", 546, "pending")],
    "supply.Supplier": [{ id: "cedar", version: 1, state: "", values: { id: "cedar", display_name: "Cedar Oils", reference: "Cedar", kind: "organization", currency: "USD", on_order_minor: 0 } }] }
  const { layers, record } = await detail(member("supply", ["supply_approver"]), ["supply_approver"], "user:kim", "supply.Record", "PO-3", rows)
  expect([layers.visual, layers.limit.value, layers.limit.limit]).toEqual(["limit", "$5,460.00", "$40,000.00"])
  expect(layers.facts.find(fact => fact.trend.ready)!.trend.stops.map(stop => stop.shown)).toEqual(["$4.20", "$4.80", "$5.46"])
  expect(layers.facts.find(fact => fact.kind === "record")).toMatchObject({ label: "Supplier", value: "Cedar Oils", linkId: "cedar" })
  expect(layers.steps.map(step => [step.id, step.state])).toEqual([["draft", "done"], ["pending", "current"], ["approved", "upcoming"]])
  expect(record.offers.filter(offer => offer.primary).map(offer => offer.action)).toEqual(["supply.approve"])
})

test("a record without a figure of its own lists what points at it, unfinished first, with the shared trend", async () => {
  const order = (id: string, day: string, cost: number, stage: string, received: string | null, product = "Olive oil"): CellRow => ({ id, version: 1, state: "", values: { id, code: id, label: product, reference: id, supplier: "Cedar Oils", supplier_record_ref: "cedar", product, units: 1000,
    unit_cost_minor: cost, unit_price_minor: 900, ordered_on: day, promised_on: stage === "pending" ? "2027-01-01" : day.slice(0, 8) + "11", received_on: received, currency: "USD", order_total_minor: cost * 1000, unit_margin_minor: 900 - cost, stage, revision: 1, created_by: "user:sam", updated_by: "user:sam", updated_at: day + "T09:00:00Z" } })
  const supplier = (id: string): CellRow => ({ id, version: 1, state: "", values: { id, display_name: id, reference: id, kind: "organization", currency: "USD", on_order_minor: 0 } })
  const orders = [order("PO-1", "2026-10-01", 420, "received", "2026-10-11"), order("PO-2", "2026-11-01", 480, "received", "2026-11-18"), order("PO-3", "2026-12-01", 546, "pending", null)]
  const see = async (held: CellRow[], id = "cedar") => (await detail(member("supply", ["supply_approver"]), ["supply_approver"], "user:kim", "supply.Supplier", id, { "supply.Record": held, "supply.Supplier": [supplier("cedar"), supplier("field")] })).layers
  const { lines, facts, visual } = await see(orders)
  expect([visual, lines.count, lines.page]).toEqual(["", 3, "g-supply-record"])
  expect(lines.items.map(item => [item.id, item.amount, item.note])).toEqual([["PO-3", "$5,460.00", "Promised 1 Jan 2027"], ["PO-2", "$4,800.00", "Promised 11 Nov 2026 · Received 18 Nov 2026"], ["PO-1", "$4,200.00", "Promised 11 Oct 2026 · Received 11 Oct 2026"]])
  expect(facts.map(fact => fact.label)).toEqual(["Cost per unit"])
  expect(facts[0]!.trend.stops.map(stop => stop.shown)).toEqual(["$4.20", "$4.80", "$5.46"])
  expect((await see([...orders, order("PO-4", "2026-12-02", 100, "received", null, "Tahini")])).facts.some(fact => fact.trend.ready)).toBe(false)
  expect((await see(Array.from({ length: 9 }, (_, i) => order("PO-" + i, "2026-10-0" + (i + 1), 420, "received", null)))).lines).toMatchObject({ count: 9, items: { length: detailLimits.lines }, more: { length: 4 } })
  expect((await see(orders, "field")).lines.count).toBe(0)
})

const till = (id: string, hidden: string[], amounts: Record<string, unknown> = {}): CellRow => ({ id, version: 4, state: "counted", ...hidden.length ? { revealable: hidden } : {}, values: { id, code: id, resource_code: id, label: "Till", status: "counted", currency: "USD", shift_number: 1,
  assigned_cashier_id: "user:sam", account_kind: "cash_till", closed_by: "", ...amounts } })
const count = (id: string, account: string, hidden: string[], amounts: Record<string, unknown> = {}): CellRow => ({ id, version: 1, state: "", ...hidden.length ? { revealable: hidden } : {}, values: { id, count_code: id, account_code: account, resource_code: account, shift_number: 1, counted_by: "user:sam", currency: "USD", ...amounts } })

test("a hidden amount gives the same page whatever it is, and nothing is drawn until both are open", async () => {
  const model = member("treasury", ["supervisor"]), measure = model.objects.find(object => object.type === "treasury.CashAccount")!.measures.find(item => item.kind === "pair")!
  if (measure.kind !== "pair") throw Error("Expected two amounts to compare")
  const joined = (row: CellRow, own: CellRow) => ({ ...row, values: { ...row.values, ...Object.fromEntries(measure.join.map(({ own: key, other }) => [other, own.values[key]])) } })
  const see = async (expected: string | null, counted: string | null) => {
    const own = till("till-1", expected === null ? ["expected_balance"] : [], expected === null ? {} : { expected_balance: expected })
    const row = joined(count("count-1", "till-1", counted === null ? ["counted_amount"] : [], counted === null ? {} : { counted_amount: counted }), own)
    return (await detail(model, ["supervisor"], "user:kim", "treasury.CashAccount", "till-1", { "treasury.CashAccount": [own], "treasury.CashCount": [row] })).layers
  }
  for (const [expected, counted] of [[null, null], ["300.00", null], [null, "298.50"]] as const) {
    const layers = await see(expected, counted)
    expect([layers.visual, layers.marks.ready, layers.marks.gap]).toEqual(["locked", false, ""])
    expect(JSON.stringify(layers)).not.toMatch(/300\.00|298\.50|1\.50/)
  }
  const open = await see("300.00", "298.50")
  expect([open.visual, open.marks.expected, open.marks.actual, open.marks.gap]).toEqual(["pair", "$300.00", "$298.50", "$1.50"])
})

test("a form says which of its values are protected, so a draft leaves them out", async () => {
  const roles = ["cashier"], open = { ...till("till-1", []), state: "open" }
  const { record } = await detail(member("treasury", roles), roles, "user:sam", "treasury.CashAccount", "till-1", { "treasury.CashAccount": [{ ...open, values: { ...open.values, status: "open" } }] })
  const fields = record.offers.find(offer => offer.action === "treasury.submit_count")!.fields!
  expect(fields.filter(field => field.guarded).map(field => field.key)).toEqual(["counted_amount"])
})

test("the next step on a linked record is offered to the person who may take it, and not to the one who asked", async () => {
  const receivable: CellRow = { id: "ORD-1", version: 1, state: "open", values: { id: "ORD-1", order_ref: "ORD-1", customer: "Harbor Supplies", account_ref: "Operating", currency: "USD", amount_minor: 125050, received_minor: 25050, status: "open", selection: 1 } }
  const proposal = (status: string): CellRow => ({ id: "P-1", version: 1, state: status, values: { proposal_code: "P-1", order_ref: "ORD-1", status, requested_by: "user:sam", requested_at: "2026-12-20T09:00:00Z", reviewer: "", decided_at: null, expires_on: "2026-12-31", amount_minor: 125050 } })
  const see = async (actor: string, status: string) => (await detail(member("receivables", ["reviewer"]), ["reviewer"], actor, "receivables.Receivable", "ORD-1", { "receivables.Receivable": [receivable], "receivables.AllocationProposal": [proposal(status)] })).layers
  const asked = await see("user:kim", "pending")
  expect(asked.onward).toEqual([{ id: "receivables.decide_allocation", label: "Decide allocation", page: "g-receivables-allocation-proposal", record: "P-1" }])
  expect([asked.visual, asked.parts.total]).toEqual(["part", "$1,250.50"])
  expect(asked.dates.stops.map(stop => [stop.shown, stop.place])).toEqual([["20 Dec 2026", "past"], ["31 Dec 2026", "ahead"]])
  expect((await see("user:sam", "pending")).onward).toEqual([])
  const settled = await see("user:kim", "applied")
  expect([settled.onward, settled.dates.ready]).toEqual([[], false])
})
