import { join, resolve } from "node:path"
import {
  type AppError,
  Effect,
  type EnvMap,
  ScriptError,
  chmodSync,
  cpuCount,
  currentEnv,
  currentProcess,
  getEnv,
  isExecutableFile,
  readFileText,
  runCapture,
  runInherit,
  runInheritChecked,
  runMain,
  which,
  withTempDir,
  writeErrLine,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"

let reportCounter = 0

export const CACHE_CREDENTIAL_KEYS = [
  "ACTIONS_ID_TOKEN_REQUEST_URL",
  "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
  "AWS_ACCESS_KEY_ID",
  "AWS_SECRET_ACCESS_KEY",
  "AWS_SESSION_TOKEN",
  "NORN_MBX_BUCKET",
  "NORN_MBX_ENDPOINT",
  "NORN_MBX_MODE",
  "MBX_REMOTE_URL",
  "MBX_REMOTE_MODE",
  "MBX_REMOTE_S3_ENDPOINT",
  "MBX_REMOTE_TRUST_WRITES",
  "NORN_SCCACHE_BUCKET",
  "NORN_SCCACHE_ENDPOINT",
  "NORN_SCCACHE_KEY_ID",
  "NORN_SCCACHE_SECRET",
] as const

export function stripCacheCredentials(env: EnvMap): EnvMap {
  const cleaned: EnvMap = { ...env }
  for (const key of CACHE_CREDENTIAL_KEYS) {
    delete cleaned[key]
  }
  return cleaned
}

export function nextestBuildOnly(profile: string, selection: readonly string[]): readonly [string, ...string[]] {
  return ["cargo", "nextest", "--profile", profile, "list", "--list-type", "binaries-only", "--locked", ...selection]
}

export function testRunEnv(env: EnvMap): EnvMap {
  const cleaned: EnvMap = { ...stripCacheCredentials(env) }
  delete cleaned.MBX_STATS_REPORT
  return cleaned
}

export function docTestWrapper(rustdoc: string, log: string): string {
  const quote = (text: string) => `'${text.replaceAll("'", "'\\''")}'`
  return [
    "#!/bin/sh",
    `case " $* " in *" --test "*) echo run >> ${quote(log)} ;; esac`,
    `exec env ${[...CACHE_CREDENTIAL_KEYS, "MBX_SOCKET"].map(key => `-u ${key}`).join(" ")} ${quote(rustdoc)} "$@"`,
    "",
  ].join("\n")
}

export function runDocTests(
  cmd: readonly [string, ...string[]],
  opts?: { readonly cwd?: string; readonly env?: EnvMap },
): Effect.Effect<number, AppError> {
  return withTempDir("norn-rustdoc.", dir =>
    Effect.gen(function* () {
      const env = opts?.env ?? currentEnv()
      const wrapper = join(dir, "rustdoc")
      const log = join(dir, "runs")
      yield* writeFileText(log, "")
      yield* writeFileText(wrapper, docTestWrapper(env.RUSTDOC || "rustdoc", log))
      yield* Effect.sync(() => chmodSync(wrapper, 0o755))
      const code = yield* runInherit(cmd, {
        ...(opts?.cwd !== undefined ? { cwd: opts.cwd } : {}),
        env: { ...env, RUSTDOC: wrapper },
      })
      const runs = (yield* readFileText(log)).split("\n").filter(line => line !== "").length
      yield* writeLine(`rustdoc --test calls in a separate environment: ${runs}`)
      return code
    }),
  )
}

export function compilerReportEnv(lane: string, env: EnvMap = currentEnv()): EnvMap {
  const dir = env.NORN_CI_MBX_REPORTS
  if (dir && !env.MBX_STATS_REPORT) {
    reportCounter += 1
    const suffix = reportCounter === 1 ? `${currentProcess().pid}` : `${currentProcess().pid}${reportCounter}`
    return { ...env, MBX_STATS_REPORT: join(dir, `${lane}.${suffix}.json`) }
  }
  return { ...env }
}

function gitGrepFixed(
  base: string,
  marker: string,
  pathspec: string,
  cwd: string,
  env: EnvMap,
): Effect.Effect<boolean, AppError> {
  return Effect.map(
    runCapture(["git", "grep", "-q", "-F", marker, base, "--", pathspec], { cwd, env }),
    res => res.exitCode === 0,
  )
}

export function checksCacheEnv(
  lane: string,
  opts?: { readonly cwd?: string; readonly env?: EnvMap },
): Effect.Effect<EnvMap, AppError> {
  return Effect.gen(function* () {
    const cwd = opts?.cwd ?? currentProcess().cwd()
    let env = compilerReportEnv(lane, opts?.env ?? currentEnv())
    if (env.MBX_REMOTE_NAMESPACE !== "norn-oss-checks") {
      return env
    }
    if (lane === "cell" || lane === "checker") {
      const cpus = cpuCount(env)
      if (cpus >= 8) {
        const baseTarget = env.CARGO_TARGET_DIR || join(cwd, "target")
        env = {
          ...env,
          CARGO_TARGET_DIR: join(baseTarget, "ci-oracles"),
          CARGO_BUILD_JOBS: env.CARGO_BUILD_JOBS || env.NORN_CI_AUX_JOBS || "4",
        }
      }
    }
    const candidates: readonly (readonly [string, string])[] =
      lane === "wasm-target"
        ? [
            ["crates/norn-checker-wasm/moon.yml", "with-checks-cache wasm-target"],
            ["crates/norn-checker-wasm/moon.yml", "with_checks_cache wasm-target"],
          ]
        : lane === "wasm-release" || lane === "wasm-cell"
          ? [
              ["scripts/ci/wasm-build.ts", "withChecksCache("],
              ["scripts/ci/wasm-build.sh", "with_checks_cache "],
            ]
          : [
              ["scripts/ci/task-env.ts", "export function withChecksCache("],
              ["scripts/ci/task-env.sh", "with_checks_cache() {"],
            ]
    if (env.NORN_CI_SCOPE !== "affected") {
      return { ...env, MBX_REMOTE_NAMESPACE: `norn-oss-checks/${lane}` }
    }
    const base = env.NORN_CI_BASE
    if (!base) {
      return yield* Effect.fail(new ScriptError({ message: "NORN_CI_BASE must be set for affected checks cache", exitCode: 1 }))
    }
    for (const [writer, marker] of candidates) {
      const matched = yield* gitGrepFixed(base, marker, writer, cwd, env)
      if (matched) {
        return { ...env, MBX_REMOTE_NAMESPACE: `norn-oss-checks/${lane}` }
      }
    }
    return env
  })
}

export function withChecksCache(
  lane: string,
  cmd: readonly [string, ...string[]],
  opts?: { readonly cwd?: string; readonly env?: EnvMap },
): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const env = yield* checksCacheEnv(lane, opts)
    return yield* runInherit(cmd, { ...(opts?.cwd !== undefined ? { cwd: opts.cwd } : {}), env })
  })
}

