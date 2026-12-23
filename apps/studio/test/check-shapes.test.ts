import { expect, test } from "bun:test"
import { join } from "node:path"
import { readFileSync } from "node:fs"
import { handMadeOptions, ownShapes, readContracts, shapeErrors, type ShapeBudget, type ShapeList } from "../scripts/check-shapes.ts"

const none: ShapeList = { choice: [], table: [], graph: [], file: [], history: [], card: [], form: [] }
const parts: ShapeList = { choice: ["Switch"], table: ["Grid"], graph: ["Graph"], file: ["FileViewer"], history: ["HistoryTimeline"], card: ["BoardCard"], form: ["WorkField"] }
const budget = (existing: Partial<ShapeList> = {}, until = "2027-01-31", owner = "charts"): ShapeBudget => ({ parts, existing: Object.fromEntries(
  Object.entries({ ...none, ...existing }).map(([family, names]) => [family, Object.fromEntries(names.map(name => [name, { owner, until }]))])) as ShapeBudget["existing"] })
const component = (name: string, ...body: string[]) => ["component " + name, "  view", ...body.map(line => "    " + line)].join("\n")
const drawn = (name: string, ...body: string[]) => ownShapes({ "a.contract": component(name, ...body) }, parts).map(item => item.family)

test("a screen that draws its own table, choice, graph or player is found, and the shared part is not", () => {
  expect(drawn("Orders", "column role=\"table\"")).toEqual(["table"])
  expect(drawn("OrderTable", "text \"x\"")).toEqual(["table"])
  expect(drawn("RuleTable", "Grid(rows=rows)")).toEqual([])
  expect(drawn("RuleTable", "Grid(rows=rows)", "row role=\"grid\"")).toEqual(["table"])
  expect(drawn("Orders", "row role=\"tablist\"")).toEqual(["choice"])
  expect(drawn("Orders", "row class=PillTrack")).toEqual(["choice"])
  expect(drawn("Orders", "svg width=10")).toEqual(["graph"])
  expect(drawn("Orders", "video source=url")).toEqual(["file"])
  expect(drawn("OrderHistory", "text \"x\"")).toEqual(["history"])
  expect(drawn("Grid", "column role=\"table\"")).toEqual([])
  expect(drawn("Orders", "Grid(rows=rows)", "Switch(options=options)")).toEqual([])
})

test("the list of old screens can only shrink and must match what is there", () => {
  const found = ownShapes({ "a.contract": component("Orders", "column role=\"table\"") }, parts)
  expect(shapeErrors(found, budget())).toEqual(["a.contract:3: Orders draws its own table; use Grid"])
  expect(shapeErrors(found, budget({ table: ["Orders"] }))).toEqual([])
  expect(shapeErrors(found, budget({ table: ["Orders"] }), budget())).toEqual(["table: Orders was added to the list of old screens"])
  expect(shapeErrors([], budget({ table: ["Orders"] }))).toEqual(["Orders no longer draws its own table; remove it from ui-shapes.json"])
  expect(shapeErrors([], { ...budget(), parts: { ...parts, table: ["Grid", "Sheet"] } }, budget())).toEqual(["table: a second part was added; extend the existing one"])
})

test("a choice list made by hand is refused", () => {
  expect(handMadeOptions({ "a.ts": "const x = { items, pills: true }", "b.contract": "  OptionControl(options=Options(items=rows, pills=true))" }))
    .toEqual(["a.ts:1", "b.contract:1"])
  expect(handMadeOptions({ "a.ts": "const x = fixedOptions(limits, \"a\", \"b\")" })).toEqual([])
})

test("the recorded list matches the app", () => {
  const root = join(import.meta.dir, "..")
  const recorded = JSON.parse(readFileSync(join(root, "ui-shapes.json"), "utf8")) as ShapeBudget
  expect(shapeErrors(ownShapes(readContracts(root), recorded.parts), recorded)).toEqual([])
})
