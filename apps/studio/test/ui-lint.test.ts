import { afterAll, describe, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import { readFileSync } from "node:fs"
import { markText, textBindings } from "../scripts/sweep-bindings.ts"
import { checkBudget, countContracts, lintContracts, lintLocale, localeCounts, total, type LocalePolicy, type UiPolicy } from "../scripts/check-ui-lint.ts"

const roots: string[] = []
afterAll(() => { for (const root of roots) rmSync(root, { recursive: true, force: true }) })

const policy: UiPolicy = {
  contracts: "exact", forma: "exact/app.forma", iconPrefix: "lucide-", helpers: ["glyph", "iconSource"],
  drawing: ["Chart"], content: ["Photo"], brandMarks: ["assets/brand.svg"], markDirs: ["exact/marks"], budget: "ui-budget.json",
  sharedStyles: ["controls.contract"],
  directional: { helper: "glyphDir", logical: ["back", "forward"], physical: ["chevronLeft", "chevronRight"] },
}
const forma = "forma polar\n\nicons\n  icon.plus = icon(svg \"lucide-plus.svg\")\n  icon.add = icon.plus\n  icon.chevronLeft = icon(svg \"lucide-chevron-left.svg\")\n"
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
  "      image glyphDir(\"back\", writing.dir) aria-hidden=true",
  "      image (icon == \"\" ? glyph(\"add\") : iconSource(icon)) aria-hidden=true",
  "      image \"assets/brand.svg\" aria-hidden=true",
  "      text `${icon} → done` font=\"type.row\"",
  "      text \"Next · step\" color=\"ink.muted\"",
].join("\n")
const controls = "fn glyph(name: string): string = `symbol:icon.${name}`\nfn glyphDir(name: string, dir: string): string = glyph(dir == \"rtl\" ? \"chevronRight\" : \"chevronLeft\")\nstyle Pad\n  padding=\"0 4px\" width=12\n"

