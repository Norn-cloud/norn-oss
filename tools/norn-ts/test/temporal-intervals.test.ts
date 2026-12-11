import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, relative, resolve } from "node:path"
import { compileDefinitionFiles, compileDefinitions } from "../src/native-compiler.ts"
import { checkPack, compilePack } from "../src/pack.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { checker } from "./checker.ts"

const REPO = resolve(TOOL_ROOT, "../..")
const CLI = join(TOOL_ROOT, "src/cli.ts")

function withTempDir<T>(fn: (dir: string) => T): T {
  const dir = mkdtempSync(join(tmpdir(), "norn-temporal-intervals-"))
  try {
    return fn(dir)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

test("exposes norn-zen/6 and norn-zen/7 temporal ops in @norn/authoring with clean ZEN lowering", () => {
  const file = join(TOOL_ROOT, "fixtures/temporal/temporal.ts")
  const compiled = compileDefinitions(file, { scope: { orgId: "o1", environmentId: "dev" }, sourcePath: "temporal.ts" }, {}, { forbidUnsafeZen: true })
  if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics, null, 2))
  expect(compiled.warnings).toEqual([])
  const rule = compiled.artifacts[0] as any
  const tableNode = rule.payload.graph.nodes.find((n: any) => n.type === "decisionTableNode")
  const row = tableNode.content.rules[0]
  const byKey = Object.fromEntries(tableNode.content.outputs.map((o: any) => [o.field, row[o.id]]))

  expect(byKey.before).toBe("timestamp(a_start) < timestamp(a_end)")
  expect(byKey.at_or_before).toBe("timestamp(a_start) <= timestamp(a_end)")
  expect(byKey.not_before).toBe("(not (timestamp(a_start) < timestamp(a_end))) and (timestamp(b_start) <= timestamp(b_end))")
  expect(byKey.span_seconds).toBe("seconds_between(timestamp(a_start), timestamp(a_end))")
  expect(byKey.shifted_ts).toBe("add_seconds(timestamp(a_start), 3600)")
  expect(byKey.span_days).toBe("days_between(date(day_a), date(day_b))")
  expect(byKey.shifted_day).toBe("add_days(date(day_a), 7)")
  expect(byKey.overlaps).toBe("intervals_overlap(timestamp(a_start), timestamp(a_end), timestamp(b_start), timestamp(b_end))")
  expect(byKey.gap).toBe("interval_gap_seconds(timestamp(a_start), timestamp(a_end), timestamp(b_start), timestamp(b_end))")
  expect(byKey.intersection).toBe("interval_intersection_seconds(timestamp(a_start), timestamp(a_end), timestamp(b_start), timestamp(b_end))")
  expect(byKey.resolved).toBe("resolve_local_timestamp(local_wall, tz, dst_policy)")
  expect(byKey.resolved_before_end).toBe("resolve_local_timestamp(local_wall, tz, dst_policy) < add_seconds(timestamp(a_end), 60)")
})

