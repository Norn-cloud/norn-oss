import { availableParallelism } from "node:os"
import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  isRegularFile,
  readFileText,
  runInherit,
  runInheritChecked,
  runMain,
  withTempDir,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"
import { defaultCargoTargetDir } from "./task-env.ts"
import { resolveEffectiveTestTier, scanWorkspaceTests, selectTsTestFiles } from "./test-tiers.ts"

const SKIP_ALLOWED = new Set(["test/engine-alpha.test.ts"])

function domainSmoke(cwd: string): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const env = currentEnv()
    const cli = env.NORN_BIN || "norn"
    const examples = "fixtures/authoring_v2/domain_examples"
    const catalog = "registry/packs/canon/artifacts/canon.Catalog.interface.json"
    yield* runInheritChecked(
      [cli, "check", "--no-cache", "--org", "org_demo", "--env", "dev", "--source", `${examples}/store.ts`, "--base", catalog, "--strict-anchoring"],
      { cwd, env },
    )
    yield* runInheritChecked(
      [cli, "check", "--no-cache", "--org", "org_demo", "--env", "dev", "--source", `${examples}/review.ts`, "--base", catalog, "--strict-anchoring", "--base", `${examples}/submission.ts`],
      { cwd, env },
    )
    return 0
  })
}

export function verifyAuthoringJunit(xmlText: string, expectedFiles: readonly string[]): Effect.Effect<void, ScriptError> {
  const expectedCounts = new Map<string, number>()
  for (const file of expectedFiles) {
    expectedCounts.set(file, (expectedCounts.get(file) ?? 0) + 1)
  }
  const actualCounts = new Map<string, number>()
  const executed = new Set<string>()

  const suiteRe = /<testsuite\b([^>]*)>([\s\S]*?)<\/testsuite>/g
  const fileAttrRe = /\bfile="([^"]+)"/
  const caseRe = /<testcase\b[^>]*?(?:\/>|>([\s\S]*?)<\/testcase>)/g

  for (let m = suiteRe.exec(xmlText); m !== null; m = suiteRe.exec(xmlText)) {
    const attrs = m[1] ?? ""
    const body = m[2] ?? ""
    const fileMatch = fileAttrRe.exec(attrs)
    if (!fileMatch) continue
    const file = fileMatch[1]!
    actualCounts.set(file, (actualCounts.get(file) ?? 0) + 1)
    caseRe.lastIndex = 0
    for (let cm = caseRe.exec(body); cm !== null; cm = caseRe.exec(body)) {
      const inner = cm[1] ?? ""
      if (!/<skipped\b/.test(inner)) {
        executed.add(file)
      }
    }
  }

  const missing: string[] = []
  const extra: string[] = []
  for (const [file, count] of expectedCounts.entries()) {
    const got = actualCounts.get(file) ?? 0
    if (got < count) missing.push(file)
    if (got > count) extra.push(file)
  }
  for (const file of actualCounts.keys()) {
    if (!expectedCounts.has(file)) extra.push(file)
  }
  if (expectedCounts.size === 0 || missing.length > 0 || extra.length > 0) {
    return Effect.fail(
      new ScriptError({
        message: `authoring file coverage differs: missing=${JSON.stringify(missing)}, extra or repeated=${JSON.stringify(extra)}`,
        exitCode: 1,
      }),
    )
  }
  const idle = [...expectedCounts.keys()]
    .filter(file => !executed.has(file) && !SKIP_ALLOWED.has(file))
    .sort()
  if (idle.length > 0) {
    return Effect.fail(
      new ScriptError({ message: `authoring files ran no tests: ${JSON.stringify(idle)}`, exitCode: 1 }),
    )
  }
  return Effect.void
}

export function runAuthoringTests(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const mode = argv[0] ?? "all"
    if (mode === "--smoke") {
      return yield* domainSmoke(cwd)
    }
    if (mode !== "--suite" && mode !== "--dev-host" && mode !== "all") {
      return yield* Effect.fail(
        new ScriptError({ message: "expected --suite, --dev-host, --smoke or all", exitCode: 2 }),
      )
    }

    const baseEnv = currentEnv()
    const { tier, profile } = yield* resolveEffectiveTestTier(
      baseEnv.NORN_TEST_TIER,
      baseEnv.NORN_TEST_PROFILE,
    )
    const env = {
      ...baseEnv,
      CI: "true",
      CARGO_TARGET_DIR: defaultCargoTargetDir(cwd, baseEnv),
      NORN_BIN: baseEnv.NORN_BIN || join(cwd, "target/moon/native/norn"),
      NORN_DEV_HOST_BIN: baseEnv.NORN_DEV_HOST_BIN || join(cwd, "target/moon/native/norn-dev-host"),
      NORN_SKIP_RUNNABLE_STATUS: baseEnv.NORN_SKIP_RUNNABLE_STATUS || "1",
    }

    return yield* withTempDir("norn-moon.", upstream =>
      Effect.gen(function* () {
        if (mode !== "--dev-host") {
          const toolDir = join(cwd, "tools/norn-ts")
          const inventory = yield* scanWorkspaceTests(cwd)
          const tests = [...selectTsTestFiles(inventory, "authoring", tier)]
          if (tests.length === 0) {
            if (tier === "fast") {
              yield* writeLine(
                `::notice::authoring suite tier=${tier} profile=${profile} selects no test files; skipping`,
              )
            } else {
              return yield* Effect.fail(
                new ScriptError({ message: `no authoring tests discovered for tier=${tier}`, exitCode: 1 }),
              )
            }
          } else {
            yield* writeLine(`::notice::authoring suite tier=${tier} profile=${profile} files=${tests.length}`)
            const cpus = Math.max(1, availableParallelism())
            const workers = cpus <= 4 ? Math.max(1, Math.floor(cpus / 2)) : Math.min(8, cpus)
            const timingsPath = join(upstream, "authoring-timings.json")
            const junitPath = join(upstream, "authoring.xml")
            yield* writeFileText(
              timingsPath,
              '{"version":1,"files":{"test/dev-loop.test.ts":90000,"test/fmt.test.ts":60000,"test/registry-packs.test.ts":50000}}\n',
            )
            const suiteCode = yield* runInherit(
              [
                "bun",
                "test",
                `--parallel=${workers}`,
                `--timings=${timingsPath}`,
                "--timeout",
                "60000",
                "--reporter=junit",
                `--reporter-outfile=${junitPath}`,
                ...tests,
              ],
              {
                cwd: toolDir,
                env: {
                  ...env,
                  LC_ALL: "C",
                  NORN_CHECKER_WASM_PKG: baseEnv.NORN_CHECKER_WASM_PKG || join(cwd, "target/moon/wasm/checker"),
                },
              },
            )
            if (suiteCode !== 0) return suiteCode
            const xmlText = yield* readFileText(junitPath)
            yield* verifyAuthoringJunit(xmlText, tests)
          }
        }

        if (mode !== "--suite") {
          const devHostScript = join(cwd, "crates/norn-cell-do/tests/v2_dev_host.ts")
          if (!isRegularFile(devHostScript)) {
            return 0
          }
          const hostCode = yield* runInherit(
            ["bun", "crates/norn-cell-do/tests/v2_dev_host.ts", join(cwd, "target/moon/wasm/cell")],
            { cwd, env },
          )
          if (hostCode !== 0) return hostCode
        }
        return 0
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runAuthoringTests(currentProcess().argv.slice(2))))
}
