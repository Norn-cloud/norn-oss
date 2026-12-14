#!/usr/bin/env bun
/**
 * Measure a release norn binary with local, deterministic inputs.
 *
 * Run with --help for workload and regression options. Cold samples use an empty
 * Norn cache, and warm samples reuse it. Both use the OS page cache normally.
 * Scenario percentiles measure end-to-end CLI latency per individual scenario in
 * an isolated cache. Throughput measures the same scenarios as one parallel batch.
 */
import { join, relative, resolve } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  formatError,
  lstatSync,
  readFileBytes,
  readFileText,
  readdirSync,
  repoRootFromScript,
  runCaptureBytes,
  statSync,
  withTempDir,
  writeFileBytes,
  writeLine,
} from "../ci/lib/runtime.ts"

const SCHEMA = "norn.kpi/1"
const SOURCE = "tools/norn-ts/fixtures/definitions/crm.source.ts"
const SCENARIOS = [
  "crates/norn-cli/tests/fixtures/projection/stock.scenario.json",
  "crates/norn-cli/examples/shift-roster/roster.scenario.json",
] as const
const SCENARIO_BASE = "crates/norn-cli/tests/fixtures/projection/events.ts"
const RIVET = "crates/norn-cell-rivet/target/release/norn-cell-rivet"
const WASM = [
  "apps/admin/vendor/checker-wasm/norn_checker_wasm_bg.wasm",
  "target/wasm32-unknown-unknown/wasm-release/norn_checker_wasm.wasm",
] as const

const USAGE = [
  "usage: scorecard --norn PATH [--root PATH] [--source PATH] [--org ORG] [--env ENV]",
  "                 [--check-artifacts PATH] [--check-base PATH ...] [--check-context PATH]",
  "                 [--scenario PATH ...] [--test-base PATH ...] [--rivet PATH] [--wasm PATH]",
  "                 [--samples N] [--baseline PATH] [--tolerance-pct PCT]",
  "",
  "Measure a release norn binary with local, deterministic inputs.",
  "Cold samples use an empty Norn cache, and warm samples reuse it.",
  "Scenario percentiles measure end-to-end CLI latency per individual scenario in",
  "an isolated cache. Throughput measures the same scenarios as one parallel batch.",
].join("\n")

interface ParsedArgs {
  readonly help: boolean
  readonly norn: string
  readonly root: string
  readonly source: string
  readonly org: string
  readonly env: string
  readonly checkArtifacts: string | null
  readonly checkBase: readonly string[]
  readonly checkContext: string | null
  readonly scenario: readonly string[] | null
  readonly testBase: readonly string[] | null
  readonly rivet: string | null
  readonly wasm: string | null
  readonly samples: number
  readonly baseline: string | null
  readonly tolerancePct: number
}

interface LatencySummary {
  readonly p50_ms: number
  readonly p99_ms: number
}

interface ScenarioLatencySummary extends LatencySummary {
  readonly scenarios_per_second: number
  readonly scenario_p50_ms: number
  readonly scenario_p99_ms: number
}

interface Regression {
  readonly metric: string
  readonly baseline: number
  readonly actual: number | null
}

