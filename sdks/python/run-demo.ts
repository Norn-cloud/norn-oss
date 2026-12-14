import { join, resolve } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  copyFileSync,
  currentEnv,
  currentProcess,
  ensureDir,
  existsSync,
  readFileText,
  removePath,
  repoRootFromScript,
  request,
  runCapture,
  runChecked,
  runInheritChecked,
  runMain,
  spawn,
  which,
  writeFileText,
  writeLine,
  writeStdout,
} from "../../scripts/ci/lib/runtime.ts"

function installPythonEnv(
  venvDir: string,
  requirementsPath: string,
  env: Record<string, string>,
  preferUv: boolean,
): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const py = join(venvDir, "bin/python")
    if (preferUv && which("uv", env)) {
      yield* runInheritChecked(["uv", "venv", "--quiet", "--python", "python3", venvDir], { env })
      yield* runInheritChecked(["uv", "pip", "install", "--quiet", "--python", py, "--require-hashes", "-r", requirementsPath], { env })
    } else {
      yield* runInheritChecked(["python3", "-m", "venv", venvDir], { env })
      yield* runInheritChecked(
        [py, "-m", "pip", "install", "--disable-pip-version-check", "--no-input", "-q", "--require-hashes", "-r", requirementsPath],
        { env },
      )
    }
    return py
  })
}

function withDevServer<A, E>(
  repo: string,
  project: string,
  work: string,
  env: Record<string, string>,
  use: () => Effect.Effect<A, E>,
): Effect.Effect<A, E | AppError> {
  return Effect.acquireUseRelease(
    Effect.gen(function* () {
      const ndjsonPath = join(work, "dev.ndjson")
      const errPath = join(work, "dev.err")
      yield* writeFileText(ndjsonPath, "")
      yield* writeFileText(errPath, "")
      const outChunks: string[] = []
      const errChunks: string[] = []
      const child = spawn("bun", [join(repo, "tools/norn-ts/src/cli.ts"), "dev", "--json", "--port", "0"], {
        cwd: project,
        env,
        stdio: ["ignore", "pipe", "pipe"],
      })
      child.stdout?.on("data", (chunk: Buffer) => {
        outChunks.push(chunk.toString("utf8"))
      })
      child.stderr?.on("data", (chunk: Buffer) => {
        errChunks.push(chunk.toString("utf8"))
      })

      let ready = false
      for (let i = 0; i < 240; i += 1) {
        const combined = outChunks.join("")
        if (combined.includes('"event":"ready"')) {
          ready = true
          break
        }
        if (child.exitCode !== null || child.signalCode !== null) {
          return yield* Effect.fail(
            new ScriptError({ message: `norn dev exited early:\n${combined}\n${errChunks.join("")}`, exitCode: 1 }),
          )
        }
        yield* Effect.sleep("500 millis")
      }
      if (!ready) {
        child.kill("SIGTERM")
        return yield* Effect.fail(
          new ScriptError({ message: `norn dev did not become ready:\n${outChunks.join("")}\n${errChunks.join("")}`, exitCode: 1 }),
        )
      }
      return child
    }),
    () => use(),
    child =>
      Effect.sync(() => {
        if (child.exitCode === null && child.signalCode === null) {
          child.kill("SIGTERM")
        }
      }),
  )
}

export function runPythonClientDemo(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const here = import.meta.dir
    const repo = repoRootFromScript(here, 2)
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

    // 1. Generate client
    yield* installPythonEnv(join(work, "gen"), join(here, "requirements.txt"), env, true)
    yield* runInheritChecked(["python3", "-I", join(here, "prepare.py"), join(repo, "sdks/openapi/norn-api.openapi.json"), join(work, "client-input.json")], { env })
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
      return yield* Effect.fail(new ScriptError({ message: "the generator reported warnings; the client would be missing pieces", exitCode: 1 }))
    }

    // 2. Demo env + mypy
    const demoPy = yield* installPythonEnv(join(work, "demo"), join(here, "examples/requirements.txt"), env, true)
    yield* runInheritChecked([demoPy, "-m", "mypy", "--no-incremental", "--config-file", join(here, "mypy.ini"), "norn_client"], {
      cwd: clientDir,
      env,
    })

    // 3. Project served by norn dev
    const project = join(work, "shop")
    yield* removePath(project)
    yield* runChecked(["bun", join(repo, "tools/norn-ts/src/cli.ts"), "init", project, "--no-install"], { env })
    yield* Effect.sync(() => copyFileSync(join(here, "examples/demo-project/order.ts"), join(project, "src/order.ts")))

    return yield* withDevServer(repo, project, work, env, () =>
      Effect.gen(function* () {
        const devJsonRaw = yield* readFileText(join(project, ".norn/dev.json"))
        const devJson = yield* Effect.try({
          try: () => JSON.parse(devJsonRaw) as { url: string },
          catch: cause => new ScriptError({ message: String(cause), exitCode: 1 }),
        })
        const token = (yield* readFileText(join(project, ".norn/dev.token"))).trim()
        const url = devJson.url

        const seedCall = (action: string, body: string) =>
          Effect.gen(function* () {
            const resp = yield* Effect.mapError(
              request(`${url}/v1/actions/${action}?orgId=local&environmentId=dev`, {
                method: "POST",
                headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
                body,
              }),
              cause => new ScriptError({ message: `seed call ${action} failed: ${String(cause)}`, exitCode: 1 }),
            )
            const text = yield* Effect.tryPromise({
              try: () => resp.text(),
              catch: cause => new ScriptError({ message: String(cause), exitCode: 1 }),
            })
            if (resp.status !== 200) {
              return yield* Effect.fail(new ScriptError({ message: `seed call ${action} refused (${resp.status}): ${text}`, exitCode: 1 }))
            }
          })

        yield* seedCall("shop.product.add", '{"input":{"sku":"SKU-1","name":"Ring","price":"19.99"},"idempotencyKey":"seed-1"}')
        yield* seedCall("shop.product.add", '{"input":{"sku":"SKU-2","name":"Chain","price":"42.50"},"idempotencyKey":"seed-2"}')
        yield* seedCall("shop.orderline.add", '{"input":{"line":"L-1","sku":"SKU-1","quantity":"2"},"idempotencyKey":"seed-3"}')
        yield* seedCall("shop.orderline.add", '{"input":{"line":"L-2","sku":"SKU-1","quantity":"1"},"idempotencyKey":"seed-4"}')

        const demoRes = yield* runChecked([demoPy, join(here, "examples/explore_cell.py"), project], {
          env: { ...env, PYTHONPATH: clientDir },
        })
        yield* writeStdout(demoRes.stdout)
        yield* writeFileText(join(work, "demo.out"), demoRes.stdout)
        for (const expected of ["SKU-1", "SKU-2", "19.99", "L-1", "links touching shop.Product/SKU-1", "product"]) {
          if (!demoRes.stdout.includes(expected)) {
            return yield* Effect.fail(new ScriptError({ message: `the demo output lacks: ${expected}`, exitCode: 1 }))
          }
        }
        void existsSync
        yield* writeLine("python client demo: ok")
        return 0
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runPythonClientDemo(currentProcess().argv.slice(2))))
}
