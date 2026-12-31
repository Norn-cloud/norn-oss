import { appendFileSync } from "node:fs"
import { join } from "node:path"
import { NATIVE_TEST_SHARDS, isNativeTestShardGroup, mbxBypassWarnings, mbxRemoteCacheWarning, readCompilerSessions } from "./affected.ts"
import {
  type AppError,
  Effect,
  type EnvMap,
  ScriptError,
  cpuCount,
  currentEnv,
  currentProcess,
  defaultTempRoot,
  exactEnv,
  existsSync,
  isExecutableFile,
  isRegularFile,
  mkdirSync,
  mkdtempSync,
  repoRoot,
  rmSync,
  runCapture,
  runChecked,
  runInherit,
  runMain,
  spawn,
  statSync,
  which,
  writeErrLine,
  writeLine,
  writeStdout,
} from "./lib/runtime.ts"

export function stripMbxIncompatibleRustflags(flags: string): string {
  const tokens = flags.trim().split(/\s+/).filter(Boolean)
  const kept: string[] = []
  for (let i = 0; i < tokens.length; i += 1) {
    const token = tokens[i]!
    if (token === "-Clinker-features=-lld" || token === "-Clink-arg=-fuse-ld=mold") {
      continue
    }
    if (token === "-C" && i + 1 < tokens.length) {
      const next = tokens[i + 1]!
      if (next === "linker-features=-lld" || next === "link-arg=-fuse-ld=mold") {
        i += 1
        continue
      }
    }
    kept.push(token)
  }
  return kept.join(" ")
}

export function mbxNamespaceForGroup(requestedGroup: string, targets: readonly string[]): string {
  if (
    requestedGroup === "checks-lint" ||
    requestedGroup === "checks-clippy" ||
    requestedGroup === "checks-wasm" ||
    requestedGroup === "checks-runtime" ||
    requestedGroup === "checks-cell"
  ) {
    return "norn-oss-checks"
  }
  if (requestedGroup === "native-tests" || isNativeTestShardGroup(requestedGroup)) {
    return "norn-oss-native-2"
  }
  if (requestedGroup === "native-aux") {
    return "norn-oss-native-aux"
  }
  if (
    requestedGroup === "native-2" &&
    targets.length > 0 &&
    targets.every(t => t !== "rust:tests-2" && t !== "scripts:native-2")
  ) {
    return "norn-oss-native-aux"
  }
  return `norn-oss-${requestedGroup}`
}

function isDir(path: string): boolean {
  return statSync(path, { throwIfNoEntry: false })?.isDirectory() ?? false
}

