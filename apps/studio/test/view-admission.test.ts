import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { nativeCli } from "../scripts/native-cli.ts"
import type { load } from "../scripts/screen-admission.ts"
import { admitViewPage } from "../scripts/view-admission.ts"

type Artifacts = ReturnType<typeof load>["artifacts"]

const exactDir = resolve(import.meta.dir, "../exact")
const owner = {
  id: "shift-board",
  namespace: "ops",
  source: "Shift",
  file: "src/shifts.norn.ts",
} as const

const baseDomain = [
  'import { Agg, Norn, T } from "@norn/authoring/v2"',
  'export const ops = Norn.domain({ namespace: "ops", version: "1.0.0", scope: ["org", "environment"], access: "ops.read" })',
  'export const read = Norn.access(ops, { id: "read", roles: ["planner"] })',
  'export const Shift = Norn.object(ops, {',
  '  name: "Shift",',
  '  implements: ["core.Process"],',
  '  unique: [["id"]],',
  '  properties: {',
  '    id: T.text({ maxBytes: 64 }),',
  '    title: T.text({ maxBytes: 120 }),',
  '    team: T.text({ maxBytes: 64 }),',
  '    photo: T.text({ maxBytes: 256 }),',
  '    note: T.option(T.text({ maxBytes: 120 })),',
  '    day: T.date(),',
  '    finish_day: T.option(T.date()),',
  '    starts_at: T.instant(),',
  '    ends_at: T.option(T.instant()),',
  '    headcount: T.int({ lo: 0, hi: 1000 }),',
  '    pay: T.decimal({ scale: 2, lo: "0", hi: "100000" }),',
  '    bonus: T.option(T.decimal({ scale: 2, lo: "0", hi: "10000" })),',
  '    active: T.bool(),',
  '  },',
  '})',
  'export const Site = Norn.object(ops, {',
  '  name: "Site",',
  '  implements: ["core.Process"],',
  '  unique: [["id"]],',
  '  properties: {',
  '    id: T.text({ maxBytes: 64 }),',
  '    name: T.text({ maxBytes: 80 }),',
  '    capacity: T.int({ lo: 1, hi: 500 }),',
  '  },',
  '})',
  'export const schedule = Norn.view(ops, {',
  '  id: "schedule",',
  '  from: Shift,',
  '  select: {',
  '    title: s => s.title,',
  '    team: s => s.team,',
  '    photo: s => s.photo,',
  '    note: s => s.note,',
  '    day: s => s.day,',
  '    finish_day: s => s.finish_day,',
  '    starts_at: s => s.starts_at,',
  '    ends_at: s => s.ends_at,',
  '    headcount: s => s.headcount,',
  '    pay: s => s.pay,',
  '    bonus: s => s.bonus,',
  '    active: s => s.active,',
  '  },',
  '})',
  'export const summary = Norn.view(ops, {',
  '  id: "summary",',
  '  from: Shift,',
  '  groupBy: ["team"],',
  '  select: {',
  '    team: s => s.team,',
  '    shifts: Agg.count(),',
  '    total_headcount: Agg.sum("headcount"),',
  '    total_pay: Agg.sum("pay"),',
  '  },',
  '})',
  'export const siteSummary = Norn.view(ops, {',
  '  id: "site_summary",',
  '  from: Site,',
  '  groupBy: ["name"],',
  '  select: {',
  '    name: s => s.name,',
  '    sites: Agg.count(),',
  '    total_capacity: Agg.sum("capacity"),',
  '  },',
  '})',
].join("\n")

const siteOnlyDomain = [
  'import { Agg, Norn, T } from "@norn/authoring/v2"',
  'export const ops = Norn.domain({ namespace: "ops", version: "1.0.0", scope: ["org", "environment"], access: "ops.read" })',
  'export const read = Norn.access(ops, { id: "read", roles: ["planner"] })',
  'export const Site = Norn.object(ops, {',
  '  name: "Site",',
  '  implements: ["core.Process"],',
  '  unique: [["id"]],',
  '  properties: {',
  '    id: T.text({ maxBytes: 64 }),',
  '    team: T.text({ maxBytes: 64 }),',
  '    headcount: T.int({ lo: 0, hi: 1000 }),',
  '    pay: T.decimal({ scale: 2, lo: "0", hi: "100000" }),',
  '  },',
  '})',
  'export const summary = Norn.view(ops, {',
  '  id: "summary",',
  '  from: Site,',
  '  groupBy: ["team"],',
  '  select: {',
  '    team: s => s.team,',
  '    shifts: Agg.count(),',
  '    total_headcount: Agg.sum("headcount"),',
  '    total_pay: Agg.sum("pay"),',
  '  },',
  '})',
].join("\n")

const noSummaryDomain = baseDomain.slice(0, baseDomain.indexOf("export const summary ="))