function fixture(contract: string, extra: Record<string, string> = {}) {
  const root = mkdtempSync(join(tmpdir(), "ui-lint-"))
  roots.push(root)
  mkdirSync(join(root, "exact/marks"), { recursive: true })
  const files: Record<string, string> = { "exact/app.forma": forma, "exact/controls.contract": controls, "exact/app.contract": contract, "exact/marks/brand.svg": "<svg/>", ...extra }
  for (const [path, text] of Object.entries(files)) { mkdirSync(dirname(join(root, path)), { recursive: true }); writeFileSync(join(root, path), text) }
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
    expect(lint(view("image item.icon font-size=16"))).toEqual(["app.contract:4: image source item.icon must go through glyph/iconSource/glyphDir or be a brand mark"])
    expect(lint(view("image (open ? glyph(\"plus\") : item.icon)"))).toEqual(["app.contract:4: image source item.icon must go through glyph/iconSource/glyphDir or be a brand mark"])
    expect(lint(view("image source.preview", "Photo"))).toEqual([])
  })

  test("refuses icon tokens that are not Lucide and unknown symbols in data", () => {
    expect(lint(clean, { "exact/app.forma": forma + "  icon.lake = icon(svg \"marks/lake.svg\")\n" }))
      .toEqual(["app.forma: icon.lake must be icon(svg \"lucide-<name>.svg\") or an alias of another icon token"])
    expect(lint(clean, { "exact/rows.ts": "export const row = { icon: \"symbol:filter\" }\n" }))
      .toEqual(["rows.ts:1: symbol:filter is not a declared non-directional icon token"])
  })

  test("refuses physical direction icons outside the mapping and directional names without a direction", () => {
    expect(lint(view("image glyph(\"chevronLeft\") aria-hidden=true"))).toEqual(["app.contract:4: physical \"chevronLeft\" icon outside glyphDir; use a logical name"])
    expect(lint(view("image glyph(\"back\") aria-hidden=true"))).toEqual(["app.contract:4: directional \"back\" must use glyphDir(name, dir)"])
    expect(lint(view("image glyphDir(\"plus\", writing.dir) aria-hidden=true"))).toEqual(["app.contract:4: \"plus\" is not a directional name (back, forward)"])
    expect(lint(clean, { "exact/rows.ts": "export const row = { icon: \"symbol:chevronLeft\" }\n" }))
      .toEqual(["rows.ts:1: symbol:chevronLeft is not a declared non-directional icon token"])
  })

  test("refuses characters used as icons", () => {
    for (const label of ["\"Mappings →\"", "`← ${type}`", "`${heading} ⌄`", "\"×\"", "\"+\"", "(wide ? \"↙\" : \"↗\")", "\"◆\"", "(label + \" ×\")"])
      expect(lint(view(`text ${label} font-size=18`)).join("\n")).toContain("uses a character as an icon")
  })

  test("refuses raw colours", () => {
    expect(lint(view("view background-color=\"#ff0000\""))).toEqual(["app.contract:4: raw hex colour \"#ff0000\""])
    expect(lint(view("view color=\"rgb(0 0 0 / 0.5)\""))).toEqual(["app.contract:4: raw colour function \"rgb(0 0 0 / 0.5)\""])
  })

  test("budgets literal px sizes and private styles as an app total, shrink-only against the base", () => {
    const root = fixture(clean + "\n\nstyle Local\n  gap=6 margin=\"2px 0\"\n")
    const counts = countContracts(join(root, "exact"), policy.sharedStyles)
    expect(counts).toEqual({ "app.contract": { px: 4, styles: 1 }, "controls.contract": { px: 2, styles: 0 } })
    expect(total(counts)).toEqual({ px: 6, styles: 1 })
    expect(checkBudget(counts, { px: 6, styles: 1 }, { px: 6, styles: 1 })).toEqual([])
    expect(checkBudget(counts, { px: 5, styles: 1 }, undefined)).toEqual(["literal px sizes: 6 across the app exceed the budget of 5"])
    expect(checkBudget(counts, { px: 7, styles: 1 }, { px: 6, styles: 1 })).toEqual(["literal px sizes: budget 7 grew from 6 at base"])
    expect(checkBudget(counts, { px: 6, styles: 0 }, { px: 6, styles: 1 })).toEqual(["private style blocks: 1 across the app exceed the budget of 0"])
  })

  test("a move-only split into a new contract file keeps the app total", () => {
    const whole = fixture(clean + "\n\nstyle Local\n  gap=6\ncomponent Card\n  view\n    row class=Local padding=8\n")
    const split = fixture(clean, { "exact/card.contract": "style Local\n  gap=6\ncomponent Card\n  view\n    row class=Local padding=8\n" })
    const before = countContracts(join(whole, "exact"), policy.sharedStyles)
    const after = countContracts(join(split, "exact"), policy.sharedStyles)
    expect(after["card.contract"]).toEqual({ px: 2, styles: 1 })
    expect(total(after)).toEqual(total(before))
    expect(checkBudget(after, total(before), total(before))).toEqual([])
  })
})

