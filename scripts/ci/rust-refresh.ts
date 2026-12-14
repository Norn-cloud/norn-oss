import { utimesSync } from "node:fs"
import { join } from "node:path"
import {
  type AppError,
  Clock,
  Effect,
  currentProcess,
  ensureDir,
  existsSync,
  getEnv,
  isRegularFile,
  readFileText,
  runCapture,
  runCaptureBytes,
  runChecked,
  runMain,
  writeFileText,
} from "./lib/runtime.ts"

function touchFiles(paths: readonly string[]): Effect.Effect<void> {
  return Effect.gen(function* () {
    const nowSec = (yield* Clock.currentTimeMillis) / 1000
    for (const rel of paths) {
      if (!rel || !existsSync(rel)) continue
      yield* Effect.result(
        Effect.try({
          try: () => utimesSync(rel, nowSec, nowSec),
          catch: () => "skip",
        }),
      )
    }
  })
}

function splitNul(bytes: Uint8Array): string[] {
  return new TextDecoder()
    .decode(bytes)
    .split("\0")
    .filter(p => p.length > 0)
}

export function refreshSources(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const targetDir = getEnv("CARGO_TARGET_DIR") || join(currentProcess().cwd(), "target")
    const treeStamp = join(targetDir, ".norn-built-tree")
    yield* ensureDir(targetDir)
    const current = (yield* runChecked(["git", "rev-parse", "HEAD^{tree}"])).stdout.trim()
    const previous = isRegularFile(treeStamp)
      ? (yield* readFileText(treeStamp)).trim()
      : ""

    const hasPrevTree = previous
      ? (yield* runCapture(["git", "cat-file", "-e", `${previous}^{tree}`])).exitCode === 0
      : false

    if (hasPrevTree) {
      if (previous !== current) {
        const diff = yield* runCaptureBytes(["git", "diff", "--name-only", "-z", previous, current])
        yield* touchFiles(splitNul(diff.stdout))
      }
    } else {
      const tracked = yield* runCaptureBytes(["git", "ls-files", "-z"])
      yield* touchFiles(splitNul(tracked.stdout))
    }

    const dirty = yield* runCaptureBytes(["git", "diff", "--name-only", "-z", "HEAD"])
    const untracked = yield* runCaptureBytes(["git", "ls-files", "-z", "--others", "--exclude-standard"])
    yield* touchFiles([...splitNul(dirty.stdout), ...splitNul(untracked.stdout)])

    if (previous !== current) {
      yield* writeFileText(treeStamp, `${current}\n`)
    }
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(refreshSources()))
}
