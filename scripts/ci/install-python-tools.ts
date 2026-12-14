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

const TY_VERSION = "1.0.0"
const RUFF_VERSION = "0.17.6"

const PLATFORMS: Readonly<Record<string, { readonly platform: string; readonly tyDigest: string; readonly ruffDigest: string }>> = {
  "Linux x86_64": {
    platform: "x86_64-unknown-linux-gnu",
    tyDigest: "ad58868bf4a0bf9655d21a310f9e5970f92cb22ba3d3202cd63f2de61a3046b2",
    ruffDigest: "94b33791f48cd54ab35ad673a443a5c001d3e6d87effeaba9899070b700d45f3",
  },
  "Linux aarch64": {
    platform: "aarch64-unknown-linux-gnu",
    tyDigest: "a3e860f226e423b5dcb2f44683cd11af965731cd520b27021949d1fb7d79889d",
    ruffDigest: "d4eea36ee6228f6c6bbcf0aea4ebf66fe0e595eedc6cffe628d7b8ba3623390f",
  },
}

export function installPythonTools(dest: string): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const spec = PLATFORMS[unameSm()]
    if (!spec) {
      return yield* Effect.fail(
        new ScriptError({ message: "Python Rust tool bootstrap requires Linux x86_64 or Linux aarch64", exitCode: 1 }),
      )
    }
    return yield* withTempDir("norn-pytools-", scratch =>
      Effect.gen(function* () {
        yield* ensureDir(dest)
        const tools = [
          { name: "ty", repo: "astral-sh/ty", version: TY_VERSION, digest: spec.tyDigest },
          { name: "ruff", repo: "astral-sh/ruff", version: RUFF_VERSION, digest: spec.ruffDigest },
        ] as const
        for (const tool of tools) {
          const asset = `${tool.name}-${spec.platform}`
          const archive = join(scratch, `${tool.name}.tar.gz`)
          yield* downloadWithCurl(
            `https://github.com/${tool.repo}/releases/download/${tool.version}/${asset}.tar.gz`,
            archive,
          )
          yield* verifySha256(archive, tool.digest)
          yield* runInheritChecked(["tar", "-xzf", archive, "-C", scratch, `${asset}/${tool.name}`])
          yield* installExecutable(join(scratch, asset, tool.name), join(dest, tool.name))
        }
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
  return installPythonTools(dest)
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main(currentProcess().argv.slice(2))))
}