type JsonValue =
  | null
  | boolean
  | number
  | string
  | readonly JsonValue[]
  | { readonly [key: string]: JsonValue }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function parseArgs(argv: readonly string[]): Effect.Effect<ParsedArgs, ScriptError> {
  return Effect.suspend(() => {
    let norn: string | null = null
    let root = repoRootFromScript(import.meta.dir, 2)
    let source = SOURCE
    let org = "org_demo"
    let env = "dev"
    let checkArtifacts: string | null = null
    const checkBase: string[] = []
    let checkContext: string | null = null
    let scenario: string[] | null = null
    let testBase: string[] | null = null
    let rivet: string | null = null
    let wasm: string | null = null
    let samples = 9
    let baseline: string | null = null
    let tolerancePct = 15

    const takeValue = (flag: string, inline: string | undefined, index: number): [string, number] | ScriptError => {
      if (inline !== undefined) return [inline, index]
      const next = argv[index + 1]
      if (next === undefined) {
        return new ScriptError({ message: `option ${flag} requires a value`, exitCode: 2 })
      }
      return [next, index + 1]
    }

    for (let i = 0; i < argv.length; i += 1) {
      const token = argv[i]!
      if (token === "-h" || token === "--help") {
        return Effect.succeed({
          help: true,
          norn: "",
          root,
          source,
          org,
          env,
          checkArtifacts,
          checkBase,
          checkContext,
          scenario,
          testBase,
          rivet,
          wasm,
          samples,
          baseline,
          tolerancePct,
        })
      }
      const eqIndex = token.indexOf("=")
      const flag = eqIndex >= 0 ? token.slice(0, eqIndex) : token
      const inline = eqIndex >= 0 ? token.slice(eqIndex + 1) : undefined

      const got = takeValue(flag, inline, i)
      if (got instanceof ScriptError) return Effect.fail(got)
      const [val, nextIndex] = got
      i = nextIndex

      switch (flag) {
        case "--norn":
          norn = val
          break
        case "--root":
          root = val
          break
        case "--source":
          source = val
          break
        case "--org":
          org = val
          break
        case "--env":
          env = val
          break
        case "--check-artifacts":
          checkArtifacts = val
          break
        case "--check-base":
          checkBase.push(val)
          break
        case "--check-context":
          checkContext = val
          break
        case "--scenario":
          scenario = scenario ? [...scenario, val] : [val]
          break
        case "--test-base":
          testBase = testBase ? [...testBase, val] : [val]
          break
        case "--rivet":
          rivet = val
          break
        case "--wasm":
          wasm = val
          break
        case "--samples": {
          if (!/^-?\d+$/.test(val)) {
            return Effect.fail(new ScriptError({ message: `invalid --samples integer: ${val}`, exitCode: 2 }))
          }
          samples = Number.parseInt(val, 10)
          break
        }
        case "--baseline":
          baseline = val
          break
        case "--tolerance-pct": {
          const parsed = Number(val)
          if (!Number.isFinite(parsed) || val.trim() === "") {
            return Effect.fail(new ScriptError({ message: `invalid --tolerance-pct number: ${val}`, exitCode: 2 }))
          }
          tolerancePct = parsed
          break
        }
        default:
          return Effect.fail(new ScriptError({ message: `unrecognized argument: ${token}`, exitCode: 2 }))
      }
    }

    if (norn === null) {
      return Effect.fail(new ScriptError({ message: "the following arguments are required: --norn", exitCode: 2 }))
    }
    if (samples < 1 || !(0 <= tolerancePct && tolerancePct < 100)) {
      return Effect.fail(
        new ScriptError({ message: "samples must be positive and tolerance must be in [0, 100)", exitCode: 2 }),
      )
    }

    return Effect.succeed({
      help: false,
      norn,
      root,
      source,
      org,
      env,
      checkArtifacts,
      checkBase,
      checkContext,
      scenario,
      testBase,
      rivet,
      wasm,
      samples,
      baseline,
      tolerancePct,
    })
  })
}

function runCommand(
  command: readonly [string, ...string[]],
  cache: string,
  root: string,
): Effect.Effect<{ readonly elapsedMs: number; readonly stdout: Uint8Array }, ScriptError> {
  return Effect.gen(function* () {
    const env = { ...currentEnv(), NORN_NO_CACHE: "0", NORN_TIMINGS: "0" }
    const startNs = yield* Effect.sync(() => Bun.nanoseconds())
    const result = yield* runCaptureBytes([command[0], "--cache-dir", cache, ...command.slice(1)], { cwd: root, env })
    const elapsedMs = (yield* Effect.sync(() => Bun.nanoseconds())) - startNs
    const ms = elapsedMs / 1_000_000
    if (result.exitCode !== 0) {
      const stderrText = new TextDecoder().decode(result.stderr)
      const stdoutText = new TextDecoder().decode(result.stdout)
      return yield* Effect.fail(
        new ScriptError({
          message: `${command[1] ?? command[0]} exited ${result.exitCode}: ${stderrText || stdoutText}`,
          exitCode: 2,
        }),
      )
    }
    return { elapsedMs: ms, stdout: result.stdout }
  })
}

