import { expect, test } from "bun:test"
import { chosenPresentation, collectionOptions, collectionSwitch, fixedOptions, presentations, requirePresentation, uiLimits, type Cardinality, type Presentation } from "../exact/cardinality.ts"
import { present, screen, row, note, chart, orders, columns } from "../exact/screens.ts"

const limits = uiLimits()
const every: Presentation[] = ["metric", "chart", "pills", "cards", "picker", "grouped-list", "table", "list-detail", "board", "calendar",
  "timeline", "gallery", "map", "tree-table", "graph", "rule-table", "grid", "form", "steps", "viewer", "versions"]

test("presentation laws hold for every fixed-set cardinality through the configured boundary", () => {
  for (let size = 0; size <= 200; size++) {
    const source: Cardinality = {kind:"fixed", size}
    const small = size > 0 && size <= limits.pills
    for (const view of every) {
      const allowed = view === "picker" || (view === "pills" && small) || (view === "cards" && size > 0 && size <= limits.cards) ||
        (!small && ["grouped-list", "table"].includes(view))
      if (allowed) expect(() => requirePresentation(source, view, limits)).not.toThrow()
      else expect(() => requirePresentation(source, view, limits)).toThrow("UI cardinality")
    }
  }
  expect(() => requirePresentation({kind:"scalar"}, "metric", limits)).not.toThrow()
})

test("each shape of data allows exactly its own presentations, its default first", () => {
  const table: [Cardinality, Presentation[]][] = [
    [{kind:"scalar"}, ["metric"]],
    [{kind:"collection"}, ["list-detail", "table", "picker"]],
    [{kind:"collection",has:["status"]}, ["list-detail", "table", "board", "picker"]],
    [{kind:"collection",has:["date"]}, ["list-detail", "table", "calendar", "picker"]],
    [{kind:"collection",has:["date","period"]}, ["list-detail", "table", "calendar", "timeline", "picker"]],
    [{kind:"collection",has:["files"]}, ["list-detail", "table", "gallery", "picker"]],
    [{kind:"collection",has:["place"]}, ["list-detail", "table", "map", "picker"]],
    [{kind:"series"}, ["chart", "table"]],
    [{kind:"tree"}, ["tree-table", "graph", "list-detail", "table"]],
    [{kind:"graph"}, ["graph", "table"]],
    [{kind:"rules"}, ["rule-table"]],
    [{kind:"cross"}, ["grid", "table"]],
    [{kind:"form",staged:false}, ["form"]],
    [{kind:"form",staged:true}, ["form", "steps"]],
    [{kind:"file",many:false}, ["viewer"]],
    [{kind:"file",many:true}, ["viewer", "gallery"]],
    [{kind:"history"}, ["versions", "table"]],
  ]
  for (const [source, allowed] of table) {
    expect([...presentations(source, limits)]).toEqual(allowed)
    for (const view of every) {
      if (allowed.includes(view)) expect(() => requirePresentation(source, view, limits)).not.toThrow()
      else expect(() => requirePresentation(source, view, limits)).toThrow("UI cardinality")
      expect(chosenPresentation(source, view, limits)).toBe(allowed.includes(view) ? view : allowed[0]!)
    }
    expect(chosenPresentation(source, undefined, limits)).toBe(allowed[0]!)
  }
})

test("the view switch offers only views the data supports and a part exists for, list and detail first", () => {
  const ids = (source: Cardinality, built?: Presentation[]) => collectionSwitch(source, limits, view => view, built)
  const all: Presentation[] = ["list-detail", "table", "board", "calendar", "timeline", "gallery", "map"]
  expect(ids({kind:"collection",has:["status","date","period","files","place"]})).toEqual({items:["list-detail","table","board"],pills:true})
  expect(ids({kind:"collection",has:["status"]}, all)).toEqual({items:["list-detail","table","board"],pills:true})
  expect(ids({kind:"collection",has:["status","date","period","files","place"]}, all)).toEqual({items:all,pills:false})
  expect(ids({kind:"tree"})).toEqual({items:["list-detail","table"],pills:true})
  expect(ids({kind:"scalar"})).toEqual({items:[],pills:false})
})

