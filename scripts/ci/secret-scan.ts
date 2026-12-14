import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  downloadWithCurl,
  ensureDir,
  getEnv,
  isRegularFile,
  lstatSync,
  renameSync,
  repoRoot,
  runInherit,
  runInheritChecked,
  runMain,
  unameSm,
  verifySha256,
  withTempDir,
  writeFileText,
} from "./lib/runtime.ts"

const VERSION = "8.30.1"
const DIGEST = "551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb"

export function secretScan(targetDir: string = "."): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const repo = yield* repoRoot(targetDir)
    const platform = unameSm()
    if (platform !== "Linux x86_64") {
      return yield* Effect.fail(
        new ScriptError({ message: `secret scan: no pinned gitleaks for ${platform}`, exitCode: 1 }),
      )
    }
    return yield* withTempDir("norn-gitleaks-", work =>
      Effect.gen(function* () {
        const cacheBase = getEnv("XDG_CACHE_HOME") || join(getEnv("HOME") ?? "", ".cache")
        const cache = join(cacheBase, "norn-ci")
        const archive = join(cache, `gitleaks_${VERSION}_linux_x64.tar.gz`)
        yield* ensureDir(cache)
        const cachedOk = isRegularFile(archive)
          ? yield* Effect.map(Effect.result(verifySha256(archive, DIGEST)), r => r._tag === "Success")
          : false
        if (!cachedOk) {
          const part = `${archive}.part`
          yield* downloadWithCurl(
            `https://github.com/gitleaks/gitleaks/releases/download/v${VERSION}/gitleaks_${VERSION}_linux_x64.tar.gz`,
            part,
          )
          yield* Effect.sync(() => renameSync(part, archive))
          yield* verifySha256(archive, DIGEST)
        }
        yield* runInheritChecked(["tar", "-xzf", archive, "-C", work, "gitleaks"])
        const stockConfig = join(work, ".gitleaks.toml")
        yield* writeFileText(stockConfig, "[extend]\nuseDefault = true\n")
        const ignorePath = join(repo, ".gitleaksignore")
        if (lstatSync(ignorePath, { throwIfNoEntry: false }) !== undefined) {
          return yield* Effect.fail(
            new ScriptError({ message: "secret scan: checkout-root .gitleaksignore is forbidden", exitCode: 1 }),
          )
        }
        return yield* runInherit([
          join(work, "gitleaks"),
          "dir",
          repo,
          "--config",
          stockConfig,
          "--gitleaks-ignore-path",
          work,
          "--no-banner",
          "--redact",
          "--ignore-gitleaks-allow",
        ])
      }),
    )
  })
}

export function main(argv: readonly string[]): Effect.Effect<number, AppError> {
  return secretScan(argv[0] ?? ".")
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main(currentProcess().argv.slice(2))))
}
