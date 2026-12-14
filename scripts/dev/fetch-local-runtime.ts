import { join } from "node:path"
import {
  type AppError,
  Effect,
  currentProcess,
  repoRootFromScript,
  runInherit,
  runMain,
} from "../ci/lib/runtime.ts"

export function runFetchLocalRuntime(argv: readonly string[]): Effect.Effect<number, AppError> {
  const root = repoRootFromScript(import.meta.dir, 2)
  return runInherit(["bun", join(root, "tools/norn-ts/src/setup.ts"), ...argv])
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runFetchLocalRuntime(currentProcess().argv.slice(2))))
}
