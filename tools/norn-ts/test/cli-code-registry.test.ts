import { test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync } from "../src/file-system.ts"
import { resolve } from "node:path"
import { toolEmissions } from "../src/cli-code-registry.ts"
import { registeredCodes } from "../src/cli-diagnostic.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { Effect, checkOracle, checkProperty } from "./property.ts"

const snapshot = readFileSync(resolve(TOOL_ROOT, "generated/diagnostics.json"), "utf8")
const records = (JSON.parse(snapshot) as { codes: { code: string }[] }).codes
const registered = new Set(records.map(record => record.code))
const emitted = toolEmissions()

test("the CLI emits exactly the cli codes the Rust conformance registry declares", () => Effect.runPromise(checkOracle(
  "a code is emitted by the tool iff the registry declares it",
  [...new Set([...records.map(record => record.code).filter(code => code.startsWith("cli.")), ...emitted])].sort(),
  { oracle: code => Effect.succeed(registered.has(code)), subject: code => Effect.succeed(emitted.has(code)) },
)))

test("the CLI loader preserves the compiled registry in order", () => Effect.runPromise(checkOracle(
  "every compiled diagnostic is exposed exactly once with its guidance",
  [records],
  {
    oracle: rows => Effect.succeed(rows),
    subject: () => Effect.succeed([...registeredCodes().values()]),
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
