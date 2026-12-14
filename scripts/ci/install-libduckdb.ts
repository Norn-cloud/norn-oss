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
  runInheritChecked,
  runMain,
  unameSm,
  verifySha256,
} from "./lib/runtime.ts"

const VERSION = "2.0.1"

const PLATFORMS: Readonly<Record<string, { readonly arch: string; readonly digest: string }>> = {
  "Linux x86_64": {
    arch: "amd64",
    digest: "e25502612fed533a243b61f23a2a574daad030e7e88906222a5f0ab30d06769e",
  },
  "Linux aarch64": {
    arch: "arm64",
    digest: "811e8b4d0226f5e531f583aadc798070ffb33b350e3823be563a2ebeb2c68593",
  },
}

export function installLibduckdb(dest: string): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const spec = PLATFORMS[unameSm()]
    if (!spec) {
      return yield* Effect.fail(
        new ScriptError({ message: "libduckdb bootstrap requires Linux x86_64 or Linux aarch64", exitCode: 1 }),
      )
    }
    const cacheBase = getEnv("XDG_CACHE_HOME") || join(getEnv("HOME") ?? "", ".cache")
    const cache = join(cacheBase, "norn-ci")
    const archive = join(cache, `duckdb-shared-libs-linux-${spec.arch}-${VERSION}.tar.gz`)
    yield* ensureDir(cache)
    yield* ensureDir(dest)
    const cachedOk = isRegularFile(archive)
      ? yield* Effect.map(Effect.result(verifySha256(archive, spec.digest)), r => r._tag === "Success")
      : false
    if (!cachedOk) {
      const part = `${archive}.part`
      yield* downloadWithCurl(
        `https://github.com/duckdb/duckdb/releases/download/v${VERSION}/duckdb-shared-libs-linux-${spec.arch}.tar.gz`,
        part,
      )
      yield* Effect.sync(() => renameSync(part, archive))
      yield* verifySha256(archive, spec.digest)
    }
    yield* runInheritChecked(["tar", "-xzf", archive, "-C", dest])
    if (!isRegularFile(join(dest, "libduckdb.so")) || !isRegularFile(join(dest, "duckdb.h"))) {
      return yield* Effect.fail(
        new ScriptError({ message: `libduckdb extraction incomplete in ${dest}`, exitCode: 1 }),
      )
    }
    return 0
  })
}

export function main(argv: readonly string[]): Effect.Effect<number, AppError> {
  const dest = argv[0]
  if (!dest) {
    return Effect.fail(new ScriptError({ message: "supply an installation directory", exitCode: 2 }))
  }
  return installLibduckdb(dest)
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main(currentProcess().argv.slice(2))))
}
