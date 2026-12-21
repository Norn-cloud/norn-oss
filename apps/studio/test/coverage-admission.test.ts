import { expect, test } from "bun:test"
import { coverage, credentialLike, modelDigest, modes, modelFacts, readBaseline, readEvidence, writeBaseline, type Facts, type Mode, type SurfaceBinding } from "../scripts/coverage-admission.ts"
import { coverageSurfaces, hostBindings, hostOperations } from "../scripts/binding-admission.ts"
import { renderedKinds } from "../exact/installed-views.ts"
import { readFileSync } from "node:fs"
import { join } from "node:path"

const receipt = "sha256:" + "a".repeat(64)
const waive = (entries: [Mode, string][] = []) => {
  const waived = new Map<Mode, Set<string>>(modes.map(m => [m, new Set<string>()]))
  for (const [m, c] of entries) waived.get(m)!.add(c)
  return waived
}
const views: SurfaceBinding = { id: "views", name: "views", effect: "read", surfaces: ["web"], covers: [] }
const shop: SurfaceBinding = { id: "shop", name: "shop", effect: "read", surfaces: ["web"], covers: [{ cap: "route:GET /v1/views/{viewId}", mode: "render" }] }

function facts(change: Partial<Facts> = {}): Facts {
  const cap = new Map([["ir:CoreType.kind/quantity", "ir.CoreType.kind"], ["ir:CoreType.kind/list", "ir.CoreType.kind"],
    ["route:GET /v1/views/{viewId}", "engine.route"], ["view:shop.totals", "model.view"], ["view:shop.tags", "model.view"],
    ["action:shop.pay", "model.action"]])
  return {
    cap, valueKind: new Map([["ir:CoreType.kind/quantity", "quantity"], ["ir:CoreType.kind/list", "list"]]),
    need: [...[...cap.keys()].map(c => [c, "render"] as [string, Mode]), ["action:shop.pay", "act"], ["ir:CoreType.kind/list", "author"]],
    part: [["view:shop.totals", "view:shop.totals.weight", "quantity"], ["view:shop.tags", "view:shop.tags.tags", "list"]],
    binding: new Map([["views", views], ["shop", shop]]), live: new Set(["views", "shop"]),
    covers: [["shop", "route:GET /v1/views/{viewId}", "render"]], renderer: [["views", "model.view"]], renders: [["views", "quantity"]],
    receipt: [], waived: waive([["render", "ir:CoreType.kind/list"], ["render", "view:shop.tags"], ["render", "action:shop.pay"],
      ["act", "action:shop.pay"], ["author", "ir:CoreType.kind/list"]]),
    producer: { cli: { version: { abi: "norn-checker-abi/2" }, contractSha256: receipt }, modelSha256: receipt },
    ...change,
  }
}
const rules = (f: Facts, advisory = false) => coverage(f).diagnostics
  .filter(d => advisory || d.rule !== "ui.coverage.kind_unrendered").map(d => [d.rule, d.mode ?? "", d.subject])

test("render coverage is derived from live renderers, declared covers are labelled and act needs a receipt", () => {
  const { how, diagnostics } = coverage(facts())
  expect(diagnostics).toEqual([{ rule: "ui.coverage.kind_unrendered", subject: "view:shop.tags.tags", detail: "list" }])
  expect(how.get("render")!.get("view:shop.totals")).toBe("derived")
  expect(how.get("render")!.get("ir:CoreType.kind/quantity")).toBe("derived")
  expect(how.get("render")!.get("route:GET /v1/views/{viewId}")).toBe("declared")
  expect(how.get("render")!.has("view:shop.tags")).toBe(false)
  expect(how.get("act")!.size).toBe(0)
})

test("a removed cover, a dead surface or an unrendered column kind is ui.coverage.missing", () => {
  expect(rules(facts({ covers: [] }))).toEqual([["ui.coverage.missing", "render", "route:GET /v1/views/{viewId}"]])
  expect(rules(facts({ live: new Set(["views"]) }))).toEqual([["ui.coverage.missing", "render", "route:GET /v1/views/{viewId}"]])
  expect(rules(facts({ renders: [] }), true)).toEqual([["ui.coverage.missing", "render", "ir:CoreType.kind/quantity"],
    ["ui.coverage.missing", "render", "view:shop.totals"], ["ui.coverage.kind_unrendered", "", "view:shop.totals.weight"],
    ["ui.coverage.kind_unrendered", "", "view:shop.tags.tags"]])
})