function runMoonWithDiagnostics(
  args: readonly string[],
  cwd: string,
  env: EnvMap,
): Effect.Effect<number, ScriptError> {
  return Effect.callback<number, ScriptError>(resume => {
    const child = spawn("moon", ["run", ...args], {
      cwd,
      env: exactEnv(env),
      stdio: ["inherit", "pipe", "pipe"],
    })
    const errors: string[] = []
    let remaining = 0
    let buffer = ""

    const handleLine = (line: string) => {
      currentProcess().stdout.write(`${line}\n`)
      if (/\| error(?:\[|:)/.test(line)) {
        remaining = 4
      }
      if (remaining > 0 && errors.length < 32) {
        errors.push(line)
        remaining -= 1
      }
    }

    const onChunk = (chunk: Buffer) => {
      buffer += chunk.toString("utf8")
      const parts = buffer.split("\n")
      buffer = parts.pop() ?? ""
      for (const line of parts) handleLine(line)
    }

    child.stdout?.on("data", onChunk)
    child.stderr?.on("data", onChunk)
    child.on("error", err => {
      resume(Effect.fail(new ScriptError({ message: `moon: ${err.message}`, exitCode: 127 })))
    })
    child.on("close", (code, signal) => {
      if (buffer.length > 0) handleLine(buffer)
      for (const line of errors) {
        currentProcess().stdout.write(`diagnostic | ${line}\n`)
      }
      resume(Effect.succeed(code ?? (signal ? 128 : 1)))
    })
    return Effect.sync(() => {
      if (child.exitCode === null && child.signalCode === null) {
        child.kill("SIGTERM")
      }
    })
  })
}

export function runMoonGroup(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const requestedGroup = argv[0]
    if (!requestedGroup) {
      return yield* Effect.fail(new ScriptError({ message: "supply a task group", exitCode: 2 }))
    }
    const extraArgs = argv.slice(1)
    const root = yield* repoRoot()
    const env: EnvMap = { ...currentEnv() }
    const cpus = cpuCount(env)

    let group = requestedGroup
    if (
      group === "checks-lint" ||
      group === "checks-clippy" ||
      group === "checks-wasm" ||
      group === "checks-runtime" ||
      group === "checks-cell"
    ) {
      group = "checks"
    } else if (group === "native-tests") {
      group = "native-2"
    } else if (isNativeTestShardGroup(group)) {
      const shardIndex = (NATIVE_TEST_SHARDS as readonly string[]).indexOf(group) + 1
      env.NORN_NEXTEST_SHARD = `${shardIndex}/${NATIVE_TEST_SHARDS.length}`
      group = "native-2"
    }

    const selectionArgs = ["selection", requestedGroup]
    let isolateAuthoring = false
    if (group === "checks" && cpus >= 1 && cpus <= 4) {
      isolateAuthoring = true
      selectionArgs.push("--expand-checks")
    }

    const selectionRes = yield* runChecked(["bun", "scripts/ci/affected.ts", ...selectionArgs], { cwd: root, env })
    delete env.NORN_CI_SELECTION
    const selectionLines = selectionRes.stdout.replace(/\r?\n$/, "").split(/\r?\n/)
    const cratesLine = selectionLines[0] ?? ""
    let targets = selectionLines.slice(1).filter(line => line.length > 0)

    if ((env.NORN_CI_SCOPE ?? "full") === "affected") {
      if (cratesLine) {
        env.NORN_CI_CRATES = cratesLine
      } else {
        delete env.NORN_CI_CRATES
      }
      yield* writeLine(
        `::notice title=Affected ${group}::targets: ${targets.length > 0 ? targets.join(" ") : "none"}; crates: ${env.NORN_CI_CRATES || "all"}`,
      )
    }

    if ((group === "native-2" || group === "native-aux") && !env.NORN_FEATURES_KEY) {
      const keyRes = yield* runChecked(["bun", "scripts/ci/features.ts", "--key"], { cwd: root, env })
      env.NORN_FEATURES_KEY = keyRes.stdout.trim()
    }

    let profile = env.NORN_CI_PROFILE || "auto"
    const home = env.HOME ?? ""
    if (profile === "auto") {
      if (env.RUNNER_ENVIRONMENT === "github-hosted") {
        profile = "hosted"
      } else if (env.RUNNER_ENVIRONMENT === "self-hosted") {
        profile = "warm"
      } else {
        profile = home && isRegularFile(join(home, ".local/bin/.norn-ci-warm")) ? "warm" : "local"
      }
    }

    if (profile === "hosted" || profile === "warm") {
      if (cpus <= 2 && group !== "core") {
        env.MOON_CONCURRENCY = env.MOON_CONCURRENCY || "1"
      } else if (cpus <= 4 && (group === "checks" || group === "native-2" || group === "native-aux")) {
        env.MOON_CONCURRENCY = env.MOON_CONCURRENCY || "2"
      }
      let auxJobs = cpus < 2 ? 1 : Math.floor(cpus / 2)
      const targetStr = targets.join(" ")
      if (
        targetStr === "rust:clippy" ||
        targetStr === "wasm:target" ||
        targetStr === "rust:features" ||
        targetStr === "rivet-rust:check" ||
        (targets.length > 0 && targets.every(t => t === "rust:clippy" || t === "guard:clippy"))
      ) {
        auxJobs = cpus
      } else if (requestedGroup === "native-aux" && cpus >= 6) {
        auxJobs = cpus - 2
      } else if (requestedGroup === "native-aux" && cpus >= 4) {
        auxJobs = cpus - 1
      }
      if (env.MOON_CONCURRENCY === "1") {
        auxJobs = cpus
      }
      env.NORN_CI_AUX_JOBS = env.NORN_CI_AUX_JOBS || String(Math.min(8, auxJobs))
    } else if (profile !== "local") {
      return yield* Effect.fail(
        new ScriptError({ message: "NORN_CI_PROFILE must be auto, hosted, warm or local", exitCode: 2 }),
      )
    }

    yield* writeLine(
      `CI profile=${profile} group=${group} cpus=${cpus} moon_concurrency=${env.MOON_CONCURRENCY || "auto"} aux_jobs=${env.NORN_CI_AUX_JOBS || "8"}`,
    )

    if (targets.length === 0) {
      yield* writeLine(`Nothing in ${group} is affected by this change`)
      return 0
    }

    if (targets[0] === "scripts:secrets" && targets.length > 1) {
      const secretsCode = yield* runInherit(["moon", "run", "scripts:secrets", ...extraArgs], { cwd: root, env })
      if (secretsCode !== 0) return secretsCode
      targets = targets.slice(1)
    }

    if (!env.UV_CACHE_DIR && home && isDir(join(home, ".local/share/norn-ci/uv"))) {
      env.UV_CACHE_DIR = join(home, ".local/share/norn-ci/uv")
    }

    const mbxDataDir = join(env.XDG_DATA_HOME || join(home, ".local/share"), "mbx")
    if (!env.MBX_CACHE_DIR && home && isDir(join(home, ".local/share/norn-ci/mbx"))) {
      env.MBX_CACHE_DIR = join(home, ".local/share/norn-ci/mbx")
    }
    const mbxCacheDir = env.MBX_CACHE_DIR || join(env.XDG_CACHE_HOME || join(home, ".cache"), "mbx")
    const mbxHasRemote = Boolean(
      env.NORN_MBX_BUCKET && env.NORN_MBX_ENDPOINT && env.AWS_ACCESS_KEY_ID && env.AWS_SECRET_ACCESS_KEY,
    )

    let mbxActive = false
    if ((mbxHasRemote || isDir(mbxCacheDir)) && which("mbx", env)) {
      if (mbxHasRemote) {
        env.MBX_REMOTE_URL = `s3://${env.NORN_MBX_BUCKET!}/mbx-oss`
        env.MBX_REMOTE_NAMESPACE = mbxNamespaceForGroup(requestedGroup, targets)
        env.MBX_REMOTE_MODE = env.NORN_MBX_MODE || "read-only"
        env.MBX_REMOTE_S3_ENDPOINT = env.NORN_MBX_ENDPOINT!
        env.MBX_REMOTE_S3_REGION = "auto"
        env.MBX_REMOTE_S3_FORCE_PATH_STYLE = "true"
        env.AWS_EC2_METADATA_DISABLED = "true"
      }
      env.MBX_TARGET_VIEWS = "false"
      env.MBX_GC_MIN_FREE_SIZE = "4GiB"
      const cacheLimit =
        profile === "warm" ? "24GiB" : group === "native-1" ? "12GiB" : group === "checks" ? "16GiB" : "20GiB"
      env.MBX_GC_MAX_SIZE = env.MBX_GC_MAX_SIZE || cacheLimit
      yield* writeLine(`mbx retention=${env.MBX_GC_MAX_SIZE} min_free=${env.MBX_GC_MIN_FREE_SIZE}`)
      env.MBX_DISPLAY = "plain"
      env.MBX_SUMMARY = "short"
      if (env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS) {
        const cleaned = stripMbxIncompatibleRustflags(env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS)
        if (cleaned) {
          env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = cleaned
        } else {
          delete env.CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS
        }
      }
      yield* runChecked(["mbx", "setup", "--yes"], { cwd: root, env })
      const mbxShimDir = join(mbxDataDir, "bin")
      if (isExecutableFile(join(mbxShimDir, "cargo"))) {
        mbxActive = true
        env.PATH = `${mbxShimDir}:${env.PATH ?? ""}`
        env.CARGO = join(mbxShimDir, "cargo")
        env.CARGO_PROFILE_TEST_LTO = env.CARGO_PROFILE_TEST_LTO || "off"
        env.MBX_SHARED_INCREMENTAL = env.MBX_SHARED_INCREMENTAL || "false"
        if (mbxHasRemote) {
          yield* writeLine(
            `::notice title=mbx remote cache::enabled (mode=${env.MBX_REMOTE_MODE}, namespace=${env.MBX_REMOTE_NAMESPACE})`,
          )
        } else {
          yield* writeLine(`::notice title=mbx local cache::enabled (pre-warmed dir=${mbxCacheDir})`)
        }
      }
    }

    const runMoon = (moonArgs: readonly string[]): Effect.Effect<number, AppError> => {
      const needsReports = Boolean(
        (env.GITHUB_STEP_SUMMARY || mbxActive) &&
          (group === "checks" || group === "native-1" || group === "native-2" || group === "native-aux"),
      )
      const execute = (reportsDir: string | undefined): Effect.Effect<number, AppError> =>
        Effect.gen(function* () {
          const passEnv: EnvMap = { ...env }
          if (reportsDir) {
            passEnv.NORN_CI_MBX_REPORTS = reportsDir
          } else {
            delete passEnv.NORN_CI_MBX_REPORTS
          }
          const code =
            (requestedGroup === "checks-lint" || requestedGroup === "checks-clippy") && Boolean(env.GITHUB_ACTIONS)
              ? yield* runMoonWithDiagnostics(moonArgs, root, passEnv)
              : yield* runInherit(["moon", "run", ...moonArgs], { cwd: root, env: passEnv })

          if (mbxActive && reportsDir) {
            yield* Effect.ignoreCause(
              Effect.gen(function* () {
                const sessions = yield* Effect.sync(() => readCompilerSessions(reportsDir))
                if (mbxHasRemote) {
                  const warning = yield* Effect.sync(() =>
                    mbxRemoteCacheWarning(sessions, {
                      remoteEnabled: true,
                      ...(env.MBX_REMOTE_MODE ? { remoteMode: env.MBX_REMOTE_MODE } : {}),
                      ...(env.MBX_REMOTE_NAMESPACE ? { namespace: env.MBX_REMOTE_NAMESPACE } : {}),
                    }),
                  )
                  if (warning) {
                    yield* writeLine(`::warning title=mbx remote cache degraded::${warning}`)
                  }
                }
                const bypassWarnings = yield* Effect.sync(() =>
                  mbxBypassWarnings(sessions, {
                    ...(env.MBX_REMOTE_NAMESPACE ? { namespace: env.MBX_REMOTE_NAMESPACE } : {}),
                  }),
                )
                for (const warning of bypassWarnings) {
                  yield* writeLine(`::warning title=mbx cache mostly bypassed::${warning}`)
                }
              }),
            )
          }

          const summaryPath = env.GITHUB_STEP_SUMMARY
          if (summaryPath && existsSync(join(root, ".moon/cache/runReport.json"))) {
            const times = yield* runCapture(["bun", "scripts/ci/affected.ts", "task-times"], {
              cwd: root,
              env: passEnv,
            })
            if (times.exitCode === 0) {
              yield* Effect.sync(() => appendFileSync(summaryPath, times.stdout, "utf8"))
            } else {
              yield* writeLine("::notice::Moon timing report unavailable")
            }
          }
          return code
        })

      if (needsReports) {
        return Effect.gen(function* () {
          const base = defaultTempRoot(env)
          const dirRes = yield* Effect.result(
            Effect.try({
              try: () => {
                mkdirSync(base, { recursive: true })
                return mkdtempSync(join(base, "norn-mbx."))
              },
              catch: cause => cause,
            }),
          )
          const reportsDir = dirRes._tag === "Success" ? dirRes.success : undefined
          if (!reportsDir) {
            yield* Effect.ignoreCause(writeLine("::notice::mbx report directory unavailable"))
          }
          return yield* Effect.ensuring(
            execute(reportsDir),
            reportsDir
              ? Effect.ignoreCause(
                  Effect.try({
                    try: () => rmSync(reportsDir, { recursive: true, force: true }),
                    catch: cause => cause,
                  }),
                )
              : Effect.void,
          )
        })
      }
      return execute(undefined)
    }

    if (group === "native-1" && targets.includes("scripts:runnable-status")) {
      delete env.NORN_CI_CRATES
      if (profile === "warm" && env.NORN_NATIVE_GATE_HIT !== "true" && env.MOON_CONCURRENCY !== "1" && cpus >= 8) {
        const firstCode = yield* runMoon(["rust:tests-1", "scripts:prepare-gate", ...extraArgs])
        if (firstCode !== 0) return firstCode
        env.NORN_NATIVE_GATE_HIT = "true"
      } else {
        const firstCode = yield* runMoon(["rust:tests-1", ...extraArgs])
        if (firstCode !== 0) return firstCode
      }
      return yield* runMoon(["scripts:runnable-status", ...extraArgs])
    }

    if (isolateAuthoring && targets.includes("authoring:suite") && targets.length > 1) {
      const otherTargets = targets.filter(t => t !== "authoring:suite")
      const firstCode = yield* runMoon([...otherTargets, "authoring:prepare", ...extraArgs])
      if (firstCode !== 0) return firstCode
      return yield* runMoon(["authoring:suite", "--upstream", "none", "--cache", "off", ...extraArgs])
    }

    void writeStdout
    void writeErrLine
    return yield* runMoon([...targets, ...extraArgs])
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runMoonGroup(currentProcess().argv.slice(2))))
}