export function percentile(samples: readonly number[], fraction: number): number {
  const sorted = [...samples].sort((a, b) => a - b)
  const index = Math.ceil(sorted.length * fraction) - 1
  return sorted[index]!
}

function measure(
  command: readonly [string, ...string[]],
  scratch: string,
  root: string,
  samples: number,
): Effect.Effect<{ readonly series: { readonly cold: number[]; readonly warm: number[] }; readonly output: Uint8Array }, AppError> {
  return Effect.gen(function* () {
    const cold: number[] = []
    const warm: number[] = []
    let expected: Uint8Array | null = null
    for (let i = 0; i < samples; i += 1) {
      const pair = yield* withTempDir(
        "kpi-sample-",
        empty =>
          Effect.gen(function* () {
            const first = yield* runCommand(command, empty, root)
            const second = yield* runCommand(command, empty, root)
            return { first, second }
          }),
        scratch,
      )
      if (
        Buffer.compare(pair.first.stdout, pair.second.stdout) !== 0 ||
        (expected !== null && Buffer.compare(pair.first.stdout, expected) !== 0)
      ) {
        return yield* Effect.fail(
          new ScriptError({ message: `${command[1] ?? command[0]} output changed between samples`, exitCode: 2 }),
        )
      }
      expected = pair.first.stdout
      cold.push(pair.first.elapsedMs)
      warm.push(pair.second.elapsedMs)
    }
    return { series: { cold, warm }, output: expected ?? new Uint8Array(0) }
  })
}

function latency(samples: readonly number[]): LatencySummary {
  return { p50_ms: percentile(samples, 0.5), p99_ms: percentile(samples, 0.99) }
}

function summarize(series: { readonly cold: readonly number[]; readonly warm: readonly number[] }): {
  readonly cold: LatencySummary
  readonly warm: LatencySummary
} {
  return {
    cold: latency(series.cold),
    warm: latency(series.warm),
  }
}

function countBytesLines(bytes: Uint8Array): number {
  if (bytes.length === 0) return 0
  let lines = 0
  let atLineStart = true
  for (let i = 0; i < bytes.length; i += 1) {
    const b = bytes[i]!
    if (atLineStart) {
      lines += 1
      atLineStart = false
    }
    if (b === 0x0a) {
      atLineStart = true
    } else if (b === 0x0d) {
      if (bytes[i + 1] === 0x0a) i += 1
      atLineStart = true
    }
  }
  return lines
}

function workspaceLoc(root: string): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cratesDir = join(root, "crates")
    const stack: string[] = [cratesDir]
    let total = 0
    while (stack.length > 0) {
      const dir = stack.pop()!
      const entries = yield* Effect.try({
        try: () => readdirSync(dir),
        catch: cause => new ScriptError({ message: `${dir}: ${String(cause)}`, exitCode: 2 }),
      })
      for (const name of entries) {
        const full = join(dir, name)
        const relParts = relative(root, full).split("/")
        if (relParts.includes("target")) continue
        const st = lstatSync(full, { throwIfNoEntry: false })
        if (!st || st.isSymbolicLink()) continue
        if (st.isDirectory()) {
          stack.push(full)
        } else if (st.isFile() && name.endsWith(".rs")) {
          const bytes = yield* readFileBytes(full)
          total += countBytesLines(bytes)
        }
      }
    }
    return total
  })
}

function fileSize(path: string): number | null {
  const st = statSync(path, { throwIfNoEntry: false })
  return st && st.isFile() ? st.size : null
}

