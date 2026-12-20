import { describe, expect, test } from "bun:test"
import { chmodSync, cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"
import { cashCount } from "../exact/cash-count.ts"
import { receivables } from "../exact/receivables.ts"
import type { WorkPage } from "../exact/work-pages.ts"
import { checkFiles, fileHash, matchesPageRelease, pageRelease } from "../scripts/operations-files.ts"
import { openReleases } from "../scripts/operations-release.ts"
import { hash } from "../scripts/screen-admission.ts"
import { admitWorkPage } from "../scripts/work-admission.ts"

const appDir = resolve(import.meta.dir, "..")
const uiPackDir = resolve(appDir, "../../packs/studio-ui")

const cashDeskViews = `
export const managers = Norn.access(treasury, { id: "managers", roles: ["supervisor"] })
export const tills = Norn.view(treasury, {
  id: "tills", from: CashAccount, access: "treasury.managers", groupBy: ["account_kind"],
  select: { kind: row => row.account_kind, amount: Agg.count() },
  orderBy: [{ column: "kind" }], limit: { default: 10, max: 24 },
})
export const shared = Norn.view(treasury, {
  id: "shared", from: CashAccount, access: "treasury.cash_operations", groupBy: ["account_kind"],
  select: { kind: row => row.account_kind, amount: Agg.count(), highest_shift: Agg.max("shift_number") },
  orderBy: [{ column: "kind" }], limit: { default: 10, max: 24 },
})
`

function replaceOnce(source: string, before: string, after: string) {
  if (source.split(before).length !== 2) throw Error("Missing or ambiguous source fragment")
  return source.replace(before, after)
}

function createCashCountFixture() {
  const root = mkdtempSync(join(tmpdir(), "operations-release-widgets-"))
  const definitions = join(root, "definitions")
  mkdirSync(join(root, "packs"), { recursive: true })
  mkdirSync(definitions, { recursive: true })
  writeFileSync(join(root, "norn.json"), JSON.stringify({
    format: "norn-project/1",
    name: "work",
    foundation: true,
    strictAnchoring: true,
    sources: ["packs/app-cash-count/src"],
    scope: { orgId: "org_demo", environmentId: "dev" },
  }, null, 2) + "\n")
  cpSync(join(appDir, "packs/app-cash-count"), join(root, "packs/app-cash-count"), { recursive: true })
  cpSync(uiPackDir, join(definitions, "studio-ui"), { recursive: true })
  const domainPath = join(root, "packs/app-cash-count/src/cash-desk.norn.ts")
  const screenPath = join(root, "packs/app-cash-count/exact/cash-count.screen.ts")
  const domainSource = replaceOnce(readFileSync(domainPath, "utf8"), "{ E, Norn, T }", "{ Agg, E, Norn, T }") + cashDeskViews
  writeFileSync(domainPath, domainSource)
  const originalScreen = readFileSync(screenPath, "utf8")
  return { root, definitions, screenPath, originalScreen }
}

function screenWithWidgets(original: string, imports: readonly string[], blocks: readonly string[]) {
  const withImports = replaceOnce(original, "{ CashAccount }", `{ CashAccount, ${imports.join(", ")} }`)
  return replaceOnce(withImports, "UI.workQueue(12),", ["UI.workQueue(12),", ...blocks.map(block => `    ${block},`)].join("\n"))
}

async function writeReleaseManifest(root: string, pages: readonly unknown[]) {
  const hashes: Record<string, string> = {}
  for await (const name of new Bun.Glob("**/*").scan({ cwd: root, onlyFiles: true })) {
    if (name !== "release.json") hashes[name] = await fileHash(join(root, name))
  }
  writeFileSync(join(root, "release.json"), JSON.stringify({
    version: 1,
    platform: process.platform,
    arch: process.arch,
    interface: "a".repeat(64),
    pages,
    hashes,
  }, null, 2) + "\n")
}

function writeReleaseFile(root: string, file: string, content: string, mode?: number) {
  const full = join(root, file)
  mkdirSync(dirname(full), { recursive: true })
  writeFileSync(full, content)
  if (mode !== undefined) chmodSync(full, mode)
}

describe("Operations release versions", () => {
  test("previews privately, publishes with a digest and revision guard, and rolls back as a new revision", () => {
    const home = mkdtempSync(join(tmpdir(), "operations-release-"))
    const dir = resolve(import.meta.dir, "../exact")
    const adapters = [cashCount, receivables]
    const sourcePath = join(dir, "../packs/app-receivables/exact/receivables.screen.ts")
    const original = readFileSync(sourcePath, "utf8")
    const candidate = replaceOnce(
      replaceOnce(
        replaceOnce(
          replaceOnce(original, 'title: "Receivables"', 'title: "Deposit review"'),
          'accent: "indigo"', 'accent: "emerald"'),
        "UI.workQueue(12)", "UI.workQueue(16)"),
      'UI.interaction("receivables.request_evidence", "record", "record")',
      'UI.interaction("receivables.request_evidence", "record", "queue")')
    const releases = openReleases(home, dir, adapters)
    try {
      const installed = releases.snapshot()
      expect(installed.revision).toBe("1")
      expect(installed.pages.map(page => page.id)).toEqual(["cash-count", "receivables"])

      const preview = releases.preview("receivables", candidate)
      expect(preview.changes).toEqual(["title", "accent", "queueSize", "destinations"])
      expect(preview.impact.widgets).toEqual({ before: [], after: [] })
      expect(preview.impact.destinations).toEqual([
        { action: "receivables.request_evidence", before: "record", after: "queue" },
      ])
      expect(releases.revision()).toBe("1")
      expect(releases.pages().find(page => page.id === "receivables")?.title).toBe("Receivables")

      const published = releases.publish("receivables", candidate, preview.digest,
        preview.expectedRevision, preview.currentHash)
      expect(published.revision).toBe("2")
      expect(releases.snapshot().pages.find(page => page.id === "receivables")?.title).toBe("Deposit review")
      expect(() => releases.publish("receivables", candidate, preview.digest,
        preview.expectedRevision, preview.currentHash)).toThrow("Page preview approval is stale")

      const changedBinding = replaceOnce(candidate, "receivables.request_evidence", "receivables.request_unknown")
      expect(() => releases.preview("receivables", changedBinding)).toThrow()

      const rollback = releases.previewRollback("1")
      expect(rollback.changedPages).toEqual(["receivables"])
      const restored = releases.rollback("1", rollback.digest, rollback.expectedRevision, rollback.currentHash)
      expect(restored.revision).toBe("3")
      expect(releases.snapshot().pages.find(page => page.id === "receivables")?.title).toBe("Receivables")
      expect(releases.history().map(entry => entry.operation)).toEqual(["install", "publish", "rollback"])
    } finally {
      releases.close()
    }

    const reopened = openReleases(home, dir, adapters)
    try {
      expect(reopened.revision()).toBe("3")
      expect(reopened.pages().find(page => page.id === "receivables")?.title).toBe("Receivables")
    } finally {
      reopened.close()
      rmSync(home, { recursive: true, force: true })
    }
  }, 60_000)

  test("previews widget additions and edits with before/after impact, binds publish digest, and rolls back cleanly", () => {
    const fixture = createCashCountFixture()
    const home = mkdtempSync(join(tmpdir(), "operations-release-home-"))
    const initialWidgetsSource = screenWithWidgets(fixture.originalScreen, ["tills"], [
      'UI.metrics(tills, { columns: ["amount"] })',
      'UI.chart(tills, { label: "kind", value: "amount", kind: "bar" })',
    ])
    const editedWidgetsSource = screenWithWidgets(fixture.originalScreen, ["tills", "shared"], [
      'UI.metrics(shared, { columns: ["amount", "highest_shift"] })',
      'UI.chart(tills, { label: "kind", value: "amount", kind: "line" })',
    ])
    const expectedV2Widgets: NonNullable<WorkPage["widgets"]> = [
      { kind: "metrics", view: "treasury.tills", columns: ["amount"] },
      { kind: "chart", view: "treasury.tills", label: "kind", value: "amount", chartKind: "bar" },
    ]
    const expectedV3Widgets: NonNullable<WorkPage["widgets"]> = [
      { kind: "metrics", view: "treasury.shared", columns: ["amount", "highest_shift"] },
      { kind: "chart", view: "treasury.tills", label: "kind", value: "amount", chartKind: "line" },
    ]
    try {
      const releases = openReleases(home, fixture.definitions, [cashCount])
      try {
        expect(releases.snapshot().pages[0]?.widgets).toBeUndefined()

        const addPreview = releases.preview("cash-count", initialWidgetsSource)
        expect(addPreview.changes).toEqual(["widgets"])
        expect(addPreview.impact.widgets).toEqual({ before: [], after: expectedV2Widgets })
        expect(addPreview.page.widgets).toEqual(expectedV2Widgets)
        expect(() => releases.publish("cash-count", editedWidgetsSource, addPreview.digest,
          addPreview.expectedRevision, addPreview.currentHash)).toThrow("Page preview approval is stale")

        const v2 = releases.publish("cash-count", initialWidgetsSource, addPreview.digest,
          addPreview.expectedRevision, addPreview.currentHash)
        expect(v2.revision).toBe("2")
        expect(releases.snapshot().pages[0]?.widgets).toEqual(expectedV2Widgets)

        const unchanged = releases.preview("cash-count", initialWidgetsSource)
        expect(unchanged.changes).toEqual([])
        expect(unchanged.impact.widgets).toEqual({ before: expectedV2Widgets, after: expectedV2Widgets })

        const editPreview = releases.preview("cash-count", editedWidgetsSource)
        expect(editPreview.changes).toEqual(["widgets"])
        expect(editPreview.impact.widgets).toEqual({ before: expectedV2Widgets, after: expectedV3Widgets })
        editPreview.impact.widgets.before.pop()
        expect(releases.snapshot().pages[0]?.widgets).toEqual(expectedV2Widgets)

        const invalidWidgetSource = replaceOnce(editedWidgetsSource, 'value: "amount"', 'value: "kind"')
        expect(() => releases.preview("cash-count", invalidWidgetSource)).toThrow(/numeric/)

        const v3 = releases.publish("cash-count", editedWidgetsSource, editPreview.digest,
          editPreview.expectedRevision, editPreview.currentHash)
        expect(v3.revision).toBe("3")
        expect(releases.snapshot().pages[0]?.widgets).toEqual(expectedV3Widgets)

        const rollbackToV2 = releases.previewRollback("2")
        expect(rollbackToV2.changedPages).toEqual(["cash-count"])
        expect(rollbackToV2.pages[0]?.widgets).toEqual(expectedV2Widgets)
        const v4 = releases.rollback("2", rollbackToV2.digest, rollbackToV2.expectedRevision, rollbackToV2.currentHash)
        expect(v4.revision).toBe("4")
        expect(releases.snapshot().pages[0]?.widgets).toEqual(expectedV2Widgets)

        const rollbackToV1 = releases.previewRollback("1")
        expect(rollbackToV1.changedPages).toEqual(["cash-count"])
        expect(rollbackToV1.pages[0]?.widgets).toBeUndefined()
        const v5 = releases.rollback("1", rollbackToV1.digest, rollbackToV1.expectedRevision, rollbackToV1.currentHash)
        expect(v5.revision).toBe("5")
        expect(releases.snapshot().pages[0]?.widgets).toBeUndefined()
      } finally {
        releases.close()
      }

      const reopened = openReleases(home, fixture.definitions, [cashCount])
      try {
        expect(reopened.revision()).toBe("5")
        expect(reopened.snapshot().pages[0]?.widgets).toBeUndefined()
        const restoreV3 = reopened.previewRollback("3")
        expect(restoreV3.changedPages).toEqual(["cash-count"])
        expect(restoreV3.pages[0]?.widgets).toEqual(expectedV3Widgets)
        const v6 = reopened.rollback("3", restoreV3.digest, restoreV3.expectedRevision, restoreV3.currentHash)
        expect(v6.revision).toBe("6")
        expect(reopened.snapshot().pages[0]?.widgets).toEqual(expectedV3Widgets)
      } finally {
        reopened.close()
      }
    } finally {
      rmSync(home, { recursive: true, force: true })
      rmSync(fixture.root, { recursive: true, force: true })
    }
  }, 60_000)

  test("records conditional widgetReceipt for packaged pages, retains no-widget compatibility, and rejects missing or malformed widget receipts", async () => {
    const fixture = createCashCountFixture()
    const withWidgetsSource = screenWithWidgets(fixture.originalScreen, ["tills"], [
      'UI.metrics(tills, { columns: ["amount"] })',
      'UI.chart(tills, { label: "kind", value: "amount", kind: "bar" })',
    ])
    try {
      const admittedWithWidgets = admitWorkPage(fixture.definitions, cashCount, withWidgetsSource)
      const admittedNoWidgets = admitWorkPage(fixture.definitions, cashCount, fixture.originalScreen)
      expect(admittedWithWidgets.projection.widgets?.length).toBe(2)
      expect(admittedWithWidgets.widgetReceipt).toMatch(/^sha256:[a-f0-9]{64}$/)
      expect(admittedNoWidgets.projection.widgets).toBeUndefined()
      expect(admittedNoWidgets.widgetReceipt).toBeUndefined()

      const widgetContent = hash(admittedWithWidgets.projection)
      const plainContent = hash(admittedNoWidgets.projection)
      const widgetEntry = pageRelease("cash-count", admittedWithWidgets, widgetContent)
      expect(widgetEntry).toEqual({
        id: "cash-count",
        definition: admittedWithWidgets.projection.definition,
        content: widgetContent,
        receipt: admittedWithWidgets.receipt,
        widgetReceipt: admittedWithWidgets.widgetReceipt!,
      })

      const plainEntry = pageRelease("cash-count", admittedNoWidgets, plainContent)
      expect(plainEntry).toEqual({
        id: "cash-count",
        definition: admittedNoWidgets.projection.definition,
        content: plainContent,
        receipt: admittedNoWidgets.receipt,
      })
      expect(Object.hasOwn(plainEntry, "widgetReceipt")).toBe(false)
      const anotherDecision=admitWorkPage(fixture.definitions,cashCount,withWidgetsSource)
      const reread=pageRelease("cash-count",anotherDecision,hash(anotherDecision.projection))
      expect(matchesPageRelease(widgetEntry,reread)).toBe(true)
      const {widgetReceipt,...missing}=reread
      expect(matchesPageRelease(widgetEntry,missing)).toBe(false)
      expect(matchesPageRelease(plainEntry,{...plainEntry,widgetReceipt:widgetReceipt!})).toBe(false)
      expect(matchesPageRelease(widgetEntry,{...reread,content:plainContent})).toBe(false)
      expect(matchesPageRelease(widgetEntry,{...reread,definition:"1".repeat(64)})).toBe(false)

      expect(() => pageRelease("cash-count", {
        projection: admittedWithWidgets.projection,
        receipt: admittedWithWidgets.receipt,
      }, widgetContent)).toThrow("Missing widget receipt for packaged page cash-count")
      expect(() => pageRelease("cash-count", {
        projection: admittedWithWidgets.projection,
        receipt: admittedWithWidgets.receipt,
        widgetReceipt: "",
      }, widgetContent)).toThrow("Missing widget receipt for packaged page cash-count")
      expect(() => pageRelease("cash-count", {
        projection: admittedWithWidgets.projection,
        receipt: admittedWithWidgets.receipt,
        widgetReceipt: "sha256:bad",
      }, widgetContent)).toThrow("Invalid packaged page release metadata cash-count")
      expect(() => pageRelease("cash-count", {
        projection: admittedNoWidgets.projection,
        receipt: admittedNoWidgets.receipt,
        widgetReceipt: admittedWithWidgets.widgetReceipt,
      }, plainContent)).toThrow("Unexpected widget receipt for packaged page cash-count")

      writeReleaseFile(fixture.root, "bin/norn", "native", 0o755)
      writeReleaseFile(fixture.root, "work.js", "")
      writeReleaseFile(fixture.root, "web/index.html", "")
      writeReleaseFile(fixture.root, "web/routes.json", JSON.stringify({ base: "/work/", origin: "https://studio.example.com" }))

      await writeReleaseManifest(fixture.root, [widgetEntry])
      const checkedWithWidget = await checkFiles(fixture.root)
      expect(checkedWithWidget.pages).toEqual([widgetEntry])

      await writeReleaseManifest(fixture.root, [plainEntry])
      const checkedWithoutWidget = await checkFiles(fixture.root)
      expect(checkedWithoutWidget.pages).toEqual([plainEntry])
      expect(Object.hasOwn(checkedWithoutWidget.pages[0]!, "widgetReceipt")).toBe(false)

      for (const badReceipt of ["", "a".repeat(64), "sha256:1234", "sha256:" + "A".repeat(64), null]) {
        await writeReleaseManifest(fixture.root, [{ ...widgetEntry, widgetReceipt: badReceipt }])
        await expect(checkFiles(fixture.root)).rejects.toThrow("Invalid Work release manifest")
      }
    } finally {
      rmSync(fixture.root, { recursive: true, force: true })
    }
  }, 60_000)
})
