import { expect, test } from "bun:test"
import assert from "node:assert/strict"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import * as Schema from "effect/Schema"
import { Agg, Norn, T } from "@norn/authoring/v2"
import { Order, balances, outstanding } from "../exact/purchasing.norn.ts"
import { UI, chart, columns, note, orders, present, review, row, screen } from "../exact/screens.ts"
import { ViewWidgetSchema, viewWidget, type ViewWidget } from "../exact/view-widgets.ts"

const studio = resolve(import.meta.dir, "..")
const tscBin = join(studio, "node_modules/typescript/bin/tsc")

const ops = Norn.domain({
  namespace: "ops",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "ops.read",
})

const Shift = Norn.object(ops, {
  name: "Shift",
  implements: ["source.Synced"],
  properties: {
    name: T.text({ maxBytes: 80 }),
    starts_at: T.instant(),
    ends_at: T.instant(),
    team: T.text({ maxBytes: 40 }),
    day: T.date(),
    score: T.int({ lo: 0, hi: 100 }),
    uri: T.text({ maxBytes: 256 }),
    artist: T.text({ maxBytes: 80 }),
  },
})

const DailyScore = Norn.view(ops, {
  id: "daily_score",
  from: Shift,
  groupBy: ["day"],
  select: {
    day: row => row.day,
    score: Agg.sum("score"),
  },
})

const ShiftSchedule = Norn.view(ops, {
  id: "shift_schedule",
  from: Shift,
  select: {
    name: row => row.name,
    starts_at: row => row.starts_at,
    ends_at: row => row.ends_at,
    team: row => row.team,
  },
})

const GalleryItems = Norn.view(ops, {
  id: "gallery_items",
  from: Shift,
  select: {
    name: row => row.name,
    uri: row => row.uri,
    artist: row => row.artist,
  },
})

test("typed UI view widgets project exact JSON and compose with Norn.page", () => {
  const m = UI.metrics(balances, { columns: ["total", "received"] })
  const mOne = UI.metrics(outstanding, { columns: ["unpaid"] })
  const c = UI.chart(DailyScore, { label: "day", value: "score" })
  const calFull = UI.calendar(ShiftSchedule, { title: "name", start: "starts_at", end: "ends_at", group: "team" })
  const calMin = UI.calendar(ShiftSchedule, { title: "name", start: "starts_at" })
  const rosFull = UI.roster(ShiftSchedule, { title: "name", start: "starts_at", end: "ends_at", group: "team" })
  const rosGroup = UI.roster(ShiftSchedule, { title: "name", start: "starts_at", group: "team" })
  const tlFull = UI.timeline(ShiftSchedule, { title: "name", start: "starts_at", end: "ends_at", group: "team" })
  const tlEnd = UI.timeline(ShiftSchedule, { title: "name", start: "starts_at", end: "ends_at" })
  const galFull = UI.gallery(GalleryItems, { title: "name", image: "uri", subtitle: "artist" })
  const galMin = UI.gallery(GalleryItems, { title: "name", image: "uri" })

  expect(m).toEqual({ kind: "metrics", view: "purchasing.balances", columns: ["total", "received"] })
  expect(mOne).toEqual({ kind: "metrics", view: "purchasing.outstanding", columns: ["unpaid"] })
  expect(c).toEqual({ kind: "chart", view: "ops.daily_score", label: "day", value: "score" })
  for (const kind of ["line","waterfall","bar"] as const) {
    expect(UI.chart(DailyScore,{label:"day",value:"score",kind})).toEqual({...c,chartKind:kind})
  }
  expect(() => viewWidget({...c,chartKind:"pie"})).toThrow()
  expect(calFull).toEqual({ kind: "calendar", view: "ops.shift_schedule", title: "name", start: "starts_at", end: "ends_at", group: "team" })
  expect(calMin).toEqual({ kind: "calendar", view: "ops.shift_schedule", title: "name", start: "starts_at" })
  expect(Object.keys(calMin)).toEqual(["kind", "view", "title", "start"])
  expect(rosFull).toEqual({ kind: "roster", view: "ops.shift_schedule", title: "name", start: "starts_at", end: "ends_at", group: "team" })
  expect(rosGroup).toEqual({ kind: "roster", view: "ops.shift_schedule", title: "name", start: "starts_at", group: "team" })
  expect(Object.keys(rosGroup)).toEqual(["kind", "view", "title", "start", "group"])
  expect(tlFull).toEqual({ kind: "timeline", view: "ops.shift_schedule", title: "name", start: "starts_at", end: "ends_at", group: "team" })
  expect(tlEnd).toEqual({ kind: "timeline", view: "ops.shift_schedule", title: "name", start: "starts_at", end: "ends_at" })
  expect(Object.keys(tlEnd)).toEqual(["kind", "view", "title", "start", "end"])
  expect(galFull).toEqual({ kind: "gallery", view: "ops.gallery_items", title: "name", image: "uri", subtitle: "artist" })
  expect(galMin).toEqual({ kind: "gallery", view: "ops.gallery_items", title: "name", image: "uri" })
  expect(Object.keys(galMin)).toEqual(["kind", "view", "title", "image"])

  const all: readonly ViewWidget[] = [m, mOne, c, calFull, calMin, rosFull, rosGroup, tlFull, tlEnd, galFull, galMin]
  for (const widget of all) {
    const json: unknown = JSON.parse(JSON.stringify(widget))
    expect(viewWidget(json)).toEqual(widget)
  }

  const page = Norn.page({
    id: "operations",
    title: "Operations",
    source: Order,
    accent: "indigo",
    view: [m, c, calFull, calMin, rosFull, tlEnd, galFull, galMin],
  })
  expect(page.source).toBe("purchasing.Order")
  expect(page.view).toHaveLength(8)

  const mixed = Norn.page({
    id: "mixed",
    title: "Mixed",
    source: Order,
    accent: "norn",
    view: [UI.metrics("received", "due"), UI.chart(), UI.orders("open"), UI.review(), mOne, galMin],
  })
  expect(mixed.view[0]).toEqual({ kind: "row", keys: ["received", "due"] })
  expect(mixed.view[1]).toEqual({ kind: "chart" })
})

