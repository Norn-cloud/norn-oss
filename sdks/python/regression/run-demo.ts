import { join, resolve } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  copyFileSync,
  currentEnv,
  currentProcess,
  ensureDir,
  removePath,
  repoRootFromScript,
  runCapture,
  runChecked,
  runInheritChecked,
  runMain,
  spawn,
  writeFileText,
  writeStdout,
} from "../../../scripts/ci/lib/runtime.ts"

export function runRegressionDemo(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const here = import.meta.dir
    const sdk = resolve(here, "..")
    const repo = repoRootFromScript(here, 3)
    const rawWork = argv[0]
    if (!rawWork) {
      return yield* Effect.fail(new ScriptError({ message: "usage: run-demo.ts WORKDIR", exitCode: 2 }))
    }
    const env = currentEnv()
    if (!env.NORN_DEV_HOST_BIN) {
      return yield* Effect.fail(new ScriptError({ message: "NORN_DEV_HOST_BIN must name a built norn-dev-host", exitCode: 1 }))
    }
    const work = resolve(rawWork)
    yield* ensureDir(work)

    // 1. Client + pinned env
    const genPy = join(work, "gen/bin/python")
    yield* runInheritChecked(["python3", "-m", "venv", join(work, "gen")], { env })
    yield* runInheritChecked(
      [genPy, "-m", "pip", "install", "--disable-pip-version-check", "--no-input", "-q", "--require-hashes", "-r", join(sdk, "requirements.txt")],
      { env },
    )
    yield* runInheritChecked(["python3", "-I", join(sdk, "prepare.py"), join(repo, "sdks/openapi/norn-api.openapi.json"), join(work, "client-input.json")], { env })
    const clientDir = join(work, "client")
    yield* removePath(clientDir)
    yield* ensureDir(clientDir)
    const genRes = yield* runCapture(
      [join(work, "gen/bin/openapi-python-client"), "generate", "--path", join(work, "client-input.json"), "--output-path", join(clientDir, "norn_client"), "--meta", "none"],
      { env: { ...env, PATH: `${join(work, "gen/bin")}:${env.PATH ?? ""}` } },
    )
    const genLog = genRes.stdout + genRes.stderr
    yield* writeFileText(join(work, "generate.log"), genLog)
    if (genRes.exitCode !== 0 || /Warning|WARNING|Unable to process/.test(genLog)) {
      yield* writeStdout(genLog)
      return yield* Effect.fail(new ScriptError({ message: "generator failed or reported warnings", exitCode: 1 }))
    }

    const envPy = join(work, "env/bin/python")
    yield* runInheritChecked(["python3", "-m", "venv", join(work, "env")], { env })
    yield* runInheritChecked(
      [envPy, "-m", "pip", "install", "--disable-pip-version-check", "--no-input", "-q", "--require-hashes", "-r", join(here, "requirements.txt")],
      { env },
    )
    const pyEnv = { ...env, PYTHONPATH: `${clientDir}:${here}` }

    // 2. Unit tests
    yield* runInheritChecked([envPy, "-m", "unittest", "discover", "-s", here, "-p", "test_*.py"], { env: pyEnv })

    // 3. Project served by norn dev
    const project = join(work, "lab")
    yield* removePath(project)
    yield* runChecked(["bun", join(repo, "tools/norn-ts/src/cli.ts"), "init", project, "--no-install"], { env: pyEnv })
    yield* Effect.sync(() => {
      copyFileSync(join(here, "definitions/lab.ts"), join(project, "src/lab.ts"))
      copyFileSync(join(here, "definitions/regression.ts"), join(project, "src/regression.ts"))
    })

    return yield* Effect.acquireUseRelease(
      Effect.gen(function* () {
        const outChunks: string[] = []
        const errChunks: string[] = []
        const child = spawn("bun", [join(repo, "tools/norn-ts/src/cli.ts"), "dev", "--json", "--port", "0"], {
          cwd: project,
          env: pyEnv,
          stdio: ["ignore", "pipe", "pipe"],
        })
        child.stdout?.on("data", (chunk: Buffer) => outChunks.push(chunk.toString("utf8")))
        child.stderr?.on("data", (chunk: Buffer) => errChunks.push(chunk.toString("utf8")))
        let ready = false
        for (let i = 0; i < 240; i += 1) {
          if (outChunks.join("").includes('"event":"ready"')) {
            ready = true
            break
          }
          if (child.exitCode !== null || child.signalCode !== null) {
            return yield* Effect.fail(new ScriptError({ message: `${outChunks.join("")}\n${errChunks.join("")}`, exitCode: 1 }))
          }
          yield* Effect.sleep("500 millis")
        }
        if (!ready) {
          child.kill("SIGTERM")
          return yield* Effect.fail(new ScriptError({ message: `${outChunks.join("")}\n${errChunks.join("")}`, exitCode: 1 }))
        }
        return child
      }),
      () =>
        Effect.gen(function* () {
          yield* runInheritChecked([envPy, join(here, "seed.py"), project, "2000"], { env: pyEnv })
          const notebook = yield* runChecked([envPy, join(here, "check_regression.py"), project], { env: pyEnv })
          yield* writeStdout(notebook.stdout)
          yield* writeFileText(join(work, "notebook.out"), notebook.stdout)
          if (!notebook.stdout.includes("Breusch-Pagan (LM)")) {
            return yield* Effect.fail(new ScriptError({ message: "notebook output missing Breusch-Pagan (LM)", exitCode: 1 }))
          }
          yield* runInheritChecked([envPy, join(here, "e2e_check.py"), project], { env: pyEnv })
          return 0
        }),
      child =>
        Effect.sync(() => {
          if (child.exitCode === null && child.signalCode === null) child.kill("SIGTERM")
        }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runRegressionDemo(currentProcess().argv.slice(2))))
}