describe("directional glyphs", () => {
  const studio = join(import.meta.dir, "..")
  const source = readFileSync(join(studio, "exact/controls.contract"), "utf8")
  const body = (name: string) => new RegExp(`^fn ${name}\\(([^)]*)\\): string = (.+)$`, "m").exec(source)!
  const glyph = new Function(...body("glyph")[1]!.split(",").map(p => p.split(":")[0]!.trim()), `return ${body("glyph")[2]}`) as (name: string) => string
  const glyphDir = new Function("glyph", ...body("glyphDir")[1]!.split(",").map(p => p.split(":")[0]!.trim()), `return ${body("glyphDir")[2]}`)
    .bind(null, glyph) as (name: string, dir: string) => string
  const forma = readFileSync(join(studio, "exact/app.forma"), "utf8")
  const lucide = (token: string) => new RegExp(`^  icon\\.${token} = icon\\(svg "lucide-([a-z-]+)\\.svg"\\)$`, "m").exec(forma)?.[1]
  const studioPolicy = JSON.parse(readFileSync(join(studio, "ui-policy.json"), "utf8")) as UiPolicy

  test("each logical name resolves to the mirrored Lucide icon in RTL and the plain one in LTR", () => {
    const seen = studioPolicy.directional.logical.map(name => {
      const ltr = glyphDir(name, "ltr").replace("symbol:icon.", "")
      const rtl = glyphDir(name, "rtl").replace("symbol:icon.", "")
      expect(studioPolicy.directional.physical).toContain(ltr)
      expect(studioPolicy.directional.physical).toContain(rtl)
      expect(lucide(rtl)).toBe(lucide(ltr)!.replace(/left|right/, side => side === "left" ? "right" : "left"))
      return [name, lucide(ltr), lucide(rtl)]
    })
    expect(seen).toEqual([
      ["back", "chevron-left", "chevron-right"], ["forward", "chevron-right", "chevron-left"],
      ["previous", "arrow-left", "arrow-right"], ["next", "arrow-right", "arrow-left"],
      ["first", "chevrons-left", "chevrons-right"], ["last", "chevrons-right", "chevrons-left"],
      ["sidebar", "panel-left", "panel-right"],
    ])
  })

  test("only the direction mapping owns left and right icons; the rest render the same in both directions", () => {
    const sided = [...forma.matchAll(/^  icon\.(\w+) = icon\(svg "lucide-[a-z-]*(?:left|right)[a-z-]*\.svg"\)$/gm)].map(m => m[1]!)
    expect(sided.filter(token => !studioPolicy.directional.physical.includes(token))).toEqual(["external", "mapper"])
    expect([lucide("external"), lucide("mapper")]).toEqual(["arrow-up-right", "arrow-right-left"])
    expect(glyph("external")).toBe("symbol:icon.external")
  })
})