test("covering a waived capability or waiving an unknown one is a stale waiver", () => {
  const renders: Facts["renders"] = [["views", "quantity"], ["views", "list"]]
  expect(rules(facts({ renders }))).toEqual([["ui.coverage.stale_waiver", "render", "ir:CoreType.kind/list"],
    ["ui.coverage.stale_waiver", "render", "view:shop.tags"]])
  const committed = [{ action: "shop.pay", surface: "checkout", outcome: "committed", receipt, run: "r1", at: "2026-12-21T00:00:00Z" }]
  expect(rules(facts({ receipt: committed }))).toEqual([["ui.coverage.stale_waiver", "act", "action:shop.pay"]])
  expect(rules(facts({ receipt: committed.map(r => ({ ...r, outcome: "refused" })) }))).toEqual([])
  const waived = waive([["render", "ir:CoreType.kind/list"], ["render", "view:shop.tags"], ["render", "action:shop.pay"], ["act", "action:shop.pay"],
    ["author", "ir:CoreType.kind/list"], ["render", "view:shop.gone"], ["act", "route:GET /v1/views/{viewId}"]])
  expect(rules(facts({ waived })).map(r => r[0] + " " + r[2])).toEqual(["ui.coverage.stale_waiver view:shop.gone",
    "ui.coverage.stale_waiver route:GET /v1/views/{viewId}"])
})

test("covers, renderer kinds and receipts that name no capability are ui.coverage.unknown_cap", () => {
  expect(rules(facts({ covers: [["shop", "route:GET /v9/none", "render"], ["shop", "route:GET /v1/views/{viewId}", "render"]] })))
    .toEqual([["ui.coverage.unknown_cap", "render", "route:GET /v9/none"]])
  expect(rules(facts({ covers: [["ghost", "route:GET /v1/views/{viewId}", "render"]] })).map(r => r[0]))
    .toEqual(["ui.coverage.missing", "ui.coverage.unknown_cap"])
  expect(rules(facts({ renders: [["views", "quantity"], ["views", "vector"]], renderer: [["views", "model.view"], ["views", "model.nothing"]] })))
    .toEqual([["ui.coverage.unknown_cap", "render", "model.nothing"], ["ui.coverage.unknown_cap", "render", "ir.CoreType.kind/vector"]])
  const stray = [{ action: "shop.refund", surface: "checkout", outcome: "committed", receipt, run: "r1", at: "2026-12-21T00:00:00Z" }]
  expect(rules(facts({ receipt: stray }))).toEqual([["ui.coverage.unknown_cap", "act", "action:shop.refund"]])
})

test("act evidence and baselines are strict, sorted and round trip", () => {
  const entry = { action: "shop.pay", surface: "checkout", outcome: "committed", receipt, run: "r1", at: "2026-12-21T00:00:00Z" }
  expect(readEvidence(JSON.stringify({ format: "norn-ui-act-evidence/1", receipts: [entry] }), "e")).toEqual([entry])
  for (const bad of [{ ...entry, receipt: "sha256:short" }, { ...entry, outcome: "pending" }, { ...entry, run: "" }])
    expect(() => readEvidence(JSON.stringify({ format: "norn-ui-act-evidence/1", receipts: [bad] }), "e")).toThrow("Invalid act receipt")
  const f = facts()
  const text = writeBaseline(f, f.waived)
  expect(readBaseline(text, "b")).toEqual({ waived: f.waived, producer: f.producer })
  expect(readBaseline(JSON.stringify({ ...JSON.parse(text), producer: undefined }), "b").producer).toBeUndefined()
  expect(modelDigest(f)).toBe(modelDigest({ ...f, cap: new Map([...f.cap].filter(([, family]) => family.startsWith("model."))) }))
  expect(modelDigest(f)).not.toBe(modelDigest({ ...f, part: f.part.slice(1) }))
  expect(JSON.parse(text).render).toEqual({ "ir.CoreType.kind": ["ir:CoreType.kind/list"], "model.action": ["action:shop.pay"],
    "model.view": ["view:shop.tags"] })
  expect(() => readBaseline(JSON.stringify({ format: "norn-ui-coverage-baseline/1", render: { a: ["x", "x"] }, act: {}, author: {} }), "b"))
    .toThrow("repeated")
  expect(() => readBaseline(JSON.stringify({ format: "norn-ui-coverage-baseline/1", render: {} }), "b")).toThrow("no act section")
})

