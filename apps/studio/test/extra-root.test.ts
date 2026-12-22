import { expect, test } from "bun:test"
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join, relative, resolve } from "node:path"
import { workNavigation } from "../exact/workspace-navigation.ts"
import { emitOverview } from "../scripts/emit-overview.ts"
import { uiPack } from "../scripts/screen-admission.ts"

const studio = join(import.meta.dir, "..")
const fixture = join(import.meta.dir, "fixtures/second-root")
const strings = join(studio, "scripts/exact-strings.ts")

function closure(entry: string) {
  const seen = new Set<string>()
  const visit = (file: string) => {
    if (seen.has(file)) return
    seen.add(file)
    const code = readFileSync(file, "utf8")
    for (const [, path] of code.matchAll(/(?:from|import\()\s*"(\.{1,2}\/[^"]+\.ts)"/g)) visit(resolve(dirname(file), path!))
  }
  visit(entry)
  return [...seen].map(file => relative(join(studio, "exact"), file)).sort()
}

test("workNavigation loads without the designer closure", () => {
  expect(closure(join(studio, "exact/workspace-navigation.ts"))).toEqual(["navigation.ts", "workspace-navigation.ts"])
  const designer = closure(join(studio, "exact/studio-navigation.ts"))
  expect(designer).toContain("studio-view.ts")
  expect(designer.length).toBeGreaterThan(10)
})

test("another app passes its own navigation labels", () => {
  const pages = [{ id: "claims", title: "Claims", accent: "indigo", app: "finance", icon: "list" }]
  const places = { apps: [{ id: "finance", label: "Finance", icon: "" as const, space: "work" }], spaces: [] }
  expect(workNavigation(pages, places, true, { work: "My work", studio: "Studio", space: "Work" })).toEqual(workNavigation(pages, places, true))
  const local = workNavigation(pages, places, true, { work: "عملي", studio: "الاستوديو", space: "العمل" })
  expect(local.spaces.map(space => [space.id, space.label])).toEqual([["work", "العمل"], ["studio", "الاستوديو"]])
  expect(local.workspaces[0]).toMatchObject({ id: "work", title: "العمل", home: "@inbox" })
  expect(local.workspaces[0]!.pins.map(app => app.label)).toEqual(["عملي", "Finance"])
  expect(local.workspaces[0]!.pages.map(page => page.id)).toEqual(["@inbox", "claims"])
})

function runStrings(dir: string, ...extra: string[]) {
  return Bun.spawnSync(["bun", strings, dir, ...extra], { stderr: "pipe", stdout: "pipe" })
}

test("extra message tables merge into the admitted strings", () => {
  const dir = mkdtempSync(join(tmpdir(), "extra-strings-"))
  try {
    const run = runStrings(dir, join(fixture, "strings.json"))
    expect(run.stderr.toString()).toBe("")
    expect(run.exitCode).toBe(0)
    const ar = JSON.parse(readFileSync(join(dir, "strings/ar.json"), "utf8"))
    const en = JSON.parse(readFileSync(join(dir, "strings/en.json"), "utf8"))
    const extra = JSON.parse(readFileSync(join(fixture, "strings.json"), "utf8"))
    for (const [key, value] of Object.entries(extra)) {
      expect(ar[key]).toBe(value)
      expect(en[key]).toBe(key)
    }
    expect(ar["Dashboard unavailable"]).toBe("لوحة المعلومات غير متاحة")
  } finally { rmSync(dir, { recursive: true, force: true }) }
}, 60000)

test("a key both tables hold must carry the same Arabic", () => {
  const dir = mkdtempSync(join(tmpdir(), "extra-strings-"))
  try {
    const shared = join(dir, "shared.json")
    writeFileSync(shared, JSON.stringify({ "Second root": "جذر ثانٍ", "Recorded": "سُجّل" }))
    const run = runStrings(dir, join(fixture, "strings.json"), shared)
    expect(run.exitCode).not.toBe(0)
    expect(run.stderr.toString()).toContain('Conflicting Arabic for "Recorded" in ' + shared)
    const twice = join(dir, "twice.json")
    writeFileSync(twice, JSON.stringify({ "Second root": "جذر آخر" }))
    expect(runStrings(dir, join(fixture, "strings.json"), twice).stderr.toString()).toContain('Conflicting Arabic for "Second root"')
    expect(existsSync(join(dir, "strings"))).toBe(false)
  } finally { rmSync(dir, { recursive: true, force: true }) }
})

test("the overview generation runs from explicit directories outside the repository", async () => {
  const work = mkdtempSync(join(tmpdir(), "extra-overview-"))
  try {
    const first = join(work, "first")
    mkdirSync(first)
    await emitOverview(join(studio, "exact"), first)
    const source = join(work, "source")
    cpSync(join(studio, "exact"), source, { recursive: true, filter: file => !file.includes("/node_modules") })
    cpSync(join(first, "ui-build.json"), join(source, "ui-build.json"))
    cpSync(uiPack(join(studio, "exact")), uiPack(source), { recursive: true })
    const output = join(work, "output")
    mkdirSync(output)
    await emitOverview(source, output)
    const overview = readFileSync(join(output, "overview.ts"), "utf8")
    expect(overview).toContain("export const recordSupport = ")
    expect(overview).toContain("export const samplePages = []")
    expect(readdirSync(output).filter(file => file.endsWith(".contract")).sort())
      .toEqual(readdirSync(first).filter(file => file.endsWith(".contract")).sort())
    for (const file of readdirSync(first)) expect(readFileSync(join(output, file), "utf8")).toBe(readFileSync(join(first, file), "utf8"))
  } finally { rmSync(work, { recursive: true, force: true }) }
}, 120000)