test("legacy row aliases, zero-param chart and closed screen parser remain intact", () => {
  expect(UI.metrics("received", "due", "unpaid")).toEqual({ kind: "row", keys: ["received", "due", "unpaid"] })
  expect(row("total", "due")).toEqual({ kind: "row", keys: ["total", "due"] })
  expect(UI.chart()).toEqual({ kind: "chart" })
  expect(chart()).toEqual({ kind: "chart" })

  const legacy = screen("overview", "Overview", "norn", row("due", "unpaid"), chart(), orders("open"), review(), columns(note("A"), note("B")))
  expect(present([{ ...legacy, revision: 1 }])[0]?.title).toBe("Overview")

  const widgets = [
    UI.metrics(balances, { columns: ["total"] }),
    UI.chart(DailyScore, { label: "day", value: "score" }),
    UI.calendar(ShiftSchedule, { title: "name", start: "starts_at" }),
    UI.roster(ShiftSchedule, { title: "name", start: "starts_at" }),
    UI.timeline(ShiftSchedule, { title: "name", start: "starts_at" }),
    UI.gallery(GalleryItems, { title: "name", image: "uri" }),
  ]
  for (const widget of widgets) {
    expect(() => screen("bad", "Bad", "norn", widget as never)).toThrow()
    expect(() => present([{ id: "bad", title: "Bad", accent: "norn", blocks: [widget], revision: 1 }])).toThrow()
  }
})

