import { describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join, resolve } from "node:path"
import type { Expression } from "oxc-parser"
import { parseSource } from "../scripts/source-ast.ts"
import { balances, outstanding } from "../exact/purchasing.norn.ts"
import { UI } from "../exact/screens.ts"
import { viewWidget } from "../exact/view-widgets.ts"
import { viewExports, widgetCall } from "../scripts/view-page-source.ts"

const studioRoot = resolve(import.meta.dir, "..")
const repoRoot = resolve(studioRoot, "../..")

function parseExpression(source: string): Expression {
  const file = parseSource(`const _ = (${source})\n`, "Test expression syntax error: " + source)
  const stmt = file.body[0]
  if (stmt?.type !== "VariableDeclaration") throw Error("Expected variable statement")
  const init = stmt.declarations[0]?.init
  if (init?.type !== "ParenthesizedExpression") throw Error("Expected parenthesized expression")
  return init.expression
}

const baseDomain = [
  'import { Agg, Norn, T } from "@norn/authoring/v2"',
  'export const ops = Norn.domain({ namespace: "ops", version: "1.0.0", scope: ["org", "environment"], access: "ops.read" })',
  'export const Shift = Norn.object(ops, { name: "Shift", properties: { day: T.date(), score: T.int({ lo: 0, hi: 100 }) } })',
].join("\n")