function collect(args: ParsedArgs, root: string, scratch: string): Effect.Effect<Record<string, unknown>, AppError> {
  return Effect.gen(function* () {
    const binary = resolve(args.norn)
    const scope = ["--org", args.org, "--env", args.env] as const
    const compileCmd: [string, ...string[]] = [binary, "compile", args.source, ...scope]
    const compileResult = yield* measure(compileCmd, scratch, root, args.samples)
    const artifacts = join(scratch, "compiled.json")
    yield* writeFileBytes(artifacts, compileResult.output)

    const checkCmd: [string, ...string[]] = [
      binary,
      "check",
      "--format",
      "json",
      "--artifacts",
      args.checkArtifacts ?? artifacts,
      ...scope,
    ]
    if (args.checkContext !== null) {
      checkCmd.push("--context", args.checkContext)
    }
    for (const base of args.checkBase) {
      checkCmd.push("--base", base)
    }
    const checkResult = yield* measure(checkCmd, scratch, root, args.samples)

    const testCmd: [string, ...string[]] = [binary, "test", "--json", ...scope]
    const scenarioPaths: readonly string[] = args.scenario ?? [...SCENARIOS]
    const scenarioBases: readonly string[] = args.testBase ?? (args.scenario ? [] : [SCENARIO_BASE])
    for (const base of scenarioBases) {
      testCmd.push("--base", base)
    }
    const batchResult = yield* measure([...testCmd, ...scenarioPaths], scratch, root, args.samples)
    const parsedReport = yield* Effect.try({
      try: () => JSON.parse(new TextDecoder().decode(batchResult.output)) as unknown,
      catch: cause => new ScriptError({ message: `invalid test JSON: ${String(cause)}`, exitCode: 2 }),
    })
    if (!isRecord(parsedReport) || !Array.isArray(parsedReport.scenarios)) {
      return yield* Effect.fail(new ScriptError({ message: "test report missing scenarios array", exitCode: 2 }))
    }
    const scenarios: string[] = []
    for (const item of parsedReport.scenarios) {
      if (!isRecord(item) || typeof item.file !== "string") {
        return yield* Effect.fail(new ScriptError({ message: "scenario entry missing file", exitCode: 2 }))
      }
      scenarios.push(item.file)
    }

    const batchSummary = summarize(batchResult.series)
    const individualCold: number[] = []
    const individualWarm: number[] = []
    for (const path of scenarios) {
      const timings = yield* measure([...testCmd, path], scratch, root, args.samples)
      individualCold.push(...timings.series.cold)
      individualWarm.push(...timings.series.warm)
    }

    const buildScenarioStats = (base: LatencySummary, samples: readonly number[]): ScenarioLatencySummary => ({
      ...base,
      scenarios_per_second: (scenarios.length * 1000) / base.p50_ms,
      scenario_p50_ms: percentile(samples, 0.5),
      scenario_p99_ms: percentile(samples, 0.99),
    })

    const scenarioStats = {
      cold: buildScenarioStats(batchSummary.cold, individualCold),
      warm: buildScenarioStats(batchSummary.warm, individualWarm),
    }

    const wasmPath =
      args.wasm !== null
        ? resolve(args.wasm)
        : (WASM.map(p => join(root, p)).find(p => fileSize(p) !== null) ?? join(root, WASM[0]))
    const rivetPath = args.rivet !== null ? resolve(args.rivet) : join(root, RIVET)
    const nornSize = fileSize(binary)
    if (nornSize === null) {
      return yield* Effect.fail(new ScriptError({ message: `norn binary not found: ${binary}`, exitCode: 2 }))
    }

    return {
      schema: SCHEMA,
      workload: {
        source: args.source,
        org: args.org,
        env: args.env,
        check_artifacts: args.checkArtifacts ?? "compile output",
        check_base: [...args.checkBase],
        check_context: args.checkContext,
        scenarios: [...scenarioPaths],
        test_base: [...scenarioBases],
        scenario_count: scenarios.length,
      },
      samples: args.samples,
      metrics: {
        compile: summarize(compileResult.series),
        check: summarize(checkResult.series),
        test: scenarioStats,
        binary_bytes: {
          norn: nornSize,
          norn_cell_rivet: fileSize(rivetPath),
        },
        wasm_bytes: fileSize(wasmPath),
        rust_loc: yield* workspaceLoc(root),
      },
    }
  })
}