function gitShowFile(
  base: string,
  repoPath: string,
  cwd: string,
  env: EnvMap,
): Effect.Effect<string | null, AppError> {
  return Effect.map(
    runCapture(["git", "show", `${base}:${repoPath}`], { cwd, env }),
    res => (res.exitCode === 0 ? res.stdout : null),
  )
}

export function matchesWithNativeCache(source: string, lane: string): boolean {
  const compact = source.replace(/\s+/g, " ")
  return (
    compact.includes(`withNativeCache("${lane}"`) ||
    compact.includes(`withNativeCache( "${lane}"`) ||
    compact.includes(`withNativeCache('${lane}'`) ||
    compact.includes(`withNativeCache( '${lane}'`)
  )
}

export function nativeCacheEnv(
  lane: string,
  opts?: { readonly cwd?: string; readonly env?: EnvMap },
): Effect.Effect<EnvMap, AppError> {
  return Effect.gen(function* () {
    const cwd = opts?.cwd ?? currentProcess().cwd()
    const env = compilerReportEnv(lane, opts?.env ?? currentEnv())
    const writer = lane === "rivet" || lane.startsWith("rivet-") ? "rivet" : "features"
    const baseNs =
      env.MBX_REMOTE_NAMESPACE === "norn-oss-native-aux" || env.MBX_REMOTE_NAMESPACE === "norn-oss-native-2"
        ? env.MBX_REMOTE_NAMESPACE
        : undefined
    if (!baseNs) {
      return env
    }
    if (env.NORN_CI_SCOPE !== "affected") {
      return { ...env, MBX_REMOTE_NAMESPACE: `${baseNs}/${lane}` }
    }
    const base = env.NORN_CI_BASE
    if (!base) {
      return yield* Effect.fail(new ScriptError({ message: "NORN_CI_BASE must be set for affected native cache", exitCode: 1 }))
    }
    const tsSource = yield* gitShowFile(base, `scripts/ci/${writer}.ts`, cwd, env)
    if (tsSource !== null && matchesWithNativeCache(tsSource, lane)) {
      return { ...env, MBX_REMOTE_NAMESPACE: `${baseNs}/${lane}` }
    }
    const shMatched = yield* gitGrepFixed(base, `with_native_cache ${lane} `, `:(top)scripts/ci/${writer}.sh`, cwd, env)
    if (shMatched) {
      return { ...env, MBX_REMOTE_NAMESPACE: `${baseNs}/${lane}` }
    }
    return env
  })
}

