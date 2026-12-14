import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  readFileText,
  runChecked,
  runInheritChecked,
  runMain,
  withTempDir,
  writeFileText,
} from "./lib/runtime.ts"
import { defaultCargoTargetDir } from "./task-env.ts"

const PINNED_ARTIFACTS: readonly (readonly [string, string])[] = [
  ["toy.contacts.source", "fixtures/ir/synthetic-contact.source_schema.json"],
  ["toy.rows", "fixtures/ir/synthetic-rows.mapping.json"],
]

export function runAuthoringFixtures(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()
    const nornBin = join(cwd, "target/moon/native/norn")
    const env = {
      ...baseEnv,
      CI: "true",
      CARGO_TARGET_DIR: defaultCargoTargetDir(cwd, baseEnv),
      NORN_BIN: nornBin,
    }

    return yield* withTempDir("norn-moon.", upstream =>
      Effect.gen(function* () {
        const coreOut = join(upstream, "core-artifacts.json")
        yield* runInheritChecked(
          [nornBin, "compile", "tools/norn-ts/fixtures/core", "--org", "org_demo", "--env", "dev", "--out", coreOut],
          { cwd, env },
        )
        const raw = yield* readFileText(coreOut)
        const artifacts = yield* Effect.try({
          try: () => JSON.parse(raw) as unknown,
          catch: cause => new ScriptError({ message: String(cause), exitCode: 1 }),
        })
        if (!Array.isArray(artifacts)) {
          return yield* Effect.fail(new ScriptError({ message: "core-artifacts.json must be an array", exitCode: 1 }))
        }
        for (const [id, relPath] of PINNED_ARTIFACTS) {
          const artifact = artifacts.find(
            (value): value is Record<string, unknown> =>
              typeof value === "object" && value !== null && (value as Record<string, unknown>).artifactId === id,
          )
          if (!artifact) {
            return yield* Effect.fail(new ScriptError({ message: `missing ${id}`, exitCode: 1 }))
          }
          const expected = `${JSON.stringify(artifact, null, 2)}\n`
          const actual = yield* readFileText(join(cwd, relPath))
          if (actual !== expected) {
            return yield* Effect.fail(new ScriptError({ message: `${relPath} drifted from native norn compile`, exitCode: 1 }))
          }
        }
        const taskOut = join(upstream, "task.json")
        const contextOut = join(upstream, "context.json")
        yield* runInheritChecked(
          [nornBin, "compile", "tools/norn-ts/fixtures/quickstart", "--org", "example", "--env", "local", "--out", taskOut],
          { cwd, env },
        )
        yield* writeFileText(contextOut, "{}\n")
        const checked = yield* runChecked(
          [nornBin, "check", "--artifacts", taskOut, "--context", contextOut],
          { cwd, env },
        )
        yield* writeFileText(join(upstream, "check.json"), checked.stdout)
        return 0
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runAuthoringFixtures()))
}