describe("locale lint", () => {
  const locale: LocalePolicy = {
    messages: "scripts/strings.ts", areas: {}, table: "messages", identical: ["SHA-256"],
    textTags: ["text", "option"], textProps: ["aria-label", "placeholder", "title"], typescript: ["exact"], skipTypescript: [".test.ts"],
  }
  const strings = "const messages = {\n  \"Save\": \"حفظ\",\n  \"Same\": \"Same\",\n  \"SHA-256\": \"SHA-256\",\n  \"Empty\": \"\",\n  \"Payment was refused\": \"رُفض الدفع\",\n  \"Unused\": \"غير مستخدم\",\n}\n"
  const report = (contract: string, extra: Record<string, string> = {}) =>
    lintLocale({ ...policy, locale }, fixture(contract, { "scripts/strings.ts": strings, ...extra }))
  const found = (contract: string, extra?: Record<string, string>) =>
    report(contract, extra).findings.map(f => `${f.category} ${f.file}:${f.line} ${f.value}`).sort()

  test("keyed text, identifiers and slots are not literal text", () => {
    expect(found(view("button aria-label=t(\"Save\") testId=\"save-button\" press=go(\"orders\")\n      text t(\"Save\") font=\"type.row\"\n      text \"@space.studio.label\"\n      text `${count} · ${total}`"))).toEqual([])
  })

  test("refuses literal text in text tags, text props, component props, derived values and functions", () => {
    const contract = [
      "fn stateLabel(x: string): string = x == \"draft\" ? \"Draft copy\" : t(\"Save\")",
      "component Card", "  props", "    heading: string", "    id: string", "  view", "    text heading", "    view testId=id",
      "component Page", "  state open = false", "  derive label = open ? \"Opened\" : \"Closed\"", "  view", "    column",
      "      text \"Save draft\" font=\"type.row\"", "      input placeholder=\"Find a field\" title=t(\"Save\")",
      "      Card(heading=\"Hello there\", id=\"card-1\")", "      text label", "      text stateLabel(kind)", "      option `${n} rows` value=\"rows\"",
    ].join("\n")
    expect(found(contract)).toEqual([
      "text app.contract:1 Draft copy", "text app.contract:11 Closed", "text app.contract:11 Opened", "text app.contract:14 Save draft",
      "text app.contract:15 Find a field", "text app.contract:16 Hello there", "text app.contract:19  rows",
    ])
  })

  test("refuses keys without Arabic and Arabic identical to English unless listed", () => {
    expect(found(view("text t(\"Unknown\")\n      text t(\"Empty\")\n      text t(\"Same\")\n      text t(\"SHA-256\")\n      text t(\"Save\")"))).toEqual([
      "identicalArabic app.contract:6 Same", "missingArabic app.contract:4 Unknown", "missingArabic app.contract:5 Empty",
    ])
    expect(report(view("text t(\"Save\")")).unused).toEqual(["Same", "SHA-256", "Empty", "Payment was refused", "Unused"])
  })

  test("refuses English assembled in TypeScript but not errors, comparisons, keys or per-language tables", () => {
    const rows = [
      "export const note = (n: number) => `Paid ${n} invoices today`",
      "export const label = \"Settlement pending review\"",
      "export const keyed = \"Payment was refused\"",
      "export function check(x: string) { if (x === \"needs a review\") throw Error(\"Bad input value\"); return x }",
      "export const copy = { en: { hello: \"Hello there\" }, ar: { hello: \"مرحبا\" } }",
      "const english = { bye: \"See you soon\" }", "const arabic = { bye: \"إلى اللقاء\" }", "export const languages = { en: english, ar: arabic }",
      "export const id = \"single\"", "console.log(\"debug line here\")",
    ].join("\n")
    expect(found(view("text t(\"Save\")"), { "exact/rows.ts": rows, "exact/rows.test.ts": "export const x = \"ignored test words\"" })).toEqual([
      "tsText exact/rows.ts:1 Paid  x  invoices today", "tsText exact/rows.ts:2 Settlement pending review",
    ])
  })

  test("an area table covers only its own module and must carry Arabic with the same placeholders", () => {
    const area = "export const messages = {\n  \"Paid {amount} today\": \"دُفع اليوم\",\n  \"Settlement pending review\": \"تسوية قيد المراجعة\",\n  \"Not paid\": \"\",\n}\n"
    const root = fixture(view("text t(\"Save\")"), { "scripts/strings.ts": strings, "exact/rows-ar.ts": area,
      "exact/rows.ts": "export const a = [\"Settlement pending review\", \"Payment was refused\"]", "exact/other.ts": "export const b = \"Settlement pending review\"" })
    const areas = { "exact/rows.ts": "exact/rows-ar.ts" }
    expect(lintLocale({ ...policy, locale: { ...locale, areas } }, root).findings.map(f => `${f.category} ${f.file} ${f.value}`).sort()).toEqual([
      "missingArabic exact/rows-ar.ts Not paid", "missingArabic exact/rows-ar.ts Paid {amount} today",
      "tsText exact/other.ts Settlement pending review", "tsText exact/rows.ts Payment was refused",
    ])
  })

  test("text passed through an action, or an action handed to another component, is still app text", () => {
    const root = fixture([
      "component Screen", "  state notice = \"\"", "  action done(message: string, code: string)", "    notice = message", "  action save",
      "    done(\"Saved the draft\", \"internal code\")", "    done(t(\"Save draft\"), \"ok\")", "  view", "    column", "      text notice", "      Child(finish=done)", "",
      "component Child", "  props", "    finish: action", "  action close", "    finish(\"Closed the draft\", \"internal code\")", "  view", "    text \"\"",
    ].join("\n") + "\n", { "scripts/strings.ts": strings })
    expect(lintLocale({ ...policy, locale }, root).findings.filter(f => f.category === "text").map(f => f.value).sort()).toEqual(["Closed the draft", "Saved the draft"])
  })

  test("locale categories join the app-wide shrink-only budget", () => {
    const root = fixture(view("text \"Save draft\""), { "scripts/strings.ts": strings, "exact/rows.ts": "export const a = \"Settlement pending review\"" })
    const counts = localeCounts(lintLocale({ ...policy, locale }, root), countContracts(join(root, "exact"), policy.sharedStyles))
    expect(total(counts)).toEqual({ px: 2, styles: 0, text: 1, missingArabic: 0, identicalArabic: 0, tsText: 1 })
    const allowed = total(counts)
    expect(checkBudget(counts, allowed, allowed)).toEqual([])
    expect(checkBudget(counts, { ...allowed, text: 0 }, undefined)).toEqual(["literal user-facing texts: 1 across the app exceed the budget of 0"])
    expect(checkBudget(counts, { ...allowed, tsText: 2 }, allowed)).toEqual(["texts assembled in TypeScript: budget 2 grew from 1 at base"])
    expect(checkBudget(counts, { px: 2, styles: 0 }, undefined)).toEqual([
      "literal user-facing texts: missing from the budget", "locale keys without Arabic: missing from the budget",
      "locale keys with Arabic identical to English: missing from the budget", "texts assembled in TypeScript: missing from the budget",
    ])
  })
})

