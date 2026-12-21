import { afterAll, describe, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { checkBudget, countContracts, lintContracts, type UiPolicy } from "../scripts/check-ui-lint.ts"

const roots: string[] = []
afterAll(() => { for (const root of roots) rmSync(root, { recursive: true, force: true }) })

const policy: UiPolicy = {
  contracts: "exact", forma: "exact/app.forma", iconPrefix: "lucide-", helpers: ["glyph", "iconSource"],
  drawing: ["Chart"], content: ["Photo"], brandMarks: ["assets/brand.svg"], markDirs: ["exact/marks"], budget: "ui-budget.json",
}
const forma = "forma polar\n\nicons\n  icon.plus = icon(svg \"lucide-plus.svg\")\n  icon.add = icon.plus\n"
const clean = [
  "use glyph, iconSource, Pad from \"./controls.contract\"",
  "component Chart",
  "  view",
  "    svg width=10 height=10 aria-hidden=true",
  "      path d=\"M0 0 L1 1\" fill=\"ink.primary\"",
  "component Row",
  "  props",
  "    icon: string",
  "  view",
  "    row class=Pad",
  "      image glyph(\"plus\") aria-hidden=true",
  "      image (icon == \"\" ? glyph(\"add\") : iconSource(icon)) aria-hidden=true",
  "      image \"assets/brand.svg\" aria-hidden=true",
  "      text `${icon} → done` font=\"type.row\"",
  "      text \"Next · step\" color=\"ink.muted\"",
].join("\n")
const controls = "fn glyph(name: string): string = `symbol:icon.${name}`\nstyle Pad\n  padding=\"0 4px\" width=12\n"

function fixture(contract: string, extra: Record<string, string> = {}) {
  const root = mkdtempSync(join(tmpdir(), "ui-lint-"))
  roots.push(root)
  mkdirSync(join(root, "exact/marks"), { recursive: true })
  const files: Record<string, string> = { "exact/app.forma": forma, "exact/controls.contract": controls, "exact/app.contract": contract, "exact/marks/brand.svg": "<svg/>", ...extra }
  for (const [path, text] of Object.entries(files)) writeFileSync(join(root, path), text)
  return root
}
const lint = (contract: string, extra?: Record<string, string>) => lintContracts(policy, fixture(contract, extra))
const view = (line: string, component = "Row") => `component ${component}\n  view\n    row\n      ${line}\n`

describe("ui lint", () => {
  test("accepts glyphs, brand marks, drawing components and prose arrows", () => {
    expect(lint(clean)).toEqual([])
  })

  test("refuses svg outside the drawing allowlist", () => {
    expect(lint(view("svg width=9 height=12 aria-hidden=true"))).toEqual(["app.contract:4: svg outside the drawing allowlist (Row)"])
  })

  test("refuses image assets that are not brand marks", () => {
    expect(lint(view("image \"assets/lake.svg\" width=20 height=20")).join("\n")).toContain("image asset \"assets/lake.svg\" is not in brandMarks")
    expect(lint(clean, { "exact/marks/lake.svg": "<svg/>" })).toEqual(["exact/marks/lake.svg: image asset is not in brandMarks"])
  })

  test("refuses raw symbols and image sources that bypass the helpers", () => {
    expect(lint(view("image \"symbol:forward-chevron\" font-size=14")).join("\n")).toContain("raw \"symbol:forward-chevron\" bypasses glyph/iconSource")
    expect(lint(view("ReviewRow(icon=\"symbol:layers\")"))).toEqual(["app.contract:4: raw \"symbol:layers\" bypasses glyph/iconSource"])
    expect(lint(view("image item.icon font-size=16"))).toEqual(["app.contract:4: image source item.icon must go through glyph/iconSource or be a brand mark"])
    expect(lint(view("image (open ? glyph(\"plus\") : item.icon)"))).toEqual(["app.contract:4: image source item.icon must go through glyph/iconSource or be a brand mark"])
    expect(lint(view("image source.preview", "Photo"))).toEqual([])
  })

  test("refuses icon tokens that are not Lucide and unknown symbols in data", () => {
    expect(lint(clean, { "exact/app.forma": forma + "  icon.lake = icon(svg \"marks/lake.svg\")\n" }))
      .toEqual(["app.forma: icon.lake must be icon(svg \"lucide-<name>.svg\") or an alias of another icon token"])
    expect(lint(clean, { "exact/rows.ts": "export const row = { icon: \"symbol:filter\" }\n" }))
      .toEqual(["rows.ts:1: symbol:filter is not a declared icon token"])
  })

  test("refuses characters used as icons", () => {
    for (const label of ["\"Mappings →\"", "`← ${type}`", "`${heading} ⌄`", "\"×\"", "\"+\"", "(wide ? \"↙\" : \"↗\")", "\"◆\"", "(label + \" ×\")"])
      expect(lint(view(`text ${label} font-size=18`)).join("\n")).toContain("uses a character as an icon")
  })

  test("refuses raw colours", () => {
    expect(lint(view("view background-color=\"#ff0000\""))).toEqual(["app.contract:4: raw hex colour \"#ff0000\""])
    expect(lint(view("view color=\"rgb(0 0 0 / 0.5)\""))).toEqual(["app.contract:4: raw colour function \"rgb(0 0 0 / 0.5)\""])
  })

  test("budgets literal px sizes and private styles, shrink-only against the base", () => {
    const root = fixture(clean + "\n\nstyle Local\n  gap=6 margin=\"2px 0\"\n")
    const counts = countContracts(join(root, "exact"))
    expect(counts).toEqual({ "app.contract": { px: 4, styles: 1 }, "controls.contract": { px: 2, styles: 0 } })
    expect(checkBudget(counts, counts, counts)).toEqual([])
    expect(checkBudget(counts, { ...counts, "app.contract": { px: 3, styles: 1 } }, undefined))
      .toEqual(["app.contract: 4 literal px sizes exceed the budget of 3"])
    expect(checkBudget(counts, { ...counts, "app.contract": { px: 5, styles: 1 } }, counts))
      .toEqual(["app.contract: px budget 5 grew from 4 at base"])
    expect(checkBudget(counts, { "app.contract": { px: 4, styles: 1 } }, { "app.contract": { px: 4, styles: 1 } }))
      .toEqual(["controls.contract: 2 literal px sizes exceed the budget of 0"])
  })
})