describe("viewExports", () => {
  test("resolves real Norn domain files across studio and authoring fixtures", () => {
    const purchasingCode = readFileSync(join(studioRoot, "exact/purchasing.norn.ts"), "utf8")
    expect(viewExports(purchasingCode, "purchasing", "Order")).toEqual(
      new Map([
        ["balances", "purchasing.balances"],
        ["outstanding", "purchasing.outstanding"],
      ]),
    )

    const reconciliationCode = readFileSync(
      join(studioRoot, "packs/report-reconciliation/src/reconciliation.norn.ts"),
      "utf8",
    )
    expect(viewExports(reconciliationCode, "report_reconciliation", "ReconciliationCase")).toEqual(
      new Map([
        ["caseStatus", "report_reconciliation.case_status"],
        ["revisionsByStatus", "report_reconciliation.revisions_by_status"],
      ]),
    )
    expect(viewExports(reconciliationCode, "report_reconciliation", "RevisionLink")).toEqual(new Map())

    const drawerCode = readFileSync(join(studioRoot, "exact/drawer.norn.ts"), "utf8")
    expect(viewExports(drawerCode, "treasury", "Float")).toEqual(new Map())

    const salesCode = readFileSync(join(repoRoot, "fixtures/authoring_v2/sales/sales.ts"), "utf8")
    expect(viewExports(salesCode, "sales", "SalesOrder")).toEqual(
      new Map([
        ["openOrdersSummary", "sales.open_orders_summary"],
        ["marginByRegion", "sales.margin_by_region"],
      ]),
    )

    const reviewCode = readFileSync(join(repoRoot, "fixtures/authoring_v2/domain_examples/review.ts"), "utf8")
    expect(viewExports(reviewCode, "review", "Manuscript")).toEqual(new Map([["byStatus", "review.by_status"]]))

    const storeCode = readFileSync(join(repoRoot, "fixtures/authoring_v2/domain_examples/store.ts"), "utf8")
    expect(viewExports(storeCode, "store", "Listing")).toEqual(new Map([["byStatus", "store.by_status"]]))
  })

  test("resolves only directly exported const views for the matching domain and source while skipping unrelated and unsupported exports", () => {
    const code = [
      'import { Agg, Norn, T } from "@norn/authoring/v2"',
      'import type { ViewDef } from "@norn/authoring/v2"',
      'const ops = Norn.domain({ "namespace": "ops", version: "1.0.0", scope: ["org", "environment"], access: "ops.read" })',
      'const audit = Norn.domain({ namespace: "audit", version: "1.0.0", scope: ["org", "environment"], access: "audit.read" })',
      'export const Shift = Norn.object(ops, { \'name\': "Shift", properties: { day: T.date(), score: T.int({ lo: 0, hi: 100 }) } })',
      'export const Note = Norn.object(ops, { name: "Note", properties: { text: T.text({ maxBytes: 40 }) } })',
      'const PrivateObj = Norn.object(ops, { name: "PrivateObj", properties: {} })',
      'export const AuditRow = Norn.object(audit, { name: "AuditRow", properties: {} })',
      'const select = { total: Agg.sum("score") }',
      'const boom = (() => { throw Error("must not execute") })()',
      'function wrap<T>(x: T) { return x }',
      'export const dailyScores = Norn.view(ops, { "id": "daily_scores", \'from\': Shift, select })',
      'export const helper = 1, activeShifts = Norn.view(ops, { id: "active_shifts", from: Shift, where(r) { return r.score > 0 }, select: { count: Agg.count() } })',
      'export type dailyScores = ViewDef',
      'export const noteSummary = Norn.view(ops, { id: "note_summary", from: Note, select: { count: Agg.count() } })',
      'export const privateSummary = Norn.view(ops, { id: "private_summary", from: PrivateObj, select: {} })',
      'export const auditSummary = Norn.view(audit, { id: "audit_summary", from: AuditRow, select: {} })',
      'export const crossDomain = Norn.view(audit, { id: "cross_domain", from: Shift, select: {} })',
      'export const foreignObject = Norn.view(ops, { id: "foreign_object", from: AuditRow, select: {} })',
      'const internalView = Norn.view(ops, { id: "internal_view", from: Shift, select: {} })',
      'export { internalView }',
      'export { dailyScores as renamedScores }',
      'export const aliased = dailyScores',
      'export const wrapped = wrap(Norn.view(ops, { id: "wrapped", from: Shift, select: {} }))',
      'export const factory = () => Norn.view(ops, { id: "factory", from: Shift, select: {} })',
      'export const { viewId } = Norn.view(ops, { id: "destructured", from: Shift, select: {} })',
      'export const castView = Norn.view(ops, { id: "cast_view", from: Shift, select: {} }) as unknown',
      'export default Norn.view(ops, { id: "default_view", from: Shift, select: {} })',
      'export * from "./other.norn.ts"',
      'export { externalView } from "./other.norn.ts"',
      'export function util(x: number): number; export function util(x: string): string; export function util(x: unknown) { return x }',
      'export class LocalHelper {}',
      'export enum Kind { A = "a" }',
      'const { dailyScores: renamedLocal } = { dailyScores: 1 }',
      'void renamedLocal',
      'void boom',
    ].join("\n")

    expect(viewExports(code, "ops", "Shift")).toEqual(
      new Map([
        ["dailyScores", "ops.daily_scores"],
        ["activeShifts", "ops.active_shifts"],
      ]),
    )
    expect(viewExports(code, "ops", "Note")).toEqual(new Map([["noteSummary", "ops.note_summary"]]))
    expect(viewExports(code, "audit", "AuditRow")).toEqual(new Map([["auditSummary", "audit.audit_summary"]]))
    expect(() => viewExports(code, "ops", "PrivateObj")).toThrow()
    expect(() => viewExports(code, "audit", "Shift")).toThrow()
  })

  test("refuses invalid arguments, missing coordinates, dynamic aliases, shorthands, duplicates and shadowing", () => {
    const valid = baseDomain + '\nexport const scores = Norn.view(ops, { id: "scores", from: Shift, select: {} })\n'
    expect(viewExports(valid, "ops", "Shift")).toEqual(new Map([["scores", "ops.scores"]]))

    expect(() => viewExports(valid.slice(valid.indexOf("export const ops")), "ops", "Shift")).toThrow()
    expect(() => viewExports(valid, "bad.ns", "Shift")).toThrow()
    expect(() => viewExports(valid, "1ops", "Shift")).toThrow()
    expect(() => viewExports(valid, "ops", "shift")).toThrow()
    expect(() => viewExports(valid, "ops", "bad.Shift")).toThrow()
    expect(() => viewExports("#!/usr/bin/env bun\n" + valid, "ops", "Shift")).toThrow()
    expect(() => viewExports("export const x = (", "ops", "Shift")).toThrow()
    expect(() => viewExports(valid, "other", "Shift")).toThrow()
    expect(() => viewExports(valid, "ops", "Missing")).toThrow()

    const badSources: string[] = [
      baseDomain.replace("Agg, Norn,", "Agg, Norn as Norn,"),
      baseDomain.replace('"@norn/authoring/v2"', '"@norn/authoring/v2" with {}'),
      baseDomain + "\nif (true) { var { nested: [, ...Shift] } = fake }",
      baseDomain + "\nconst invalid = { value = 42 }",
      'import { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nconst Shift = Norn.object(ops, { name: "Shift" })\nexport { Shift }\n',
      'import { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Other" })\n',
      'import { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const ShiftAlias = Norn.object(ops, { name: "Shift" })\n',
      'import { Norn } from "@norn/authoring/v2"\nconst namespace = "ops"\nexport const ops = Norn.domain({ namespace })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import { Norn } from "@norn/authoring/v2"\nconst ns = "ops"\nexport const ops = Norn.domain({ namespace: ns })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "o" + "ps" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ ...base, namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ ["namespace"]: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import { Norn } from "@norn/authoring/v2"\nconst name = "Shift"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name })\n',
      'import { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: getName() })\n',
      'import { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nconst d = ops\nexport const Shift = Norn.object(d, { name: "Shift" })\n',
      baseDomain + '\nconst d = ops\nexport const bad = Norn.view(d, { id: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(getDomain(), { id: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nconst S = Shift\nexport const bad = Norn.view(ops, { id: "bad", from: S, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id: "bad", from: getShift(), select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id: "bad", from: "Shift", select: {} })\n',
      baseDomain + '\nconst from = Shift\nexport const bad = Norn.view(ops, { id: "bad", from, select: {} })\n',
      baseDomain + '\nconst id = "bad"\nexport const bad = Norn.view(ops, { id, from: Shift, select: {} })\n',
      baseDomain + '\nconst vid = "bad"\nexport const bad = Norn.view(ops, { id: vid, from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id: getId(), from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id: "a" + "b", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id: `${x}`, from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id: "bad" as const, from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id: "bad", from: Shift as typeof Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { ...spec, id: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { ["id"]: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { [dyn]: 1, id: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { get id() { return "bad" }, from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id() { return "bad" }, from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id: "a", "id": "b", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { __proto__: null, id: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, specVar)\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id: "bad.id", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id: "__proto__", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view(ops, { id: "a".repeat(65), from: Shift, select: {} })\n',
      'export const d = Norn.domain({ namespace: "' + "a".repeat(64) + '" })\nexport const Shift = Norn.object(d, { name: "Shift" })\nexport const v = Norn.view(d, { id: "' + "b".repeat(64) + '", from: Shift })\n',
      baseDomain + '\nexport const bad = Norn?.view(ops, { id: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view?.(ops, { id: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn["view"](ops, { id: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = Norn.view<any>(ops, { id: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nexport const bad = (Norn.view)(ops, { id: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nexport let bad = Norn.view(ops, { id: "bad", from: Shift, select: {} })\n',
      baseDomain + '\nexport var bad = Norn.view(ops, { id: "bad", from: Shift, select: {} })\n',
      'import { Norn } from "@norn/authoring/v2"\nexport let ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport let Shift = Norn.object(ops, { name: "Shift" })\n',
      baseDomain + '\nexport const a = Norn.view(ops, { id: "dup", from: Shift, select: {} })\nexport const b = Norn.view(ops, { id: "dup", from: Shift, select: {} })\n',
      baseDomain + '\nexport const Other = Norn.object(ops, { name: "Other" })\nexport const a = Norn.view(ops, { id: "dup", from: Shift, select: {} })\nexport const b = Norn.view(ops, { id: "dup", from: Other, select: {} })\n',
      baseDomain + '\nconst hidden = Norn.view(ops, { id: "dup", from: Shift, select: {} })\nexport const pub = Norn.view(ops, { id: "dup", from: Shift, select: {} })\n',
      baseDomain + '\nif (true) { var Shift = fake }\n',
      baseDomain + '\nexport const scores = Norn.view(ops, { id: "scores", from: Shift, select: {} })\nif (true) { var scores = fake }\n',
      'import { Norn } from "@norn/authoring/v2"\nimport { Shift } from "./other.ts"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      baseDomain + '\nexport const ops2 = Norn.domain({ namespace: "ops" })\n',
      baseDomain + '\nexport const Shift2 = Norn.object(ops, { name: "Shift" })\n',
      baseDomain + '\nexport const scores = Norn.view(ops, { id: "scores", from: Shift, select: {} })\nconst scores = 1\n',
      baseDomain + '\nexport const scores = Norn.view(ops, { id: "scores", from: Shift, select: {} })\nconst other = 1\nexport { other as scores }\n',
      baseDomain + '\nexport const scores = Norn.view(ops, { id: "scores", from: Shift, select: {} })\nexport { scores }\n',
      baseDomain + '\nexport const scores = Norn.view(ops, { id: "scores", from: Shift, select: {} })\nexport { scores } from "./other.ts"\n',
      baseDomain + '\nexport const scores = Norn.view(ops, { id: "scores", from: Shift, select: {} })\nexport * as scores from "./other.ts"\n',
      baseDomain + '\nexport const __proto__ = Norn.view(ops, { id: "proto", from: Shift, select: {} })\n',
      'import { Norn } from "./fake.ts"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import { Fake as Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import Norn from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import * as Norn from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import type { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import { type Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import { Norn } from "@norn/authoring/v2"\nimport { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'const Norn = fake\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'function Norn() {}\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'const { Norn } = fake\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'if (true) { var Norn = fake }\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
      'import { Norn } from "@norn/authoring/v2"\nexport const ops = Norn.domain({ namespace: "ops" })\nexport const early = Norn.view(ops, { id: "early", from: Shift, select: {} })\nexport const Shift = Norn.object(ops, { name: "Shift" })\n',
    ]

    for (const bad of badSources) {
      expect(() => viewExports(bad, "ops", "Shift")).toThrow()
    }

    expect(() =>
      viewExports(
        'export const d = Norn.domain({ namespace: "' +
          "a".repeat(64) +
          '" })\nexport const Shift = Norn.object(d, { name: "Shift" })\nexport const v = Norn.view(d, { id: "' +
          "b".repeat(64) +
          '", from: Shift })\n',
        "a".repeat(64),
        "Shift",
      ),
    ).toThrow()
  })
})

