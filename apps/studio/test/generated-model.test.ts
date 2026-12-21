import { beforeAll, describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import { appletSpec, entryPoints, generatedCoverage, generatedPageId, memberModel, projectModel, withDesks, type AppletSpec,
  type DeskPage } from "../exact/generated-model.ts"
import { generatedAdapter, generatedPages } from "../exact/work-generated.ts"
import type { CellRow } from "../exact/work-items.ts"
import { nativeCli } from "../scripts/native-cli.ts"
import { admitWorkPage } from "../scripts/work-admission.ts"
import { installedAdapters } from "../scripts/work-sources.ts"

const ext = (value: Record<string, unknown>) => ({ extensions: { "norn.v2/1.0.0": value } })

function entity(name: string, properties: Record<string, unknown>, more: Record<string, unknown> = {}, canonical: Record<string, unknown> = {}) {
  return { kind: "entity", artifactId: name + ".entity", payload: { ...canonical, ...ext({ object: { name, properties, unique: [["code"]], ...more } }) } }
}

function action(id: string, bindings: [string, string, string][], input: Record<string, unknown> = {}, more: Record<string, unknown> = {}) {
  return { kind: "action", artifactId: id + ".action", payload: { actionId: id, ...ext({
    action: { access: "shop.desk", contract: { actionId: id, bindings: bindings.map(([mode, name, objectType]) => ({ mode, name, objectType })) },
      inputSchema: input, ...more },
    refusals: [{ code: "shop.closed", category: "precondition", message: "The order is closed." }],
  }) } }
}

const text = { kind: "text", maxBytes: 64 }
const artifacts = [
  entity("shop.Order", {
    code: { type: text }, customer: { type: text }, currency: { type: { kind: "currency" } },
    amount_minor: { type: { kind: "int", lo: 0, hi: 1000000 } }, placed: { type: { kind: "date" } },
    note: { type: text, markings: ["shop.private"] }, status: { type: { kind: "enum", values: ["closed", "draft", "open"] } },
    weight: { type: { kind: "quantity", amount: { scale: 3 }, unit: { system: "ucum", code: "kg" } } },
  }, { lifecycle: { initial: "draft", states: ["draft", "open", "closed"] } }, { objectType: { lifecycles: [{ property: "status",
    initial: ["draft"], terminal: ["closed"], transitions: [{ id: "submit", from: ["draft"], to: "open" }, { id: "close", from: ["open"], to: "closed" }] }] } }),
  entity("shop.Voucher", { code: { type: text }, value_minor: { type: { kind: "int" } } }, { consumption: "affine" }),
  entity("shop.Shipment", { code: { type: text }, carrier: { type: text } }, { links: { order: { target: "shop.Order", cardinality: { to: "one" } } } }),
  entity("shop.AuditEvent", { code: { type: text } }),
  { kind: "entity", artifactId: "canon.Thing.entity", payload: { interface: {}, ...ext({ synthesizedStub: true, object: { name: "canon.Thing", properties: {} } }) } },
  action("shop.open_order", [["produce", "order", "shop.Order"]], { code: text, customer: text, currency: { kind: "currency" }, amount_minor: { kind: "int", lo: 1 } }),
  action("shop.submit", [["pin", "order", "shop.Order"]]),
  action("shop.close", [["pin", "order", "shop.Order"]], {}, { timers: [{ id: "auto_archive", after: "PT24H", action: "shop.archive" }] }),
  action("shop.redeem", [["pin", "order", "shop.Order"], ["consume", "voucher", "shop.Voucher"]], { amount_minor: { kind: "int" } }, { uiEffects: { irreversible: true, money: ["shop.currency"] } }),
  action("shop.ship", [["pin", "order", "shop.Order"], ["produce", "shipment", "shop.Shipment"]], { carrier: text }, { commands: [{ kind: "http" }] }),
  action("shop.issue_voucher", [["produce", "voucher", "shop.Voucher"]], { code: text, value_minor: { kind: "int" } }),
  action("shop.approve", [["pin", "order", "shop.Order"]]),
  action("shop.audit", [], {}, { writes: [{ change: "deleted" }] }),
  { kind: "policy", artifactId: "shop.desk.policy", payload: { policyId: "shop.desk", ...ext({ access: {
    policyId: "shop.desk", roles: ["clerk"], grants: { lead: ["shop.approve"] }, reveal: { lead: ["shop.private"] } } }),
    rules: [{ actions: ["shop.approve"], resourceType: "shop.Order", allOf: [{ role: { anyOf: ["lead"] } },
      { resource: { name: "created_by", op: "ne", value: { principalAttribute: "subject_id" } } }] },
    { actions: ["norn.read"], resourceType: "shop.AuditEvent", allOf: [{ role: { anyOf: ["auditor"] } }] }] } },
]

describe("generated surfaces", () => {
  test("every granted action has exactly one entry point in generated navigation and records", () => {
    for (const roles of [["clerk"], ["lead"], ["clerk", "lead"]]) {
      const model = memberModel(artifacts, roles, "r1")
      const granted = model.actions.map(item => item.id).sort()
      const points = entryPoints(model)
      expect([...new Set(points.map(point => point.action))].sort()).toEqual(granted)
      const pages = generatedPages(model)
      const navigable = new Set(pages.map(entry => entry.page.id))
      expect(points.every(point => navigable.has(point.page))).toBe(true)
      const reachable = pages.flatMap(entry => entry.adapter.actions)
      expect([...new Set(reachable)].sort()).toEqual(granted)
      expect(reachable.length).toBe(granted.length)
      for (const entry of pages) expect(entry.page.bindings.map(binding => binding.action).sort()).toEqual([...entry.adapter.actions].sort())
    }
  })

  test("grants, reads and reveals follow the member's roles", () => {
    const clerk = memberModel(artifacts, ["clerk"], "r1")
    expect(clerk.actions.map(item => item.id)).not.toContain("shop.approve")
    expect(clerk.actions.length).toBe(7)
    expect(clerk.objects.map(item => item.type)).not.toContain("shop.AuditEvent")
    expect(clerk.objects.find(item => item.type === "shop.Order")!.fields.find(f => f.key === "note")!.revealable).toBe(false)
    const lead = memberModel(artifacts, ["lead"], "r1")
    expect(lead.actions.map(item => item.id)).toEqual(["shop.approve"])
    expect(lead.actions[0]!.separation).toEqual(["created_by"])
    expect(lead.objects.find(item => item.type === "shop.Order")!.fields.find(f => f.key === "note")!.revealable).toBe(true)
    expect(memberModel(artifacts, ["auditor"], "r1").objects.map(item => item.type)).toEqual(["shop.AuditEvent"])
    expect(memberModel(artifacts, ["nobody"], "r1").domains).toEqual([])
  })

  test("names come from the model, never technical ids, and stubs stay out", () => {
    const model = projectModel(artifacts)
    expect(model.objects.map(item => item.type)).not.toContain("canon.Thing")
    const order = model.objects.find(item => item.type === "shop.Order")!
    expect([order.label, order.plural, order.title]).toEqual(["Order", "Orders", "customer"])
    expect(order.fields.find(f => f.key === "amount_minor")!.label).toBe("Amount")
    expect(model.objects.find(item => item.type === "shop.AuditEvent")!.plural).toBe("Audit events")
    expect(model.domains).toEqual([{ id: "shop", label: "Shop", objects: ["shop.AuditEvent", "shop.Order", "shop.Shipment", "shop.Voucher"] }])
    const pages = generatedPages(memberModel(artifacts, ["clerk"], "r1"))
    for (const { app } of pages) expect(app.title).not.toMatch(/[._]/)
    expect(pages.every(({ app }) => app.space === "Shop")).toBe(true)
  })

  test("effects follow the engine rule: commands, deleted writes and declared effects only", () => {
    const model = projectModel(artifacts)
    const find = (id: string) => model.actions.find(item => item.id === id)!
    expect(find("shop.redeem").effects).toEqual(["irreversible", "money"])
    expect(find("shop.redeem").effectSummary).toBe("")
    expect(find("shop.ship").effects).toEqual(["async", "external"])
    expect(find("shop.open_order").effects).toEqual([])
    expect(find("shop.audit").effects).toEqual(["destructive"])
    expect(find("shop.close").timers[0]).toMatchObject({ after: "PT24H", daily: false })
    expect(model.objects.find(item => item.type === "shop.Order")!.lifecycle!.terminal).toEqual(["closed"])
  })

  test("each generated surface declares what it covers", () => {
    const model = memberModel(artifacts, ["clerk", "lead"], "r1")
    const coverage = generatedCoverage(model)
    const acted = coverage.flatMap(item => item.covers).filter(cap => cap.startsWith("act:action:")).map(cap => cap.slice(11)).sort()
    expect(acted).toEqual(model.actions.map(item => item.id).sort())
    const record = coverage.find(item => item.surface === "generated.record:shop.Order")!.covers
    for (const cap of ["render:lifecycle:shop.Order", "render:marking:shop.Order", "render:value:quantity", "render:value:currency",
      "render:effect:irreversible", "render:effect:external", "render:effect:money"]) expect(record).toContain(cap)
    expect(new Set(coverage.map(item => item.surface)).size).toBe(coverage.length)
  })

  test("applet spec overrides defaults and is checked against the model", () => {
    const spec = appletSpec({ format: "norn-applet/1", domain: { id: "shop", label: "Store" },
      groups: [{ label: "Selling", objects: ["shop.Order", "shop.Voucher"] }],
      objects: { "shop.Order": { columns: ["customer", "amount_minor"], sort: { field: "placed", descending: true }, primary: "shop.submit" },
        "shop.AuditEvent": { hidden: true } } }, artifacts)
    const model = memberModel(artifacts, ["clerk", "auditor"], "r1", [spec])
    expect(model.domains[0]).toEqual({ id: "shop", label: "Store", objects: ["shop.Order", "shop.Voucher", "shop.Shipment"] })
    const order = model.objects.find(item => item.type === "shop.Order")!
    expect([order.columns, order.sort, order.primary]).toEqual([["customer", "amount_minor"], { field: "placed", descending: true }, "shop.submit"])
    expect(() => appletSpec({ format: "norn-applet/1", objects: { "shop.Order": { columns: ["missing"] } } }, artifacts)).toThrow("does not have")
    expect(() => appletSpec({ format: "norn-applet/1", objects: { "shop.Voucher": { hidden: true } } }, artifacts)).toThrow("unreachable")
    expect(() => appletSpec({ format: "norn-applet/1", extra: 1 })).toThrow()
  })

  test("page ids are stable, bounded and unique", () => {
    expect(generatedPageId("shop.Order")).toBe("g-shop-order")
    const long = generatedPageId("procurement_and_sourcing.ExtremelyLongSupplierQualificationRecord")
    expect(long.length).toBeLessThanOrEqual(40)
    expect(long).toMatch(/^[a-z][a-z0-9-]{0,39}$/)
  })
})

describe("generated record surfaces", () => {
  const model = memberModel(artifacts, ["clerk"], "r1")
  const object = (type: string) => model.objects.find(item => item.type === type)!
  const orders: CellRow[] = [
    { id: "O-1", version: 2, state: "draft", values: { code: "O-1", customer: "Harbor Supplies", currency: "USD", amount_minor: 250000,
      placed: "2026-12-01", status: "draft", weight: { amount: "1.5" } } },
    { id: "O-2", version: 4, state: "open", values: { code: "O-2", customer: "Beacon Foods", currency: "USD", amount_minor: 1200, status: "open" } },
  ]
  const context = (rows: Record<string, CellRow[]>) => ({ actor: "user:clerk", roles: ["clerk"], practice: false,
    read: async (type: string) => rows[type] ?? [] })

  test("generated items carry field groups, lifecycle, timers and an activity source", async () => {
    const list = await generatedAdapter(model, object("shop.Order")).load(context({ "shop.Order": orders }))
    const draft = list.rows.find(row => row.id === "O-1")!
    const values = draft.groups!.flatMap(group => group.values)
    expect(values.find(value => value.id === "amount_minor")).toMatchObject({ kind: "money", value: "$2,500.00", state: "value" })
    expect(values.find(value => value.id === "note")).toMatchObject({ state: "withheld", value: "" })
    expect(values.find(value => value.id === "weight")).toMatchObject({ kind: "number", value: "1.5 kg" })
    expect(values.some(value => value.id === "customer")).toBe(false)
    expect(draft.lifecycle!.states.map(state => [state.id, state.state])).toEqual([["draft", "current"], ["open", "upcoming"], ["closed", "terminal"]])
    expect(draft.lifecycle!.transitions).toEqual([{ id: "shop-submit", label: "Submit", from: "Draft", to: "Open", available: true, reason: "" }])
    expect(draft.offers.map(offer => offer.id)).toContain("shop-submit")
    expect(draft.lifecycle!.timers).toEqual([])
    expect(draft.activity).toBe("shop.Order")
    expect(draft.progress).toBeUndefined()
    const open = list.rows.find(row => row.id === "O-2")!
    expect(open.lifecycle!.transitions.map(move => move.id)).toEqual(["shop-close"])
    expect(open.lifecycle!.timers).toEqual([{ id: "shop-close-auto_archive", label: "Auto archive", due: "Close", after: "24h", detail: "" }])
  })

  test("the list table uses the object's columns, status tone and ranks for sorting", async () => {
    const list = await generatedAdapter(model, object("shop.Order")).load(context({ "shop.Order": orders }))
    const order = object("shop.Order")
    expect(list.table!.columns.map(column => column.id)).toEqual(order.columns)
    const row = list.table!.rows.find(line => line.id === "O-1")!
    const status = row.cells.find(cell => cell.status)!
    expect([status.id, status.value, row.tone]).toEqual(["status", "Draft", "amber"])
    const amount = list.table!.rows.map(line => [line.id, line.cells.find(cell => cell.id === "amount_minor")!])
    expect(amount.map(([id, cell]) => [id, (cell as { value: string }).value, (cell as { rank: number }).rank]))
      .toEqual([["O-1", "$2,500.00", 1], ["O-2", "$12.00", 0]])
  })

  test("links become related records that open the target's generated page", async () => {
    const list = await generatedAdapter(model, object("shop.Shipment")).load(context({
      "shop.Shipment": [{ id: "S-1", version: 1, state: "", values: { code: "S-1", carrier: "Fast Freight", order: "O-1" } }] }))
    expect(list.rows[0]!.related).toEqual([{ id: "order", label: "Order", items: [{ type: "g-shop-order", id: "O-1", title: "O-1", detail: "Order" }] }])
    const none = await generatedAdapter(model, object("shop.Shipment")).load(context({
      "shop.Shipment": [{ id: "S-2", version: 1, state: "", values: { code: "S-2", carrier: "Fast Freight" } }] }))
    expect(none.rows[0]!.related).toEqual([])
  })

  test("consumable objects show their single-use claim", async () => {
    const list = await generatedAdapter(model, object("shop.Voucher")).load(context({
      "shop.Voucher": [{ id: "V-1", version: 1, state: "", values: { code: "V-1", value_minor: 500 } }] }))
    expect(list.rows[0]!.lifecycle!.claims).toEqual([{ id: "consumption", label: "", mode: "single-use", detail: "Redeem" }])
  })
})

describe("bundled demo domains", () => {
  const studio = resolve(import.meta.dir, "..")
  const sources = { treasury: "packs/app-cash-count/src/cash-desk.norn.ts", receivables: "packs/app-receivables/src/receivables.norn.ts",
    purchasing: "exact/purchasing.norn.ts" }
  const demo = new Map<string, { artifacts: unknown[]; specs: AppletSpec[] }>()
  let desks: DeskPage[] = []
  beforeAll(() => {
    for (const [domain, file] of Object.entries(sources)) {
      const run = Bun.spawnSync([nativeCli(), "compile", "--no-cache", resolve(studio, file), "--org", "local", "--env", "dev"], { cwd: studio, timeout: 30_000 })
      if (run.exitCode !== 0) throw Error(run.stderr.toString() || run.stdout.toString())
      const artifacts = JSON.parse(run.stdout.toString()) as unknown[]
      const applet = resolve(studio, file, "../../applet.json")
      demo.set(domain, { artifacts, specs: domain === "treasury" ? [appletSpec(JSON.parse(readFileSync(applet, "utf8")), artifacts)] : [] })
    }
    const definitions = resolve(studio, "exact")
    desks = installedAdapters(definitions).map(app => admitWorkPage(definitions, app).projection)
      .map(page => ({ id: page.id, source: page.source, actions: page.bindings.map(binding => binding.action) }))
  }, 120_000)

  test("for every role, each granted action has one entry point and every generated surface declares coverage", () => {
    let checked = 0
    for (const [domain, { artifacts, specs }] of demo) {
      const access = projectModel(artifacts, specs).access
      const roles = [...new Set([...access.grants.values(), ...access.reads.values()].flatMap(set => [...set]))]
      expect(roles.length).toBeGreaterThan(0)
      for (const role of roles) for (const installed of [[], desks]) {
        const model = withDesks(memberModel(artifacts, [role], "r1", specs), installed)
        const granted = model.actions.map(action => action.id).sort()
        const points = entryPoints(model)
        expect([domain, role, points.map(point => point.action).sort()]).toEqual([domain, role, granted])
        const pages = generatedPages(model)
        const generated = new Set(pages.map(entry => entry.page.id))
        const deskIds = new Set(installed.map(page => page.id))
        for (const point of points) expect([point.action, point.scope === "desk" ? deskIds.has(point.page) : generated.has(point.page)]).toEqual([point.action, true])
        expect(pages.flatMap(entry => entry.adapter.actions).sort()).toEqual(points.filter(point => point.scope !== "desk").map(point => point.action).sort())
        const coverage = new Set(generatedCoverage(model).map(item => item.surface))
        for (const { page } of pages) for (const kind of ["list", "record"]) expect(coverage.has("generated." + kind + ":" + page.source)).toBe(true)
        expect(coverage.size).toBe(pages.length * 2)
        for (const { app } of pages) expect(app.title).not.toMatch(/[._]|\bID\b/)
        for (const object of model.objects) for (const field of object.fields) expect(field.label).not.toMatch(/_/)
        checked++
      }
    }
    expect(checked).toBe(10)
  })

  test("the cash count applet keeps its desk, groups the count records and hides variances", () => {
    const { artifacts, specs } = demo.get("treasury")!
    const supervisor = withDesks(memberModel(artifacts, ["supervisor"], "r1", specs), desks)
    expect(supervisor.domains[0]!.objects).not.toContain("treasury.CountVariance")
    expect(generatedPages(supervisor).map(({ app }) => [app.space, app.title])).toEqual([["Finance", "Cash counts"], ["Finance", "Count reviews"]])
    expect(entryPoints(supervisor).every(point => point.page === "cash-count")).toBe(true)
    const counts = supervisor.objects.find(object => object.type === "treasury.CashCount")!
    expect([counts.columns.length, counts.sort]).toEqual([5, { field: "shift_number", descending: true }])
    const alone = withDesks(memberModel(artifacts, ["supervisor"], "r1", specs), [])
    expect(generatedPages(alone).map(({ app }) => app.title)).toContain("Tills")
    const receivables = withDesks(memberModel(demo.get("receivables")!.artifacts, ["collector"], "r1"), desks)
    expect(generatedPages(receivables).map(({ page }) => page.source)).not.toContain("receivables.Receivable")
  })
})
