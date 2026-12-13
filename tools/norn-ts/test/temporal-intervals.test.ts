import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { compileDefinitions } from "../src/native-compiler.ts"
import { checkPack, compilePack } from "../src/pack.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { checker } from "./checker.ts"

const REPO = resolve(TOOL_ROOT, "../..")

function withTempDir<T>(fn: (dir: string) => T): T {
  const dir = mkdtempSync(join(tmpdir(), "norn-temporal-intervals-"))
  try {
    return fn(dir)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

test("exposes temporal ops in @norn/authoring with typed CoreProgram lowering", () => {
  const file = join(TOOL_ROOT, "fixtures/temporal/temporal.ts")
  const compiled = compileDefinitions(file, { scope: { orgId: "o1", environmentId: "dev" }, sourcePath: "temporal.ts" }, {}, { forbidUnsafeZen: true })
  if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics, null, 2))
  expect(compiled.warnings).toEqual([])
  const rule = compiled.artifacts[0] as any
  const tableNode = rule.payload.graph.nodes.find((n: any) => n.type === "decisionTableNode")
  const row = tableNode.content.rules[0]
  const byKey = Object.fromEntries(tableNode.content.outputs.map((o: any) => [o.field, JSON.stringify(row[o.id])]))

  expect(byKey.before).toContain('"kind":"bin","fun":"lt"')
  expect(byKey.at_or_before).toContain('"kind":"bin","fun":"le"')
  expect(byKey.not_before).toContain('"kind":"if"')
  expect(byKey.shifted_ts).toContain('"kind":"add-seconds"')
  expect(byKey.span_days).toContain('"kind":"days-between"')
  expect(byKey.shifted_day).toContain('"kind":"add-days"')
  expect(byKey.overlaps).toContain('"kind":"intervals-overlap"')
  expect(byKey.resolved).toContain('"kind":"resolve-local-timestamp"')
  expect(byKey.resolved_before_end).toContain('"kind":"resolve-local-timestamp"')
  expect(byKey.resolved_before_end).toContain('"kind":"add-seconds"')
})

test.each([".", "registry/packs/demo"])("legacy string invariants are rejected in %s", folder => {
  withTempDir((dir) => {
    const source = `import { Schema } from "effect"
import { Norn } from "@norn/authoring"
export const Shift = Norn.interfaceType({ name: "demo.Shift", title: "Shift", version: "0.1.0", properties: Schema.Struct({ id: Schema.String, hours: Schema.Int }), invariants: [{ id: "positive_hours", message: "hours must be positive", expression: Norn.unsafeZen<boolean>("self.hours > 0") }] })`
    const registryDir = join(dir, folder)
    mkdirSync(registryDir, { recursive: true })
    writeFileSync(join(registryDir, "escape.ts"), source)
    expect(compilePack(registryDir, { scope: { orgId: "o1", environmentId: "dev" }, root: dir }).ok).toBe(false)
  })
})

test("two unrelated domains (HR shifts + equipment maintenance booking) share core.TimeInterval without unsafeZen", () => {
  const dir = join(TOOL_ROOT, "fixtures/intervals")
  const compiled = compilePack(dir, { scope: { orgId: "o1", environmentId: "dev" }, root: dir, forbidUnsafeZen: true })
  if (!compiled.ok) throw new Error(JSON.stringify(compiled.failures, null, 2))
  expect(compiled.warnings).toEqual([])
  expect(compiled.artifacts.length).toBe(4)

  if (checker) {
    const coreDir = join(REPO, "registry/core/artifacts")
    const base = ["core.time.json", "core.TimeInterval.interface.json"].map((name) =>
      JSON.parse(readFileSync(join(coreDir, name), "utf8")),
    )
    const report = checkPack(checker, JSON.parse(JSON.stringify(compiled.artifacts)), base)
    expect(report.diagnostics.diagnostics).toEqual([])
    expect(report.admitted).toBe(true)
  }
})