function collectMeasurements(metrics: Record<string, unknown>, prefix = ""): [string, number | null][] {
  const out: [string, number | null][] = []
  for (const [key, value] of Object.entries(metrics)) {
    const name = prefix ? `${prefix}.${key}` : key
    if (isRecord(value)) {
      out.push(...collectMeasurements(value, name))
    } else if (typeof value === "number" || value === null) {
      out.push([name, value])
    }
  }
  return out
}

function sortKeys(value: unknown): JsonValue {
  if (value === null || typeof value === "boolean" || typeof value === "number" || typeof value === "string") {
    return value
  }
  if (Array.isArray(value)) {
    return value.map(sortKeys)
  }
  if (isRecord(value)) {
    const sorted: Record<string, JsonValue> = {}
    for (const key of Object.keys(value).sort()) {
      sorted[key] = sortKeys(value[key])
    }
    return sorted
  }
  return null
}

function canonicalJson(value: unknown): string {
  return JSON.stringify(sortKeys(value))
}

export function regressions(
  current: Record<string, unknown>,
  baseline: Record<string, unknown>,
  tolerance: number,
): Effect.Effect<readonly Regression[], ScriptError> {
  return Effect.suspend(() => {
    for (const key of ["schema", "workload", "samples"] as const) {
      if (canonicalJson(current[key]) !== canonicalJson(baseline[key])) {
        return Effect.fail(
          new ScriptError({ message: "baseline schema, workload and sample count must match", exitCode: 2 }),
        )
      }
    }
    const baseMetrics = isRecord(baseline.metrics) ? baseline.metrics : null
    const currMetrics = isRecord(current.metrics) ? current.metrics : null
    if (!baseMetrics || !currMetrics) {
      return Effect.fail(new ScriptError({ message: "baseline and current metrics must be objects", exitCode: 2 }))
    }
    const previous = new Map(collectMeasurements(baseMetrics))
    const failures: Regression[] = []
    for (const [metric, actual] of collectMeasurements(currMetrics)) {
      if (!previous.has(metric)) {
        return Effect.fail(new ScriptError({ message: `missing metric in baseline: ${metric}`, exitCode: 2 }))
      }
      const expected = previous.get(metric) ?? null
      if (expected === null) continue
      const allowance = metric.includes("_ms") || metric.includes("per_second") ? tolerance / 100 : 0
      const regressed =
        actual === null ||
        (metric.endsWith("per_second") ? actual < expected * (1 - allowance) : actual > expected * (1 + allowance))
      if (regressed) {
        failures.push({ metric, baseline: expected, actual })
      }
    }
    return Effect.succeed(failures)
  })
}

export function main(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const args = yield* parseArgs(argv)
    if (args.help) {
      yield* writeLine(USAGE)
      return 0
    }
    const scorecard = yield* withTempDir("norn-kpi-", scratch => collect(args, resolve(args.root), scratch))
    if (args.baseline !== null) {
      const rawBaseline = yield* readFileText(args.baseline)
      const parsedBaseline = yield* Effect.try({
        try: () => JSON.parse(rawBaseline) as unknown,
        catch: cause => new ScriptError({ message: `${args.baseline}: ${String(cause)}`, exitCode: 2 }),
      })
      if (!isRecord(parsedBaseline)) {
        return yield* Effect.fail(new ScriptError({ message: `${args.baseline}: expected JSON object`, exitCode: 2 }))
      }
      scorecard.regressions = yield* regressions(scorecard, parsedBaseline, args.tolerancePct)
    }
    yield* writeLine(JSON.stringify(sortKeys(scorecard), null, 2))
    const found = Array.isArray(scorecard.regressions) ? scorecard.regressions : []
    return found.length > 0 ? 1 : 0
  })
}

export function runScorecardCli(): Promise<void> {
  return Effect.runPromise(
    Effect.matchEffect(main(currentProcess().argv.slice(2)), {
      onFailure: error =>
        Effect.sync(() => {
          const formatted = formatError(error)
          currentProcess().stderr.write(`scorecard: ${formatted.message}\n`)
          currentProcess().exit(2)
        }),
      onSuccess: code =>
        Effect.sync(() => {
          if (code !== 0) currentProcess().exit(code)
        }),
    }),
  )
}

if (import.meta.main) {
  await runScorecardCli()
}
