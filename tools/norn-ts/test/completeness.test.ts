import { expect, test } from "bun:test"
import { spawnSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { pathToFileURL } from "node:url"
import { checker } from "./checker.ts"

const { NORN_BIN: native, NORN_CHECKER_WASM_PKG: pkg } = process.env
if (process.env.CI && (!native || !pkg || !checker)) throw new Error("Client comparison requires the built CLI and WASM checker")

test.each(["commerce", "commerce-windowed", "operations", "publication"])("%s report agrees across the CLI and WASM with unobserved clients left unknown", async journey => {
  if (!native || !pkg || !checker) return
  const { compareClients } = await import(pathToFileURL(join(pkg, "norn_checker_wasm.js")).href)
  if (typeof compareClients !== "function") throw new Error("Missing compareClients export")
  const fixture = (suffix: string) => JSON.parse(readFileSync(join(import.meta.dir, "../../../fixtures/completeness", journey.replace("-windowed", "") + suffix + ".json"), "utf8"))
  const [probe, policy] = [fixture(""), fixture(".policy")]
  const hasWindows = journey !== "commerce"
  if (hasWindows) for (const window of fixture(".windows")) probe.evidence.push({ pins: probe.pins, observations: [], window })
  const dir = mkdtempSync(join(tmpdir(), "norn-comparison-"))
  try {
    const file = join(dir, "comparison.json")
    const cli = (input: string) => {
      writeFileSync(file, input)
      const run = spawnSync(native, ["completeness", file, "--clients"], { encoding: "utf8" })
      expect(run.status).toBe(1)
      return JSON.parse(run.stdout)
    }
    const empty = JSON.stringify({ probe, policy, exercises: [] })
    const [web, local] = [JSON.parse(compareClients(empty)), cli(empty)]
    expect(local).toEqual(web)
    if (journey === "commerce") expect(local.reference).toEqual(fixture(".report"))
    expect(local.reference).toMatchObject({ origin: "synthetic", definitionRevision: probe.pins.definitionRevision })
    const assertParity = (input: string, expected: string[]) => {
      const result = cli(input)
      expect(result).toEqual(JSON.parse(compareClients(input)))
      expect(result.clients.map((c: { verdict: string }) => c.verdict)).toEqual(expected)
      return result.reference
    }
    const compare = (outcomes: Record<string, unknown>) => JSON.stringify({ probe, policy,
      exercises: Object.entries(outcomes).map(([surface, outcome]) => ({ surface, expectedAccess: "allowed", outcome })),
    })
    const paired = compare({ cli: { projection: local.reference }, web: { projection: web.reference } })
    assertParity(paired, ["match", "unknown", "match", "unknown"])
    if (journey === "commerce-windowed") {
      const partial = structuredClone(probe.evidence)
      const settlement = partial.find((b: { window?: { coverage: { assertionId: string }[] } }) =>
        b.window?.coverage.some(c => c.assertionId === "settlement"))
      const incomplete = structuredClone(settlement)
      incomplete.window.gapFree = false
      partial.push(incomplete)
      const input = JSON.stringify({ probe: { ...probe, evidence: partial }, policy, exercises: [
        { surface: "cli", expectedAccess: "allowed", outcome: { evidence: partial.toReversed() } },
        { surface: "web", expectedAccess: "allowed", outcome: { evidence: probe.evidence } },
      ] })
      const report = assertParity(input, ["match", "unknown", "mismatch", "unknown"])
      expect(report.findings).toContainEqual(expect.objectContaining({
        assertionId: "settlement", triggerRef: "instance-5", verdict: "missing_evidence", reason: "incomplete_window",
      }))
    }
    // Replay independently supplied batches. Extra business facts change the
    // history even if no reviewed assertion uses the extra field.
    const [replay, drift, foreign, wider] = Array.from({ length: 4 }, () => structuredClone(probe.evidence))
    replay[0].observations.reverse()
    replay.push(structuredClone(replay[0]))
    for (const batch of drift) for (const event of batch.observations) event.keys.extra = "changed"
    foreign[0].pins.scopeRef = "other-scope"
    if (hasWindows) wider[1].window.throughCommit++
    assertParity(compare({
      cli: { evidence: replay }, web: { evidence: drift }, hosted: { evidence: foreign }, native: { evidence: hasWindows ? wider : [] },
    }), ["match", "mismatch", "mismatch", hasWindows ? "mismatch" : "unknown"])
    // Synthetic denial and projection must both belong to the same reviewed run.
    for (const key of [undefined, ...Object.keys(probe.pins)]) {
      const pins = { ...probe.pins }
      if (key) pins[key] = key === "origin" ? "live" : `other-${key}`
      const citation = { ref: "denial", origin: pins.origin, grade: "runtime-enforced" }
      const input = JSON.stringify({ probe, policy, exercises: [
        { surface: "cli", expectedAccess: "denied", outcome: { deniedRead: { pins, citation } } },
        { surface: "web", expectedAccess: "allowed", outcome: { projection: { ...web.reference, ...pins } } },
      ] })
      const expected = key ? "mismatch" : "match"
      assertParity(input, [expected, "unknown", expected, "unknown"])
    }
    const duplicate = paired.replace('"pins":', '"pins":{},"pins":')
    expect(cli(duplicate)).toMatchObject({ code: "cli.error", message: expect.stringContaining("duplicate JSON key") })
    expect(() => compareClients(duplicate)).toThrow("duplicate JSON key")
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
