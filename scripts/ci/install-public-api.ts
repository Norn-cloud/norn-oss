import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  downloadWithCurl,
  ensureDir,
  installExecutable,
  runInheritChecked,
  runMain,
  unameSm,
  verifySha256,
  withTempDir,
} from "./lib/runtime.ts"

const VERSION = "0.52.0"
const DIGEST = "7a7dbcf72c51b8f819c3c0b3596f117cedfd6ecb85454243dd6c98c297dc666b"

export function installPublicApi(dest: string): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const platform = unameSm()
    if (platform !== "Linux x86_64") {
      return yield* Effect.fail(
        new ScriptError({ message: `cargo-public-api: no pinned binary for ${platform}`, exitCode: 1 }),
      )
    }
    return yield* withTempDir("norn-public-api-", scratch =>
      Effect.gen(function* () {
        const archive = join(scratch, "cargo-public-api.tar.gz")
        yield* downloadWithCurl(
          `https://github.com/cargo-bins/cargo-quickinstall/releases/download/cargo-public-api-${VERSION}/cargo-public-api-${VERSION}-x86_64-unknown-linux-musl.tar.gz`,
          archive,
        )
        yield* verifySha256(archive, DIGEST)
        yield* runInheritChecked(["tar", "-xzf", archive, "-C", scratch, "cargo-public-api"])
        yield* ensureDir(dest)
        const target = join(dest, "cargo-public-api")
        yield* installExecutable(join(scratch, "cargo-public-api"), target)
        yield* runInheritChecked([target, "--version"])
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
  return installPublicApi(dest)
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main(currentProcess().argv.slice(2))))
}