test("ViewWidgetSchema and viewWidget enforce strict structure, identifiers, lengths, columns and optional keys", () => {
  expect(Schema.isSchema(ViewWidgetSchema)).toBe(true)
  expect(ViewWidgetSchema.members).toHaveLength(6)
  const decodeDirect = Schema.decodeUnknownSync(ViewWidgetSchema, { onExcessProperty: "error" })
  const cols = ["total", "received"]
  const input = { kind: "metrics", view: "purchasing.balances", columns: cols }
  const decoded = viewWidget(input)
  expect(decoded).toEqual(input)
  expect(decodeDirect(input)).toEqual(input)
  cols.push("mutated")
  expect(decoded).toEqual({ kind: "metrics", view: "purchasing.balances", columns: ["total", "received"] })

  const maxSegment = "a".repeat(64)
  const maxView = "a".repeat(63) + "." + "b".repeat(64)
  expect(maxView.length).toBe(128)
  expect(viewWidget({ kind: "metrics", view: maxView, columns: [maxSegment] }).view).toBe(maxView)
  const twelve = Array.from({ length: 12 }, (_, i) => "col_" + i)
  expect(viewWidget({ kind: "metrics", view: "ns.v", columns: twelve })).toEqual({ kind: "metrics", view: "ns.v", columns: twelve })

  const nullProto = Object.assign(Object.create(null), { kind: "chart", view: "a.b", label: "day", value: "score" })
  expect(viewWidget(nullProto)).toEqual({ kind: "chart", view: "a.b", label: "day", value: "score" })
  const embedded = Schema.Struct({ widgets: Schema.Array(ViewWidgetSchema) })
  const decodeEmbedded = Schema.decodeUnknownSync(embedded, { onExcessProperty: "error" })
  expect(decodeEmbedded({ widgets: [input] })).toEqual({ widgets: [input] })
  expect(() => decodeEmbedded({ widgets: [{ kind: "chart", view: "a.b", label: "day", value: "score", extra: 1 }] })).toThrow()

  const getterCalls: string[] = []
  const getterObj = Object.defineProperty({ kind: "chart", view: "a.b", label: "day" }, "value", {
    enumerable: true,
    get() { getterCalls.push("value"); return "score" },
  })
  const getterColumns = ["total"]
  Object.defineProperty(getterColumns, 0, {
    enumerable: true,
    get() { getterCalls.push("col0"); return "total" },
  })
  const sparse: string[] = []
  sparse[1] = "total"
  const extraArray = Object.assign(["total"], { extra: true })
  const hiddenProp = { kind: "chart", view: "a.b", label: "day", value: "score" }
  Object.defineProperty(hiddenProp, "hidden", { value: 1, enumerable: false })
  const symbolProp = { kind: "chart", view: "a.b", label: "day", value: "score", [Symbol("s")]: 1 }
  const customProto = Object.assign(Object.create({ inherited: true }), { kind: "chart", view: "a.b", label: "day", value: "score" })
  const protoKey: unknown = JSON.parse('{"kind":"chart","view":"a.b","label":"day","value":"score","__proto__":{"x":1}}')

  const schemaInvalid: unknown[] = [
    null, undefined, "metrics", 42, [], {},
    protoKey,
    { kind: "chart" },
    { kind: "row", keys: ["total"] },
    { kind: "table", view: "a.b" },
    { kind: "metrics", view: "unqualified", columns: ["total"] },
    { kind: "metrics", view: "a.b.c", columns: ["total"] },
    { kind: "metrics", view: ".b", columns: ["total"] },
    { kind: "metrics", view: "a.", columns: ["total"] },
    { kind: "metrics", view: "a..b", columns: ["total"] },
    { kind: "metrics", view: "1a.b", columns: ["total"] },
    { kind: "metrics", view: "a.1b", columns: ["total"] },
    { kind: "metrics", view: "_a.b", columns: ["total"] },
    { kind: "metrics", view: "a.__proto__", columns: ["total"] },
    { kind: "metrics", view: "../a.b", columns: ["total"] },
    { kind: "metrics", view: "a.b\n", columns: ["total"] },
    { kind: "metrics", view: "a".repeat(65) + ".b", columns: ["total"] },
    { kind: "metrics", view: "a".repeat(64) + "." + "b".repeat(64), columns: ["total"] },
    { kind: "metrics", view: "a.b", columns: ["a".repeat(65)] },
    { kind: "metrics", view: "a.b", columns: [] },
    { kind: "metrics", view: "a.b", columns: ["total", "total"] },
    { kind: "metrics", view: "a.b", columns: Array.from({ length: 13 }, (_, i) => "col_" + i) },
    { kind: "metrics", view: "a.b", columns: [""] },
    { kind: "metrics", view: "a.b", columns: ["1bad"] },
    { kind: "metrics", view: "a.b", columns: ["_bad"] },
    { kind: "metrics", view: "a.b", columns: ["__proto__"] },
    { kind: "metrics", view: "a.b", columns: ["a.b"] },
    { kind: "metrics", view: "a.b", columns: ["a b"] },
    { kind: "metrics", view: "a.b", columns: "total" },
    { kind: "metrics", view: "a.b", columns: ["total"], extra: true },
    { kind: "metrics", view: "a.b", columns: ["total"], label: "day" },
    { kind: "chart", view: "a.b", label: "day" },
    { kind: "chart", view: "a.b", label: "day", value: "score", extra: 1 },
    { kind: "chart", view: "a.b", label: "day", value: "score", columns: ["day"] },
    { kind: "chart", view: "a.b", label: 1, value: "score" },
    { kind: "calendar", view: "a.b", title: "name" },
    { kind: "calendar", view: "a.b", title: "name", start: "starts_at", end: undefined },
    { kind: "calendar", view: "a.b", title: "name", start: "starts_at", group: undefined },
    { kind: "calendar", view: "a.b", title: "name", start: "starts_at", end: "" },
    { kind: "calendar", view: "a.b", title: "name", start: "starts_at", group: null },
    { kind: "calendar", view: "a.b", title: "name", start: "starts_at", subtitle: "x" },
    { kind: "roster", view: "a.b", title: "name", start: "starts_at", extra: "x" },
    { kind: "timeline", view: "a.b", title: "name", start: "starts_at", image: "uri" },
    { kind: "gallery", view: "a.b", title: "name" },
    { kind: "gallery", view: "a.b", title: "name", image: "uri", subtitle: undefined },
    { kind: "gallery", view: "a.b", title: "name", image: "uri", subtitle: 12 },
    { kind: "gallery", view: "a.b", title: "name", image: "uri", end: "ends_at" },
  ]

  for (const candidate of schemaInvalid) {
    expect(() => decodeDirect(candidate)).toThrow()
    expect(() => viewWidget(candidate)).toThrow()
  }

  for (const candidate of [
    getterObj,
    { kind: "metrics", view: "a.b", columns: getterColumns },
    { kind: "metrics", view: "a.b", columns: sparse },
    { kind: "metrics", view: "a.b", columns: extraArray },
    hiddenProp, symbolProp, customProto,
  ]) {
    expect(() => viewWidget(candidate)).toThrow()
  }
  expect(getterCalls).toEqual([])
})

