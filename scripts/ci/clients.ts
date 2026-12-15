import { join } from "node:path"
import {
  type AppError,
  Effect,
  type EnvMap,
  ScriptError,
  currentEnv,
  currentProcess,
  isRegularFile,
  readFileBytes,
  runChecked,
  runInherit,
  runInheritChecked,
  runMain,
  which,
  withTempDir,
  writeFileText,
} from "./lib/runtime.ts"
import { defaultCargoTargetDir } from "./task-env.ts"

export function runClientParallelBranches(
  upstream: string,
  specPath: string,
  cwd: string,
  env: EnvMap,
): Effect.Effect<number, AppError> {
  const validateSpec = Effect.gen(function* () {
    const venvDir = join(upstream, "openapi-venv")
    const venvPy = join(venvDir, "bin/python")
    if (which("uv", env)) {
      const venvCode = yield* runInherit(["uv", "venv", "--quiet", "--python", "python3", venvDir], { cwd, env })
      if (venvCode !== 0) return venvCode
      const pipCode = yield* runInherit(
        ["uv", "pip", "install", "--quiet", "--python", venvPy, "openapi-spec-validator==0.9.0"],
        { cwd, env },
      )
      if (pipCode !== 0) return pipCode
    } else {
      const venvCode = yield* runInherit(["python3", "-m", "venv", venvDir], { cwd, env })
      if (venvCode !== 0) return venvCode
      const pipCode = yield* runInherit(
        [venvPy, "-m", "pip", "install", "--disable-pip-version-check", "--no-input", "openapi-spec-validator==0.9.0"],
        { cwd, env },
      )
      if (pipCode !== 0) return pipCode
    }
    return yield* runInherit([venvPy, "-m", "openapi_spec_validator", specPath], { cwd, env })
  })

  const runDemo = env.NORN_DEV_HOST_BIN && isRegularFile(env.NORN_DEV_HOST_BIN)
    ? runInherit(["bun", "sdks/python/run-demo.ts", join(upstream, "python-client")], { cwd, env })
    : Effect.succeed(0)

  return Effect.map(
    Effect.all([runDemo, validateSpec], { concurrency: "unbounded" }),
    ([demoCode, validatorCode]) => (demoCode !== 0 ? demoCode : validatorCode),
  )
}

export function runClients(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()
    const nornBin = join(cwd, "target/moon/native/norn")
    const env: EnvMap = {
      ...baseEnv,
      CI: "true",
      CARGO_TARGET_DIR: defaultCargoTargetDir(cwd, baseEnv),
      NORN_BIN: nornBin,
      NORN_DEV_HOST_BIN: join(cwd, "target/moon/native/norn-dev-host"),
    }

    const irSchema = yield* readFileBytes(join(cwd, "crates/norn-ir/schema/artifact_envelope.schema.json"))
    const sdkSchema = yield* readFileBytes(join(cwd, "sdks/openapi/norn-ir.schemas.json"))
    if (Buffer.compare(irSchema, sdkSchema) !== 0) {
      return yield* Effect.fail(
        new ScriptError({
          message: "Refresh the SDK envelope schema from the canonical IR schema (see sdks/README.md).",
          exitCode: 1,
        }),
      )
    }

    return yield* withTempDir("norn-moon.", upstream =>
      Effect.gen(function* () {
        const specPath = join(upstream, "norn-api.openapi.json")
        const apiTsPath = join(upstream, "norn-api.ts")
        const liveApiTsPath = join(upstream, "norn-api-live.ts")
        const openApiRes = yield* runChecked([nornBin, "openapi"], { cwd, env })
        yield* writeFileText(specPath, openApiRes.stdout)
        yield* runInheritChecked(
          ["bun", "scripts/generate-api.ts", specPath, liveApiTsPath],
          { cwd: join(cwd, "packages/norn-sdk"), env },
        )
        yield* runInheritChecked(
          ["bun", "scripts/generate-api.ts", join(cwd, "sdks/openapi/norn-api.openapi.json"), apiTsPath],
          { cwd: join(cwd, "packages/norn-sdk"), env },
        )
        yield* runInheritChecked(["diff", "-u", "packages/norn-sdk/src/generated/norn-api.ts", apiTsPath], { cwd, env })
        return yield* runClientParallelBranches(upstream, specPath, cwd, env)
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runClients()))
}