export function withNativeCache(
  lane: string,
  cmd: readonly [string, ...string[]],
  opts?: { readonly cwd?: string; readonly env?: EnvMap },
): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const env = yield* nativeCacheEnv(lane, opts)
    return yield* runInherit(cmd, { ...(opts?.cwd !== undefined ? { cwd: opts.cwd } : {}), env })
  })
}

export function missingTool(crate: string, version: string, found?: string): Effect.Effect<never, ScriptError> {
  const actual = found && found.trim().length > 0 ? found.trim() : "none"
  return Effect.fail(
    new ScriptError({
      message: `::error::${crate} ${version} is required, found ${actual}. CI installs it prebuilt (.github/workflows/ci.yml); scripts/ci/bake-warm-image.ts bakes it into the runner image. Install that release binary; nothing here builds tools from source.`,
      exitCode: 1,
    }),
  )
}

export function ensureTool(
  crate: string,
  version: string,
  binary: string,
  prefix: string = binary,
  env: EnvMap = currentEnv(),
): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const res = yield* Effect.catch(
      runCapture([binary, "--version"], { env }),
      () => Effect.succeed({ stdout: "", stderr: "", exitCode: 127 }),
    )
    const found = res.exitCode === 0 ? res.stdout.trim() : ""
    if (found !== `${prefix} ${version}`) {
      return yield* missingTool(crate, version, found)
    }
  })
}

export function ensureNextest(env: EnvMap = currentEnv()): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const res = yield* Effect.catch(
      runCapture(["cargo", "nextest", "--version"], { env }),
      () => Effect.succeed({ stdout: "", stderr: "", exitCode: 127 }),
    )
    const firstLine = res.exitCode === 0 ? (res.stdout.split("\n")[0] ?? "").trim() : ""
    if (!firstLine.startsWith("cargo-nextest 0.9.152 ")) {
      return yield* missingTool("cargo-nextest", "0.9.152", firstLine)
    }
  })
}

export function defaultInteropCacheDir(env: EnvMap): string | undefined {
  if (env.NORN_INTEROP_CACHE) return env.NORN_INTEROP_CACHE
  return env.RUNNER_TEMP ? join(env.RUNNER_TEMP, "norn-interop-cache") : undefined
}

export function interopImporterCommand(root: string, outputDir: string): readonly [string, ...string[]] {
  return ["bun", join(root, "scripts/importers/erpnext-runtime.ts"), "--output", outputDir, "--interop-only"]
}

export function prepareInterop(
  upstreamDir: string,
  opts?: { readonly cwd?: string; readonly env?: EnvMap },
): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const cwd = opts?.cwd ?? currentProcess().cwd()
    const env = opts?.env ?? currentEnv()
    const fixtureDir = env.NORN_UPSTREAM_FIXTURE_DIR || join(upstreamDir, "interop")
    const acquire = interopImporterCommand(cwd, fixtureDir)
    const runnerTemp = env.RUNNER_TEMP
    const cacheDir = defaultInteropCacheDir(env)
    const childEnv: EnvMap = {
      ...env,
      NORN_UPSTREAM_FIXTURE_DIR: fixtureDir,
      ...(cacheDir !== undefined ? { NORN_INTEROP_CACHE: cacheDir } : {}),
    }
    if (runnerTemp && which("flock", env)) {
      const lockFile = join(runnerTemp, "norn-interop.lock")
      yield* runInheritChecked(["flock", lockFile, ...acquire], {
        cwd,
        env: childEnv,
      })
    } else {
      yield* runInheritChecked(acquire, {
        cwd,
        env: childEnv,
      })
    }
    return fixtureDir
  })
}

export function useJsonschema(
  upstreamDir: string,
  env: EnvMap = currentEnv(),
): Effect.Effect<EnvMap, AppError> {
  return Effect.gen(function* () {
    if (!which("uv", env)) {
      return yield* missingTool("uv", "0.13.10")
    }
    const venvDir = join(upstreamDir, "venv")
    const venvPython = join(venvDir, "bin/python3")
    if (!isExecutableFile(venvPython)) {
      yield* runInheritChecked(["uv", "venv", "--quiet", "--python", "python3", venvDir], { env })
    }
    yield* runInheritChecked(
      ["uv", "pip", "install", "--quiet", "--python", venvPython, "jsonschema==4.25.1", "PyYAML==6.0.3"],
      { env },
    )
    const venvBin = join(venvDir, "bin")
    return { ...env, PATH: `${venvBin}:${env.PATH ?? ""}` }
  })
}

