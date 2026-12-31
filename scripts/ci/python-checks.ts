import { join } from "node:path"
import {
  type AppError,
  type EnvMap,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  runChecked,
  runInherit,
  runMain,
  withTempDir,
} from "./lib/runtime.ts"

export function discoverScriptTests(cwd: string, env: EnvMap): Effect.Effect<readonly string[], AppError> {
  return Effect.gen(function* () {
    const listed = yield* runChecked(
      ["git", "ls-files", "-z", "--", "scripts/*.test.ts", "scripts/**/*.test.ts"],
      { cwd, env },
    )
    const files = [...new Set(listed.stdout.split("\0").filter(Boolean))].sort()
    if (files.length === 0) {
      return yield* Effect.fail(new ScriptError({ message: "no git-tracked *.test.ts files found under scripts/" }))
    }
    return files
  })
}

export function runPythonChecks(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()

    return yield* withTempDir("norn-pycache.", pycacheDir =>
      Effect.gen(function* () {
        const pyEnv = {
          ...baseEnv,
          PYTHONSAFEPATH: "1",
          PYTHONDONTWRITEBYTECODE: "1",
          PYTHONPYCACHEPREFIX: pycacheDir,
        }
        const sources = yield* runChecked([
          "git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--",
          "*.ts", "*.tsx", "*.mts", "*.cts", "*.js", "*.mjs", "*.cjs", "*.jsx",
        ], { cwd, env: pyEnv })
        yield* runChecked(["python3", "-B", "scripts/ci/source_comments.py"], { cwd, env: pyEnv })
        yield* runChecked(["bun", "tools/lint/api.mjs"], { cwd, env: pyEnv })
        const commentCode = yield* runInherit([
          "tools/lint/node_modules/.bin/oxlint", "--config", "tools/lint/comments.json",
          "--disable-nested-config", "--no-ignore", "--", ...sources.stdout.split("\0").filter(Boolean),
        ], { cwd, env: pyEnv })
        if (commentCode !== 0) return commentCode
        const contentCode = yield* runInherit(["bun", "scripts/ci/business-content.ts"], { cwd, env: pyEnv })
        if (contentCode !== 0) return contentCode
        const scriptTests = yield* discoverScriptTests(cwd, pyEnv)
        const [nameGateCode, bunTestsCode, sdkTestCode, controlsTestCode] = yield* Effect.all(
          [
            runInherit(["bun", "scripts/ci/name-gate.ts", "tree"], { cwd, env: pyEnv }),
            runInherit(["bun", "test", "--timeout", "30000", ...scriptTests], {
              cwd,
              env: pyEnv,
            }),
            runInherit(["python3", "-B", "sdks/python/regression/test_receipt.py"], {
              cwd,
              env: { ...pyEnv, PYTHONPATH: join(cwd, "sdks/python/regression") },
            }),
            runInherit(["python3", "-B", "verification/engine/test_controls.py"], {
              cwd,
              env: pyEnv,
            }),
          ],
          { concurrency: "unbounded" },
        )
        if (nameGateCode !== 0) return nameGateCode
        if (bunTestsCode !== 0) return bunTestsCode
        if (sdkTestCode !== 0) return sdkTestCode
        return controlsTestCode
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runPythonChecks()))
}
