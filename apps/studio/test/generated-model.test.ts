import { beforeAll, describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import { appletSpec, eligiblePeople, entryPoints, generatedCoverage, generatedPageId, localizeModel, memberLabels, memberModel, projectModel, withDesks, type AppletSpec,
  type DeskPage } from "../exact/generated-model.ts"
import { actionShape, fieldShape, objectShape, periodOf, presentations, recordFile, relationShapes } from "../exact/cardinality.ts"
import { completeDesk, filledSort, generatedAdapter, generatedPages, phrase } from "../exact/work-generated.ts"
import { digest, recordInitials, type CellRow, type Offer, type WorkAdapter } from "../exact/work-items.ts"
import { speaker, spoken } from "../exact/work-words.ts"
import { cashCount } from "../exact/cash-count.ts"
import type { WorkPage } from "../exact/work-pages.ts"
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

const shop = artifacts

describe("generated surfaces", () => {
  test("every granted action has one entry point, and a second on the list of what it starts under a parent", () => {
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
      expect(reachable.length).toBe(points.length)
      expect(points.filter((point, at) => points.findIndex(other => other.action === point.action) !== at)).toEqual(
        roles.includes("clerk") ? [{ action: "shop.ship", page: generatedPageId("shop.Shipment"), object: "shop.Shipment", scope: "list" }] : [])
      for (const entry of pages) expect(entry.page.bindings.map(binding => binding.action).sort()).toEqual([...entry.adapter.actions].sort())
    }
  })

  test("a tile's icon comes from its main object, so moving the tile never changes it", () => {
    const icons = (list: typeof artifacts) => Object.fromEntries(generatedPages(memberModel(list, ["clerk", "auditor"], "r1"))
      .map(({ app, page }) => [page.source, app.icon]).sort())
    const first = icons(artifacts)
    expect(first["shop.Order"]).toBe("purchasing")
    expect(first["shop.Shipment"]).toBe("delivery")
    expect(icons([...artifacts].reverse())).toEqual(first)
    expect(icons([...artifacts.slice(3), ...artifacts.slice(0, 3)])).toEqual(first)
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

  test("an approval waits for the second person, read from the rule that refuses the first", async () => {
    const compiled = Bun.spawnSync([nativeCli(), "compile", "--no-cache", ".", "--org", "local", "--env", "dev"], { cwd: resolve(import.meta.dir, "../packs/app-planning"), timeout: 30_000 })
    const plans = JSON.parse(compiled.stdout.toString()) as unknown[]
    const waiting = async (role: string, actor: string) => {
      const pages = generatedPages(memberModel(plans, [role], "r1")).filter(entry => entry.app.approves)
      const row = (id: string, stage: string): CellRow => ({ id, version: 1, state: "", values: { name: id, position: 1, stage, locked: stage !== "draft", changed_by: "user:maya", changed_at: "2026-08-01T00:00:00Z" } })
      const lists = await Promise.all(pages.map(entry => entry.adapter.load({ actor, roles: [role], practice: false, read: async type => type === "planning.PlanVersion" ? [row("sent", "sent"), row("draft", "draft"), row("done", "approved")] : [] })))
      return lists.flatMap(list => list.rows.filter(item => item.attention).map(item => item.id))
    }
    expect(await waiting("planning_approver", "user:lina")).toEqual(["sent"])
    expect(await waiting("planning_approver", "user:maya")).toEqual([])
    expect(await waiting("planning_planner", "user:rana")).toEqual([])
  })

  test("the backend type, its links and its declared values choose the shape, never the number of rows", () => {
    const one = (target: string) => ({ target, cardinality: { to: "one" } })
    const digest = { document_uri: { type: text }, document_digest: { type: text }, media_type: { type: text } }
    const model = projectModel([
      entity("shop.Unit", { code: { type: text }, name: { type: text } }, { links: { parent: one("shop.Unit") } }),
      entity("shop.Part", { code: { type: text } }),
      entity("shop.PartLine", { code: { type: text }, quantity: { type: { kind: "quantity", amount: { scale: 3 }, unit: { system: "ucum", code: "1" } } } },
        { links: { assembly: one("shop.Part"), component: one("shop.Part") } }),
      entity("shop.Case", { code: { type: text } }),
      entity("shop.CaseLink", { code: { type: text } }, { links: { prior: one("shop.Case"), next: one("shop.Case") } }),
      entity("shop.Scan", { code: { type: text }, scanned: { type: { kind: "date" } }, ...digest }),
      entity("shop.Visit", { code: { type: text }, starts_on: { type: { kind: "date" } }, ends_on: { type: { kind: "date" } },
        latitude: { type: { kind: "decimal", scale: 6 } }, longitude: { type: { kind: "decimal", scale: 6 } } }),
      entity("shop.Tag", { code: { type: text }, status: { type: { kind: "enum", values: ["on", "off"] } }, starts_on: { type: { kind: "date" } }, seen_on: { type: { kind: "date" } } }),
      entity("shop.Page", { code: { type: text }, media_type: { type: text } }),
      ...artifacts,
    ], [])
    const object = (type: string) => model.objects.find(item => item.type === type)!
    expect(objectShape(object("shop.Unit"))).toEqual({ kind: "tree" })
    expect(objectShape(object("shop.Order"))).toEqual({ kind: "collection", has: ["status", "date"] })
    expect(objectShape(object("shop.Order"), () => false)).toEqual({ kind: "collection", has: ["date"] })
    expect(objectShape(object("shop.Visit"))).toEqual({ kind: "collection", has: ["date", "period", "place"] })
    expect(periodOf(object("shop.Visit"))).toEqual({ start: "starts_on", end: "ends_on" })
    expect(objectShape(object("shop.Tag"))).toEqual({ kind: "collection", has: ["date"] })
    expect(objectShape(object("shop.Scan"))).toEqual({ kind: "collection", has: ["date", "files"] })
    expect(objectShape(object("shop.Page"))).toEqual({ kind: "collection" })
    expect([recordFile(object("shop.Scan")), recordFile(object("shop.Page"))]).toEqual([{ kind: "file", many: false }, null])
    expect(relationShapes(model.objects).sort((a, b) => a.through.localeCompare(b.through))).toEqual([
      { through: "shop.CaseLink", target: "shop.Case", shape: { kind: "graph" } },
      { through: "shop.PartLine", target: "shop.Part", shape: { kind: "tree" } },
      { through: "shop.Unit", target: "shop.Unit", shape: { kind: "tree" } },
    ])
    expect(presentations(fieldShape(object("shop.Order").fields.find(field => field.key === "status")!.type)!)[0]).toBe("pills")
    expect(presentations(fieldShape({ kind: "enum", values: ["a", "b", "c", "d", "e"] })!)[0]).toBe("grouped-list")
    expect([fieldShape({ kind: "option", inner: { kind: "int" } }), fieldShape({ kind: "list", elem: { kind: "date" } }), fieldShape({ kind: "date" })])
      .toEqual([{ kind: "scalar" }, { kind: "collection" }, null])
    const readable = projectModel([entity("shop.Secret", { code: { type: text }, due: { type: { kind: "date" }, markings: ["shop.private"] } })], []).objects[0]!
    expect(objectShape(readable)).toEqual({ kind: "collection" })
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
    expect(acted).toEqual(entryPoints(model).map(point => point.action).sort())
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
    expect(() => appletSpec({ format: "norn-applet/1", objects: { "shop.Order": { icon: "rocket" } } }, artifacts)).toThrow()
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

  test("a refusal without its own message still names the rule", () => {
    const silent = { ...model, actions: model.actions.map(action => ({ ...action, refusals: [{ code: "shop.over_limit", message: "" }, { code: "shop.independent_step", message: "" }] })) }
    const say = generatedAdapter(silent, object("shop.Order")).refusalMessage!
    expect([say("shop.over_limit"), say("shop.independent_step"), say("shop.other")]).toEqual(["Over limit.", "A different person must take this step.", undefined])
  })

  test("generated items carry field groups, lifecycle, timers and an activity source", async () => {
    const list = await generatedAdapter(model, object("shop.Order")).load(context({ "shop.Order": orders }))
    const draft = list.rows.find(row => row.id === "O-1")!
    const values = draft.groups!.flatMap(group => group.values)
    expect([draft.amount, draft.status]).toEqual(["$2,500.00", "Draft"])
    expect(draft.groups!.map(group => group.id)).toEqual(["amounts", "dates", "other"])
    expect(values.some(value => ["amount_minor", "status"].includes(value.id) || value.value === draft.id)).toBe(false)
    expect(values.every(value => value.state !== "empty")).toBe(true)
    expect(values.find(value => value.id === "note")).toMatchObject({ state: "withheld", value: "" })
    expect(values.find(value => value.id === "weight")).toMatchObject({ kind: "number", value: "1.5 kg" })
    expect(values.some(value => value.id === "customer")).toBe(false)
    expect(draft.lifecycle!.states.map(state => [state.id, state.state])).toEqual([["draft", "current"], ["open", "upcoming"], ["closed", "terminal"]])
    expect(draft.lifecycle!.transitions).toEqual([{ id: "shop-submit", label: "Submit", from: "Draft", fromId: "draft", to: "Open", toId: "open", available: true, reason: "" }])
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

describe("labels from the installed lexicon", () => {
  const entry = (target: Record<string, unknown>, label: Record<string, string>, more: Record<string, unknown> = {}) => ({ target, label, ...more })
  const lexicon = (id: string, layer: string, entries: unknown[]) => ({ kind: "labels", artifactId: id, payload: { labelsVersion: "0.1", entries, ...ext({ layer }) } })
  const labelled = [...artifacts,
    lexicon("shop.tenant.labels", "tenant", [entry({ kind: "property", objectType: "shop.Order", property: "customer" }, { "ar-EG": "الزبون" })]),
    lexicon("shop.base.labels", "base", [
      entry({ kind: "objectType", objectType: "shop.Order" }, { en: "Sales order", ar: "طلب" }, { plural: { ar: { few: "{count} طلبات", other: "الطلبات" } } }),
      entry({ kind: "objectType", objectType: "shop.Voucher" }, { ar: "قسيمة" }),
      entry({ kind: "property", objectType: "shop.Order", property: "customer" }, { "ar-EG": "العميل" }),
      entry({ kind: "enumValue", objectType: "shop.Order", property: "status", value: "draft" }, { ar: "مسودة" }),
      entry({ kind: "action", actionId: "shop.submit" }, { ar: "إرسال" }),
      entry({ kind: "action", actionId: "shop.approve" }, { ar: "اعتماد" }),
      entry({ kind: "refusal", code: "shop.closed" }, { ar: "الطلب مغلق." }),
    ])]
  const spec = [appletSpec({ format: "norn-applet/1", domain: { id: "shop", label: { en: "Store", ar: "المتجر" } },
    groups: [{ label: { en: "Selling", ar: "البيع" }, objects: ["shop.Order"] }], actions: { "shop.close": { label: "Close order" } } }, labelled)]
  const model = memberModel(labelled, ["clerk"], "r1", spec)
  const area = memberLabels(labelled, ["clerk"], "r1", "shop", "ar", spec).labels
  const rows: CellRow[] = [{ id: "O-1", version: 1, state: "draft", values: { code: "O-1", customer: "Harbor Supplies", status: "draft" } }]

  test("the page shows the member's language and falls back to the model's own label", async () => {
    const page = generatedPages(localizeModel(model, area)).find(item => item.page.source === "shop.Order")!
    const list = await page.adapter.load({ actor: "user:clerk", roles: ["clerk"], practice: false, read: async type => type === "shop.Order" ? rows : [] })
    const order = list.rows[0]!
    expect(list.table!.columns.map(column => column.label)).toEqual(expect.arrayContaining(["الزبون", "Amount"]))
    expect([order.status, order.lifecycle!.states[0]!.label, order.lifecycle!.states[1]!.label]).toEqual(["مسودة", "مسودة", "Open"])
    expect(order.offers.map(offer => offer.label)).toEqual(expect.arrayContaining(["إرسال", "Redeem"]))
    expect(localizeModel(model, area).actions.find(action => action.id === "shop.close")!.label).toBe("Close order")
    expect(page.adapter.refusalMessage!("shop.closed")).toBe("الطلب مغلق.")
    const create = list.offers!.find(offer => offer.action === "shop.open_order")!
    expect(create.fields!.map(field => field.label)).toEqual(expect.arrayContaining(["الزبون", "Currency"]))
  })

  test("the model itself carries only English, and says which languages can be loaded", () => {
    expect(model.locales).toEqual(["ar", "ar-EG"])
    expect(model.objects.find(item => item.type === "shop.Order")!.label).toBe("Sales order")
    expect(JSON.stringify(model)).not.toMatch(/[\u0600-\u06ff]/)
  })

  test("navigation loads names only, and an area never carries another area's or an ungranted label", () => {
    const names = memberLabels(labelled, ["clerk"], "r1", "", "ar", spec).labels
    expect(names).toEqual({ "domain:shop": "المتجر", "group:shop.Order": "البيع", "objectType:shop.Order": "طلب", "plural:shop.Order": "الطلبات",
      "objectType:shop.Voucher": "قسيمة" })
    const titles = generatedPages(localizeModel(model, names)).map(({ app }) => [app.space, app.title])
    expect(titles).toEqual(expect.arrayContaining([["البيع", "الطلبات"], ["المتجر", "قسيمة"]]))
    expect(area["action:shop.approve"]).toBeUndefined()
    expect(memberLabels(labelled, ["clerk"], "r1", "billing", "ar", spec).labels).toEqual({})
    expect(memberLabels(labelled, ["clerk"], "r1", "shop", "fr", spec).labels).toEqual({})
  })
})

describe("default order", () => {
  const rows = [{ values: { closed_at: "2026-12-01", placed: "2026-11-01" } }, { values: { closed_at: null, placed: "2026-11-03" } }, { values: { placed: "2026-11-02" } }]

  test("a mostly empty date never becomes the default order", () => {
    expect(filledSort(["closed_at", "placed"], rows)).toEqual({ field: "placed", descending: true })
    expect(filledSort(["closed_at"], rows)).toBeNull()
    expect(filledSort(["placed"], [])).toBeNull()
  })

  test("records without the sorted value come last in either direction", async () => {
    for (const descending of [true, false]) {
      const model = memberModel(artifacts, ["auditor", "clerk"], "r1", [appletSpec({ format: "norn-applet/1",
        objects: { "shop.Shipment": { sort: { field: "carrier", descending } } } }, artifacts)])
      const list = await generatedAdapter(model, model.objects.find(item => item.type === "shop.Shipment")!).load({ actor: "user:clerk", roles: ["clerk"], practice: false,
        read: async type => type !== "shop.Shipment" ? [] : [{ id: "S-1", version: 1, state: "", values: { code: "S-1" } },
          { id: "S-2", version: 1, state: "", values: { code: "S-2", carrier: "Alpha" } }, { id: "S-3", version: 1, state: "", values: { code: "S-3", carrier: "Beta" } }] })
      expect(list.rows.map(row => row.id)).toEqual(descending ? ["S-3", "S-2", "S-1"] : ["S-2", "S-3", "S-1"])
    }
  })

  test("each tile has its own icon, and adding an unrelated type leaves the others alone", () => {
    const icons = (items: readonly unknown[]) => new Map(generatedPages(memberModel(items, ["auditor", "clerk"], "r1")).map(({ app, page }) => [page.source, app.icon]))
    const extra = ["Aisle", "Invoice", "Vehicle"].flatMap(name => [entity("shop." + name, { code: { type: text } }), action("shop.add_" + name.toLowerCase(), [["produce", "item", "shop." + name]], { code: text })])
    const own = icons(artifacts), more = icons([...artifacts, ...extra])
    expect(more.size).toBe(own.size + 3)
    expect(new Set(more.values()).size).toBe(more.size)
    expect(new Set(own.values()).size).toBe(own.size)
    expect(own.size).toBeGreaterThan(1)
    for (const [type, icon] of own) expect([type, more.get(type)]).toEqual([type, icon])
  })
})

describe("the resettable demo company", () => {
  const studio = resolve(import.meta.dir, "..")
  const clock = { date: "2026-12-22", timezone: "UTC", asOf: "2026-12-22T08:00:00.000Z" }
  const order = { id: "PO-1", version: 3, state: "", values: { id: "PO-1", code: "PO-1", label: "Olive oil", reference: "PO-1", supplier: "Cedar Oils", supplier_record_ref: "cedar-oils", product: "Olive oil", units: 7000, unit_cost: "5.46",
    unit_price: "9.00", ordered_on: "2026-12-01", promised_on: "2026-12-09", currency: "USD", order_total: "38220.00", unit_margin: "3.54", stage: "draft", revision: 3, created_by: "user:sam", updated_by: "user:sam", updated_at: "2026-12-01T09:00:00Z" } }
  const rows: CellRow[] = [order, { ...order, id: "PO-2", values: { ...order.values, id: "PO-2", code: "PO-2", reference: "PO-2", stage: "pending" } },
    ...["Cedar Oils", "Mill Lane"].map((supplier, at): CellRow => ({ ...order, id: "PO-" + (at + 3), values: { ...order.values, id: "PO-" + (at + 3), code: "PO-" + (at + 3), reference: "PO-" + (at + 3), supplier, stage: "received" } }))]
  const suppliers: CellRow[] = ["Cedar Oils", "Mill Lane"].map(display_name => ({ id: display_name.toLowerCase().replace(" ", "-"), version: 1, state: "",
    values: { id: display_name.toLowerCase().replace(" ", "-"), display_name, reference: display_name, kind: "organization", currency: "USD", on_order: "0.00" } }))
  let artifacts: unknown[] = []
  beforeAll(() => {
    const run = Bun.spawnSync([nativeCli(), "compile", "--no-cache", resolve(studio, "demo/supply.norn.ts"), "--org", "local", "--env", "dev"], { cwd: studio, timeout: 30_000 })
    if (run.exitCode !== 0) throw Error(run.stderr.toString() || run.stdout.toString())
    artifacts = JSON.parse(run.stdout.toString()) as unknown[]
  }, 60_000)
  const opened = async (role: string, actor: string, locale?: string) => {
    const plain = memberModel(artifacts, [role], "r1")
    const model = locale ? localizeModel(plain, memberLabels(artifacts, [role], "r1", "supply", locale).labels) : plain
    const pages = generatedPages(model)
    const page = pages.find(entry => entry.page.source === "supply.PurchaseOrder")!
    return { pages, list: await page.adapter.load({ actor, roles: [role], practice: true, clock, ...locale ? { locale } : {}, read: async type => type === "supply.PurchaseOrder" ? rows : type === "supply.Supplier" ? suppliers : [] }) }
  }

  test("the same step can be taken again once the record has changed, and a repeat on the same version stays one step", async () => {
    const eventOf = async (version: number) => {
      const plain = memberModel(artifacts, ["supply_buyer"], "r1")
      const page = generatedPages(plain).find(entry => entry.page.source === "supply.PurchaseOrder")!
      const row = { ...order, version, values: { ...order.values, revision: version } }
      const list = await page.adapter.load({ actor: "user:sam", roles: ["supply_buyer"], practice: true, clock, read: async type => type === "supply.PurchaseOrder" ? [row] : [] })
      const submit = list.rows[0]!.offers.find(offer => offer.action === "supply.submit")!
      return (await submit.commandFields!(await submit.supply!({}))).ids.event
    }
    expect(await eventOf(3)).toBe(await eventOf(3))
    expect(await eventOf(3)).not.toBe(await eventOf(5))
  })

  test("a refusal over the limit says what was tried, the limit and what passes", async () => {
    const { list } = await opened("supply_buyer", "user:sam")
    const edit = list.rows.find(row => row.id === "PO-1")!.offers.find(offer => offer.action === "supply.edit")!
    const answers = { ...Object.fromEntries(edit.fields!.map(field => [field.key, field.value])), units: "8000" }
    const filled = { ...answers, ...await edit.supply?.(answers) }
    const command = await edit.commandFields!(filled)
    expect(edit.limit!("supply.over_limit", filled, command.input)).toEqual({ kind: "most-most", name: "Order cost", value: "$43,680.00", bound: "$40,000.00", field: "Units", pass: "7,326" })
    expect(edit.limit!("supply.wrong_stage", filled, command.input)).toBeUndefined()
    expect(edit.changes!(command.input)).toEqual({ changes: [{ key: "units", label: "Units", before: "7,000", after: "8,000" }], calculated: ["Order cost", "Margin per unit"] })
    expect(edit.fields!.some(field => field.key.includes("supplier"))).toBe(false)
    expect(edit.fields!.filter(field => ["units", "unit_cost", "ordered_on"].includes(field.key)).map(field => field.now).sort()).toEqual(["$5.46", "1 Dec 2026", "7,000"])
    const arabic = (await opened("supply_buyer", "user:sam", "ar")).list.rows.find(row => row.id === "PO-1")!.offers.find(offer => offer.action === "supply.edit")!
    expect(arabic.limit!("supply.over_limit", filled, command.input)).toMatchObject({ value: "\u2068$43,680.00\u2069", pass: "\u20687,326\u2069" })
  })

  test("a new order starts from the orders with a supplier to choose, or from the supplier without one", async () => {
    const { pages, list } = await opened("supply_buyer", "user:sam")
    expect(list.offers!.map(offer => offer.label).sort()).toEqual(["Bring in a past order", "New order"])
    const supplierOf = (offer: Offer) => offer.fields!.find(field => field.key === "x_ref_supplier")
    const started = list.offers!.find(offer => offer.action === "supply.new_order")!
    expect(supplierOf(started)).toMatchObject({ kind: "reference", required: true, value: "", options: [{ id: "cedar-oils" }, { id: "mill-lane" }] })
    const typed = { reference: "PO-9", currency: "USD", product: "Oats", units: "5", unit_cost: "1", unit_price: "2", ordered_on: "2026-12-22", promised_on: "2026-12-29" }
    expect(started.fields!.find(field => field.key === "reference")!.label).toBe("Order number")
    await expect(Promise.resolve().then(() => started.commandFields!(typed))).rejects.toThrow("Choose Supplier")
    expect((await started.commandFields!({ ...typed, x_ref_supplier: "mill-lane" })).ids.supplier).toBe("mill-lane")
    const { currency, ...entered } = { ...typed, x_ref_supplier: "mill-lane" }
    expect(started.fields!.some(field => field.key === "currency")).toBe(false)
    expect(started.fields!.find(field => field.key === "unit_cost")).toMatchObject({ kind: "money", unitFrom: "x_ref_supplier" })
    expect(await started.supply!(entered)).toMatchObject({ currency })
    await expect(Promise.resolve().then(() => started.supply!({ ...entered, x_ref_supplier: "" }))).rejects.toThrow("Choose Supplier")
    const heavy = { ...entered, units: "8000", unit_cost: "5.46", currency }
    expect(started.limit!("supply.over_limit", heavy, (await started.commandFields!(heavy)).input)).toMatchObject({ value: "$43,680.00", field: "Units", pass: "7,326" })
    const own = pages.find(entry => entry.page.source === "supply.Supplier")!
    const from = (await own.adapter.load({ actor: "user:sam", roles: ["supply_buyer"], practice: true, clock, read: async type => type === "supply.Supplier" ? suppliers : rows })).rows[0]!
    const offer = from.offers.find(item => item.action === "supply.new_order")!
    expect(supplierOf(offer)).toBeUndefined()
    expect((await offer.commandFields!(typed)).ids.supplier).toBe(from.id)
  })

  test("a step forward waits for the person who can take it, and stepping back does not", async () => {
    const waiting = async (role: string, actor: string) => (await opened(role, actor)).list.rows.filter(row => row.attention).map(row => [row.id, row.offers.filter(offer => !offer.optional).map(offer => offer.action)])
    expect(await waiting("supply_approver", "user:kim")).toEqual([["PO-2", ["supply.approve", "supply.decline"]]])
    expect(await waiting("supply_buyer", "user:sam")).toEqual([["PO-1", ["supply.submit"]]])
    expect(await waiting("supply_approver", "user:sam")).toEqual([])
    const own = (await opened("supply_buyer", "user:sam")).list.rows.find(row => row.id === "PO-2")!
    expect(own.facts.find(fact => fact.id === "stage")!.value).toBe("Pending")
    expect([own.waiting, own.offers.some(offer => offer.action === "supply.approve")]).toEqual(["Approve", true])
  })

  test("a step says where the record goes, and one the person can't take is blocked", async () => {
    const own = (await opened("supply_buyer", "user:sam")).list.rows
    const said = (id: string, action: string) => own.find(row => row.id === id)!.offers.find(offer => offer.action === "supply." + action)!
    expect(said("PO-1", "submit").outcomes).toEqual([{ kind: "moves", value: "Pending", detail: "" }])
    expect(said("PO-1", "edit").outcomes).toEqual([{ kind: "updates", value: "", detail: "" }])
    expect([said("PO-2", "approve").blocked, said("PO-2", "withdraw").blocked]).toEqual([true, undefined])
    const pending = own.find(row => row.id === "PO-2")!
    expect(pending.status).toBe("Pending")
    expect(pending.groups!.flatMap(group => group.values).map(value => value.id)).not.toContain("stage")
    const approve = (await opened("supply_approver", "user:kim")).list.rows.find(row => row.id === "PO-2")!.offers.find(offer => offer.action === "supply.approve")!
    expect(approve.blocked).toBeUndefined()
    const arabic = (await opened("supply_buyer", "user:sam", "ar")).list.rows.find(row => row.id === "PO-1")!
    expect(arabic.offers.find(offer => offer.action === "supply.submit")!.outcomes).toEqual([{ kind: "moves", value: "بانتظار الموافقة", detail: "" }])
    expect(arabic.steps!.labels!.submit).toBe("إرسال للموافقة")
    const approver = (await opened("supply_approver", "user:kim", "ar")).list.rows.find(row => row.id === "PO-2")!
    expect([approver.steps!.labels!.submit, approver.steps!.labels!.bring_in]).toEqual(["إرسال للموافقة", "إضافة طلب سابق"])
    expect(arabic.groups!.flatMap(group => group.values).some(value => value.id === "revision")).toBe(false)
    expect(approve.fields!.find(field => field.key === "x_ref_supplier")!.options!.map(option => option.id)).toEqual(["cedar-oils"])
  })

  test("each tile has its own icon, and adding a type leaves the others alone", () => {
    const icons = (items: readonly unknown[]) => new Map(generatedPages(memberModel(items, ["supply_buyer", "clerk"], "r1")).map(({ app, page }) => [page.source, app.icon]))
    const own = icons(artifacts), more = icons([...artifacts, ...shop])
    expect(new Set(own.values()).size).toBe(own.size)
    expect(own.size).toBeGreaterThan(1)
    for (const [type, icon] of own) expect([type, more.get(type)]).toEqual([type, icon])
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
      demo.set(domain, { artifacts, specs: domain === "purchasing" ? [] : [appletSpec(JSON.parse(readFileSync(applet, "utf8")), artifacts)] })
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
        expect([domain, role, [...new Set(points.map(point => point.action))].sort()]).toEqual([domain, role, granted])
        const pages = generatedPages(model)
        const generated = new Set(pages.map(entry => entry.page.id))
        const deskIds = new Set(installed.map(page => page.id))
        for (const point of points) expect([point.action, deskIds.has(point.page) || generated.has(point.page)]).toEqual([point.action, true])
        expect(pages.flatMap(entry => entry.adapter.actions).sort()).toEqual(points.filter(point => generated.has(point.page)).map(point => point.action).sort())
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

  test("a form is asked in steps only when one choice limits the next", () => {
    const { artifacts, specs } = demo.get("receivables")!
    const staged = projectModel(artifacts, specs).actions.filter(item => actionShape(item).staged).map(item => item.id.split(".")[1]).sort()
    expect(staged).toContain("propose_allocation")
    expect(staged).not.toContain("record_credit")
  })

  test("an installed page never hides an action the person may take, even when it offers nothing itself", async () => {
    let compared = 0
    for (const [domain, { artifacts, specs }] of demo) {
      const all = projectModel(artifacts, specs)
      const stock = new Map(all.objects.map(object => [object.type, (object.lifecycle?.states ?? ["open"]).map((state, index): CellRow => ({
        id: object.type + "-" + index, version: 1, state, values: { id: object.type + "-" + index, currency: "USD", ...object.lifecycle ? { [object.lifecycle.property]: state } : {} } }))]))
      const offered = async (pages: { page: WorkPage; adapter: WorkAdapter }[], role: string) => {
        const lists = await Promise.all(pages.map(({ adapter }) => adapter.load({ actor: "user:kim", roles: [role], practice: false, clock, read: async type => stock.get(type) ?? [] })))
        return new Set(lists.flatMap(list => [...list.offers ?? [], ...list.rows.flatMap(row => row.offers)]).map(offer => offer.action))
      }
      const roles = [...new Set([...all.access.grants.values(), ...all.access.reads.values()].flatMap(set => [...set]))]
      for (const role of roles) {
        const member = memberModel(artifacts, [role], "r1", specs)
        const reach = await offered(generatedPages(withDesks(member, [])), role)
        for (const object of member.objects) {
          const desk = { id: "own-page", source: object.type, actions: member.actions.map(action => action.id) }
          const model = withDesks(member, [desk])
          const page: WorkPage = { id: desk.id, title: "Own page", accent: "blue", source: object.type, size: 24, bindings: [], definition: "own" }
          const silent: WorkAdapter = { id: desk.id, namespace: domain, roles: [role], actions: [], load: async () => ({ rows: [], records: [], metrics: [], offers: [], empty: "" }) }
          const own = completeDesk(model, page, silent)
          const claimed = entryPoints(model).filter(point => point.page === desk.id).map(point => point.action)
          const shown = await offered([own, ...generatedPages(model)], role)
          expect([role, object.type, [...reach].filter(action => !shown.has(action))]).toEqual([role, object.type, []])
          expect(claimed.filter(action => !own.page.bindings.some(binding => binding.action === action))).toEqual([])
          const bare = await offered([{ page, adapter: silent }, ...generatedPages(model)], role)
          const open = entryPoints(withDesks(member, []))
          const natural = open.filter(point => point.object === object.type && reach.has(point.action) && open.filter(other => other.action === point.action).length === 1).map(point => point.action)
          expect(natural.filter(action => bare.has(action))).toEqual([])
          compared += natural.length
        }
        expect([domain, role, member.actions.map(action => action.id).filter(action => !reach.has(action))]).toEqual([domain, role, []])
      }
    }
    expect(compared).toBeGreaterThan(10)
  })

  test("an installed page speaks the member's language and leaves unknown text alone", async () => {
    const { artifacts, specs } = demo.get("treasury")!
    const own = memberModel(artifacts, ["supervisor"], "r1", specs)
    const shown = localizeModel(own, memberLabels(artifacts, ["supervisor"], "r1", "treasury", "ar", specs).labels)
    const till: CellRow = { id: "till-2", version: 1, state: "closed", values: { resource_code: "Close", status: "closed", currency: "EGP", shift_number: 0, assigned_cashier_id: "user:lee", account_kind: "cash_till" } }
    const load = async (locale: string) => (await spoken(cashCount, speaker(locale, own, shown)).load({ actor: "user:kim", roles: ["supervisor"], practice: false, clock,
      read: async type => type === "treasury.CashAccount" ? [till] : [] })).rows[0]!
    const row = await load("ar-EG")
    const arabic = /[\u0600-\u06ff]/
    expect([row.status, row.owner, row.reason, ...row.facts.map(fact => fact.label), ...row.progress!.map(step => step.label), ...row.highlights!.map(item => item.label)]
      .filter(label => !arabic.test(label))).toEqual([])
    expect(row.title).toBe("Close")
    expect((await load("en")).status).toBe("Ready for a first shift")
    expect(speaker("fr", own, own)("Ready for a first shift")).toBe("Ready for a first shift")
  })

  test("a desk with its own steps moves a record through the step it offers", async () => {
    const { artifacts, specs } = demo.get("treasury")!
    const model = withDesks(memberModel(artifacts, ["supervisor"], "r1", specs), desks)
    const page = desks.find(item => item.id === "cash-count")!
    const till: CellRow = { id: "till-3", version: 1, state: "closed", values: { resource_code: "TILL-03", status: "closed", currency: "USD", shift_number: 0, assigned_cashier_id: "user:lee", account_kind: "cash_till" } }
    const row = (await completeDesk(model, { ...page, bindings: [] } as unknown as WorkPage, cashCount).adapter.load({ actor: "user:kim", roles: ["supervisor"], practice: false, clock,
      read: async type => type === "treasury.CashAccount" ? [till] : [] })).rows[0]!
    expect(row.lane).toBe("closed")
    const moves = row.moves!.filter(move => move.available)
    expect(moves.map(move => [move.id, move.toId])).toEqual([["open-shift", "open"]])
    expect(row.offers.map(offer => offer.id)).toContain(moves[0]!.id)
  })

  test("the cash count applet keeps its desk, groups the count records and hides variances", () => {
    const { artifacts, specs } = demo.get("treasury")!
    const supervisor = withDesks(memberModel(artifacts, ["supervisor"], "r1", specs), desks)
    expect(supervisor.domains[0]!.objects).not.toContain("treasury.CountVariance")
    expect(generatedPages(supervisor).map(({ app }) => [app.space, app.title])).toEqual([["Finance", "Submitted counts"], ["Finance", "Count reviews"]])
    expect(entryPoints(supervisor).every(point => point.page === "cash-count")).toBe(true)
    expect(entryPoints(supervisor).filter(point => point.scope === "list").map(point => point.action)).toEqual(["treasury.register_account"])
    const counts = supervisor.objects.find(object => object.type === "treasury.CashCount")!
    expect([counts.columns.length, counts.sort]).toEqual([5, { field: "shift_number", descending: true }])
    const alone = withDesks(memberModel(artifacts, ["supervisor"], "r1", specs), [])
    expect(generatedPages(alone).map(({ app }) => app.title)).toContain("Tills")
    const receivables = withDesks(memberModel(demo.get("receivables")!.artifacts, ["collector"], "r1"), desks)
    expect(receivables.objects.find(object => object.type === "receivables.BankCredit")!.columns)
      .toEqual(["customer", "status", "amount_minor", "allocated_amount_minor", "booking_date"])
    expect(generatedPages(receivables).map(({ page }) => page.source)).not.toContain("receivables.Receivable")
  })

  const orders: CellRow[] = [["ORD-1", "Harbor Supplies", "USD"], ["ORD-2", "Beacon Bakery", "KWD"]].map(([id, customer, currency]) => ({ id: id!, version: 1, state: "open",
    values: { id, order_ref: id, customer, account_ref: "account-" + id, currency, amount_minor: 125050, received_minor: 0, status: "open" } }))
  const clock = { date: "2026-12-22", timezone: "UTC", asOf: "2026-12-22T08:00:00.000Z" }
  const receivables = (roles: string[]) => {
    const { artifacts, specs } = demo.get("receivables")!
    return memberModel(artifacts, roles, "r1", specs)
  }
  const offerOn = async (roles: string[], type: string, action: string, rows: Record<string, CellRow[]>, record = "") => {
    const model = receivables(roles)
    const list = await generatedAdapter(model, model.objects.find(item => item.type === type)!).load({ actor: "user:kim", roles, practice: false, clock,
      read: async name => rows[name] ?? [] })
    return (record ? list.rows.find(row => row.id === record)!.offers : list.offers!).find(offer => offer.action === action)!
  }
  const command = async (offer: Offer, answers: Record<string, string>) => {
    const all = { ...answers, ...await offer.supply?.(answers) }
    return { ...await offer.commandFields!(all), review: offer.review!(all) }
  }

  test("recording a credit asks only for what a person knows", async () => {
    const offer = await offerOn(["reviewer"], "receivables.BankCredit", "receivables.record_credit", { "receivables.Receivable": orders })
    expect(offer.fields!.map(field => [field.key, field.kind, field.code ?? ""])).toEqual([["order_ref", "reference", "known"], ["account_ref", "reference", "known"],
      ["customer", "reference", "known"], ["currency", "reference", "currency"], ["amount_minor", "money", ""], ["direction", "enum", ""], ["booking_date", "date", ""],
      ["source_ref", "text", ""], ["source_system", "text", ""]])
    expect(offer.supplied).toEqual(["Entry reference", "Entry fingerprint", "Entered at", "Entry version"])
    expect(offer.outcomes).toEqual([{ kind: "records", value: "a bank credit and a credit source", detail: "" }])
    const order = offer.fields![0]!.options!.find(option => option.id === "ORD-2")!
    expect(order.fills).toEqual([{ key: "account_ref", value: "account-ORD-2" }, { key: "currency", value: "KWD" }, { key: "customer", value: "Beacon Bakery" }])
    const currencies = offer.fields!.find(field => field.key === "currency")!.options!
    expect([currencies.slice(0, 2).map(option => option.id), currencies.length > 150, currencies.find(option => option.id === "USD")]).toEqual([["KWD", "USD"], true,
      { id: "USD", label: "USD · US Dollar", unit: "USD" }])
    const answers = { ...Object.fromEntries(order.fills!.map(fill => [fill.key, fill.value])), order_ref: "ORD-2", amount_minor: "1,250.505", direction: "credit",
      booking_date: "2026-12-21", source_ref: "stmt-9", source_system: "bank" }
    const made = await command(offer, answers)
    expect(made.input).toMatchObject({ amount_minor: 1250505, currency: "KWD", source_version: 1, observed_at: clock.asOf, booking_date: "2026-12-21" })
    expect(made.ids).toEqual({ credit: "credit-" + (await digest(["bank", "stmt-9", "1"])).slice(0, 40), source: "source-" + (await digest(["bank", "stmt-9"])).slice(0, 40) })
    expect(made.input.credit_code).toBe(made.ids.credit!)
    expect(offer.lands).toEqual({ page: "g-receivables-bank-credit", binding: "credit" })
    expect(offer.told!(answers, made.input)).toEqual(["KWD\u00a01,250.505", "ORD-2", "Beacon Bakery"])
    expect(made.input.digest).toMatch(/^[0-9a-f]{64}$/)
    expect(made.review.checked).toEqual(expect.arrayContaining([{ key: "amount_minor", value: "KWD\u00a01,250.505" }, { key: "booking_date", value: "21 Dec 2026" }]))
    expect(made.review.filled.filter(item => !item.stated).map(item => item.key)).toEqual(["credit_code", "digest", "observed_at", "source_version"])
    expect(made.review.filled.filter(item => item.stated)).toEqual([{ key: "entry_method", label: "Entry method", shown: "By hand", value: "by_hand", stated: true }])
    expect(made.input.entry_method).toBe("by_hand")
    expect((await command(offer, answers)).input).toEqual(made.input)
    expect((await command(offer, { ...answers, amount_minor: "1,250.504" })).input.digest).not.toBe(made.input.digest!)
    for (const [change, message] of [[{ amount_minor: "1250.5055" }, "at most 3 decimal places"], [{ amount_minor: "0" }, "between 0.001 and 10,000,000 KWD"],
      [{ currency: "" }, "Choose Currency"], [{ currency: "ZZZ" }, "Choose Currency"]] as const)
      await expect(command(offer, { ...answers, ...change })).rejects.toThrow(message)
    const unlisted = await command(offer, { ...answers, order_ref: "ORD-77", customer: "New Buyer", currency: "JPY", amount_minor: "1250" })
    expect(unlisted.input).toMatchObject({ order_ref: "ORD-77", customer: "New Buyer", amount_minor: 1250 })
  })

  test("a choice with one allowed option is made for the person, and never for a value they may type", async () => {
    const source = (id: string): CellRow => ({ id: "S-" + id, version: 1, state: "", values: { id, source_system: "bank", source_ref: id, current_credit_code: "C-" + id, current_version: 1 } })
    const credit = (id: string): CellRow => ({ id: "C-" + id, version: 1, state: "current", values: { credit_code: "C-" + id, source_system: "bank", source_ref: id, customer: "Harbor Supplies", currency: "USD", amount_minor: 100, status: "current" } })
    const values = async (ids: string[]) => (await offerOn(["reviewer"], "receivables.Receivable", "receivables.correct_credit",
      { "receivables.Receivable": orders, "receivables.CreditSource": ids.map(source), "receivables.BankCredit": ids.map(credit) }, "ORD-1")).fields!.slice(0, 2).map(field => field.value)
    expect(await values(["stmt-1"])).toEqual(["S-stmt-1", "C-stmt-1"])
    expect(await values(["stmt-1", "stmt-2"])).toEqual(["", ""])
    const typed = await offerOn(["reviewer"], "receivables.BankCredit", "receivables.record_credit", { "receivables.Receivable": orders.slice(0, 1) })
    expect(typed.fields!.filter(field => field.code === "known").map(field => [field.options!.length, field.value])).toEqual([[1, ""], [1, ""], [1, ""]])
  })

  test("only a credit recorded as typed by hand carries entry wording", async () => {
    const credit = (id: string, entry_method: string | null): CellRow => ({ id, version: 1, state: "current", values: { id, credit_code: id, digest: "d".repeat(64), entry_method,
      customer: id, currency: "USD", amount_minor: 100, observed_at: clock.asOf, recorded_by: "user:kim", status: "current" } })
    const model = receivables(["reviewer"])
    const list = await generatedAdapter(model, model.objects.find(item => item.type === "receivables.BankCredit")!).load({ actor: "user:kim", roles: ["reviewer"], practice: false, clock,
      names: new Map([["user:kim", "Kim Adel"]]), read: async name => name === "receivables.BankCredit" ? [credit("typed", "by_hand"), credit("imported", "statement_import"), credit("older", null)] : [] })
    const labels = (id: string) => ["digest", "observed_at"].map(key => list.rows.find(row => row.id === id)!.facts.find(fact => fact.id === key)!.label)
    expect([labels("typed"), labels("imported"), labels("older")]).toEqual([["Entry fingerprint", "Entered at"], ["Digest", "Observed at"], ["Digest", "Observed at"]])
    const people = list.rows.find(row => row.id === "typed")!.groups!.flatMap(group => group.values).find(value => value.id === "recorded_by")
    expect(people?.value).toBe("Kim Adel")
  })

  test("a decision is named for the decision, and outcomes read as sentences", async () => {
    const { artifacts, specs } = demo.get("receivables")!
    const decision = (model: MemberModel) => model.actions.find(action => action.id === "receivables.decide_allocation")!.input.find(input => input.key === "decision")!.label
    const model = receivables(["reviewer"])
    expect(decision(model)).toBe("Decision")
    expect(decision(localizeModel(model, memberLabels(artifacts, ["reviewer"], "r1", "receivables", "ar", specs).labels))).toBe("القرار")
    expect(phrase(["Bank credit", "Evidence request", "SKU"])).toBe("a bank credit, an evidence request, and a SKU")
    expect(phrase(["Bank credit"], "en", "the")).toBe("the bank credit")
    expect(phrase(["إيداع بنكي", "مصدر إيداع"], "ar")).toBe("إيداع بنكي ومصدر إيداع")
  })

  test("an applet can only mark entry with a value the field allows", () => {
    const { artifacts } = demo.get("receivables")!
    const spec = (entry: Record<string, unknown>) => () => appletSpec({ format: "norn-applet/1", objects: { "receivables.BankCredit": { entry } } }, artifacts)
    expect(spec({ field: "entry_method", value: "by_hand" })).not.toThrow()
    for (const wrong of [{ field: "entry_method", value: "guess" }, { field: "customer", value: "by_hand" }]) expect(spec(wrong)).toThrow("cannot mark how")
    expect(spec({ field: "entry_method", value: "by_hand", labels: { missing: "Missing" } })).toThrow("does not have")
  })

  test("a correction takes the next source version from the source it corrects", async () => {
    const source: CellRow = { id: "S-1", version: 3, state: "", values: { id: "stmt-1", source_system: "bank", source_ref: "stmt-1", current_credit_code: "C-1", current_version: 4 } }
    const credit: CellRow = { id: "C-1", version: 1, state: "current", values: { credit_code: "C-1", source_system: "bank", source_ref: "stmt-1", customer: "Harbor Supplies", currency: "USD", amount_minor: 100, status: "current" } }
    const offer = await offerOn(["reviewer"], "receivables.Receivable", "receivables.correct_credit",
      { "receivables.Receivable": orders, "receivables.CreditSource": [source], "receivables.BankCredit": [credit] }, "ORD-1")
    const amount = offer.fields!.find(field => field.key === "amount_minor")!
    expect([amount.kind, amount.unitFrom, offer.fields!.find(field => field.key === amount.unitFrom)!.options![0]!.unit]).toEqual(["money", "x_ref_credit", "USD"])
    const made = await command(offer, { x_ref_source: "S-1", x_ref_credit: "C-1", amount_minor: "12.50", direction: "credit", booking_date: "21/12/2026" })
    expect(made.input).toMatchObject({ source_version: 5, amount_minor: 1250, booking_date: "2026-12-21" })
    expect(made.ids.corrected).toBe("corrected-" + (await digest(["bank", "stmt-1", "5"])).slice(0, 40))
    await expect(command(offer, { x_ref_credit: "C-1", amount_minor: "1", direction: "credit", booking_date: "2026-12-21" })).rejects.toThrow("Choose Credit source")
  })

  test("the record gives an amount its currency, and a linked order prices a report", async () => {
    const offer = await offerOn(["collector"], "receivables.Receivable", "receivables.record_report", { "receivables.Receivable": orders }, "ORD-2")
    expect(offer.fields!.map(field => [field.key, field.kind, field.unit ?? "", field.value])).toEqual([["reported_minor", "money", "KWD", ""], ["report_reference", "text", "", ""]])
    const model = receivables(["collector"])
    const reports = await generatedAdapter(model, model.objects.find(item => item.type === "receivables.BuyerReport")!).load({ actor: "user:sam", roles: ["collector"], practice: false,
      read: async type => type === "receivables.Receivable" ? orders : type === "receivables.BuyerReport"
        ? [{ id: "R-1", version: 1, state: "", values: { report_code: "R-1", order_ref: "ORD-2", reported_minor: 1500, report_reference: "Slip", recorded_by: "user:sam" } }] : [] })
    expect(reports.rows[0]!.amount).toBe("KWD\u00a01.500")
  })

  test("a decision is offered only while its rules allow it, and picks the records the rules already name", async () => {
    const hash = "c".repeat(40)
    const proposal = (id: string, status: string): CellRow => ({ id, version: 1, state: status, values: { proposal_id: id, status, order_ref: "ORD-1", credit_code: "credit-1", source_system: "bank", source_ref: "s-1",
      definition_version: "1.0.0", requested_by: "user:sam" } })
    const rows = {
      "receivables.AllocationProposal": [proposal("proposal-" + hash, "pending"), proposal("proposal-done", "approved")], "receivables.Receivable": orders,
      "receivables.BankCredit": ["credit-1", "credit-2"].map((id): CellRow => ({ id, version: 1, state: "current", values: { credit_code: id, status: "current", source_system: "bank", source_ref: "s-1" } })),
      "receivables.CreditSource": ["s-1", "s-2"].map((ref): CellRow => ({ id: "source-" + ref, version: 1, state: "", values: { source_system: "bank", source_ref: ref } })),
    }
    const offer = await offerOn(["reviewer"], "receivables.AllocationProposal", "receivables.decide_allocation", rows, "proposal-" + hash)
    expect(Object.fromEntries(offer.fields!.filter(field => field.key.startsWith("x_ref_")).map(field => [field.key, [field.value, field.options.length]])))
      .toEqual({ x_ref_receivable: ["ORD-1", 1], x_ref_source: ["source-s-1", 1], x_ref_credit: ["credit-1", 1] })
    expect(await offerOn(["reviewer"], "receivables.AllocationProposal", "receivables.decide_allocation", rows, "proposal-done")).toBeUndefined()
  })

  test("events that have not happened have no time, and unset and technical fields leave the main list", async () => {
    const { artifacts } = demo.get("receivables")!
    const shape = projectModel(artifacts)
    for (const [type, key] of [["Receivable", "selected_credit_at"], ["EvidenceRequest", "resolved_at"], ["BankCredit", "allocated_at"], ["AllocationProposal", "decided_at"]])
      expect(shape.objects.find(item => item.type === "receivables." + type)!.fields.find(field => field.key === key)!.type.kind).toBe("option")
    const model = receivables(["reviewer"])
    const list = await generatedAdapter(model, model.objects.find(item => item.type === "receivables.BankCredit")!).load({ actor: "user:kim", roles: ["reviewer"], practice: false,
      read: async type => type === "receivables.BankCredit" ? [{ id: "C-1", version: 1, state: "current", values: { credit_code: "C-1", customer: "Harbor Supplies", currency: "USD", amount_minor: 100,
        allocated_amount_minor: 0, digest: "a".repeat(64), source_version: 1, status: "current", allocated_at: null, allocated_by: "", direction: "credit" } }] : [] })
    const groups = Object.fromEntries(list.rows[0]!.groups!.map(group => [group.code || group.id, group.values.map(value => value.id)]))
    expect(groups.technical!.sort()).toEqual(["credit_code", "digest", "source_version"])
    expect(groups.unset).toEqual(expect.arrayContaining(["allocated_at", "allocated_by"]))
    const { unset, technical, ...main } = groups
    expect(Object.values(main).flat().length).toBeGreaterThan(0)
    expect(Object.values(main).flat().every(id => !unset!.includes(id) && !technical!.includes(id))).toBe(true)
    expect(list.table!.columns.map(column => column.id)).not.toContain("digest")
  })

  test("a shift number is taken from the till, and a rule on a protected amount is never sent to the member", async () => {
    const { artifacts, specs } = demo.get("treasury")!
    const model = withDesks(memberModel(artifacts, ["supervisor"], "r1", specs), [])
    const shift = model.actions.find(action => action.id === "treasury.open_shift")!
    expect(shift.input.map(input => [input.key, input.supply, input.follow])).toEqual([["expected_balance", "", null],
      ["previous_shift", "exact", { binding: "account", property: "shift_number", above: false }]])
    const till: CellRow = { id: "till-1", version: 1, state: "closed", values: { resource_code: "till-1", currency: "EGP", shift_number: 7, status: "closed" } }
    const list = await generatedAdapter(model, model.objects.find(item => item.type === "treasury.CashAccount")!).load({ actor: "user:kim", roles: ["supervisor"], practice: false, read: async () => [till] })
    const offer = list.rows[0]!.offers.find(item => item.action === "treasury.open_shift")!
    expect(offer.fields!.map(field => [field.key, field.kind, field.unit])).toEqual([["expected_balance", "money", "EGP"]])
    const made = await command(offer, { expected_balance: "1,300.5" })
    expect([made.input, made.review.checked]).toEqual([{ expected_balance: "1300.50", previous_shift: 7 }, [{ key: "expected_balance", value: "EGP\u00a01,300.50" }]])
    const guarded = artifacts.map(raw => JSON.parse(JSON.stringify(raw).replaceAll('"property":"shift_number"', '"property":"expected_balance"')))
    expect(memberModel(guarded, ["supervisor"], "r1").actions.find(action => action.id === "treasury.open_shift")!.input.every(input => !input.follow)).toBe(true)
  })

  test("an applet can only supply a value its type can hold", () => {
    const { artifacts } = demo.get("receivables")!
    const spec = (supplied: Record<string, string>) => () => appletSpec({ format: "norn-applet/1", objects: { "receivables.BankCredit": { supplied } } }, artifacts)
    expect(spec({ digest: "digest", observed_at: "now" })).not.toThrow()
    for (const wrong of [{ customer: "identity" }, { observed_at: "version" }, { missing: "now" }, { amount_minor: "digest" }]) expect(spec(wrong)).toThrow("cannot supply")
    expect(spec({ digest: "guess" })).toThrow()
  })

  test("registering a till offers the people who can count it, by name", async () => {
    const { artifacts, specs } = demo.get("treasury")!
    const model = withDesks(memberModel(artifacts, ["supervisor"], "r1", specs), [])
    const members = [{ id: "sam", name: "Sam", roles: ["cashier"] }, { id: "kim", name: "Kim", roles: ["supervisor"] }]
    const people = eligiblePeople(artifacts, ["supervisor"], "treasury.register_account", members)!
    expect(people).toEqual({ assigned_cashier_id: [{ id: "sam", name: "Sam" }] })
    expect(eligiblePeople(artifacts, ["cashier"], "treasury.register_account", members)).toBeNull()
    const context = { actor: "user:kim", roles: ["supervisor"], practice: false, read: async () => [] }
    const adapter = generatedAdapter(model, model.objects.find(item => item.type === "treasury.CashAccount")!)
    const offered = async (found: Record<string, { id: string; name: string }[]> | null) =>
      (await adapter.load({ ...context, people: async () => found })).offers!.find(offer => offer.action === "treasury.register_account")!
    const field = async (found: Parameters<typeof offered>[0]) => (await offered(found)).fields!.find(item => item.key === "assigned_cashier_id")!
    expect(await field({ assigned_cashier_id: [{ id: "user:sam", name: "Sam" }] }))
      .toMatchObject({ kind: "reference", code: "person", options: [{ id: "user:sam", label: "Sam" }] })
    expect(await field({ assigned_cashier_id: [] })).toMatchObject({ kind: "reference", code: "no-person", options: [] })
    expect(await field(null)).toMatchObject({ kind: "text", code: "account" })
    const offer = await offered({ assigned_cashier_id: [{ id: "user:sam", name: "Sam" }] })
    const answers = { resource_code: "till-1", account_kind: "cash_till", currency: "USD", assigned_cashier_id: "user:kim" }
    await expect(Promise.resolve(offer.commandFields!(answers))).rejects.toThrow("Choose Assigned cashier")
    expect((await offer.commandFields!({ ...answers, assigned_cashier_id: "user:sam" })).input.assigned_cashier_id).toBe("user:sam")
  })

  test("every readable label of the bundled areas has Arabic", () => {
    for (const [domain, roles] of [["treasury", ["supervisor", "cashier"]], ["receivables", ["collector", "reviewer"]]] as const) {
      const { artifacts, specs } = demo.get(domain)!
      const model = memberModel(artifacts, roles, "r1", specs)
      const shown = localizeModel(model, memberLabels(artifacts, roles, "r1", domain, "ar", specs).labels)
      const hidden = new Set(["id", "expected_amount_snapshot", "variance_amount"])
      const missing = [...shown.actions.map(action => action.label), ...shown.objects.filter(object => object.type !== "treasury.CountVariance")
        .flatMap(object => [object.label, object.plural, ...object.fields.filter(field => !hidden.has(field.key)).flatMap(field => [field.label, ...Object.values(field.values)])])]
        .filter(label => !/[\u0600-\u06ff]/.test(label))
      expect([domain, missing]).toEqual([domain, []])
    }
  })
})

test("record marks never mix two scripts", () => {
  expect(recordInitials("till-1 · رقم الوردية 1")).toBe("T")
  expect(recordInitials("Delta Catering")).toBe("DC")
  expect(recordInitials("رقم الوردية")).toBe("رو")
  expect(recordInitials("")).toBe("")
})