test("compiled model facts name objects, states, transitions, views, actions, effects, bases, timers, refusals and ledgers", () => {
  const caps: [string, string][] = []
  const parts: [string, string, string][] = []
  const ext = (body: object) => ({ payload: { extensions: { "norn.v2/1.0.0": body } } })
  modelFacts([
    { payload: { markings: [{ id: "shop.secret" }], extensions: { "norn.v2/1.0.0": { ledgers: [{ id: "shop.cash" }] } } } },
    { payload: { objectType: { name: "shop.Order", lifecycles: [{ transitions: [{ id: "pay" }, { id: "lapse", trigger: { kind: "timer" } }] }] },
      extensions: { "norn.v2/1.0.0": { object: { name: "shop.Order", lifecycle: { states: ["open", "paid"] },
        properties: { weight: { type: { kind: "decimal", unit: { system: "ucum", code: "kg" } } }, note: { type: { kind: "option", inner: { kind: "text" } } } } },
        views: [{ viewId: "shop.open", select: [{ name: "weight", ty: { kind: "quantity" } }] }] } } } },
    { payload: { idempotent: true, writes: [{ change: "deleted" }], extensions: { "norn.v2/1.0.0": {
      refusals: [{ code: "shop.closed", category: "conflict" }],
      action: { contract: { actionId: "shop.pay" }, decisionBasis: "recordCount", timers: [{ id: "expire" }], commands: [{}],
        uiEffects: { irreversible: true, money: ["EGP"] } } } } } },
    ext({ synthesizedStub: true, object: { name: "canon.Catalog" } }),
  ], (id, family) => caps.push([id, family]), (owner, item, k) => parts.push([owner, item, k]))
  expect(caps.map(([id]) => id).sort()).toEqual(["action:shop.pay", "basis:shop.pay/recordCount", "effect:shop.pay/async",
    "effect:shop.pay/destructive", "effect:shop.pay/external", "effect:shop.pay/idempotent", "effect:shop.pay/irreversible",
    "effect:shop.pay/money:EGP", "ledger:shop.cash", "marking:shop.secret", "object:shop.Order", "property:shop.Order.note",
    "property:shop.Order.weight", "refusal:shop.closed", "state:shop.Order.open", "state:shop.Order.paid", "timer:shop.Order.lapse",
    "timer:shop.pay.expire", "transition:shop.Order.lapse", "transition:shop.Order.pay", "view:shop.open"])
  expect(parts).toEqual([["property:shop.Order.weight", "property:shop.Order.weight", "quantity"],
    ["property:shop.Order.note", "property:shop.Order.note", "text"], ["view:shop.open", "view:shop.open.weight", "quantity"]])
})

test("Studio surfaces carry every admitted binding, its declared covers and the view renderer kind list", () => {
  const surfaces = coverageSurfaces()
  expect(surfaces.bindings.map(({ covers: _, ...b }) => b)).toEqual(hostOperations)
  expect(surfaces.bindings.flatMap(b => b.covers)).toEqual(hostBindings.flatMap(b => b.covers))
  expect(surfaces.bindings.flatMap(b => b.covers).every(c => c.mode === "render" || c.mode === "author")).toBe(true)
  expect(surfaces.renderers).toEqual([{ binding: "installedViews", families: ["model.view"], kinds: renderedKinds }])
})

test("the committed baseline has no credential-shaped text and writing one that would is refused", () => {
  expect(credentialLike(readFileSync(join(import.meta.dir, "../ui-coverage.baseline.json"), "utf8"))).toEqual([])
  const shaped = "ap" + "i:GuestScope.kind=evidence"
  expect(credentialLike('    "' + shaped + '",\n')).toHaveLength(1)
  const f = facts()
  f.waived.get("render")!.add(shaped)
  expect(() => writeBaseline(f, f.waived)).toThrow("generic-api-key")
})
