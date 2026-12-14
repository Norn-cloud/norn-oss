import {
  type AppError,
  Effect,
  getEnv,
  readFileBytes,
  runChecked,
  runMain,
  sha256Bytes,
  unameSm,
  writeLine,
} from "./lib/runtime.ts"

export function computeToolIdentity(): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const selfBytes = yield* readFileBytes(import.meta.filename)
    const osRelease = yield* readFileBytes("/etc/os-release")
    const commands: readonly (readonly [string, ...string[]])[] = [
      ["ldd", "--version"],
      ["cc", "--version"],
      ["mold", "--version"],
      ["rustc", "-vV"],
      ["rustup", "target", "list", "--installed"],
      ["cargo", "nextest", "--version"],
      ["bun", "--version"],
      ["node", "--version"],
      ["python3", "--version"],
      ["wasm-bindgen", "--version"],
    ]
    const parts: string[] = [
      new TextDecoder().decode(selfBytes),
      `${unameSm()}\n`,
      new TextDecoder().decode(osRelease),
    ]
    for (const cmd of commands) {
      const res = yield* runChecked(cmd)
      parts.push(res.stdout)
    }
    const imageOs = getEnv("ImageOS") ?? ""
    const runnerEnv = getEnv("RUNNER_ENVIRONMENT") ?? ""
    parts.push(`${imageOs}\n${runnerEnv}\n`)
    return sha256Bytes(parts.join(""))
  })
}

export function main(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const digest = yield* computeToolIdentity()
    yield* writeLine(digest)
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(main()))
}
