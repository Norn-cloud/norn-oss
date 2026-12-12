import { expect, test } from "bun:test"
import { spawnSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { pathToFileURL } from "node:url"
import { checker } from "./checker.ts"

const native = process.env.NORN_BIN
const pkg = process.env.NORN_CHECKER_WASM_PKG
if (process.env.CI && (!native || !pkg || !checker)) throw new Error("Client comparison requires the built CLI and WASM checker")

test.each(["commerce", "operations", "publication"])("%s report agrees across the CLI and WASM with unobserved clients left unknown", async journey => {
  if (!native || !pkg || !checker) return
  const abi: unknown = await import(pathToFileURL(join(pkg, "norn_checker_wasm.js")).href)
  if (!abi || typeof abi !== "object" || !("compareClients" in abi) || typeof abi.compareClients !== "function") {
    throw new Error("Missing compareClients export")
  }
  const { compareClients } = abi
  const fixture = (suffix: string) => JSON.parse(readFileSync(join(import.meta.dir, "../../../fixtures/completeness", journey + suffix + ".json"), "utf8"))
  const probe = fixture("")
  const policy = journey === "commerce" ? undefined : fixture(".policy")
  if (policy) for (const window of fixture(".windows")) probe.evidence.push({ pins: probe.pins, observations: [], window })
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
    const web = JSON.parse(compareClients(empty))
    const local = cli(empty)
    expect(local).toEqual(web)
    if (journey === "commerce") expect(local.reference).toEqual(fixture(".report"))
    expect(local.reference).toMatchObject({ origin: "synthetic", definitionRevision: probe.pins.definitionRevision })
    const exercises = [local, web].map(({ reference }, i) => ({
      surface: i === 0 ? "cli" : "web", expectedAccess: "allowed", outcome: { projection: reference },
    }))
    const paired = JSON.stringify({ probe, policy, exercises })
    const result = cli(paired)
    expect(result).toEqual(JSON.parse(compareClients(paired)))
    expect(result.clients.map((c: { verdict: string }) => c.verdict)).toEqual(["match", "unknown", "match", "unknown"])
    // Synthetic denial and projection must both belong to the same reviewed run.
    for (const key of [undefined, ...Object.keys(probe.pins)]) {
      const pins = { ...probe.pins }
      if (key) pins[key] = key === "origin" ? "live" : `other-${key}`
      const citation = { ref: "denial", origin: pins.origin, grade: "runtime-enforced" }
      const input = JSON.stringify({ probe, policy, exercises: [
        { surface: "cli", expectedAccess: "denied", outcome: { deniedRead: { pins, citation } } },
        { surface: "web", expectedAccess: "allowed", outcome: { projection: { ...web.reference, ...pins } } },
      ] })
      const compared = cli(input)
      expect(compared).toEqual(JSON.parse(compareClients(input)))
      const expected = key ? "mismatch" : "match"
      expect(compared.clients.map((c: { verdict: string }) => c.verdict)).toEqual([expected, "unknown", expected, "unknown"])
    }
    const duplicate = paired.replace('"pins":', '"pins":{},"pins":')
    expect(cli(duplicate)).toMatchObject({ code: "cli.error", message: expect.stringContaining("duplicate JSON key") })
    expect(() => compareClients(duplicate)).toThrow("duplicate JSON key")
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