test("UI builders reject missing columns, forged views and ambiguous runtime calls", () => {
  const accessed: string[] = []
  const forgedView = Object.defineProperty({ kind: "view", viewId: "ops.fake" }, "select", {
    enumerable: true,
    get() { accessed.push("select"); return { total: Agg.count() } },
  })
  expect(() => UI.metrics(forgedView as never, { columns: ["total"] } as never)).toThrow()
  expect(accessed).toEqual([])

  expect(() => UI.metrics(balances, { columns: ["missing"] } as never)).toThrow("Unknown view column")
  expect(() => UI.metrics(balances, { columns: [] } as never)).toThrow()
  expect(() => UI.metrics(balances, { columns: ["total", "total"] } as never)).toThrow()
  expect(() => UI.metrics(balances, { columns: ["total"], extra: true } as never)).toThrow()
  expect(() => (UI.metrics as (...a: unknown[]) => unknown)()).toThrow()
  expect(() => (UI.metrics as (...a: unknown[]) => unknown)(balances)).toThrow()
  expect(() => (UI.metrics as (...a: unknown[]) => unknown)(balances, { columns: ["total"] }, "extra")).toThrow()
  expect(() => (UI.metrics as (...a: unknown[]) => unknown)("total", { columns: ["total"] })).toThrow()
  expect(() => (UI.chart as (...a: unknown[]) => unknown)(DailyScore)).toThrow()
  expect(() => (UI.chart as (...a: unknown[]) => unknown)(DailyScore, { label: "day", value: "score" }, "extra")).toThrow()
  expect(() => UI.chart(DailyScore, { label: "day", value: "missing" } as never)).toThrow("Unknown view column")
  expect(() => UI.calendar(ShiftSchedule, { title: "name", start: "starts_at", end: undefined } as never)).toThrow()
  expect(() => UI.calendar(ShiftSchedule, { title: "name", start: "starts_at", end: "missing" } as never)).toThrow("Unknown view column")
  expect(() => UI.gallery(GalleryItems, { title: "name", image: "uri", subtitle: "missing" } as never)).toThrow("Unknown view column")
  expect(() => UI.gallery(GalleryItems, { title: "name", image: "uri", subtitle: undefined } as never)).toThrow()
  expect(() => UI.gallery({ kind: "object", viewId: "ops.x", select: { name: 1, uri: 1 } } as never, { title: "name", image: "uri" } as never)).toThrow()
})

