import { Effect } from "effect"
import { environment } from "../src/environment.ts"
const settings = environment("CI")
import { test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync, mkdtempSync, writeFileSync, rmSync } from "../src/file-system.ts"
import { join } from "node:path"
import { L } from "../src/builder/index.ts"
import { canonicalJson } from "../src/canonical.ts"
import { compileDefinitionFiles, compileDefinitions } from "../src/native-compiler.ts"
import { fromStatement, toStatement, parseSentence, renderSentence, serializeStatement, parseStatement } from "../src/law-statement.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { checker, CHECKER_PKG_ENV } from "./checker.ts"
if (!checker && settings.CI) assert.fail(`${CHECKER_PKG_ENV} is required in CI`)
const ROOT = join(TOOL_ROOT, "..", "..", "fixtures/law-ir")
const goldens = JSON.parse(readFileSync(join(ROOT, "laws.json"), "utf8")) as Array<{ artifactId: string; name: string; version: string; payload: L.LawIR; dependencies: L.LawDef["dependencies"] }>
const statements = JSON.parse(readFileSync(join(ROOT, "statements.json"), "utf8")) as unknown[]
const options = { scope: { orgId: "org_demo", environmentId: "dev" }, sourcePath: "fixtures/law-ir/laws.source.ts" }

test("TS, builder, LawIR and structured statement goldens are byte identical", () => {
  const compiled = compileDefinitions(join(ROOT, "laws.source.ts"), options)
  if (!compiled.ok) assert.fail(JSON.stringify(compiled.diagnostics))
  assert.equal(canonicalJson(compiled.artifacts), canonicalJson(goldens))
  for (const [index, golden] of goldens.entries()) {
    const meta = { id: golden.artifactId, title: golden.name, version: golden.version, law: golden.payload, dependencies: golden.dependencies }
    assert.equal(canonicalJson(L.lowerLaw(L.law(meta), options).artifact), canonicalJson(golden))
    const statement = toStatement(golden.payload)
    assert.equal(canonicalJson(JSON.parse(serializeStatement(statement))), canonicalJson(statements[index]))
    assert.equal(canonicalJson(fromStatement(parseStatement(serializeStatement(statement)))), canonicalJson(golden.payload))
    assert.deepEqual(fromStatement(parseSentence(renderSentence(statement), statement.metadata)), golden.payload)
  }
  const dir = mkdtempSync(join(ROOT, "printed-"))
  Effect.runSync(Effect.ensuring(Effect.sync(() => {
    const paths = goldens.map((golden, index) => {
      const source = join(dir, `law-${index}.ts`)
      writeFileSync(source, L.printLaw({ id: golden.artifactId, title: golden.name, version: golden.version, law: golden.payload, dependencies: golden.dependencies }))
      return source
    })
    const printed = compileDefinitionFiles(paths, options)
    for (const [index, result] of printed.entries()) {
      if (!result.ok) assert.fail(JSON.stringify(result.diagnostics))
      assert.equal(canonicalJson(result.artifacts[0]), canonicalJson(goldens[index]))
    }
  }), Effect.sync(() => { rmSync(dir, { recursive: true, force: true }) })))

  if (checker) {
    const entities = JSON.parse(readFileSync(join(ROOT, "entities.json"), "utf8")) as unknown[]
    const checked = checker.checkArtifactSet([...entities, ...compiled.artifacts])
    assert.deepEqual(checked.diagnostics.diagnostics, []); assert.equal(checked.admitted, true)
  }
}, 30_000)