test("cardinality checks reject forged metadata and out-of-range limit values", () => {
  for (const source of [
    null, {}, {kind:"fixed"}, {kind:"fixed",size:-1}, {kind:"fixed",size:1.5},
    {kind:"fixed",size:Number.MAX_SAFE_INTEGER+1}, {kind:"fixed",size:2,source:"rows"},
    {kind:"collection",size:2}, {kind:"scalar",hidden:true}, {kind:"tree",size:2}, {kind:"form"}, {kind:"form",staged:"yes"}, {kind:"file"},
    {kind:"collection",has:["rows"]}, {kind:"collection",has:["date","date"]}, {kind:"collection",has:"date"}, {kind:"toString"}, {kind:"unknown"},
  ] as unknown as Cardinality[])
    expect(() => requirePresentation(source, "table", limits)).toThrow("Invalid declared cardinality")
  expect(() => requirePresentation({kind:"collection", [Symbol("hidden")]:true} as never, "table", limits))
    .toThrow("Invalid declared cardinality")
  const cases = [
    {NORN_UI_MAX_PILLS:"0"}, {NORN_UI_MAX_PILLS:"7"}, {NORN_UI_MAX_PILLS:"1e2"},
    {NORN_UI_MAX_KPI_CARDS:"-1"}, {NORN_UI_PREVIEW_ROWS:"25"}, {NORN_UI_GRAPH_NODES:"201"},
  ]
  for (const env of cases) expect(() => uiLimits(env)).toThrow()
  expect(() => uiLimits({NORN_UI_MAX_PILLS:2} as never)).toThrow("NORN_UI_MAX_PILLS")
  expect(() => requirePresentation({kind:"collection"}, "table", { ...limits, [Symbol("hidden")]:true } as never))
    .toThrow("Invalid UI limits")
  for (const bad of [
    {pills:0,cards:4,preview:6,graph:60}, {pills:7,cards:4,preview:6,graph:60},
    {pills:4,cards:4,preview:6,graph:60, source:"caller"},
    {pills:4,cards:NaN,preview:6,graph:60}, {pills:4,cards:4,preview:25,graph:60},
    {pills:4,cards:4,preview:6,graph:201},
  ]) expect(() => requirePresentation({kind:"collection"}, "table", bad as never)).toThrow("Invalid UI")
})

test("only fixed small sets can become pills and collections retain collection presentation", () => {
  for (let size=0; size<=200; size++) {
    const items = Array.from({length:size}, (_,i) => i)
    const result = collectionOptions(items, limits)
    expect(result.items).toEqual(items)
    expect(result.pills).toBe(false)
  }
  expect(fixedOptions(limits, "a").pills).toBe(true)
  expect(fixedOptions(limits, "a", "b", "c", "d").pills).toBe(true)
  expect(fixedOptions(limits, "a", "b", "c", "d", "e").pills).toBe(false)
})

test("screen constructors and persisted screens reject unknown structure and duplicate resources", () => {
  expect(() => screen("Bad ID", "bad", "norn", note("text"))).toThrow("Invalid screen id")
  expect(() => screen("home", "\u202eInjected", "norn", note("text"))).toThrow("Invalid text")
  expect(() => screen("home", "Home", "norn", {kind:"note",text:"x",extra:true} as never)).toThrow("Invalid screen structure")
  let accessed = false
  const get = () => { accessed = true; return "note" }
  const forged = Object.defineProperty({text:"hello"},"kind",{get})
  expect(() => screen("home","Home","norn",forged as never)).toThrow()
  expect(() => requirePresentation(forged as never,"metric")).toThrow()
  expect(() => present(Object.defineProperty([{}],"0",{get}))).toThrow()
  expect(accessed).toBe(false)
  const getterBlock = Object.defineProperty({kind:"note"}, "text", { enumerable:true, get:() => "hello" })
  expect(() => screen("home", "Home", "norn", getterBlock as never)).toThrow("Invalid screen structure")
  expect(() => columns({kind:"orders",filter:"open",source:"injected"} as never, chart())).toThrow("UI cardinality")
  expect(() => screen("home", "Home", "norn", row("due"), row("due"))).toThrow("Duplicate metric")
  expect(() => screen("home", "Home", "norn", columns(note("A"), note("B")), note("C"))).not.toThrow()
  const good = {...screen("home", "Home", "norn", note("Welcome")), revision:1}
  expect(present([good])[0]?.title).toBe("Home")
  for (const bad of [
    {...good, unexpected:true}, {...good, revision:0}, {...good, blocks:[{kind:"note",text:"ok",source:"forged"}]},
    {...good, blocks:[{kind:"orders",filter:"all",size:3}]},
  ]) expect(() => present([bad])).toThrow()
  expect(() => present([good,good])).toThrow("duplicate screen")
  expect(() => present([good], {pills:4,cards:99,preview:6,graph:60} as never)).toThrow("Invalid UI")
})
