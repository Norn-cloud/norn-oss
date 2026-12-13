import { environment } from "../src/environment.ts"
const settings = environment("NORN_BLESS")
import { test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync, readdirSync, writeFileSync } from "../src/file-system.ts"
import { resolve } from "node:path"
import { missingCliEmissions, toolEmissions } from "../src/cli-code-registry.ts"
import { registeredCodes } from "../src/cli-diagnostic.ts"
import { TOOL_ROOT } from "../src/profile.ts"

test("cli_registry_requires_actual_emissions", () => {
  const directory = resolve(TOOL_ROOT, "../../crates/norn-checker/conformance/diagnostic-codes")
  const registered = readdirSync(directory).map(file => JSON.parse(readFileSync(resolve(directory, file), "utf8")).code as string)
  const emitted = toolEmissions()
  assert.deepEqual(missingCliEmissions(registered, emitted), [])
  assert.deepEqual([...emitted].filter(code => !registered.includes(code)), [])
})

test("cli_diagnostics_snapshot_is_the_registry", () => {
  const conformance = resolve(TOOL_ROOT, "../../crates/norn-checker/conformance")
  const guidance = new Map((JSON.parse(readFileSync(resolve(conformance, "diagnostic-guidance.json"), "utf8")) as Array<{ code: string; fix?: string; no_fix?: string }>)
    .map((entry) => [entry.code, entry] as const))
  const expected = readdirSync(resolve(conformance, "diagnostic-codes")).sort()
    .map((file) => JSON.parse(readFileSync(resolve(conformance, "diagnostic-codes", file), "utf8")) as { code: string; tier: string; severity: string; message: string })
    .map((record) => ({ code: record.code, tier: record.tier, severity: record.severity, message: record.message,
      fix: guidance.get(record.code)?.fix ?? null, no_fix: guidance.get(record.code)?.no_fix ?? null }))
  const snapshot = resolve(TOOL_ROOT, "generated/diagnostics.json")
  if (settings.NORN_BLESS === "1") writeFileSync(snapshot, `${JSON.stringify({ codes: expected }, null, 2)}\n`)
  assert.deepEqual(JSON.parse(readFileSync(snapshot, "utf8")), { codes: expected })
  assert.equal(registeredCodes().size, expected.length)
  for (const code of toolEmissions()) {
    const entry = registeredCodes().get(code)
    assert(typeof entry?.fix === "string" || typeof entry?.no_fix === "string", code)
  }
})
