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
  renameSync,
  repoRoot,
  runInherit,
  runInheritChecked,
  runMain,
  unameSm,
  verifySha256,
  withTempDir,
} from "./lib/runtime.ts"

const VERSION = "0.3.0"

const PLATFORMS: Readonly<Record<string, { readonly target: string; readonly digest: string }>> = {
  "Linux x86_64": {
    target: "x86_64-unknown-linux-gnu",
    digest: "77fb50379f891f3ae3923cd16dbd9d64b5da8dfcbc3b19fc58583ac9240c4b4c",
  },
  "Darwin arm64": {
    target: "aarch64-apple-darwin",
    digest: "28706e5ec4373fa09a58b8ffcd8683aee5a4ae2543779331ee842958372fa016",
  },
}

export function aelCheck(targetDir: string = "."): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const repo = yield* repoRoot(targetDir)
    const platform = unameSm()
    const pinned = PLATFORMS[platform]
    if (!pinned) {
      return yield* Effect.fail(
        new ScriptError({
          message: `ael check: no pinned ael for ${platform}; use ${Object.keys(PLATFORMS).join(" or ")}`,
          exitCode: 1,
        }),
      )
    }
    const cache = join(getEnv("XDG_CACHE_HOME") || join(getEnv("HOME") ?? "", ".cache"), "norn-ci")
    const archive = join(cache, `ael-${VERSION}-${pinned.target}.tar.gz`)
    yield* ensureDir(cache)
    const cachedOk = isRegularFile(archive)
      ? yield* Effect.map(Effect.result(verifySha256(archive, pinned.digest)), r => r._tag === "Success")
      : false
    if (!cachedOk) {
      const part = `${archive}.part`
      yield* downloadWithCurl(
        `https://github.com/0xff-ai/ael/releases/download/v${VERSION}/ael-${pinned.target}.tar.gz`,
        part,
      )
      yield* verifySha256(part, pinned.digest)
      yield* Effect.sync(() => renameSync(part, archive))
    }
    return yield* withTempDir("norn-ael-", work =>
      Effect.gen(function* () {
        yield* runInheritChecked(["tar", "-xzf", archive, "-C", work, "ael"])
        return yield* runInherit([join(work, "ael"), "check", "--root", repo, "--no-daemon"])
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(aelCheck(currentProcess().argv[2])))
}