function pageSource(views: readonly string[], blocks: readonly string[], sourceSymbol = "Shift") {
  const names = [sourceSymbol, ...views].join(", ")
  return [
    'import { Norn } from "@norn/authoring/v2"',
    `import { ${names} } from "../src/shifts.norn.ts"`,
    'import { UI } from "@norn/exact-studio/screens"',
    "",
    "export default Norn.page({",
    `  id: "${owner.id}",`,
    '  title: "Shift overview",',
    `  source: ${sourceSymbol},`,
    '  accent: "emerald",',
    "  view: [",
    ...blocks.map(block => `    ${block},`),
    "  ],",
    "})",
    "",
  ].join("\n")
}

async function runCli(args: string[], cwd: string) {
  const run = Bun.spawn([nativeCli(), ...args, "--org", "local", "--env", "dev"], { cwd, timeout: 14_000, stdout: "pipe", stderr: "pipe" })
  const [out, problem, code] = await Promise.all([new Response(run.stdout).text(), new Response(run.stderr).text(), run.exited])
  if (run.signalCode) throw Error(`norn ${args[0]} in ${cwd} did not finish in 14 seconds`)
  if (code !== 0) throw Error(problem || out)
  return out
}

async function compileAndCheck(root: string, name: string, source: string) {
  const dir = join(root, name)
  const srcDir = join(dir, "src")
  mkdirSync(srcDir, { recursive: true })
  const domainFile = join(srcDir, "shifts.norn.ts")
  writeFileSync(domainFile, source, { mode: 0o600 })
  const compiledText = await runCli(["compile", "--no-cache", domainFile], dir)
  const artifacts = JSON.parse(compiledText) as Artifacts
  const artifactsFile = join(dir, "compiled.json")
  writeFileSync(artifactsFile, compiledText, { mode: 0o600 })
  const report = JSON.parse(
    await runCli(["check", "--artifacts", artifactsFile, "--foundation", "--format", "compact"], dir),
  ) as { admitted?: boolean; receiptSha256?: string }
  expect(report.admitted).toBe(true)
  expect(report.receiptSha256).toMatch(/^[a-f0-9]{64}$/)
  return { artifacts, definition: String(report.receiptSha256) }
}

function withPresentation(
  artifacts: Artifacts,
  target: { kind: "object"; field: string; flag: "hidden" | "technical" } | { kind: "view"; viewId: string; field: string; flag: "hidden" | "technical" },
): Artifacts {
  const copy = structuredClone(artifacts)
  const entity = copy.find(artifact => artifact.artifactId === "ops.Shift.entity")
  const ext = entity?.payload.extensions?.["norn.v2/1.0.0"] as
    | {
        object?: Record<string, unknown>
        views?: Array<Record<string, unknown>>
      }
    | undefined
  if (!ext?.object || !ext.views) throw Error("Missing compiled ops.Shift entity")
  if (target.kind === "object") {
    ext.object.presentation = { fields: { [target.field]: { [target.flag]: true } } }
  } else {
    const view = ext.views.find(row => row.viewId === target.viewId)
    if (!view) throw Error("Missing compiled view " + target.viewId)
    view.presentation = { fields: { [target.field]: { [target.flag]: true } } }
  }
  return copy
}

