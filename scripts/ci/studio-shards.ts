import { join, posix, resolve } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  lstatSync,
  readdirSync,
  runMain,
  writeLine,
} from "./lib/runtime.ts"

const SHARD_SPEC_RE = /^([1-9]\d*)\/([1-9]\d*)$/
const SKIP_DIRS = new Set(["node_modules", "dist", ".git"])

export const STUDIO_TEST_WEIGHTS: Readonly<Record<string, number>> = {
  "test/work-import.test.ts": 53,
  "test/goals.test.ts": 36,
  "test/interface-admission.test.ts": 30,
  "test/operations-release.test.ts": 27,
  "test/screen-admission.test.ts": 23,
  "test/view-review-native.test.ts": 21,
  "test/studio-live-assembly.test.ts": 14,
  "test/managed-reports.test.ts": 14,
  "test/studio-native-failure.test.ts": 10,
  "test/studio-rooms.test.ts": 9,
  "test/page-authoring.test.ts": 8,
  "test/binding-admission.test.ts": 8,
  "test/studio-crdt-forks-views.test.ts": 8,
  "test/studio-publish-busy.test.ts": 7,
  "test/installed-reports.test.ts": 6,
  "test/view-impact.test.ts": 5,
  "test/view-page-pack.test.ts": 5,
  "test/work-assignment-native.test.ts": 4,
  "test/agent-catalog.test.ts": 4,
  "test/operations-host.test.ts": 4,
  "test/studio-board-bots.test.ts": 4,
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

export function discoverStudioTests(rootDir: string): Effect.Effect<readonly string[], ScriptError> {
  return Effect.try({
    try: () => {
      const root = resolve(rootDir)
      const out: string[] = []
      const walk = (absDir: string, relDir: string): void => {
        const names = readdirSync(absDir).sort((a, b) => a.localeCompare(b))
        for (const name of names) {
          const absPath = join(absDir, name)
          const st = lstatSync(absPath, { throwIfNoEntry: false })
          if (!st || st.isSymbolicLink()) continue
          const relPath = relDir ? posix.join(relDir, name) : name
          if (st.isDirectory()) {
            if (!SKIP_DIRS.has(name)) {
              walk(absPath, relPath)
            }
          } else if (st.isFile() && name.endsWith(".test.ts")) {
            out.push(relPath)
          }
        }
      }
      walk(root, "")
      return out.sort((a, b) => a.localeCompare(b))
    },
    catch: cause => new ScriptError({ message: `failed to discover tests under ${rootDir}: ${String(cause)}`, exitCode: 1 }),
  })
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
  prefix: string = "",
  exclude: readonly string[] = [],
): Effect.Effect<readonly string[], AppError> {
  return Effect.gen(function* () {
    const { index, total } = yield* parseShardSpec(spec)
    const excluded = new Set(exclude)
    const allTestFiles = yield* discoverStudioTests(dir)
    const missingExcluded = [...excluded].filter(name => !allTestFiles.includes(name)).sort()
    if (missingExcluded.length > 0) {
      return yield* Effect.fail(new ScriptError({ message: `unknown studio test exclusions: ${missingExcluded.join(", ")}`, exitCode: 1 }))
    }
    const testFiles = allTestFiles.filter(name => !excluded.has(name))
    if (testFiles.length === 0) {
      return yield* Effect.fail(new ScriptError({ message: `no *.test.ts files found in ${dir}`, exitCode: 1 }))
    }
    const shards = assignStudioShards(testFiles, total)
    return shards[index - 1]!.map(file => (prefix ? posix.join(prefix, file) : file))
  })
}

function runCli(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    let shardSpec = ""
    let dir = "."
    let prefix = ""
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
