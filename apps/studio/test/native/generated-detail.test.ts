import { test } from "bun:test"
import { deepStrictEqual, ok, strictEqual } from "node:assert/strict"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import { detailLimits, type DetailLayers } from "../../exact/generated-detail.ts"
import { appletSpec, memberModel, projectModel, stateField, withDesks, type GeneratedObject, type MemberModel } from "../../exact/generated-model.ts"
import { generatedPages } from "../../exact/work-generated.ts"
import { money, type CellRow } from "../../exact/work-items.ts"
import { nativeCli } from "../../scripts/native-cli.ts"
import { Arbitrary, between, checkProperty, constantFrom, Effect, literals } from "../../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 200) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.promise(async () => holds(value)), { runs })), 120_000)

const studio = resolve(import.meta.dir, "../..")
const clock = { date: "2026-12-22", timezone: "UTC", asOf: "2026-12-22T08:00:00.000Z" }
const load = (file: string) => {
  const run = Bun.spawnSync([nativeCli(), "compile", "--no-cache", resolve(studio, file), "--org", "local", "--env", "dev"], { cwd: studio, timeout: 60_000 })
  if (run.exitCode !== 0) throw Error(run.stderr.toString() || run.stdout.toString())
  const artifacts = JSON.parse(run.stdout.toString()) as unknown[]
  return { artifacts, specs: [appletSpec(JSON.parse(readFileSync(resolve(studio, file, "../../applet.json"), "utf8")), artifacts)] }
}
const domains = { treasury: load("packs/app-cash-count/src/cash-desk.norn.ts"), receivables: load("packs/app-receivables/src/receivables.norn.ts") }
const member = (domain: keyof typeof domains, roles: string[]) => withDesks(memberModel(domains[domain].artifacts, roles, "r1", domains[domain].specs), [])
const views = (["treasury", "receivables"] as const).flatMap(domain => {
  const { access } = projectModel(domains[domain].artifacts, domains[domain].specs)
  return [...new Set([...access.grants.values(), ...access.reads.values()].flatMap(set => [...set]))].map(role => ({ domain, role, model: member(domain, [role]) }))
})

const optionsOf = ({ type }: GeneratedObject["fields"][number]) => { const held = type.kind === "option" ? type.inner : type; return held.kind === "enum" ? held.values : [] }
const statesOf = (object: GeneratedObject) => { const field = object.fields.find(item => item.key === stateField(object)); return field ? optionsOf(field) : ["open"] }
const filled = (object: GeneratedObject, state: string, made: { at: number; blank: boolean; person: string }, index: number): CellRow => {
  const status = stateField(object), id = object.type + "-" + state + "-" + index
  const day = "2026-12-" + String(made.at % 28 + 1).padStart(2, "0")
  const value = (kind: string, key: string): unknown => kind === "date" ? day : kind === "instant" ? day + "T09:00:00Z" : kind === "int" ? made.at : kind === "decimal" ? (made.at / 100).toFixed(2)
    : kind === "bool" ? made.at % 2 === 0 : kind === "currency" ? "USD" : key + "-" + made.at
  return { id, version: 1, state, values: { ...Object.fromEntries(object.fields.map(field => [field.key, made.blank && field.type.kind === "option" ? null : field.person ? made.person
    : optionsOf(field)[made.at % Math.max(1, optionsOf(field).length)] ?? value(field.type.kind === "option" ? field.type.inner.kind : field.type.kind, field.key)])), id, ...status ? { [status]: state } : {} } }
}
const within = (layers: DetailLayers) => {
  const held = [[layers.facts, detailLimits.facts], [layers.lines.items, detailLimits.lines], [layers.onward, detailLimits.primary],
    [[layers.visual, layers.lines.items.length ? "lines" : ""].filter(Boolean), detailLimits.visuals], [[layers.limit, layers.parts, layers.marks].filter(item => item.ready), detailLimits.visuals]] as const
  for (const [items, most] of held) ok(items.length <= most, `${items.length} is over ${most}`)
  ok(layers.events.count <= detailLimits.events)
  strictEqual(new Set(layers.facts.map(fact => fact.id)).size, layers.facts.length)
  ok(layers.facts.every(fact => fact.icon && fact.label && (fact.value || fact.kind === "protected")))
}

const person = literals(["user:sam", "user:kim"])
const stock = Arbitrary.array(Arbitrary.all({ at: between(0, 999_999), blank: literals([true, false]), person }), { minLength: 1, maxLength: 4 })
law("every generated record page keeps to its limits for every role and every state", stock, async made => {
  const seen = new Set<string>()
  for (const { domain, role, model } of views) {
    const rows = new Map(model.objects.map(object => [object.type, statesOf(object).flatMap(state => made.map((item, i) => filled(object, state, item, i)))]))
    for (const { adapter } of generatedPages(model)) for (const row of (await adapter.load({ actor: "user:kim", roles: [role], practice: false, clock, read: async name => rows.get(name) ?? [] })).rows) {
      ok(row.offers.filter(offer => offer.primary).length <= detailLimits.primary)
      within(await row.layers!())
      seen.add(domain)
    }
  }
  deepStrictEqual([...seen].sort(), Object.keys(domains).sort())
}, 25)

