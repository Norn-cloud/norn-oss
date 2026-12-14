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

const VERSION = "2.6.8"

const PLATFORMS: Readonly<Record<string, { readonly platform: string; readonly digest: string; readonly binaryDigest?: string }>> = {
  "Linux x86_64": {
    platform: "x86_64-unknown-linux-gnu",
    digest: "230bbcf12204f8e265e9fba57abe3e292823fc294c338c81a76b87fd837144e9",
    binaryDigest: "079ef5a889f096dfc9febca6beadefaed248cdd5636f47d2fc0bcc1f4e19f54a",
  },
  "Linux aarch64": {
    platform: "aarch64-unknown-linux-gnu",
    digest: "66f69f5d4afc83ed9c19605ea55d920c33847ce816ac186b92c71a73c62a37af",
  },
}

export function installMoon(dest: string): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const spec = PLATFORMS[unameSm()]
    if (!spec) {
      return yield* Effect.fail(
        new ScriptError({ message: "Moon bootstrap requires Linux x86_64 or Linux aarch64", exitCode: 1 }),
      )
    }
    const home = getEnv("HOME") ?? ""
    const baked = join(home, ".local/bin/moon")
    return yield* withTempDir("norn-moon-", scratch =>
      Effect.gen(function* () {
        if (spec.binaryDigest && home && isRegularFile(baked) && resolve(dest) !== resolve(join(home, ".local/bin"))) {
          const candidate = join(scratch, "candidate")
          const reused = yield* Effect.result(
            Effect.gen(function* () {
              copyFileSync(baked, candidate)
              yield* verifySha256(candidate, spec.binaryDigest!)
              yield* installExecutable(candidate, join(dest, "moon"))
            }),
          )
          if (reused._tag === "Success") {
            return 0
          }
        }
        const asset = `moon_cli-${spec.platform}`
        const archive = join(scratch, "moon.tar.xz")
        yield* downloadWithCurl(
          `https://github.com/moonrepo/moon/releases/download/v${VERSION}/${asset}.tar.xz`,
          archive,
        )
        yield* verifySha256(archive, spec.digest)
        yield* runInheritChecked(["tar", "-xJf", archive, "-C", scratch, `${asset}/moon`])
        const extracted = join(scratch, asset, "moon")
        if (spec.binaryDigest) {
          yield* verifySha256(extracted, spec.binaryDigest)
        }
        yield* ensureDir(dest)
        yield* installExecutable(extracted, join(dest, "moon"))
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
  return installMoon(dest)
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main(currentProcess().argv.slice(2))))
}
