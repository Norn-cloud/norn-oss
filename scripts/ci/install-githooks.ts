import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  isExecutableFile,
  repoRoot,
  runCapture,
  runChecked,
  runMain,
} from "./lib/runtime.ts"

export function main(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const root = yield* repoRoot()
    const hook = join(root, "scripts/githooks/pre-push")
    if (!isExecutableFile(hook)) {
      return yield* Effect.fail(
        new ScriptError({
          message: "Cannot install hooks: scripts/githooks/pre-push must be executable.",
          exitCode: 1,
        }),
      )
    }
    const wt = yield* runCapture(["git", "config", "--bool", "--get", "extensions.worktreeConfig"], { cwd: root })
    const scope = wt.exitCode === 0 && wt.stdout.trim() === "true" ? "--worktree" : "--local"
    yield* runChecked(["git", "config", scope, "core.hooksPath", "scripts/githooks"], { cwd: root })
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main()))
}
