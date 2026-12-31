import { join, resolve } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  readdirSync,
  runMain,
  writeLine,
} from "./lib/runtime.ts"

const SHARD_SPEC_RE = /^([1-9]\d*)\/([1-9]\d*)$/

export const STUDIO_TEST_WEIGHTS: Readonly<Record<string, number>> = {
  "work-import.test.ts": 53,
  "goals.test.ts": 36,
  "interface-admission.test.ts": 30,
  "operations-release.test.ts": 27,
  "screen-admission.test.ts": 23,
  "view-review-native.test.ts": 21,
  "studio-live-assembly.test.ts": 14,
  "managed-reports.test.ts": 14,
  "studio-native-failure.test.ts": 10,
  "studio-rooms.test.ts": 9,
  "page-authoring.test.ts": 8,
  "binding-admission.test.ts": 8,
  "studio-crdt-forks-views.test.ts": 8,
  "studio-publish-busy.test.ts": 7,
  "installed-reports.test.ts": 6,
  "view-impact.test.ts": 5,
  "view-page-pack.test.ts": 5,
  "work-assignment-native.test.ts": 4,
  "agent-catalog.test.ts": 4,
  "operations-host.test.ts": 4,
  "studio-board-bots.test.ts": 4,
}

export function parseShardSpec(spec: string): Effect.Effect<{ readonly index: number; readonly total: number }, ScriptError> {
  const m = SHARD_SPEC_RE.exec(spec.trim())
  if (!m) {
    return Effect.fail(new ScriptError({ message: `invalid shard spec ${JSON.stringify(spec)}; expected i/n`, exitCode: 2 }))
  }
  const index = Number.parseInt(m[1]!, 10)
  const total = Number.parseInt(m[2]!, 10)
  if (index < 1 || index > total) {
    return Effect.fail(new ScriptError({ message: `shard index ${index} out of bounds for total ${total}`, exitCode: 2 }))
  }
  return Effect.succeed({ index, total })
}

export function assignStudioShards(
  files: readonly string[],
  total: number,
  weights: Readonly<Record<string, number>> = STUDIO_TEST_WEIGHTS,
): readonly (readonly string[])[] {
  const unique = [...new Set(files)].sort((a, b) => a.localeCompare(b))
  const ordered = [...unique].sort((a, b) => {
    const wa = weights[a] ?? 1
    const wb = weights[b] ?? 1
    if (wb !== wa) return wb - wa
    return a.localeCompare(b)
  })
  const buckets: string[][] = Array.from({ length: total }, () => [])
  const loads: number[] = Array.from({ length: total }, () => 0)
  for (const file of ordered) {
    let best = 0
    for (let i = 1; i < total; i += 1) {
      if (loads[i]! < loads[best]!) {
        best = i
      }
    }
    buckets[best]!.push(file)
    loads[best]! += weights[file] ?? 1
  }
  return buckets.map(bucket => [...bucket].sort((a, b) => a.localeCompare(b)))
}

export function selectStudioShard(
  dir: string,
  spec: string,
  prefix: string = "test",
  exclude: readonly string[] = [],
): Effect.Effect<readonly string[], AppError> {
  return Effect.gen(function* () {
    const { index, total } = yield* parseShardSpec(spec)
    const entries = yield* Effect.try({
      try: () => readdirSync(resolve(dir)),
      catch: cause => new ScriptError({ message: `failed to read ${dir}: ${String(cause)}`, exitCode: 1 }),
    })
    const excluded = new Set(exclude)
    const allTestFiles = entries.filter(name => name.endsWith(".test.ts")).sort((a, b) => a.localeCompare(b))
    const missingExcluded = [...excluded].filter(name => !allTestFiles.includes(name)).sort()
    if (missingExcluded.length > 0) {
      return yield* Effect.fail(new ScriptError({ message: `unknown studio test exclusions: ${missingExcluded.join(", ")}`, exitCode: 1 }))
    }
    const testFiles = allTestFiles.filter(name => !excluded.has(name))
    if (testFiles.length === 0) {
      return yield* Effect.fail(new ScriptError({ message: `no *.test.ts files found in ${dir}`, exitCode: 1 }))
    }
    const shards = assignStudioShards(testFiles, total)
    return shards[index - 1]!.map(file => (prefix ? join(prefix, file) : file))
  })
}

function runCli(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    let shardSpec = ""
    let dir = "test"
    let prefix = "test"
    const exclude: string[] = []
    for (let i = 0; i < argv.length; i += 1) {
      const arg = argv[i]!
      if (arg === "--shard" && i + 1 < argv.length) {
        shardSpec = argv[++i]!
      } else if (arg === "--dir" && i + 1 < argv.length) {
        dir = argv[++i]!
      } else if (arg === "--prefix" && i + 1 < argv.length) {
        prefix = argv[++i]!
      } else if (arg === "--exclude" && i + 1 < argv.length) {
        exclude.push(argv[++i]!)
      } else {
        return yield* Effect.fail(new ScriptError({ message: `usage: studio-shards.ts --shard i/n [--dir DIR] [--prefix PREFIX] [--exclude FILE]...`, exitCode: 2 }))
      }
    }
    if (!shardSpec) {
      return yield* Effect.fail(new ScriptError({ message: "missing --shard i/n", exitCode: 2 }))
    }
    const selected = yield* selectStudioShard(dir, shardSpec, prefix, exclude)
    for (const file of selected) {
      yield* writeLine(file)
    }
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runCli(currentProcess().argv.slice(2))))
}
