import { expect, test } from "bun:test"
import { custom, override, type Declaration } from "../scripts/overrides.ts"
import { compiledScreens, compiledStyles, declarationLines, hardCoded, match, pageDepartures, themeTokens, unmounted, valueAt, type CompiledMap } from "../scripts/departures.ts"

const tokens = themeTokens("    radius.row: length = 7px\n    radius.card: length = 10px\n    type.row = 400 0.8125rem/1.45 Geist, sans-serif\n")
const page = (accent: string, view: string) => `import { UI } from "./screens.ts"\nexport default Norn.page({\n  id: "orders",\n  title: "Orders",\n  source: Order,\n  accent: ${accent},\n  view: ${view},\n})\n`
const contract = ["component Panel", "  view", "    column border-radius=9 color=\"ink.primary\"", "component App", "  view", "    Panel()", "    Chart()"].join("\n")
const spot = (line: number, col: number) => ({ file: "a.contract", line, col, end_col: col + 5 })
const node = (component: string, at: ReturnType<typeof spot>, chain: CompiledMap["nodes"][number]["chain"], bindings: CompiledMap["nodes"][number]["bindings"] = []) => ({ ...at, component, chain, bindings })
const map: CompiledMap = { sources: [], nodes: [
  node("Panel", spot(3, 5), [{ ...spot(6, 5), component: "App" }], [
    { origin: "own", attr: "border-radius", at: spot(3, 12) }, { origin: "own", attr: "border-radius", at: spot(3, 12) }, { origin: "own", attr: "color", at: spot(3, 28) }, { origin: "tag" }]),
  node("App", spot(6, 5), []),
] }

test("a value read from the compiled position is hard-coded only when it bypasses a token", () => {
  expect(valueAt(contract.split("\n")[2]!, 12)).toBe("9")
  expect(valueAt("  text x border-radius=(on ? 7 : 0) gap=2", 10)).toBe("(on ? 7 : 0)")
  for (const [attr, value] of [["border-radius", "9"], ["border-radius", "(on ? 7 : 0)"], ["border-radius", "\"4px 4px 0 0\""], ["font-size", "14"],
    ["font-weight", "(on == 1 ? 500 : 400)"], ["color", "\"#fff\""], ["box-shadow", "\"0 1px 2px black\""]] as const) expect([value, hardCoded(attr, value)]).toEqual([value, true])
  for (const [attr, value] of [["border-radius", "0"], ["border-radius", "\"radius.card\""], ["border-radius", "(n == 1 ? \"radius.row\" : 0)"], ["color", "(n == 2 ? \"ink.a\" : \"ink.b\")"],
    ["width", "12"], ["box-shadow", "\"none\""]] as const) expect([value, hardCoded(attr, value)]).toEqual([value, false])
})

test("one undeclared departure in each kind of place is found, and declaring them lists exactly those", () => {
  const styles = compiledStyles(map, () => contract, tokens), screens = compiledScreens(map)
  const bare = pageDepartures("p.screen.ts", page("\"emerald\"", "[UI.calendar(days, { start: \"day\" }), UI.metrics(\"due\")]"), "shop")
  const work = pageDepartures("w.screen.ts", page("\"norn\"", "[UI.workQueue(12)]"), "shop")
  const open = [...bare.found, ...work.found, ...match([...screens, ...styles], []).all]
  expect(open.map(item => [item.place, item.option, item.default, item.value, item.at, item.declared])).toEqual([
    ["page", "accent", "norn", "emerald", "p.screen.ts:6", ""],
    ["block", "shape", "table", "calendar", "p.screen.ts:7", ""],
    ["screen", "screen", "generated", "hand-written", "w.screen.ts:7", ""],
    ["screen", "screen", "generated", "hand-written", "exact/a.contract:6", ""],
    ["style", "border-radius", "radius.card (10)", "9", "exact/a.contract:3", ""],
  ])
  const why = "The till shows days, not rows"
  const told = pageDepartures("p.screen.ts", page(`UI.override("emerald", "${why}")`, `[UI.override(UI.calendar(days, { start: "day" }), "${why}"), UI.metrics("due")]`), "shop")
  const toldWork = pageDepartures("w.screen.ts", page("\"norn\"", `UI.custom([UI.workQueue(12)], "${why}")`), "shop")
  const code = `const declared = [\n  custom({ screen: "Panel", reason: "${why}" }),\n  override({ screen: "a.contract", part: "Panel", option: "border-radius", value: "9", reason: "${why}" }),\n]`
  const list = declarationLines(code, "scripts/overrides.ts", [custom({ screen: "Panel", reason: why }),
    override({ screen: "a.contract", part: "Panel", option: "border-radius", value: "9", reason: why })])
  const closed = match([...screens, ...styles], list)
  expect(closed.stale).toEqual([])
  expect([...told.found, ...toldWork.found, ...closed.all].map(item => [item.at, item.reason, item.declared])).toEqual([
    ["p.screen.ts:6", why, "p.screen.ts:6"], ["p.screen.ts:7", why, "p.screen.ts:7"], ["w.screen.ts:7", why, "w.screen.ts:7"],
    ["exact/a.contract:6", why, "scripts/overrides.ts:2"], ["exact/a.contract:3", why, "scripts/overrides.ts:3"]])
})

test("a declaration with nothing behind it, or with the wrong kind, does not pass", () => {
  const why = "Kept for a reason that ended"
  const stale: (Declaration & { at: string })[] = [{ ...override({ screen: "a.contract", part: "Panel", option: "border-radius", value: "8", reason: why }), at: "x:1" }]
  expect(match(compiledStyles(map, () => contract, tokens), stale)).toMatchObject({ all: [{ declared: "" }], stale: ["x:1: a.contract no longer departs from the default"] })
  expect(pageDepartures("p.screen.ts", page(`UI.override("norn", "${why}")`, "[UI.metrics(\"due\")]"), "shop").needless).toHaveLength(1)
  expect(pageDepartures("p.screen.ts", page("\"norn\"", `UI.override([UI.workQueue(12)], "${why}")`), "shop").found[0]!.declared).toBe("")
  expect(() => custom({ screen: "Panel", reason: "because" })).toThrow("Say why")
  expect(() => custom({ screen: "WorkSpace", reason: why })).toThrow("shared screen")
})

test("a component the compiled app never shows is reported, because its values would be missed", () => {
  expect(unmounted(map, { "a.contract": contract + "\ncomponent Lost\n  view\n    row gap=0" })).toEqual(["exact/a.contract:8: Lost"])
})
