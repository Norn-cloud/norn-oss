import { describe, expect, test } from "bun:test"
import { appletSpec, entryPoints, generatedCoverage, generatedPageId, memberModel, projectModel } from "../exact/generated-model.ts"
import { generatedPages } from "../exact/work-generated.ts"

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
  action("shop.redeem", [["pin", "order", "shop.Order"], ["consume", "voucher", "shop.Voucher"]], { amount_minor: { kind: "int" } }),
  action("shop.ship", [["pin", "order", "shop.Order"], ["produce", "shipment", "shop.Shipment"]], { carrier: text }, { commands: [{ kind: "http" }] }),
  action("shop.issue_voucher", [["produce", "voucher", "shop.Voucher"]], { code: text, value_minor: { kind: "int" } }),
  action("shop.approve", [["pin", "order", "shop.Order"]]),
  action("shop.audit", []),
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

  test("effects, lifecycle and timers come from the contract", () => {
    const model = projectModel(artifacts)
    const find = (id: string) => model.actions.find(item => item.id === id)!
    expect(find("shop.redeem").effects).toEqual(["irreversible", "money"])
    expect(find("shop.ship").effects).toEqual(["external"])
    expect(find("shop.open_order").effects).toEqual(["money"])
    expect(find("shop.close").timers[0]!.detail).toBe("after 24h")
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
