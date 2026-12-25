import { afterAll, describe, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"
import { nativeSurfaceIds, nativeSurfaces, type NativeSurfaceId } from "../exact/studio-native-surfaces.ts"
import { admitSurfaces, checkNativePlan, checkNativeSources, readStudioSources, type StudioSources } from "../scripts/studio-native-gate.ts"
import { encodePlan, planStrings } from "../scripts/studio-ui-plan.ts"
import { checkStudioPackage, checkStudioSources, mergeWaivers, studioTokenRules, takeWaivers } from "../scripts/studio-ui-gates.ts"
import { colorKeys, namedColors } from "../scripts/studio-ui-colors.ts"
import { admitTokens, checkAuthored, checkPackaged, parseForma } from "../scripts/studio-ui-tokens.ts"

const app = resolve(import.meta.dir, "..")
const roots: string[] = []
afterAll(() => { for (const root of roots) rmSync(root, { recursive: true, force: true }) })
function folder(files: Record<string, string | Buffer>) {
  const root = mkdtempSync(join(tmpdir(), "studio-ui-gates-"))
  roots.push(root)
  for (const [name, content] of Object.entries(files)) {
    mkdirSync(dirname(join(root, name)), { recursive: true })
    writeFileSync(join(root, name), content)
  }
  return root
}
const view = (line: string, component = "SpaceRail") => `component ${component}\n  view\n    row class=RailAction\n      ${line}\n`
const clean = {
  "exact/app.contract": view("image glyph(\"ontology\") color=\"ink.muted\" box-shadow=\"shadow.control\" border-radius=\"radius.pill\"")
    + view("image \"assets/norn.png\" width=15 height=15"),
  "exact/overlay.css": ".rail { color: var(--x-ink-primary); font: var(--x-type-row-weight) var(--x-type-row-size)/var(--x-type-row-leading) var(--x-type-row-family); box-shadow: var(--x-shadow-control); border-radius: var(--x-radius-pill) }",
  "exact/chart.svg": "<svg><path fill=\"currentColor\" stroke=\"var(--x-viz-indigo)\"/></svg>",
}
const authored = (files: Record<string, string>) => checkAuthored(folder({ ...clean, ...files }), studioTokenRules)
const literals = (files: Record<string, string>) => authored(files).map(({ file, line, literal }) => `${file}:${line}:${literal}`)
const evidence = nativeSurfaceIds.flatMap(id => [...nativeSurfaces[id].evidence])
const workspace = (extra: Record<string, string | Buffer> = {}) => folder({
  "index.html": "<link rel=icon href=\"assets/norn-BAIK4DCC.png\">", "assets/norn-BAIK4DCC.png": "",
  "style-abc12345.css": ".a{color:light-dark(#1a1c20ff, #f0f1f3ff);margin:var(--xi0);inset:var(--exact-safe-area-inset-top)}",
  "app.plan": encodePlan([...evidence, "#1a1c20", "assets/norn.png"]), ...extra,
})

describe("token unity", () => {
  test("the committed Studio passes both gates without a waiver", async () => {
    await checkStudioSources(app)
  })

  test("accepts Forma tokens, declared icons and declared marks", () => {
    expect(authored({})).toEqual([])
    checkStudioPackage(workspace())
  })

  test("refuses raw colours in contracts and overlay styles", () => {
    expect(literals({ "exact/overlay.css": ".rail {\n  color: #4133c4;\n}" })).toEqual(["exact/overlay.css:2:#4133c4"])
    expect(literals({ "exact/rail.contract": view("text \"Home\" color=\"#4133c4\"") })).toEqual(["exact/rail.contract:4:#4133c4"])
    for (const color of ["#abc", "#4133c4cc", "rgba(65,51,196,.5)", "hsl(247 59% 48%)", "oklch(50% 0.2 280)", "rebeccapurple"])
      expect(literals({ "exact/overlay.css": `.rail{background:${color}}` })).toEqual([`exact/overlay.css:1:${color}`])
  })

  test("normalizes equivalent hues to one colour", () => {
    const key = (color: string) => colorKeys(color)[0]?.key
    for (const hue of [120, 480, -240, -600]) expect(key(`hsl(${hue},100%,50%)`)).toBe("00ff00ff")
    expect(key("hsl(-90 40% 30%)")).toBe(key("hsl(270 40% 30%)"))
    expect(checkPackaged(workspace({ "style-abc12345.css": ".a{color:hsl(-600,100%,50%)}" }), studioTokenRules).map(found => found.literal)).toEqual(["hsl(-600,100%,50%)"])
  })

  test("refuses every CSS named colour", () => {
    expect(namedColors.size).toBe(148)
    for (const color of namedColors) expect(literals({ "exact/overlay.css": `.a{color:${color}}` })).toEqual([`exact/overlay.css:1:${color}`])
    expect(literals({ "exact/rail.contract": view("text \"Home\" color=\"LightCoral\"") })).toEqual(["exact/rail.contract:4:LightCoral"])
    expect(literals({ "exact/chart.svg": "<svg><path fill=\"lightcoral\"/></svg>" })).toEqual(["exact/chart.svg:1:lightcoral"])
  })

  test("refuses colours inside image values", () => {
    for (const property of ["background-image", "mask-image", "-webkit-mask-image", "border-image", "border-image-source", "list-style-image", "content", "filter"])
      expect(literals({ "exact/overlay.css": `.a{${property}:linear-gradient(red, 10%, blue)}` })).toEqual(["exact/overlay.css:1:red", "exact/overlay.css:1:blue"])
    expect(literals({ "exact/overlay.css": ".a{background-image:linear-gradient(#4133c4,oklch(50% 0.2 280))}" })).toEqual(["exact/overlay.css:1:#4133c4", "exact/overlay.css:1:oklch(50% 0.2 280)"])
    expect(literals({ "exact/overlay.css": ".a{mask-image:url(\"data:image/svg+xml,%3Csvg fill='red'/%3E\")}" })).toEqual(["exact/overlay.css:1:red"])
    expect(literals({ "exact/rail.contract": view("row background-image=\"linear-gradient(red, blue)\"") })).toEqual(["exact/rail.contract:4:red", "exact/rail.contract:4:blue"])
    expect(authored({ "exact/overlay.css": ".a{background-image:linear-gradient(var(--x-ink-primary), transparent);animation:gold 1s;grid-area:tan;transition:color 1s;background-image:url(red.svg)}" })).toEqual([])
  })

  test("refuses colour functions that it cannot verify", () => {
    const functions = ["oklch(50% 0.2 280)", "oklab(50% .1 .1)", "lch(50% 30 280)", "lab(50% 20 30)", "color(display-p3 1 0 0)", "color-mix(in srgb, var(--x-ink-primary) 40%, transparent)",
      "hwb(120 0% 0%)", "hsl(1turn 50% 50%)", "rgb(none 0 0)", "oklch(from var(--x-ink-primary) 0.5 0.2 280)"]
    for (const color of functions) {
      expect(literals({ "exact/overlay.css": `.a{color:${color}}` })).toEqual([`exact/overlay.css:1:${color}`])
      for (const [name, content] of [["style-abc12345.css", `.a{color:${color}}`], ["index.html", `<style>.a{color:${color}}</style>`], ["app.plan", encodePlan([...evidence, color])]] as const)
        expect(checkPackaged(workspace({ [name]: content }), studioTokenRules).map(found => found.literal)).toEqual([color])
    }
    expect(checkPackaged(workspace({ "app-abc12345.js": "paint('oklch(50% 0.2 280)')" }), studioTokenRules)).toHaveLength(1)
    expect(checkPackaged(workspace({ "app-abc12345.js": "color(row, `rgb(${r},${g},${b})`)" }), studioTokenRules)).toEqual([])
    const forma = parseForma("theme\n  ink.brand = oklch(50% 0.2 280)\nicons\n  icon.home = icon(svg \"lucide-house.svg\")\n")
    const style = ".a{color:oklch(50% .2 280);background:oklch(from AccentColor l c h);outline-color:color-mix(in srgb,currentColor 12%,transparent)}"
    expect(checkPackaged(workspace({ "app.plan": encodePlan(evidence), "style-abc12345.css": style }), { ...studioTokenRules, forma })).toEqual([])
  })

  test("refuses raster references in compiled text and keeps declared images", () => {
    const refused = [["index.html", "<img src=\"data:image/png;base64,AAAA\">"], ["index.html", "<img src=\"assets/home.png\">"], ["index.html", "<img src=\"https://example.com/assets/norn.png\">"],
      ["shell.html", "<link rel=icon href=/favicon.ico>"], ["style-abc12345.css", ".a{background:url(assets/home.webp)}"], ["style-abc12345.css", ".a{background:url(data:image/png;base64,AAAA)}"],
      ["app-abc12345.js", "x('data:image/jpeg;base64,AAAA')"], ["app-abc12345.js", "x('//example.com/home.png')"]] as const
    for (const [name, content] of refused) expect(checkPackaged(workspace({ [name]: content }), studioTokenRules)).toHaveLength(1)
    const html = ["assets/norn.png", "./assets/norn-BAIK4DCC.png", "/work/assets/norn-BAIK4DCC.png", "assets/receipt-BAIK4DCC.jpg"].map(source => `<img src="${source}">`).join("\n")
    const images = { ...studioTokenRules.images, evidenceImages: ["assets/receipt.jpg"] }
    expect(checkPackaged(workspace({ "index.html": html, "assets/receipt-BAIK4DCC.jpg": "" }), { ...studioTokenRules, images })).toEqual([])
  })

  test("reports the file, line and literal, and passes only with the explicit waiver", () => {
    const found = authored({ "exact/overlay.css": "\n.rail { color: #4133c4 }" })
    expect(() => admitTokens(found)).toThrow("exact/overlay.css:2: #4133c4 is a raw colour outside app.forma")
    const warnings: string[] = []
    admitTokens(found, true, text => { warnings.push(text) })
    expect(warnings.join("\n")).toContain("WARNING: --allow-unverified-ui-tokens accepted 1 unverified UI token.\nexact/overlay.css:2: #4133c4")
  })

  test("refuses colours in inline and standalone drawings", () => {
    expect(literals({ "exact/map.contract": view("path d=\"M0 0\" fill=\"rgb(65 51 196)\"", "OntologyMap") })).toEqual(["exact/map.contract:4:rgb(65 51 196)"])
    expect(literals({ "exact/chart.svg": "<svg>\n<path stroke=\"rgb(65,51,196)\" fill=\"red\"/></svg>" })).toEqual(["exact/chart.svg:2:rgb(65,51,196)", "exact/chart.svg:2:red"])
    expect(literals({ "exact/overlay.css": ".a{mask:url(\"data:image/svg+xml,%3Csvg fill='%234133c4'/%3E\")}" })).toEqual(["exact/overlay.css:1:%234133c4"])
  })

  test("refuses raster icons in navigation, pills and icon bindings", () => {
    for (const line of ["image \"assets/home.png\"", "image \"data:image/png;base64,AAAA\"", "RailAction(icon=\"assets/home.webp\")", "image iconSource(\"assets/norn.png\")", "image \"shift-log.png\""])
      expect(authored({ "exact/rail.contract": view(line) })).toHaveLength(1)
    expect(authored({ "exact/rail.contract": view("image \"assets/norn.png\"", "ComposerPill") })).toHaveLength(1)
    expect(authored({ "exact/navigation.ts": "export const home = { icon: \"assets/home.jpg\" }" })).toHaveLength(1)
    const images = { ...studioTokenRules.images, evidenceImages: ["assets/receipt.jpg"] }
    const root = folder({ "exact/page.contract": view("image \"assets/receipt.jpg\"").replace("RailAction", "Island").replace("SpaceRail", "Receipt") + view("image \"assets/receipt.jpg\"") })
    expect(checkAuthored(root, { ...studioTokenRules, images }).map(found => found.line)).toEqual([8])
  })

  test("refuses undefined variables, tokens and icons", () => {
    expect(literals({ "exact/overlay.css": ".a{color:var(--nonexistent-token)}" })).toEqual(["exact/overlay.css:1:var(--nonexistent-token)"])
    expect(literals({ "exact/rail.contract": view("text \"Home\" color=\"ink.brand\" padding=\"var(--nonexistent-token)\"") })).toEqual(["exact/rail.contract:4:var(--nonexistent-token)", "exact/rail.contract:4:ink.brand"])
    expect(literals({ "exact/rail.contract": view("image glyph(\"rocket\")") })).toEqual(["exact/rail.contract:4:glyph(\"rocket\")"])
    expect(authored({ "exact/overlay.css": ".a{color:var(--ink-primary)}" })[0]?.message).toContain("Use var(--x-ink-primary)")
  })

  test("refuses private aliases, changed tokens, shadows, radii and fonts in overlays", () => {
    for (const rule of ["--brand: var(--x-ink-primary)", "--x-ink-primary: #4133c4", "box-shadow: 0 1px 2px var(--x-shade-edge)", "border-radius: 9px", "font-family: Inter, sans-serif", "font: 14px var(--x-family-sans)"])
      expect(authored({ "exact/overlay.css": `.a{${rule}}` })).toHaveLength(1)
    expect(authored({ "exact/overlay.css": "@import url(other.css);" })).toHaveLength(1)
  })

  test("refuses foreign colours and rasters in a compiled workspace", () => {
    for (const [name, content] of [["app.plan", encodePlan([...evidence, "#4133c4", "z"])], ["app.plan", encodePlan([...evidence, "assets/home.png", "a".repeat(97)])],
      ["overlay.css", ".a{color:#4133c4}"], ["style-abc12345.css", ".a{color:#4133c4}"], ["app-abc12345.js", "x('#4133c4')"], ["index.html", "<svg fill='#4133c4'/>"], ["index.html", "<b style=\"color:red\">"], ["style-abc12345.css", ".a{color:red}"],
      ["assets/home.png", ""], ["assets/home.svg", "<svg fill='#4133c4'/>"]] as const) {
      const web = workspace({ [name]: content })
      expect(checkPackaged(web, studioTokenRules)).toHaveLength(1)
      expect(() => checkStudioPackage(web)).toThrow("unverified UI token")
      expect(() => checkStudioPackage(web, { allowUnverifiedUiTokens: true })).not.toThrow()
    }
  })

  test("pins the runtime palette to the Exact revision used by the build", () => {
    const revision = /^revision=([a-f0-9]{40})$/m.exec(readFileSync(join(app, "scripts/exact-studio.sh"), "utf8"))?.[1]
    expect(studioTokenRules.runtime.revision).toBe(revision!)
  })

  test("refuses an unreadable or repeated Forma declaration", () => {
    const forma = "theme\n  ink.primary = #000000\n\nicons\n  icon.home = icon(svg \"lucide-house.svg\")\n"
    expect(parseForma(forma).tokens.get("ink.primary")).toBe("#000000")
    for (const text of ["", forma.replace("ink.primary =", "ink.primary"), forma.replace("icon.home", "ink.home"), forma + "  icon.home = icon.home\n"])
      expect(() => parseForma(text)).toThrow()
  })
})

describe("native Studio surfaces", async () => {
  const sources = await readStudioSources(app)
  const swap = (file: string, from: string, to: string): StudioSources => {
    const text = sources.contracts.get(file)!
    expect(text).toContain(from)
    return { ...sources, contracts: new Map([...sources.contracts, [file, text.replaceAll(from, to)]]) }
  }
  const broken = (changed: StudioSources) => [...new Set(checkNativeSources(changed).map(found => found.surface))]

  test("every registered surface is present, mounted and reachable", () => {
    expect(checkNativeSources(sources)).toEqual([])
  })

  const cases: [NativeSurfaceId, string, () => StudioSources][] = [
    ["ontology", "a flat card in place of the graph", () => swap("app-ontology.contract", " OntologyMap(", " SourceTile(")],
    ["ontology", "a stub with the native name", () => swap("app.contract", "use ObjectSpace from \"./app-ontology.contract\"", "use ObjectSpace from \"./stub.contract\"")],
    ["ontology", "a page that never renders", () => swap("app.contract", " ObjectSpace(", " if false\n                                        ObjectSpace(")],
    ["mappings", "a missing pipeline", () => swap("app-automation.contract", " MappingPipeline(", " PageHeader(")],
    ["workflows", "a missing canvas", () => swap("designer.contract", " FlowCanvas(", " FlowFacts(")],
    ["rules", "a missing decision editor", () => swap("designer.contract", " DecisionTable(", " StudioText(")],
    ["rules", "a decision editor without its controls", () => swap("decision.contract", "\"decision-checks\"", "\"readonly\"")],
    ["analytics", "a missing what-if", () => swap("app-automation.contract", " LocalWhatIf(", " PageHeader(")],
    ["security", "a missing matrix", () => swap("designer.contract", " AccessMatrixView(", " StudioText(")],
    ["mappings", "a navigation without connectors", () => ({ ...sources, views: sources.views.filter(id => id !== "connectors") })],
    ["rules", "a designer without rules", () => ({ ...sources, tools: sources.tools.filter(id => id !== "rules") })],
    ["security", "an editor without grants", () => ({ ...sources, editor: sources.editor.filter(id => id !== "grants") })],
    ["workflows", "a missing graph module", () => ({ ...sources, modules: new Set([...sources.modules].filter(name => name !== "flow-graph.ts")) })],
  ]
  test.each(cases)("refuses %s with %s", (surface, _reason, change) => {
    const changed = change()
    expect(broken(changed)).toContain(surface)
    expect(() => admitSurfaces(checkNativeSources(changed))).toThrow(`${surface} (${nativeSurfaces[surface].title})`)
  })

  test("refuses a compiled workspace that drops any native surface", () => {
    for (const surface of nativeSurfaceIds) for (const id of nativeSurfaces[surface].evidence) {
      const web = workspace({ "app.plan": encodePlan(evidence.filter(other => other !== id)) })
      expect(checkNativePlan(web).map(found => found.surface)).toEqual([surface])
      expect(() => checkStudioPackage(web)).toThrow(`--allow-omitted-studio-surfaces=${surface}`)
    }
    expect(new Set(checkNativePlan(folder({})).map(found => found.surface))).toEqual(new Set(nativeSurfaceIds))
  })

  test("a waiver covers only the surfaces it names", () => {
    const web = workspace({ "app.plan": encodePlan(evidence.filter(id => id !== "graph-inspect" && id !== "decision-checks")) })
    expect(() => checkStudioPackage(web, { allowOmittedStudioSurfaces: ["ontology"] })).toThrow("rules (Rule and decision editor)")
    expect(() => checkStudioPackage(web, { allowOmittedStudioSurfaces: ["ontology", "rules"] })).not.toThrow()
  })
})

test("waiver flags are explicit, named and removed from other arguments", () => {
  expect(takeWaivers(["--sweep"])).toEqual({ waivers: {}, rest: ["--sweep"] })
  expect(takeWaivers(["dist", "--allow-unverified-ui-tokens", "--allow-omitted-studio-surfaces=rules,ontology", "--contract"]))
    .toEqual({ waivers: { allowUnverifiedUiTokens: true, allowOmittedStudioSurfaces: ["rules", "ontology"] }, rest: ["dist", "--contract"] })
  expect(takeWaivers(["--allow-omitted-studio-surfaces"]).waivers.allowOmittedStudioSurfaces).toEqual(nativeSurfaceIds)
  for (const value of ["", "unknown", "ontology,"]) expect(() => takeWaivers(["--allow-omitted-studio-surfaces=" + value])).toThrow("Unknown Studio surface")
  expect(mergeWaivers(undefined, {})).toEqual({})
})

test("plan strings survive a printable length byte after them", () => {
  const strings = ["assets/home.png", "a".repeat(97), "#4133c4", "7".repeat(55)]
  expect(planStrings(encodePlan(strings))).toEqual(strings)
})
