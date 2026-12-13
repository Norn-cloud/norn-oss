import { spawnSync } from "../src/runtime-process.ts"
import { Effect } from "effect"
import { environment } from "../src/environment.ts"
const settings = environment("CI", "NORN_BIN", "NORN_CHECKER_WASM_PKG")
import { test } from "bun:test"
import assert from "node:assert/strict"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { checker } from "./checker.ts"

const { NORN_BIN: native, NORN_CHECKER_WASM_PKG: pkg } = settings
if (settings.CI && (!native || !pkg || !checker)) assert.fail("Client comparison requires the built CLI and WASM checker")

test.each(["commerce", "commerce-windowed", "operations", "publication"])("%s report agrees across the CLI and WASM with unobserved clients left unknown", journey => {
  if (!native || !pkg || !checker) return
  const js = join(pkg, "norn_checker_wasm.js")
  const { compareClients } = import.meta.require(js) as { compareClients: (input: string) => string }
  if (typeof compareClients !== "function") assert.fail("Missing compareClients export")
  const fixture = (suffix: string) => JSON.parse(readFileSync(join(import.meta.dir, "../../../fixtures/completeness", journey.replace("-windowed", "") + suffix + ".json"), "utf8"))
  const [probe, policy] = [fixture(""), fixture(".policy")]
  const hasWindows = journey !== "commerce"
  if (hasWindows) for (const window of fixture(".windows")) probe.evidence.push({ pins: probe.pins, observations: [], window })
  const dir = mkdtempSync(join(tmpdir(), "norn-comparison-"))
  Effect.runSync(Effect.ensuring(Effect.sync(() => {
    const file = join(dir, "comparison.json")
    const cli = (input: string) => {
      writeFileSync(file, input)
      const run = spawnSync(native, ["completeness", file, "--clients"], { encoding: "utf8" })
      assert.equal(run.status, 1)
      return JSON.parse(run.stdout)
    }
    const empty = JSON.stringify({ probe, policy, exercises: [] })
    const [web, local] = [JSON.parse(compareClients(empty)), cli(empty)]
    assert.deepEqual(local, web)
    if (journey === "commerce") assert.deepEqual(local.reference, fixture(".report"))
    assert.equal(local.reference.origin, "synthetic")
    assert.equal(local.reference.definitionRevision, probe.pins.definitionRevision)
    const assertParity = (input: string, expected: string[]) => {
      const result = cli(input)
      assert.deepEqual(result, JSON.parse(compareClients(input)))
      assert.deepEqual(result.clients.map((c: { verdict: string }) => c.verdict), expected)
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
      assert(report.findings.some((f: Record<string, string>) => f.assertionId === "settlement" &&
        f.triggerRef === "instance-5" && f.verdict === "missing_evidence" && f.reason === "incomplete_window"))
    }
    const [replay, drift, foreign, wider] = Array.from({ length: 4 }, () => structuredClone(probe.evidence))
    replay[0].observations.reverse()
    replay.push(structuredClone(replay[0]))
    for (const batch of drift) for (const event of batch.observations) event.keys.extra = "changed"
    foreign[0].pins.scopeRef = "other-scope"
    if (hasWindows) wider[1].window.throughCommit++
    assertParity(compare({
      cli: { evidence: replay }, web: { evidence: drift }, hosted: { evidence: foreign }, native: { evidence: hasWindows ? wider : [] },
    }), ["match", "mismatch", "mismatch", hasWindows ? "mismatch" : "unknown"])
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
    const error = cli(duplicate)
    assert.equal(error.code, "cli.error")
    assert.match(error.message, /duplicate JSON key/)
    assert.throws(() => compareClients(duplicate), /duplicate JSON key/)
  }), Effect.sync(() => {
    rmSync(dir, { recursive: true, force: true })
  })))
})
