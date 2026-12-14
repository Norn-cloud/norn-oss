import { join, resolve } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  copyFileSync,
  currentProcess,
  downloadWithCurl,
  ensureDir,
  getEnv,
  installExecutable,
  isRegularFile,
  runInheritChecked,
  runMain,
  unameSm,
  verifySha256,
  withTempDir,
} from "./lib/runtime.ts"

const VERSION = "2.0.0"

const PLATFORMS: Readonly<Record<string, { readonly platform: string; readonly digest: string; readonly binaryDigest?: string }>> = {
  "Linux x86_64": {
    platform: "x86_64-unknown-linux-musl",
    digest: "4445aa0a35cb9e2eae79a7b825fc848838dba7fe23732699e6757087e1f99771",
    binaryDigest: "1abfc056272ab282b3b91945da836da6dda80b095cf59290fa563e8d325cab87",
  },
  "Linux aarch64": {
    platform: "aarch64-unknown-linux-musl",
    digest: "d197fb10aaa51316b58be3f0f28f82c85fac68d9ccce50a53a6320d8a0c923da",
  },
}

export function installMbx(dest: string): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const spec = PLATFORMS[unameSm()]
    if (!spec) {
      return yield* Effect.fail(
        new ScriptError({ message: "mbx bootstrap requires Linux x86_64 or Linux aarch64", exitCode: 1 }),
      )
    }
    const home = getEnv("HOME") ?? ""
    const baked = join(home, ".local/bin/mbx")
    return yield* withTempDir("norn-mbx-", scratch =>
      Effect.gen(function* () {
        if (spec.binaryDigest && home && isRegularFile(baked) && resolve(dest) !== resolve(join(home, ".local/bin"))) {
          const candidate = join(scratch, "candidate")
          const reused = yield* Effect.result(
            Effect.gen(function* () {
              copyFileSync(baked, candidate)
              yield* verifySha256(candidate, spec.binaryDigest!)
              yield* installExecutable(candidate, join(dest, "mbx"))
            }),
          )
          if (reused._tag === "Success") {
            return 0
          }
        }
        const asset = `mbx-${spec.platform}`
        const archive = join(scratch, "mbx.tar.gz")
        yield* downloadWithCurl(
          `https://github.com/jdx/mr-boxington/releases/download/v${VERSION}/${asset}.tar.gz`,
          archive,
        )
        yield* verifySha256(archive, spec.digest)
        yield* runInheritChecked(["tar", "-xzf", archive, "-C", scratch, "mbx"])
        const extracted = join(scratch, "mbx")
        if (spec.binaryDigest) {
          yield* verifySha256(extracted, spec.binaryDigest)
        }
        yield* ensureDir(dest)
        yield* installExecutable(extracted, join(dest, "mbx"))
        return 0
      }),
    )
  })
}

export function main(argv: readonly string[]): Effect.Effect<number, AppError> {
  const dest = argv[0]
  if (!dest) {
    return Effect.fail(new ScriptError({ message: "supply an installation directory", exitCode: 2 }))
  }
  return installMbx(dest)
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main(currentProcess().argv.slice(2))))
}
