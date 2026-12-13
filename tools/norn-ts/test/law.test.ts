import { environment } from "../src/environment.ts"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync, mkdtempSync, writeFileSync, rmSync } from "../src/file-system.ts"
import { join } from "node:path"
import { L } from "../src/builder/index.ts"
import { canonicalJson } from "../src/canonical.ts"
import { compileDefinitions } from "../src/native-compiler.ts"
import { fromStatement, toStatement, parseSentence, renderSentence, serializeStatement, parseStatement } from "../src/law-statement.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { checker, CHECKER_PKG_ENV } from "./checker.ts"
import { Effect, checkContract, checkOracle } from "./property.ts"

const settings = environment("CI")
if (!checker && settings.CI) assert.fail(`${CHECKER_PKG_ENV} is required in CI`)
const ROOT = join(TOOL_ROOT, "..", "..", "fixtures/law-ir")
type Golden = { artifactId: string; name: string; version: string; payload: L.LawIR; dependencies: L.LawDef["dependencies"] }
const goldens = JSON.parse(readFileSync(join(ROOT, "laws.json"), "utf8")) as Golden[]
const statements = JSON.parse(readFileSync(join(ROOT, "statements.json"), "utf8")) as unknown[]
const options = { scope: { orgId: "org_demo", environmentId: "dev" }, sourcePath: "fixtures/law-ir/laws.source.ts" }
const compiled = compileDefinitions(join(ROOT, "laws.source.ts"), options)
const artifacts = compiled.ok ? compiled.artifacts : []
const meta = (golden: Golden) => ({ id: golden.artifactId, title: golden.name, version: golden.version, law: golden.payload, dependencies: golden.dependencies })

const printed = (golden: Golden) => Effect.acquireUseRelease(
  Effect.sync(() => mkdtempSync(join(ROOT, "printed-"))),
  dir => Effect.sync(() => {
    const source = join(dir, "law.ts")
    writeFileSync(source, L.printLaw(meta(golden)))
    const result = compileDefinitions(source, options)
    if (!result.ok) assert.fail(JSON.stringify(result.diagnostics))
    return canonicalJson(result.artifacts[0]!)
  }),
  dir => Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
)

test("TS source, builder, printer and structured statements reproduce every LawIR golden", () => Effect.runPromise(checkOracle(
  "each golden law is the fixed point of every authoring surface",
  goldens.map((golden, index) => ({ golden, index })),
  {
    oracle: ({ golden, index }) => Effect.succeed({
      source: canonicalJson(golden), builder: canonicalJson(golden), printed: canonicalJson(golden),
      statement: canonicalJson(statements[index]), parsed: canonicalJson(golden.payload), sentence: golden.payload,
    }),
    subject: ({ golden, index }) => printed(golden).pipe(Effect.map(print => {
      const statement = toStatement(golden.payload)
      return {
        source: artifacts[index] === undefined ? "missing" : canonicalJson(artifacts[index]!),
        builder: canonicalJson(L.lowerLaw(L.law(meta(golden)), options).artifact),
        printed: print,
        statement: canonicalJson(JSON.parse(serializeStatement(statement))),
        parsed: canonicalJson(fromStatement(parseStatement(serializeStatement(statement)))),
        sentence: fromStatement(parseSentence(renderSentence(statement), statement.metadata)),
      }
    })),
  },
)), 60_000)

test.skipIf(!checker)("the Rust checker admits the compiled laws with their entities", () => Effect.runPromise(checkContract(
  "the compiled law set and its entity base admit without diagnostics",
  [[...JSON.parse(readFileSync(join(ROOT, "entities.json"), "utf8")) as unknown[], ...artifacts]],
  set => Effect.sync(() => checker!.checkArtifactSet(set)),
  (set, checked) => Effect.sync(() => {
    assert.equal(set.length > artifacts.length && artifacts.length === goldens.length, true, JSON.stringify(compiled))
    assert.deepEqual(checked.diagnostics.diagnostics, [])
    assert.equal(checked.admitted, true)
  }),
)))