test("--forbid-unsafe-zen promotes NORN-AUTHORING-UNSAFE-ZEN from warning to hard error and defaults on for registry packs", () => {
  withTempDir((dir) => {
    const file = join(dir, "escape.ts")
    writeFileSync(
      file,
      `import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const Shift = Norn.interfaceType({
  name: "demo.Shift",
  title: "Shift",
  version: "0.1.0",
  properties: Schema.Struct({
    id: Schema.String,
    hours: Schema.Int,
  }),
  invariants: [{
    id: "positive_hours",
    message: "hours must be positive",
    expression: Norn.unsafeZen<boolean>("self.hours > 0"),
  }],
})
`,
    )

    // Outside registry/ without flag: compiles with NORN-AUTHORING-UNSAFE-ZEN warning.
    const allowed = compilePack(dir, { scope: { orgId: "o1", environmentId: "dev" }, root: dir })
    expect(allowed.ok).toBe(true)
    if (allowed.ok) {
      expect(allowed.warnings.some((w) => w.code === "NORN-AUTHORING-UNSAFE-ZEN")).toBe(true)
    }

    // With explicit forbidUnsafeZen: hard error.
    const forbidden = compilePack(dir, { scope: { orgId: "o1", environmentId: "dev" }, root: dir, forbidUnsafeZen: true })
    expect(forbidden.ok).toBe(false)
    if (!forbidden.ok) {
      expect(forbidden.failures[0]?.diagnostics.some((d) => d.code === "NORN-AUTHORING-UNSAFE-ZEN")).toBe(true)
    }

    // With registryPackagePath (registry/ and domain packs): defaults to hard error.
    const registryPack = compileDefinitionFiles([file], { scope: {}, sourcePath: "registry/packs/demo/escape.ts", registryPackagePath: "registry/packs/demo" })[0]!
    expect(registryPack.ok).toBe(false)
    if (!registryPack.ok) {
      expect(registryPack.diagnostics.some((d) => d.code === "NORN-AUTHORING-UNSAFE-ZEN")).toBe(true)
    }

    // Under a registry/ directory path in compilePack: defaults to hard error even without registry option.
    const regSubdir = join(dir, "registry", "packs", "demo")
    mkdirSync(regSubdir, { recursive: true })
    const regFile = join(regSubdir, "escape.ts")
    writeFileSync(regFile, readFileSync(file, "utf8"))
    const regDefault = compilePack(regSubdir, { scope: { orgId: "o1", environmentId: "dev" }, root: dir })
    expect(regDefault.ok).toBe(false)
    if (!regDefault.ok) {
      expect(regDefault.failures[0]?.diagnostics.some((d) => d.code === "NORN-AUTHORING-UNSAFE-ZEN")).toBe(true)
    }

    // cwd = tools/norn-ts compiling a relative path into a registry/ directory MUST still hard-error (no cwd bypass).
    const regFromToolRoot = compilePack(regSubdir, { scope: { orgId: "o1", environmentId: "dev" }, root: TOOL_ROOT })
    expect(regFromToolRoot.ok).toBe(false)
    if (!regFromToolRoot.ok) {
      expect(regFromToolRoot.failures[0]?.diagnostics.some((d) => d.code === "NORN-AUTHORING-UNSAFE-ZEN")).toBe(true)
    }
    const relFromToolRoot = relative(TOOL_ROOT, regSubdir)
    const cliFromToolRoot = Bun.spawnSync({
      cmd: [process.execPath, CLI, "compile", relFromToolRoot, "--org", "o1", "--env", "dev"],
      cwd: TOOL_ROOT,
    })
    expect(cliFromToolRoot.exitCode).toBe(1)
    expect(new TextDecoder().decode(cliFromToolRoot.stdout)).toContain("NORN-AUTHORING-UNSAFE-ZEN")

    // Running from inside registry/packs/demo compiling `.` MUST also still hard-error (no cwd bypass).
    const cliInsideRegistry = Bun.spawnSync({
      cmd: [process.execPath, CLI, "compile", ".", "--org", "o1", "--env", "dev"],
      cwd: regSubdir,
    })
    expect(cliInsideRegistry.exitCode).toBe(1)
    expect(new TextDecoder().decode(cliInsideRegistry.stdout)).toContain("NORN-AUTHORING-UNSAFE-ZEN")

    // CLI --forbid-unsafe-zen flag returns non-zero exit code with NORN-AUTHORING-UNSAFE-ZEN.
    const cli = Bun.spawnSync({
      cmd: [process.execPath, CLI, "compile", file, "--org", "o1", "--env", "dev", "--forbid-unsafe-zen"],
      cwd: TOOL_ROOT,
    })
    expect(cli.exitCode).toBe(1)
    const stdout = new TextDecoder().decode(cli.stdout)
    expect(stdout).toContain("NORN-AUTHORING-UNSAFE-ZEN")
  })
}, 60_000)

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
