import { environment } from "../src/environment.ts"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync, readdirSync, writeFileSync } from "../src/file-system.ts"
import { resolve } from "node:path"
import { toolEmissions } from "../src/cli-code-registry.ts"
import { registeredCodes } from "../src/cli-diagnostic.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { Effect, checkOracle, checkProperty } from "./property.ts"

const settings = environment("NORN_BLESS")
const conformance = resolve(TOOL_ROOT, "../../crates/norn-checker/conformance")
const records = readdirSync(resolve(conformance, "diagnostic-codes")).sort()
  .map(file => JSON.parse(readFileSync(resolve(conformance, "diagnostic-codes", file), "utf8")) as { code: string; tier: string; severity: string; message: string })
const guidance = new Map((JSON.parse(readFileSync(resolve(conformance, "diagnostic-guidance.json"), "utf8")) as Array<{ code: string; fix?: string; no_fix?: string }>)
  .map(entry => [entry.code, entry] as const))
const expected = records.map(record => ({ code: record.code, tier: record.tier, severity: record.severity, message: record.message,
  fix: guidance.get(record.code)?.fix ?? null, no_fix: guidance.get(record.code)?.no_fix ?? null }))
const sorted = (value: unknown): unknown => Array.isArray(value)
  ? value.map(sorted)
  : value !== null && typeof value === "object"
    ? Object.fromEntries(Object.entries(value).sort(([left], [right]) => Buffer.compare(Buffer.from(left), Buffer.from(right))).map(([key, item]) => [key, sorted(item)]))
    : value
const snapshotPath = resolve(TOOL_ROOT, "generated/diagnostics.json")
const rendered = `${JSON.stringify(sorted({ codes: expected }), null, 2)}\n`
if (settings.NORN_BLESS === "1") writeFileSync(snapshotPath, rendered)
const snapshotText = readFileSync(snapshotPath, "utf8")
const snapshot = (JSON.parse(snapshotText) as { codes: unknown[] }).codes
const registered = new Set(records.map(record => record.code))
const emitted = toolEmissions()

test("the CLI emits exactly the cli codes the Rust conformance registry declares", () => Effect.runPromise(checkOracle(
  "a code is emitted by the tool iff the registry declares it",
  [...new Set([...records.map(record => record.code).filter(code => code.startsWith("cli.")), ...emitted])].sort(),
  { oracle: code => Effect.succeed(registered.has(code)), subject: code => Effect.succeed(emitted.has(code)) },
)))

test("the diagnostics snapshot is the Rust registry joined with its guidance", () => Effect.runPromise(checkOracle(
  "the diagnostics snapshot bytes and rows equal the sorted conformance registry",
  Array.from({ length: Math.max(expected.length, snapshot.length) }, (_, index) => index),
  {
    oracle: index => Effect.succeed({ bytes: rendered, row: expected[index] }),
    subject: index => Effect.succeed({ bytes: snapshotText, row: snapshot[index] }),
  },
)))

test("every emitted code carries fix guidance or an explicit no-fix reason", () => Effect.runPromise(checkProperty(
  "emitted codes resolve to guided registry entries",
  [...emitted].sort(),
  code => Effect.sync(() => {
    const entry = registeredCodes().get(code)
    assert(typeof entry?.fix === "string" || typeof entry?.no_fix === "string", code)
  }),
)))