describe("rendered text origins", () => {
  const component = (name: string, props: string[], ...body: string[]) =>
    [`component ${name}`, ...(props.length ? ["  props", ...props.map(p => `    ${p}: string`)] : []), "  view", "    column", ...body.map(l => "      " + l)].join("\n") + "\n"
  const source = component("Row", ["label", "name"], "text label", "text name", "text (\"Open \" + name)", "text t(\"Refresh\")", "text \"Save\"", "text `${name} records`") +
    component("Page", ["user"], "Row(label=\"Queue\", name=user)", "text `${t(\"Rows\")} · ${t(\"Fields\")}`", "button press=language(\"en\")", "  text \"EN\"", "text (user == \"\" ? t(\"None\") : t(\"By\") + user)")

  test("the source lint and the rendered marker read one classification", () => {
    const root = fixture(source)
    const bindings = textBindings(join(root, "exact")).filter(b => b.file === "app.contract")
    expect(bindings.map(b => [b.kind, ...b.literals])).toEqual([
      ["mixed", "Queue"], ["data"], ["mixed", "Open"], ["key"], ["literal"], ["mixed", "records"], ["key"], ["identifier"], ["data"],
    ])
    const marked = markText(source, bindings).split("\n")
    for (const b of bindings) expect(marked[b.line - 1]).toContain(`data-sweep-text="${b.kind}:app.contract:${b.component}:${b.line}"`)
    expect(marked.filter(l => l.includes("data-sweep-text"))).toHaveLength(bindings.length)
  })

  test("every literal the source lint counts in a Studio text element is marked for the rendered rule, and the reverse", () => {
    const studio = join(import.meta.dir, "..")
    const policy = JSON.parse(readFileSync(join(studio, "ui-policy.json"), "utf8")) as UiPolicy & { locale: LocalePolicy }
    const { findings, bindings } = lintLocale(policy, studio)
    const counted = new Set(findings.filter(f => f.category === "text").map(f => `${f.file}:${f.line}`))
    const direct = bindings.filter(b => b.kind === "literal").map(b => `${b.file}:${b.line}`)
    const wordless = new Set(direct.filter(at => !counted.has(at)))
    for (const at of wordless) {
      const [file, line] = at.split(":")
      const text = readFileSync(join(studio, "exact", file!), "utf8").split("\n")[Number(line) - 1]!.trim()
      expect(JSON.parse(/^text ("(?:[^"\\]|\\.)*")/.exec(text)![1]!)).toMatch(/^(?:[^\p{L}]*|@[a-z.]+)$/u)
    }
    const unmarked = new Set(bindings.filter(b => b.kind === "data" || b.kind === "key").map(b => `${b.file}:${b.line}`))
    for (const f of findings) if (f.category === "text" && unmarked.has(`${f.file}:${f.line}`)) {
      const line = readFileSync(join(studio, "exact", f.file), "utf8").split("\n")[f.line - 1]!
      expect(line.split(/ [a-z][\w-]*=/)[0]).not.toContain(f.value.trim())
    }
  })
})

describe("diagnostic text", () => {
  test("strings that only reach an error are not counted as interface text", () => {
    const locale = JSON.parse(readFileSync(join(import.meta.dir, "../ui-policy.json"), "utf8")).locale as LocalePolicy
    const run = (code: string) => lintLocale({ ...policy, locale: { ...locale, messages: "messages.ts", areas: {} } },
      fixture(clean, { "messages.ts": "const messages = {\n  \"a\": \"b\"\n}\n", "exact/rows.ts": code })).findings.filter(f => f.category === "tsText").map(f => f.value)
    expect(run("const why = { a: \"with only that\" }\nexport class Bad extends Error { constructor() { super(why.a) } }\n")).toEqual([])
    expect(run("const why = { a: \"with only that\" }\nexport const shown = why.a\nexport class Bad extends Error { constructor() { super(why.a) } }\n")).toEqual(["with only that"])
  })
})
