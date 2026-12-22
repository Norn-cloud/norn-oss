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
const sources = { treasury: "packs/app-cash-count/src/cash-desk.norn.ts", receivables: "packs/app-receivables/src/receivables.norn.ts" }
const demo = new Map<string, { artifacts: unknown[]; specs: AppletSpec[] }>()

beforeAll(() => {
  for (const [domain, file] of Object.entries(sources)) {
    const run = Bun.spawnSync([nativeCli(), "compile", "--no-cache", resolve(studio, file), "--org", "local", "--env", "dev"], { cwd: studio, timeout: 30_000 })
    if (run.exitCode !== 0) throw Error(run.stderr.toString() || run.stdout.toString())
    const artifacts = JSON.parse(run.stdout.toString()) as unknown[]
    demo.set(domain, { artifacts, specs: [appletSpec(JSON.parse(readFileSync(resolve(studio, file, "../../applet.json"), "utf8")), artifacts)] })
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
  expect([layers.limit.ready, layers.parts.ready, layers.marks.ready, layers.dates.ready, layers.steps.length > 0].filter(Boolean).length).toBeLessThanOrEqual(detailLimits.visuals)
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
  expect(asked.dates.ready).toBe(false)
  expect((await see("user:sam", "pending")).onward).toEqual([])
  const settled = await see("user:kim", "applied")
  expect([settled.onward, settled.dates.ready]).toEqual([[], false])
})
