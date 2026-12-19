import { describe, expect, test } from "bun:test"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { cashCount } from "../exact/cash-count.ts"
import { receivables } from "../exact/receivables.ts"
import { openReleases } from "../scripts/operations-release.ts"

function replaceOnce(source: string, before: string, after: string) {
  if (source.split(before).length !== 2) throw Error("Missing or ambiguous source fragment")
  return source.replace(before, after)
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
  })
})