function runTsc(cwd: string, args: string[]) {
  return Bun.spawnSync([process.execPath, tscBin, "--pretty", "false", ...args], { cwd })
}

test("strict TypeScript infers exact literals, preserves Norn.page and rejects loose or invalid keys", () => {
  const dir = mkdtempSync(join(tmpdir(), "studio-view-widgets-"))
  try {
    const v2Path = JSON.stringify(join(studio, "node_modules/@norn/authoring/src/v2/index.ts"))
    const screensPath = JSON.stringify(join(studio, "exact/screens.ts"))
    const widgetsPath = JSON.stringify(join(studio, "exact/view-widgets.ts"))
    const boundaryPath = JSON.stringify(join(studio, "exact/studio-boundary.ts"))
    const prelude = [
      `import { Agg, Norn, T, type QualifiedId, type ViewColumn, type ViewDef } from ${v2Path}`,
      `import { UI, screen } from ${screensPath}`,
      `import { ViewWidgetSchema, viewWidget, type ViewWidget } from ${widgetsPath}`,
      `import { WorkPageSchema } from ${boundaryPath}`,
      'const ops = Norn.domain({ namespace: "ops", version: "1.0.0", scope: ["org", "environment"], access: "ops.read" })',
      'const Item = Norn.object(ops, { name: "Item", implements: ["source.Synced"], properties: { name: T.text({ maxBytes: 80 }), day: T.date(), score: T.int({ lo: 0, hi: 100 }), starts_at: T.instant(), ends_at: T.instant(), team: T.text({ maxBytes: 40 }), uri: T.text({ maxBytes: 256 }), artist: T.text({ maxBytes: 80 }) } })',
      'const Balances = Norn.view(ops, { id: "balances", from: Item, select: { total: Agg.sum("score"), count: Agg.count() } })',
      'const Daily = Norn.view(ops, { id: "daily", from: Item, groupBy: ["day"], select: { day: r => r.day, score: Agg.sum("score") } })',
      'const Schedule = Norn.view(ops, { id: "schedule", from: Item, select: { name: r => r.name, starts_at: r => r.starts_at, ends_at: r => r.ends_at, team: r => r.team } })',
      'const Photos = Norn.view(ops, { id: "photos", from: Item, select: { name: r => r.name, uri: r => r.uri, artist: r => r.artist } })',
      'const Empty = Norn.view(ops, { id: "empty", from: Item, select: {} })',
      'type Equal<A, B> = (<T>() => T extends A ? 1 : 2) extends (<T>() => T extends B ? 1 : 2) ? true : false',
      'type Check<T extends true> = T',
      'export type Imported = QualifiedId | ViewColumn<typeof Item> | ViewDef | ViewWidget | Check<Equal<true, true>>',
      'void WorkPageSchema; void ViewWidgetSchema; void viewWidget; void screen; void Empty; void Balances; void Daily; void Schedule; void Photos; void UI',
    ].join("\n")

    const validFile = join(dir, "valid.ts")
    writeFileSync(validFile, prelude + "\n" + [
      'const m = UI.metrics(Balances, { columns: ["total"] })',
      'const c = UI.chart(Daily, { label: "day", value: "score" })',
      'export const line: "line" = UI.chart(Daily, { label: "day", value: "score", kind:"line" }).chartKind',
      'const calFull = UI.calendar(Schedule, { title: "name", start: "starts_at", end: "ends_at", group: "team" })',
      'const calMin = UI.calendar(Schedule, { title: "name", start: "starts_at" })',
      'const ros = UI.roster(Schedule, { title: "name", start: "starts_at", group: "team" })',
      'const tl = UI.timeline(Schedule, { title: "name", start: "starts_at", end: "ends_at" })',
      'const galFull = UI.gallery(Photos, { title: "name", image: "uri", subtitle: "artist" })',
      'const galMin = UI.gallery(Photos, { title: "name", image: "uri" })',
      'const legacyRow = UI.metrics("received", "due")',
      'const legacyChart = UI.chart()',
      'export const page = Norn.page({ id: "ops", title: "Ops", source: Item, accent: "norn", view: [m, c, calFull, calMin, ros, tl, galFull, galMin, legacyRow, legacyChart] })',
      'export const asWidgets: readonly ViewWidget[] = [m, c, calFull, calMin, ros, tl, galFull, galMin]',
      'export type Contract = [',
      '  Check<Equal<typeof m, { readonly kind: "metrics"; readonly view: "ops.balances"; readonly columns: readonly ["total"] }>>,',
      '  Check<Equal<typeof c, { readonly kind: "chart"; readonly view: "ops.daily"; readonly label: "day"; readonly value: "score" }>>,',
      '  Check<Equal<typeof calFull, { readonly kind: "calendar"; readonly view: "ops.schedule"; readonly title: "name"; readonly start: "starts_at"; readonly end: "ends_at"; readonly group: "team" }>>,',
      '  Check<Equal<typeof calMin, { readonly kind: "calendar"; readonly view: "ops.schedule"; readonly title: "name"; readonly start: "starts_at" }>>,',
      '  Check<Equal<typeof ros, { readonly kind: "roster"; readonly view: "ops.schedule"; readonly title: "name"; readonly start: "starts_at"; readonly group: "team" }>>,',
      '  Check<Equal<typeof tl, { readonly kind: "timeline"; readonly view: "ops.schedule"; readonly title: "name"; readonly start: "starts_at"; readonly end: "ends_at" }>>,',
      '  Check<Equal<typeof galFull, { readonly kind: "gallery"; readonly view: "ops.photos"; readonly title: "name"; readonly image: "uri"; readonly subtitle: "artist" }>>,',
      '  Check<Equal<typeof galMin, { readonly kind: "gallery"; readonly view: "ops.photos"; readonly title: "name"; readonly image: "uri" }>>,',
      '  Check<Equal<Extract<ViewWidget, { kind: "metrics" }>["kind"], "metrics">>,',
      '  Check<Equal<Extract<ViewWidget, { kind: "gallery" }>["kind"], "gallery">>,',
      ']',
    ].join("\n"))
    const validConfig = join(dir, "tsconfig.valid.json")
    writeFileSync(validConfig, JSON.stringify({
      extends: join(studio, "tsconfig.authoring.json"),
      compilerOptions: { types: [], plugins: [] },
      include: [],
      files: [validFile],
    }))
    const ok = runTsc(studio, ["-p", validConfig, "--noEmit"])
    assert.equal(ok.exitCode, 0, ok.stdout.toString() + ok.stderr.toString())

    const invalidCases: readonly [string, string][] = [
      ["metrics unknown column", 'export const x = UI.metrics(Balances, { columns: ["missing"] })'],
      ["metrics empty columns", 'export const x = UI.metrics(Balances, { columns: [] })'],
      ["metrics duplicate columns", 'export const x = UI.metrics(Balances, { columns: ["total", "total"] })'],
      ["metrics wide string", 'declare const k: string; export const x = UI.metrics(Balances, { columns: [k] })'],
      ["metrics unknown type", 'declare const k: unknown; export const x = UI.metrics(Balances, { columns: [k] })'],
      ["metrics any column", 'declare const k: any; export const x = UI.metrics(Balances, { columns: [k] })'],
      ["metrics excess key", 'const opts = { columns: ["total"], extra: true } as const; export const x = UI.metrics(Balances, opts)'],
      ["chart unknown kind", 'export const x = UI.chart(Daily, { label: "day", value: "score", kind:"pie" })'],
      ["chart unknown label", 'export const x = UI.chart(Daily, { label: "missing", value: "score" })'],
      ["chart unknown value", 'export const x = UI.chart(Daily, { label: "day", value: "missing" })'],
      ["chart wide string", 'declare const k: string; export const x = UI.chart(Daily, { label: k, value: "score" })'],
      ["chart any label", 'declare const k: any; export const x = UI.chart(Daily, { label: k, value: "score" })'],
      ["chart excess key", 'const opts = { label: "day", value: "score", extra: 1 } as const; export const x = UI.chart(Daily, opts)'],
      ["chart single arg", 'export const x = UI.chart(Daily)'],
      ["calendar unknown end", 'export const x = UI.calendar(Schedule, { title: "name", start: "starts_at", end: "missing" })'],
      ["calendar any end", 'declare const k: any; export const x = UI.calendar(Schedule, { title: "name", start: "starts_at", end: k })'],
      ["calendar undefined end", 'export const x = UI.calendar(Schedule, { title: "name", start: "starts_at", end: undefined })'],
      ["calendar excess key", 'const opts = { title: "name", start: "starts_at", subtitle: "name" } as const; export const x = UI.calendar(Schedule, opts)'],
      ["roster unknown group", 'export const x = UI.roster(Schedule, { title: "name", start: "starts_at", group: "missing" })'],
      ["timeline unknown start", 'export const x = UI.timeline(Schedule, { title: "name", start: "missing" })'],
      ["gallery unknown image", 'export const x = UI.gallery(Photos, { title: "name", image: "missing" })'],
      ["gallery unknown subtitle", 'export const x = UI.gallery(Photos, { title: "name", image: "uri", subtitle: "missing" })'],
      ["gallery undefined subtitle", 'export const x = UI.gallery(Photos, { title: "name", image: "uri", subtitle: undefined })'],
      ["gallery excess key", 'const opts = { title: "name", image: "uri", group: "name" } as const; export const x = UI.gallery(Photos, opts)'],
      ["bare ViewDef rejected", 'declare const loose: ViewDef; export const x = UI.chart(loose, { label: "day", value: "score" })'],
      ["wide record select rejected", 'declare const loose: ViewDef<"ops.v", typeof Item, Record<string, ViewColumn<typeof Item>>>; export const x = UI.chart(loose, { label: "day", value: "score" })'],
      ["wide viewId rejected", 'declare const loose: ViewDef<QualifiedId, typeof Item, typeof Daily.select>; export const x = UI.chart(loose, { label: "day", value: "score" })'],
      ["any view rejected", 'declare const loose: any; export const x = UI.chart(loose, { label: "day", value: "score" })'],
      ["empty select view rejected", 'export const x = UI.metrics(Empty, { columns: ["a"] })'],
      ["fake non-view object rejected", 'export const x = UI.chart({ kind: "view", viewId: "ops.x", select: { day: 1, score: 2 } }, { label: "day", value: "score" })'],
      ["legacy metrics bad key rejected", 'export const x = UI.metrics("missing")'],
      ["legacy metrics empty rejected", 'export const x = UI.metrics()'],
      ["closed screen rejects view widget", 'export const x = screen("id", "Title", "norn", UI.metrics(Balances, { columns: ["total"] }))'],
      ["closed screen rejects view chart", 'export const x = screen("id", "Title", "norn", UI.chart(Daily, { label: "day", value: "score" }))'],
    ]

    const files = invalidCases.map(([, snippet], index) => {
      const file = join(dir, `invalid-${index}.ts`)
      writeFileSync(file, prelude + "\n" + snippet + "\n")
      return file
    })
    const invalidConfig = join(dir, "tsconfig.invalid.json")
    writeFileSync(invalidConfig, JSON.stringify({
      extends: join(studio, "tsconfig.authoring.json"),
      compilerOptions: { types: [], plugins: [], noUnusedLocals: false, noUnusedParameters: false },
      include: [],
      files,
    }))
    const res = runTsc(studio, ["-p", invalidConfig, "--noEmit"])
    const lines = (res.stdout.toString() + "\n" + res.stderr.toString()).split("\n")
    const snippetLine = prelude.split("\n").length + 1
    const pattern = /invalid-(\d+)\.ts\((\d+),\d+\): error TS\d+/
    for (const [index, [label]] of invalidCases.entries()) {
      const matches = lines.flatMap(line => {
        const found = pattern.exec(line)
        return found && Number(found[1]) === index ? [Number(found[2])] : []
      })
      assert.equal(matches.some(line => line < snippetLine), false, `unexpected prelude error for: ${label}`)
      assert.equal(matches.some(line => line >= snippetLine), true, `expected compile failure for: ${label}`)
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}, 30_000)
