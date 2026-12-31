import { join } from "node:path"
import {
  type AppError,
  Effect,
  Schema,
  ScriptError,
  getEnv,
  readFileText,
  runCapture,
  runChecked,
} from "./runtime.ts"

export type Counts = Readonly<Record<string, Readonly<Record<string, number>>>>

const Baseline = Schema.fromJsonString(
  Schema.Record(Schema.String, Schema.Record(Schema.String, Schema.Int.check(Schema.isGreaterThan(0)))),
)

export function publishedText(root: string, path: string): Effect.Effect<string | undefined, AppError> {
  return Effect.gen(function* () {
    const named = getEnv("NORN_CI_BASE")
    const refs = named === undefined || named === "" ? ["refs/remotes/oss/main", "refs/remotes/origin/main"] : [named]
    for (const ref of refs) {
      const base = yield* runCapture(["git", "merge-base", "HEAD", ref], { cwd: root })
      if (base.exitCode !== 0) continue
      const commit = base.stdout.trim()
      const held = yield* runChecked(["git", "ls-tree", "--name-only", commit, "--", path], { cwd: root })
      if (held.stdout.trim() === "") return undefined
      return (yield* runChecked(["git", "show", `${commit}:${path}`], { cwd: root })).stdout
    }
    return yield* Effect.fail(new ScriptError({ message: `no commit to compare with, tried ${refs.join(", ")}` }))
  })
}

export function tally(entries: Iterable<readonly [file: string, finding: string]>): Counts {
  const counts: Record<string, Record<string, number>> = {}
  for (const [file, finding] of [...entries].sort(([a, x], [b, y]) => (a === b ? Number(x > y) - Number(x < y) : a < b ? -1 : 1))) {
    const held = (counts[file] ??= {})
    held[finding] = (held[finding] ?? 0) + 1
  }
  return counts
}

const parse = (path: string, text: string) =>
  Effect.mapError(Schema.decodeUnknownEffect(Baseline)(text), cause => new ScriptError({ message: `${path}: ${String(cause)}` }))

const rows = (counts: Counts) =>
  Object.entries(counts).flatMap(([file, held]) => Object.entries(held).map(([finding, count]) => ({ file, finding, count })))

const excess = (left: Counts, right: Counts, note: string) =>
  rows(left)
    .filter(({ file, finding, count }) => count > (right[file]?.[finding] ?? 0))
    .map(({ file, finding, count }) => `${file}: ${finding} (${count} over ${right[file]?.[finding] ?? 0}); ${note}`)

export function compareBaseline(path: string, found: Counts, listed: Counts, before: Counts | undefined): readonly string[] {
  return [
    ...excess(found, listed, `not listed in ${path}`),
    ...excess(listed, found, `gone, so shrink ${path}`),
    ...(before === undefined ? [] : excess(listed, before, `added to ${path}, which may only shrink`)),
  ]
}

export function checkBaseline(root: string, path: string, found: Counts): Effect.Effect<readonly string[], AppError> {
  return Effect.gen(function* () {
    const listed = yield* parse(path, yield* readFileText(join(root, path)))
    const before = yield* publishedText(root, path)
    return compareBaseline(path, found, listed, before === undefined ? undefined : yield* parse(path, before))
  })
}
