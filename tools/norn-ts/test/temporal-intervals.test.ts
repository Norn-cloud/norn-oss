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
  try { return fn(dir) }
  finally { rmSync(dir, { recursive: true, force: true }) }
}

type CoreBlock = { lets: { ty: { kind: string; scale?: number }; op: { kind: string; then?: CoreBlock; otherwise?: CoreBlock; path?: { property: string } } }[] }
const lets = (b: CoreBlock): CoreBlock["lets"] => b.lets.flatMap((l) => [l, ...[l.op.then, l.op.otherwise].flatMap((i) => (i ? lets(i) : []))])
const reads = (b: CoreBlock) => lets(b).filter((l) => l.op.kind === "read").map((l) => `${l.op.path!.property}:${l.ty.kind}`)
const SECONDS = { ty: { kind: "decimal", scale: 9 }, op: { kind: "seconds-between" } }

test("lowers native temporal ops over typed Norn.timestamp and Norn.date decision schemas", () => {
  const file = join(TOOL_ROOT, "fixtures/temporal/temporal.ts")
  const compiled = compileDefinitions(file, { scope: { orgId: "o1", environmentId: "dev" }, sourcePath: "temporal.ts" }, {}, { forbidUnsafeZen: true })
  if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics, null, 2))
  expect(compiled.warnings).toEqual([])
  const outputs = (id: string): Record<string, CoreBlock> => {
    const rule = compiled.artifacts.find((a: any) => a.payload.ruleId === id) as any
    const { outputs, rules } = rule.payload.graph.nodes.find((n: any) => n.type === "decisionTableNode").content
    return Object.fromEntries(outputs.map((o: any) => [o.field, rules[0][o.id].body]))
  }
  const body = outputs("demo.temporal_ops"), schedule = outputs("demo.schedule")
  expect([schedule.elapsed!.lets.at(-1), schedule.days!.lets.at(-1)]).toMatchObject([SECONDS, { op: { kind: "days-between" } }])
  const ab = ["a_start:instant", "a_end:instant"]
  const kinds = [["before", '"bin","fun":"lt"'], ["at_or_before", '"bin","fun":"le"'], ["not_before", '"if"'], ["shifted_ts", '"add-seconds"'], ["span_days", '"days-between"'], ["shifted_day", '"add-days"'], ["overlaps", '"intervals-overlap"']]
  const resolvedKinds = [["resolved", '"resolve-local-timestamp"'], ["resolved_before_end", '"resolve-local-timestamp"'], ["resolved_before_end", '"add-seconds"']]
  for (const [field, kind] of [...kinds, ...resolvedKinds]) expect(JSON.stringify(body[field!])).toContain(`"kind":${kind}`)

  expect([reads(body.before!), reads(body.not_before!), reads(body.span_days!)]).toEqual([ab, [...ab, "b_start:instant", "b_end:instant"], ["day_a:date", "day_b:date"]])
  expect(lets(body.span_seconds!).map((l) => l.op.kind)).toEqual(["read", "read", "seconds-between"])
  expect(body.span_seconds!.lets.at(-1)).toMatchObject(SECONDS)
  const top = (b: CoreBlock) => b.lets.map((l) => `${l.op.kind}:${l.ty.kind}`)
  const overlap = [...Array<string>(4).fill("read:instant"), "intervals-overlap:bool"]
  const [pick, cmp, span] = ["if:instant", "bin:bool", "seconds-between:decimal"]
  expect([top(body.gap!), top(body.intersection!)]).toEqual([[...overlap, cmp, pick, pick, pick, pick, span], [...overlap, cmp, pick, cmp, pick, pick, pick, span]])
  expect([body.gap!.lets.at(-1), body.intersection!.lets.at(-1)]).toMatchObject([SECONDS, SECONDS])
  expect(reads(body.resolved!)).toEqual(["local_wall:text", "tz:text", "dst_policy:enum"])
  withTempDir((dir) => {
    writeFileSync(join(dir, "untyped.ts"), readFileSync(file, "utf8").replace('a_start: Norn.timestamp("utc")', 'a_start: Schema.String'))
    const refused = compileDefinitions(join(dir, "untyped.ts"), { scope: { orgId: "o1", environmentId: "dev" }, sourcePath: "untyped.ts" }, {}, { forbidUnsafeZen: true })
    expect([refused.ok, JSON.stringify(refused).includes("parsing from text is not supported in typed CoreProgram")]).toEqual([false, true])
  })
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