export function runGate(
  args: readonly string[],
  opts?: { readonly cwd?: string; readonly env?: EnvMap },
): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = opts?.cwd ?? currentProcess().cwd()
    const env = opts?.env ?? currentEnv()
    const dir = "crates/norn-skeleton-guard"
    const binary = resolve(cwd, dir, "target/release/norn-gate")
    if (env.NORN_NATIVE_GATE_HIT === "true" && isExecutableFile(binary)) {
      const probe = yield* Effect.catch(
        runCapture([binary, "--help"], { cwd, env }),
        () => Effect.succeed({ stdout: "", stderr: "", exitCode: 1 }),
      )
      if (probe.exitCode === 0) {
        return yield* runInherit([binary, ...args], { cwd, env })
      }
    }
    return yield* runInherit(
      ["cargo", "run", "--locked", "--release", "--manifest-path", `${dir}/Cargo.toml`, "--target-dir", `${dir}/target`, "--bin", "norn-gate", "--", ...args],
      { cwd, env },
    )
  })
}

const EXTRA_CLIPPY_FLAGS = [
  "--force-warn", "clippy::too_many_lines",
  "--force-warn", "clippy::similar_names",
  "--force-warn", "clippy::items_after_statements",
  "--force-warn", "clippy::match_wildcard_for_single_variants",
  "--force-warn", "clippy::wildcard_enum_match_arm",
] as const

export function runClippy(
  profile: string,
  cargoArgs: readonly string[],
  opts?: { readonly cwd?: string; readonly env?: EnvMap },
): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    let flags: string[]
    switch (profile) {
      case "checker-wasm":
        flags = ["-D", "warnings"]
        break
      case "native":
      case "cell-wasm":
        flags = ["-D", "warnings", ...EXTRA_CLIPPY_FLAGS]
        break
      case "fix":
        flags = [...EXTRA_CLIPPY_FLAGS]
        break
      default:
        yield* writeErrLine(`unknown Clippy profile: ${profile}`)
        return 2
    }
    const cmd: [string, ...string[]] = ["cargo", "clippy", ...cargoArgs, "--", ...flags]
    if (profile === "native") {
      return yield* withChecksCache("lint", cmd, opts)
    }
    return yield* runInherit(cmd, opts)
  })
}

export function defaultCargoTargetDir(cwd: string = currentProcess().cwd(), env: EnvMap = currentEnv()): string {
  return env.CARGO_TARGET_DIR || join(cwd, "target")
}

export function main(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const [sub, ...rest] = argv
    if (sub === "gate") {
      return yield* runGate(rest)
    }
    if (sub === "clippy") {
      const [profile, ...cargoArgs] = rest
      if (!profile) {
        return yield* Effect.fail(new ScriptError({ message: "expected native, cell-wasm, checker-wasm or fix", exitCode: 2 }))
      }
      return yield* runClippy(profile, cargoArgs)
    }
    if (sub === "with-checks-cache") {
      const [lane, prog, ...cmdArgs] = rest
      if (!lane || !prog) {
        return yield* Effect.fail(new ScriptError({ message: "usage: task-env.ts with-checks-cache <lane> <cmd...>", exitCode: 2 }))
      }
      return yield* withChecksCache(lane, [prog, ...cmdArgs])
    }
    if (sub === "with-native-cache") {
      const [lane, prog, ...cmdArgs] = rest
      if (!lane || !prog) {
        return yield* Effect.fail(new ScriptError({ message: "usage: task-env.ts with-native-cache <lane> <cmd...>", exitCode: 2 }))
      }
      return yield* withNativeCache(lane, [prog, ...cmdArgs])
    }
    if (sub === "set-compiler-report") {
      const [lane, prog, ...cmdArgs] = rest
      if (!lane || !prog) {
        return yield* Effect.fail(new ScriptError({ message: "usage: task-env.ts set-compiler-report <lane> <cmd...>", exitCode: 2 }))
      }
      const env = compilerReportEnv(lane, currentEnv())
      return yield* runInherit([prog, ...cmdArgs], { env })
    }
    if (sub === "doc-tests") {
      const [prog, ...cmdArgs] = rest
      if (!prog) {
        return yield* Effect.fail(new ScriptError({ message: "usage: task-env.ts doc-tests <cmd...>", exitCode: 2 }))
      }
      return yield* runDocTests([prog, ...cmdArgs])
    }
    if (sub === "without-cache-credentials") {
      const [prog, ...cmdArgs] = rest
      if (!prog) {
        return yield* Effect.fail(new ScriptError({ message: "usage: task-env.ts without-cache-credentials <cmd...>", exitCode: 2 }))
      }
      return yield* runInherit([prog, ...cmdArgs], { env: stripCacheCredentials(currentEnv()) })
    }
    return yield* Effect.fail(
      new ScriptError({
        message: `usage: task-env.ts <gate|clippy|with-checks-cache|with-native-cache|set-compiler-report|doc-tests|without-cache-credentials> ... (got ${sub ?? "none"}, CARGO_TARGET_DIR=${getEnv("CARGO_TARGET_DIR") ?? ""})`,
        exitCode: 2,
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main(currentProcess().argv.slice(2))))
}
