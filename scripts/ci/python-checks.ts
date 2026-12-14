import { join } from "node:path"
import {
  type AppError,
  Effect,
  currentEnv,
  currentProcess,
  runInherit,
  runMain,
  withTempDir,
} from "./lib/runtime.ts"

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
        const [nameGateCode, bunTestsCode, sdkTestCode] = yield* Effect.all(
          [
            runInherit(["bun", "scripts/ci/name-gate.ts", "tree"], { cwd, env: pyEnv }),
            runInherit(
              [
                "bun",
                "test",
                "--timeout",
                "30000",
                "scripts/ci/name-gate.test.ts",
                "scripts/ci/affected.test.ts",
                "scripts/ci/test-tiers.test.ts",
                "scripts/ci/local-fast-loop.test.ts",
              ],
              {
                cwd,
                env: pyEnv,
              },
            ),
            runInherit(["python3", "-B", "sdks/python/regression/test_receipt.py"], {
              cwd,
              env: { ...pyEnv, PYTHONPATH: join(cwd, "sdks/python/regression") },
            }),
          ],
          { concurrency: "unbounded" },
        )
        if (nameGateCode !== 0) return nameGateCode
        if (bunTestsCode !== 0) return bunTestsCode
        return sdkTestCode
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runPythonChecks()))
}