describe("admitViewPage plain view-only admission", () => {
  let scratch = ""
  let compiled: { artifacts: Artifacts; definition: string }
  let siteCompiled: { artifacts: Artifacts; definition: string }
  let noSummaryCompiled: { artifacts: Artifacts; definition: string }

  beforeAll(async () => {
    scratch = mkdtempSync(join(tmpdir(), "studio-view-admission-"))
    ;[compiled, siteCompiled, noSummaryCompiled] = await Promise.all([
      compileAndCheck(scratch, "base", baseDomain),
      compileAndCheck(scratch, "site-only", siteOnlyDomain),
      compileAndCheck(scratch, "no-summary", noSummaryDomain),
    ])
  }, 30_000)

  afterAll(() => {
    if (scratch) rmSync(scratch, { recursive: true, force: true })
  })

  test("admits a plain view-only page across all six widget kinds and rejects queue or command blocks", () => {
    const code = pageSource(
      ["schedule", "summary"],
      [
        'UI.metrics(summary, { columns: ["shifts", "total_headcount", "total_pay"] })',
        'UI.metrics(schedule, { columns: ["headcount", "pay", "bonus"] })',
        'UI.chart(summary, { label: "team", value: "total_pay", kind: "bar" })',
        'UI.gallery(schedule, { title: "title", image: "photo", subtitle: "note" })',
        'UI.timeline(schedule, { title: "title", start: "day", end: "finish_day", group: "team" })',
        'UI.calendar(schedule, { title: "title", start: "starts_at", end: "ends_at", group: "team" })',
        'UI.roster(schedule, { title: "title", start: "day", group: "team" })',
      ],
    )

    const result = admitViewPage(exactDir, owner, baseDomain, code, compiled.artifacts, compiled.definition)
    expect(result.projection).toEqual({
      id: owner.id,
      title: "Shift overview",
      accent: "emerald",
      source: "ops.Shift",
      definition: compiled.definition,
      widgets: [
        { kind: "metrics", view: "ops.summary", columns: ["shifts", "total_headcount", "total_pay"] },
        { kind: "metrics", view: "ops.schedule", columns: ["headcount", "pay", "bonus"] },
        { kind: "chart", view: "ops.summary", label: "team", value: "total_pay", chartKind: "bar" },
        { kind: "gallery", view: "ops.schedule", title: "title", image: "photo", subtitle: "note" },
        { kind: "timeline", view: "ops.schedule", title: "title", start: "day", end: "finish_day", group: "team" },
        { kind: "calendar", view: "ops.schedule", title: "title", start: "starts_at", end: "ends_at", group: "team" },
        { kind: "roster", view: "ops.schedule", title: "title", start: "day", group: "team" },
      ],
    })
    expect(result.receipt).toMatch(/^sha256:[a-f0-9]{64}$/)
    expect(result.policy).toMatch(/^[a-f0-9]{64}$/)
    expect(result.laws.total).toBeGreaterThan(0)
    expect(result.laws.byEnforcement.enforced).toBe(result.laws.total)

    expect(() =>
      admitViewPage(exactDir, owner, baseDomain, pageSource(["summary"], ["UI.workQueue(8)"]), compiled.artifacts, compiled.definition),
    ).toThrow("Unsupported view widget: workQueue")

    expect(() =>
      admitViewPage(
        exactDir,
        owner,
        baseDomain,
        pageSource(["summary"], ['UI.interaction("ops.record", "record", "queue")']),
        compiled.artifacts,
        compiled.definition,
      ),
    ).toThrow("Unsupported view widget: interaction")

    expect(() =>
      admitViewPage(exactDir, owner, baseDomain, pageSource(["summary"], []), compiled.artifacts, compiled.definition),
    ).toThrow()
  }, 30_000)

  test("rejects unknown, hidden and technical columns from view or object presentation", () => {
    const unknownCases: readonly [string, readonly string[], string][] = [
      ['UI.metrics(summary, { columns: ["missing_metric"] })', ["summary"], "Unknown or hidden view column missing_metric"],
      ['UI.chart(summary, { label: "missing_label", value: "total_pay" })', ["summary"], "Unknown or hidden view column missing_label"],
      ['UI.gallery(schedule, { title: "title", image: "photo", subtitle: "missing_sub" })', ["schedule"], "Unknown or hidden view column missing_sub"],
      ['UI.roster(schedule, { title: "title", start: "day", group: "missing_group" })', ["schedule"], "Unknown or hidden view column missing_group"],
    ]
    for (const [block, views, expected] of unknownCases) {
      expect(() =>
        admitViewPage(exactDir, owner, baseDomain, pageSource(views, [block]), compiled.artifacts, compiled.definition),
      ).toThrow(expected)
    }

    const hiddenCases: readonly [
      Parameters<typeof withPresentation>[1],
      readonly string[],
      string,
      string,
    ][] = [
      [
        { kind: "view", viewId: "ops.summary", field: "total_pay", flag: "hidden" },
        ["summary"],
        'UI.metrics(summary, { columns: ["total_pay"] })',
        "Unknown or hidden view column total_pay",
      ],
      [
        { kind: "view", viewId: "ops.summary", field: "team", flag: "technical" },
        ["summary"],
        'UI.chart(summary, { label: "team", value: "total_pay" })',
        "Unknown or hidden view column team",
      ],
      [
        { kind: "object", field: "photo", flag: "hidden" },
        ["schedule"],
        'UI.gallery(schedule, { title: "title", image: "photo" })',
        "Unknown or hidden view column photo",
      ],
      [
        { kind: "object", field: "day", flag: "technical" },
        ["schedule"],
        'UI.timeline(schedule, { title: "title", start: "day" })',
        "Unknown or hidden view column day",
      ],
      [
        { kind: "object", field: "pay", flag: "hidden" },
        ["summary"],
        'UI.metrics(summary, { columns: ["total_pay"] })',
        "Unknown or hidden view column total_pay",
      ],
    ]
    for (const [presentation, views, block, expected] of hiddenCases) {
      const artifacts = withPresentation(compiled.artifacts, presentation)
      expect(() =>
        admitViewPage(exactDir, owner, baseDomain, pageSource(views, [block]), artifacts, compiled.definition),
      ).toThrow(expected)
    }
  })

  test("rejects invalid column kinds for metrics, chart, gallery and schedule widgets", () => {
    const kindCases: readonly [readonly string[], string, string][] = [
      [["schedule"], 'UI.metrics(schedule, { columns: ["team"] })', "Choose a numeric view column"],
      [["schedule"], 'UI.metrics(schedule, { columns: ["active"] })', "Choose a numeric view column"],
      [["schedule"], 'UI.metrics(schedule, { columns: ["day"] })', "Choose a numeric view column"],
      [["summary"], 'UI.chart(summary, { label: "team", value: "team" })', "Choose a numeric view column"],
      [["schedule"], 'UI.chart(schedule, { label: "title", value: "day" })', "Choose a numeric view column"],
      [["schedule"], 'UI.gallery(schedule, { title: "title", image: "headcount" })', "Choose a text image reference"],
      [["schedule"], 'UI.gallery(schedule, { title: "title", image: "day" })', "Choose a text image reference"],
      [["schedule"], 'UI.gallery(schedule, { title: "title", image: "active" })', "Choose a text image reference"],
      [["schedule"], 'UI.timeline(schedule, { title: "title", start: "title" })', "Choose matching date or instant columns"],
      [["schedule"], 'UI.calendar(schedule, { title: "title", start: "headcount" })', "Choose matching date or instant columns"],
      [["schedule"], 'UI.roster(schedule, { title: "title", start: "day", end: "ends_at" })', "Choose matching date or instant columns"],
      [["schedule"], 'UI.calendar(schedule, { title: "title", start: "starts_at", end: "finish_day" })', "Choose matching date or instant columns"],
      [["schedule"], 'UI.timeline(schedule, { title: "title", start: "day", end: "title" })', "Choose matching date or instant columns"],
    ]
    for (const [views, block, expected] of kindCases) {
      expect(() =>
        admitViewPage(exactDir, owner, baseDomain, pageSource(views, [block]), compiled.artifacts, compiled.definition),
      ).toThrow(expected)
    }
  })

  test("rejects mismatched source, missing or ambiguous views and missing policy", () => {
    const summaryPage = pageSource(["summary"], ['UI.metrics(summary, { columns: ["shifts"] })'])

    expect(() =>
      admitViewPage(
        exactDir,
        owner,
        baseDomain,
        pageSource(["siteSummary"], ['UI.metrics(siteSummary, { columns: ["sites"] })'], "Site"),
        compiled.artifacts,
        compiled.definition,
      ),
    ).toThrow("Expected the registered source")

    expect(() =>
      admitViewPage(
        exactDir,
        owner,
        baseDomain,
        pageSource(["siteSummary"], ['UI.metrics(siteSummary, { columns: ["sites"] })'], "Shift"),
        compiled.artifacts,
        compiled.definition,
      ),
    ).toThrow("Unregistered page import")

    expect(() =>
      admitViewPage(
        exactDir,
        owner,
        baseDomain,
        summaryPage.replace("../src/shifts.norn.ts", "../src/other.norn.ts"),
        compiled.artifacts,
        compiled.definition,
      ),
    ).toThrow("Unregistered page import")

    expect(() =>
      admitViewPage(exactDir, owner, baseDomain, summaryPage, siteCompiled.artifacts, siteCompiled.definition),
    ).toThrow("Missing installed page source")

    const siteSummaryEntity = siteCompiled.artifacts.find(artifact => artifact.artifactId === "ops.Site.entity")
    expect(siteSummaryEntity).toBeDefined()

    const movedViewArtifacts = [
      ...noSummaryCompiled.artifacts.filter(artifact => artifact.artifactId !== "ops.Site.entity"),
      siteSummaryEntity!,
    ]
    expect(() =>
      admitViewPage(exactDir, owner, baseDomain, summaryPage, movedViewArtifacts, compiled.definition),
    ).toThrow("Missing or ambiguous installed view ops.summary")

    expect(() =>
      admitViewPage(exactDir, owner, baseDomain, summaryPage, noSummaryCompiled.artifacts, noSummaryCompiled.definition),
    ).toThrow("Missing or ambiguous installed view ops.summary")

    const ambiguousArtifacts = [
      ...compiled.artifacts.filter(artifact => artifact.artifactId !== "ops.Site.entity"),
      siteSummaryEntity!,
    ]
    expect(() =>
      admitViewPage(exactDir, owner, baseDomain, summaryPage, ambiguousArtifacts, compiled.definition),
    ).toThrow("Missing or ambiguous installed view ops.summary")

    const missingPolicyArtifacts = compiled.artifacts.filter(artifact => artifact.artifactId !== "ops.read.policy")
    expect(() =>
      admitViewPage(exactDir, owner, baseDomain, summaryPage, missingPolicyArtifacts, compiled.definition),
    ).toThrow("Missing or ambiguous view policy")
  })
})