describe("widgetCall", () => {
  const imports = new Map<string, string>([
    ["balances", "purchasing.balances"],
    ["outstanding", "purchasing.outstanding"],
    ["daily", "ops.daily_score"],
    ["schedule", "ops.shift_schedule"],
    ["galleryItems", "ops.gallery_items"],
  ])

  test("parses all six view widget calls with standard TS literal property names and matches runtime builders", () => {
    const purchasingCode = readFileSync(join(studioRoot, "exact/purchasing.norn.ts"), "utf8")
    const purchasingViews = viewExports(purchasingCode, "purchasing", "Order")

    const m = widgetCall(parseExpression("UI.metrics(balances, { columns: ['total', \"received\"] })"), purchasingViews)
    expect(m).toEqual(UI.metrics(balances, { columns: ["total", "received"] }))
    expect(m).toEqual(viewWidget({ kind: "metrics", view: "purchasing.balances", columns: ["total", "received"] }))

    const mQuoted = widgetCall(parseExpression('UI.metrics(outstanding, { "columns": ["unpaid",] })'), purchasingViews)
    expect(mQuoted).toEqual(UI.metrics(outstanding, { columns: ["unpaid"] }))

    const mEscaped = widgetCall(parseExpression('UI.metrics(outstanding, { "\\u0063olumns": ["unpaid"] })'), purchasingViews)
    expect(mEscaped).toEqual(UI.metrics(outstanding, { columns: ["unpaid"] }))

    expect(widgetCall(parseExpression("UI.chart(daily, { 'label': 'day', \"value\": \"score\" })"), imports)).toEqual({
      kind: "chart",
      view: "ops.daily_score",
      label: "day",
      value: "score",
    })

    expect(widgetCall(parseExpression('UI.chart(daily, { label:"day", value:"score", kind:"waterfall" })'), imports)).toEqual({
      kind: "chart", view: "ops.daily_score", label: "day", value: "score", chartKind: "waterfall",
    })

    expect(
      widgetCall(
        parseExpression('UI.calendar(schedule, { title: "name", start: "starts_at", end: "ends_at", group: "team" })'),
        imports,
      ),
    ).toEqual({
      kind: "calendar",
      view: "ops.shift_schedule",
      title: "name",
      start: "starts_at",
      end: "ends_at",
      group: "team",
    })

    const calMin = widgetCall(parseExpression('UI.calendar(schedule, { "title": "name", \'start\': "starts_at" })'), imports)
    expect(calMin).toEqual({ kind: "calendar", view: "ops.shift_schedule", title: "name", start: "starts_at" })
    expect(Object.keys(calMin)).toEqual(["kind", "view", "title", "start"])

    expect(
      widgetCall(parseExpression('UI.roster(schedule, { title: "name", start: "starts_at", group: "team" })'), imports),
    ).toEqual({
      kind: "roster",
      view: "ops.shift_schedule",
      title: "name",
      start: "starts_at",
      group: "team",
    })

    expect(
      widgetCall(parseExpression('UI.timeline(schedule, { title: "name", start: "starts_at", end: "ends_at" })'), imports),
    ).toEqual({
      kind: "timeline",
      view: "ops.shift_schedule",
      title: "name",
      start: "starts_at",
      end: "ends_at",
    })

    expect(
      widgetCall(
        parseExpression('UI.gallery(galleryItems, { "title": "name", \'image\': "uri", "subtitle": "artist" })'),
        imports,
      ),
    ).toEqual({
      kind: "gallery",
      view: "ops.gallery_items",
      title: "name",
      image: "uri",
      subtitle: "artist",
    })

    const galMin = widgetCall(parseExpression('UI.gallery(galleryItems, { title: "name", image: "uri" })'), imports)
    expect(galMin).toEqual({ kind: "gallery", view: "ops.gallery_items", title: "name", image: "uri" })
    expect(Object.keys(galMin)).toEqual(["kind", "view", "title", "image"])

    const twelve = Array.from({ length: 12 }, (_, i) => `"col_${i}"`).join(", ")
    expect(widgetCall(parseExpression(`UI.metrics(balances, { columns: [${twelve}] })`), imports)).toEqual({
      kind: "metrics",
      view: "purchasing.balances",
      columns: Array.from({ length: 12 }, (_, i) => `col_${i}`),
    })
  })

  test("refuses non-widgets, spreads, computed keys, accessors, runtime expressions, kind/view overrides and prototype tricks", () => {
    const invalidCalls: string[] = [
      'UI.metrics("total", "received")',
      "UI.chart()",
      'UI.orders("open")',
      "UI.review()",
      "UI.workQueue(10)",
      'UI.toString(balances, { columns: ["total"] })',
      'UI.constructor(balances, { columns: ["total"] })',
      'UI.__proto__(balances, { columns: ["total"] })',
      'UI?.chart(daily, { label: "day", value: "score" })',
      'UI.chart?.(daily, { label: "day", value: "score" })',
      'UI["chart"](daily, { label: "day", value: "score" })',
      'UI.chart<any>(daily, { label: "day", value: "score" })',
      'Other.chart(daily, { label: "day", value: "score" })',
      'chart(daily, { label: "day", value: "score" })',
      '(UI.chart(daily, { label: "day", value: "score" }))',
      "UI.metrics(balances)",
      'UI.metrics(balances, { columns: ["total"] }, extra)',
      "UI.chart(...args)",
      'UI.chart(unimported, { label: "day", value: "score" })',
      'UI.chart("ops.daily_score", { label: "day", value: "score" })',
      'UI.chart(ns.daily, { label: "day", value: "score" })',
      'UI.chart(getView(), { label: "day", value: "score" })',
      'UI.chart((daily), { label: "day", value: "score" })',
      'UI.chart(daily as any, { label: "day", value: "score" })',
      'UI.chart(__proto__, { label: "day", value: "score" })',
      "UI.chart(daily, opts)",
      "UI.chart(daily, getOpts())",
      'UI.chart(daily, ({ label: "day", value: "score" }))',
      'UI.chart(daily, { label: "day", value: "score" } as const)',
      'UI.chart(daily, { ...base, label: "day", value: "score" })',
      'UI.chart(daily, { ["label"]: "day", value: "score" })',
      'UI.chart(daily, { [k]: "day", value: "score" })',
      'UI.chart(daily, { label, value: "score" })',
      'UI.chart(daily, { get label() { return "day" }, value: "score" })',
      'UI.chart(daily, { set label(v) {}, label: "day", value: "score" })',
      'UI.chart(daily, { label() { return "day" }, value: "score" })',
      'UI.chart(daily, { label: "day", "label": "other", value: "score" })',
      'UI.chart(daily, { 0: "day", label: "day", value: "score" })',
      'UI.chart(daily, { kind: "metrics", label: "day", value: "score" })',
      'UI.chart(daily, { view: "evil.view", label: "day", value: "score" })',
      'UI.chart(daily, { "kind": "chart", label: "day", value: "score" })',
      'UI.chart(daily, { "view": "ops.daily_score", label: "day", value: "score" })',
      'UI.chart(daily, { __proto__: null, label: "day", value: "score" })',
      'UI.chart(daily, { "__proto__": { a: 1 }, label: "day", value: "score" })',
      'UI.chart(daily, { "\\u005f_proto__": null, label: "day", value: "score" })',
      'UI.chart(daily, { constructor: "x", label: "day", value: "score" })',
      'UI.chart(daily, { toString: "x", label: "day", value: "score" })',
      'UI.chart(daily, { label: "day", value: "score", extra: "x" })',
      'UI.chart(daily, { label: "day" })',
      'UI.chart(daily, { label: fn(), value: "score" })',
      'UI.chart(daily, { label: "d" + "ay", value: "score" })',
      'UI.chart(daily, { label: `${x}`, value: "score" })',
      'UI.chart(daily, { label: `day`, value: "score" })',
      'UI.chart(daily, { label: ("day"), value: "score" })',
      'UI.chart(daily, { label: "day" as const, value: "score" })',
      'UI.calendar(schedule, { title: "name", start: "starts_at", end: undefined })',
      'UI.calendar(schedule, { title: "name", start: "starts_at", group: null })',
      'UI.calendar(schedule, { title: "name", start: "starts_at", subtitle: "x" })',
      'UI.gallery(galleryItems, { title: "name", image: "uri", end: "ends_at" })',
      'UI.metrics(balances, { columns: "total" })',
      "UI.metrics(balances, { columns: [] })",
      'UI.metrics(balances, { columns: ["total", "total"] })',
      'UI.metrics(balances, { columns: ["total", , "received"] })',
      'UI.metrics(balances, { columns: [...cols] })',
      "UI.metrics(balances, { columns: [col] })",
      'UI.metrics(balances, { columns: ["total", fn()] })',
      'UI.metrics(balances, { columns: ["1bad"] })',
      'UI.metrics(balances, { columns: ["__proto__"] })',
      'UI.metrics(balances, { columns: [' + Array.from({ length: 13 }, (_, i) => `"c_${i}"`).join(", ") + "] })",
    ]

    for (const expr of invalidCalls) {
      expect(() => widgetCall(parseExpression(expr), imports)).toThrow()
    }

    const poisonedImports = new Map<string, string>([
      ["__proto__", "ops.daily_score"],
      ["badId", "unqualified"],
      ["protoId", "ops.__proto__"],
    ])
    expect(() => widgetCall(parseExpression('UI.chart(__proto__, { label: "day", value: "score" })'), poisonedImports)).toThrow()
    expect(() => widgetCall(parseExpression('UI.chart(badId, { label: "day", value: "score" })'), poisonedImports)).toThrow()
    expect(() => widgetCall(parseExpression('UI.chart(protoId, { label: "day", value: "score" })'), poisonedImports)).toThrow()
  })
})