const detail = async (model: MemberModel, roles: string[], actor: string, type: string, id: string, rows: Record<string, CellRow[]>) => {
  const { adapter } = generatedPages(model).find(({ page }) => page.source === type)!
  const list = await adapter.load({ actor, roles, practice: false, clock, read: async name => rows[name] ?? [] })
  return list.rows.find(row => row.id === id)!.layers!()
}
const supervisor = member("treasury", ["supervisor"]), pair = supervisor.objects.find(object => object.type === "treasury.CashAccount")!.measures.find(item => item.kind === "pair")
if (pair?.kind !== "pair") throw Error("Expected two amounts to compare")
const { join } = pair
const amount = between(0, 99_999_999), decimal = (minor: number) => (minor / 100).toFixed(2)
const till = (expected: number | null, counted: number | null) => {
  const own: CellRow = { id: "till-1", version: 4, state: "counted", ...expected === null ? { revealable: ["expected_balance"] } : {}, values: { id: "till-1", code: "till-1", resource_code: "till-1", label: "Till", status: "counted", currency: "USD",
    shift_number: 1, assigned_cashier_id: "user:sam", account_kind: "cash_till", closed_by: "", ...expected === null ? {} : { expected_balance: decimal(expected) } } }
  const count: CellRow = { id: "count-1", version: 1, state: "", ...counted === null ? { revealable: ["counted_amount"] } : {}, values: { id: "count-1", count_code: "count-1", account_code: "till-1", resource_code: "till-1", shift_number: 1,
    counted_by: "user:sam", currency: "USD", ...counted === null ? {} : { counted_amount: decimal(counted) }, ...Object.fromEntries(join.map(({ own: key, other }) => [other, own.values[key]])) } }
  return detail(supervisor, ["supervisor"], "user:kim", "treasury.CashAccount", "till-1", { "treasury.CashAccount": [own], "treasury.CashCount": [count] })
}
law("while either amount is hidden the page is the same whatever the other one is, and the gap is drawn only when both are open",
  Arbitrary.all({ expected: amount, counted: amount, hidden: literals(["expected", "counted", "both", "none"]) }), async ({ expected, counted, hidden }) => {
    const layers = await till(hidden === "expected" || hidden === "both" ? null : expected, hidden === "counted" || hidden === "both" ? null : counted)
    if (hidden === "none") {
      deepStrictEqual([layers.visual, layers.marks.expected, layers.marks.actual], ["pair", money(expected, "USD"), money(counted, "USD")])
      strictEqual(layers.marks.gap, expected === counted ? "" : money(Math.abs(expected - counted), "USD"))
      return
    }
    deepStrictEqual([layers.visual, layers.marks.ready, layers.marks.gap], ["locked", false, ""])
    deepStrictEqual(layers, await till(hidden === "counted" ? 7 : null, hidden === "expected" ? 7 : null))
  })

const proposals = projectModel(domains.receivables.artifacts, domains.receivables.specs).objects.find(object => object.type === "receivables.AllocationProposal")!
const readers = views.filter(view => view.domain === "receivables" && ["receivables.Receivable", "receivables.AllocationProposal"].every(type => generatedPages(view.model).some(({ page }) => page.source === type)))
law("the next step on a linked record is offered only to somebody who may take it and did not ask for it",
  Arbitrary.all({ view: constantFrom(readers), actor: person, asker: person, status: constantFrom(statesOf(proposals)), total: between(1, 9_999_999), paid: between(0, 100) }), async ({ view, actor, asker, status, total, paid }) => {
    const received = Math.floor(total * paid / 100)
    const receivable: CellRow = { id: "ORD-1", version: 1, state: "open", values: { id: "ORD-1", order_ref: "ORD-1", customer: "Harbor Supplies", account_ref: "Operating", currency: "USD", amount_minor: total, received_minor: received, status: "open", selection: 1 } }
    const proposal: CellRow = { id: "P-1", version: 1, state: status, values: { proposal_code: "P-1", order_ref: "ORD-1", status, requested_by: asker, requested_at: "2026-12-20T09:00:00Z", reviewer: "", decided_at: null, expires_on: "2026-12-31", amount_minor: total } }
    const layers = await detail(view.model, [view.role], actor, "receivables.Receivable", "ORD-1", { "receivables.Receivable": [receivable], "receivables.AllocationProposal": [proposal] })
    const may = view.role === "reviewer" && status === "pending" && actor !== asker
    deepStrictEqual(layers.onward.filter(step => step.id === "receivables.decide_allocation"),
      may ? [{ id: "receivables.decide_allocation", label: "Decide allocation", page: "g-receivables-allocation-proposal", record: "P-1" }] : [])
    deepStrictEqual([layers.visual, layers.parts.total], ["part", money(total, "USD")])
  })
