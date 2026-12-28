import {
  Clock,
  Console,
  Data,
  Effect,
  Option,
  Result,
  Schema,
  decodeJson,
  environment,
  jsonOrText,
  printLine,
  request,
  service,
} from "../../../tools/norn-ts/src/script-runtime.ts"
import {
  accessSync,
  chmodSync,
  closeSync,
  constants,
  copyFileSync,
  cpSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readFileSync,
  readdirSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "../../../tools/norn-ts/src/file-system.ts"
import {
  currentProcess,
  execFileSync,
  exit,
  spawn,
  spawnSync,
} from "../../../tools/norn-ts/src/runtime-process.ts"
import { availableParallelism, machine, tmpdir, type as osType } from "node:os"
import { dirname, join, resolve } from "node:path"

export {
  Clock,
  Console,
  Data,
  Effect,
  Option,
  Result,
  Schema,
  decodeJson,
  environment,
  jsonOrText,
  printLine,
  request,
  service,
  accessSync,
  chmodSync,
  closeSync,
  constants,
  copyFileSync,
  cpSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readFileSync,
  readdirSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
  currentProcess,
  execFileSync,
  exit,
  spawn,
  spawnSync,
}

export class ScriptError extends Data.TaggedError("ScriptError")<{
  readonly message: string
  readonly exitCode?: number
}> {}

export class CommandError extends Data.TaggedError("CommandError")<{
  readonly command: readonly string[]
  readonly exitCode: number
  readonly stderr: string
  readonly stdout: string
}> {}

export class ChecksumError extends Data.TaggedError("ChecksumError")<{
  readonly path: string
  readonly expected: string
  readonly actual: string
}> {}

export class IoError extends Data.TaggedError("IoError")<{
  readonly path: string
  readonly message: string
}> {}

export type AppError = ScriptError | CommandError | ChecksumError | IoError

export type EnvMap = Record<string, string | undefined>

export function currentEnv(): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [key, value] of Object.entries(Bun.env)) {
    if (value !== undefined) out[key] = value
  }
  return out
}

export function getEnv(key: string): string | undefined {
  return Bun.env[key]
}

export function requireEnv(key: string, message?: string): Effect.Effect<string, ScriptError> {
  return Effect.suspend(() => {
    const value = Bun.env[key]
    if (!value) {
      return Effect.fail(new ScriptError({ message: message ?? `${key} must be set`, exitCode: 1 }))
    }
    return Effect.succeed(value)
  })
}

export function exactEnv(env: EnvMap): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [key, value] of Object.entries(env)) {
    if (value !== undefined) out[key] = value
  }
  return out
}

export function writeStdout(text: string): Effect.Effect<void> {
  return Effect.sync(() => {
    currentProcess().stdout.write(text)
  })
}

export function writeStderr(text: string): Effect.Effect<void> {
  return Effect.sync(() => {
    currentProcess().stderr.write(text)
  })
}

export function writeLine(text: string): Effect.Effect<void> {
  return writeStdout(`${text}\n`)
}

export function writeErrLine(text: string): Effect.Effect<void> {
  return writeStderr(`${text}\n`)
}

export interface RunOptions {
  readonly cwd?: string
  readonly env?: EnvMap
  readonly stdin?: string | Uint8Array
}

export interface CaptureResult {
  readonly stdout: string
  readonly stderr: string
  readonly exitCode: number
}

export interface CaptureBytesResult {
  readonly stdout: Uint8Array
  readonly stderr: Uint8Array
  readonly exitCode: number
}

function buildSpawnEnv(env?: EnvMap): Record<string, string> {
  return env ? exactEnv(env) : currentEnv()
}

export function runCapture(
  cmd: readonly [string, ...string[]],
  opts?: RunOptions,
): Effect.Effect<CaptureResult, ScriptError> {
  return Effect.sync(() => {
    const [program, ...args] = cmd
    const res = spawnSync(program, args, {
      ...(opts?.cwd !== undefined ? { cwd: opts.cwd } : {}),
      env: buildSpawnEnv(opts?.env),
      ...(opts?.stdin !== undefined ? { input: opts.stdin } : {}),
      stdio: [opts?.stdin !== undefined ? "pipe" : "ignore", "pipe", "pipe"],
      maxBuffer: 256 * 1024 * 1024,
    })
    return { res, program }
  }).pipe(
    Effect.flatMap(({ res, program }) => {
      if (res.error) {
        return Effect.fail(new ScriptError({ message: `${program}: ${res.error.message}`, exitCode: 127 }))
      }
      const stdout = typeof res.stdout === "string" ? res.stdout : res.stdout ? new TextDecoder().decode(res.stdout) : ""
      const stderr = typeof res.stderr === "string" ? res.stderr : res.stderr ? new TextDecoder().decode(res.stderr) : ""
      return Effect.succeed({
        stdout,
        stderr,
        exitCode: res.status ?? (res.signal ? 128 : 1),
      })
    }),
  )
}

export function runCaptureBytes(
  cmd: readonly [string, ...string[]],
  opts?: RunOptions,
): Effect.Effect<CaptureBytesResult, ScriptError> {
  return Effect.sync(() => {
    const [program, ...args] = cmd
    const res = spawnSync(program, args, {
      ...(opts?.cwd !== undefined ? { cwd: opts.cwd } : {}),
      env: buildSpawnEnv(opts?.env),
      ...(opts?.stdin !== undefined ? { input: opts.stdin } : {}),
      stdio: [opts?.stdin !== undefined ? "pipe" : "ignore", "pipe", "pipe"],
      maxBuffer: 512 * 1024 * 1024,
    })
    return { res, program }
  }).pipe(
    Effect.flatMap(({ res, program }) => {
      if (res.error) {
        return Effect.fail(new ScriptError({ message: `${program}: ${res.error.message}`, exitCode: 127 }))
      }
      const stdout = res.stdout instanceof Uint8Array ? res.stdout : new Uint8Array(0)
      const stderr = res.stderr instanceof Uint8Array ? res.stderr : new Uint8Array(0)
      return Effect.succeed({
        stdout,
        stderr,
        exitCode: res.status ?? (res.signal ? 128 : 1),
      })
    }),
  )
}

export function runChecked(
  cmd: readonly [string, ...string[]],
  opts?: RunOptions,
): Effect.Effect<CaptureResult, ScriptError | CommandError> {
  return Effect.flatMap(runCapture(cmd, opts), result =>
    result.exitCode === 0
      ? Effect.succeed(result)
      : Effect.fail(new CommandError({
          command: cmd,
          exitCode: result.exitCode,
          stderr: result.stderr,
          stdout: result.stdout,
        })),
  )
}

export function runCheckedBytes(
  cmd: readonly [string, ...string[]],
  opts?: RunOptions,
): Effect.Effect<CaptureBytesResult, ScriptError | CommandError> {
  return Effect.flatMap(runCaptureBytes(cmd, opts), result =>
    result.exitCode === 0
      ? Effect.succeed(result)
      : Effect.fail(new CommandError({
          command: cmd,
          exitCode: result.exitCode,
          stderr: new TextDecoder().decode(result.stderr),
          stdout: new TextDecoder().decode(result.stdout),
        })),
  )
}

export function runInherit(
  cmd: readonly [string, ...string[]],
  opts?: RunOptions,
): Effect.Effect<number, ScriptError> {
  return Effect.callback<number, ScriptError>(resume => {
    const [program, ...args] = cmd
    const child = spawn(program, args, {
      ...(opts?.cwd !== undefined ? { cwd: opts.cwd } : {}),
      env: buildSpawnEnv(opts?.env),
      stdio: [opts?.stdin !== undefined ? "pipe" : "inherit", "inherit", "inherit"],
    })
    if (opts?.stdin !== undefined && child.stdin) {
      child.stdin.end(opts.stdin)
    }
    child.on("error", err => {
      resume(Effect.fail(new ScriptError({ message: `${program}: ${err.message}`, exitCode: 127 })))
    })
    child.on("close", (code, signal) => {
      resume(Effect.succeed(code ?? (signal ? 128 : 1)))
    })
    return Effect.sync(() => {
      if (child.exitCode === null && child.signalCode === null) {
        child.kill("SIGTERM")
      }
    })
  })
}

export function runInheritChecked(
  cmd: readonly [string, ...string[]],
  opts?: RunOptions,
): Effect.Effect<void, ScriptError | CommandError> {
  return Effect.flatMap(runInherit(cmd, opts), exitCode =>
    exitCode === 0
      ? Effect.void
      : Effect.fail(new CommandError({ command: cmd, exitCode, stderr: "", stdout: "" })),
  )
}

export function runAsyncCapture(
  cmd: readonly [string, ...string[]],
  opts?: RunOptions,
): Effect.Effect<CaptureResult, ScriptError> {
  return Effect.callback<CaptureResult, ScriptError>(resume => {
    const [program, ...args] = cmd
    const child = spawn(program, args, {
      ...(opts?.cwd !== undefined ? { cwd: opts.cwd } : {}),
      env: buildSpawnEnv(opts?.env),
      stdio: [opts?.stdin !== undefined ? "pipe" : "ignore", "pipe", "pipe"],
    })
    const outChunks: Buffer[] = []
    const errChunks: Buffer[] = []
    child.stdout?.on("data", (chunk: Buffer) => outChunks.push(chunk))
    child.stderr?.on("data", (chunk: Buffer) => errChunks.push(chunk))
    if (opts?.stdin !== undefined && child.stdin) {
      child.stdin.end(opts.stdin)
    }
    child.on("error", err => {
      resume(Effect.fail(new ScriptError({ message: `${program}: ${err.message}`, exitCode: 127 })))
    })
    child.on("close", (code, signal) => {
      resume(Effect.succeed({
        stdout: Buffer.concat(outChunks).toString("utf8"),
        stderr: Buffer.concat(errChunks).toString("utf8"),
        exitCode: code ?? (signal ? 128 : 1),
      }))
    })
    return Effect.sync(() => {
      if (child.exitCode === null && child.signalCode === null) {
        child.kill("SIGTERM")
      }
    })
  })
}

export function which(binary: string, env?: EnvMap): string | undefined {
  const pathVar = env !== undefined ? env.PATH : Bun.env.PATH
  if (pathVar === undefined) {
    return binary.includes("/") ? (Bun.which(binary, { PATH: "" }) ?? undefined) : undefined
  }
  const found = Bun.which(binary, { PATH: pathVar })
  return found ?? undefined
}

export function sha256Bytes(data: Uint8Array | string): string {
  const hasher = new Bun.CryptoHasher("sha256")
  hasher.update(data)
  return hasher.digest("hex")
}

export function readFileBytes(path: string): Effect.Effect<Uint8Array, IoError> {
  return Effect.try({
    try: () => new Uint8Array(readFileSync(path)),
    catch: cause => new IoError({ path, message: String(cause) }),
  })
}

export function readFileText(path: string): Effect.Effect<string, IoError> {
  return Effect.try({
    try: () => readFileSync(path, "utf8"),
    catch: cause => new IoError({ path, message: String(cause) }),
  })
}

export function writeFileText(path: string, content: string): Effect.Effect<void, IoError> {
  return Effect.try({
    try: () => {
      mkdirSync(dirname(path), { recursive: true })
      writeFileSync(path, content, "utf8")
    },
    catch: cause => new IoError({ path, message: String(cause) }),
  })
}

export function writeFileBytes(path: string, content: Uint8Array): Effect.Effect<void, IoError> {
  return Effect.try({
    try: () => {
      mkdirSync(dirname(path), { recursive: true })
      writeFileSync(path, content)
    },
    catch: cause => new IoError({ path, message: String(cause) }),
  })
}

export function ensureDir(path: string): Effect.Effect<void, IoError> {
  return Effect.try({
    try: () => {
      mkdirSync(path, { recursive: true })
    },
    catch: cause => new IoError({ path, message: String(cause) }),
  })
}

export function removePath(path: string): Effect.Effect<void, IoError> {
  return Effect.try({
    try: () => {
      rmSync(path, { recursive: true, force: true })
    },
    catch: cause => new IoError({ path, message: String(cause) }),
  })
}

export function sha256File(path: string): Effect.Effect<string, IoError> {
  return Effect.map(readFileBytes(path), sha256Bytes)
}

export function verifySha256(path: string, expected: string): Effect.Effect<void, ChecksumError | IoError> {
  return Effect.flatMap(sha256File(path), actual =>
    actual === expected
      ? Effect.void
      : Effect.fail(new ChecksumError({ path, expected, actual })),
  )
}

export function defaultTempRoot(env?: EnvMap): string {
  if (env !== undefined) {
    if (env.RUNNER_TEMP) return env.RUNNER_TEMP
    if (env.TMPDIR) return env.TMPDIR
    if (osType() === "Windows_NT") {
      return env.TEMP || env.TMP || tmpdir()
    }
    return "/tmp"
  }
  if (Bun.env.RUNNER_TEMP) return Bun.env.RUNNER_TEMP
  if (Bun.env.TMPDIR) return Bun.env.TMPDIR
  return tmpdir()
}

export function withTempDir<A, E, R>(
  prefix: string,
  use: (dir: string) => Effect.Effect<A, E, R>,
  parent?: string,
): Effect.Effect<A, E | IoError, R> {
  const base = parent ?? defaultTempRoot()
  return Effect.acquireUseRelease(
    Effect.try({
      try: () => {
        mkdirSync(base, { recursive: true })
        return mkdtempSync(join(base, prefix))
      },
      catch: cause => new IoError({ path: base, message: String(cause) }),
    }),
    use,
    dir =>
      Effect.sync(() => {
        rmSync(dir, { recursive: true, force: true })
      }),
  )
}

export function installExecutable(src: string, dest: string): Effect.Effect<void, IoError> {
  return Effect.try({
    try: () => {
      mkdirSync(dirname(dest), { recursive: true })
      copyFileSync(src, dest)
      chmodSync(dest, 0o755)
    },
    catch: cause => new IoError({ path: dest, message: String(cause) }),
  })
}

export function downloadWithCurl(
  url: string,
  dest: string,
  opts?: { readonly env?: EnvMap },
): Effect.Effect<void, ScriptError | CommandError> {
  return runInheritChecked(
    ["curl", "--fail", "--silent", "--show-error", "--location", "--retry", "3", url, "-o", dest],
    opts?.env !== undefined ? { env: opts.env } : undefined,
  )
}

export function unameSm(): string {
  return `${osType()} ${machine()}`
}

export function cpuCount(env?: EnvMap): number {
  const nproc = which("nproc", env)
  if (nproc) {
    const res = spawnSync(nproc, [], {
      env: buildSpawnEnv(env),
      stdio: ["ignore", "pipe", "ignore"],
    })
    if (res.status === 0 && res.stdout) {
      const parsed = Number.parseInt(new TextDecoder().decode(res.stdout).trim(), 10)
      if (Number.isInteger(parsed) && parsed > 0) return parsed
    }
  }
  return Math.max(1, availableParallelism())
}

export function repoRoot(cwd?: string): Effect.Effect<string, ScriptError | CommandError> {
  return Effect.map(
    runChecked(["git", "rev-parse", "--show-toplevel"], cwd !== undefined ? { cwd } : undefined),
    res => res.stdout.trim(),
  )
}

export function repoRootFromScript(metaDir: string, levelsUp: number): string {
  const segments = Array.from({ length: levelsUp }, () => "..")
  return resolve(metaDir, ...segments)
}

export function readStdinText(): Effect.Effect<string, IoError> {
  return Effect.tryPromise({
    try: () => Bun.stdin.text(),
    catch: cause => new IoError({ path: "<stdin>", message: String(cause) }),
  })
}

export function isExecutableFile(path: string): boolean {
  const st = statSync(path, { throwIfNoEntry: false })
  if (!st || !st.isFile()) return false
  return Result.isSuccess(
    Effect.runSync(
      Effect.result(
        Effect.try({
          try: () => {
            accessSync(path, constants.X_OK)
          },
          catch: () => "no-exec",
        }),
      ),
    ),
  )
}

export function isRegularFile(path: string): boolean {
  const st = lstatSync(path, { throwIfNoEntry: false })
  return st !== undefined && st.isFile() && !st.isSymbolicLink()
}

export function formatError(error: AppError): { readonly message: string; readonly exitCode: number } {
  switch (error._tag) {
    case "ScriptError":
      return { message: error.message, exitCode: error.exitCode ?? 1 }
    case "CommandError": {
      const detail = error.stderr.trim() || error.stdout.trim()
      const msg = detail ? detail : `${error.command.join(" ")} exited with ${error.exitCode}`
      return { message: msg, exitCode: error.exitCode || 1 }
    }
    case "ChecksumError":
      return {
        message: `sha256 mismatch for ${error.path}: expected ${error.expected}, got ${error.actual}`,
        exitCode: 1,
      }
    case "IoError":
      return { message: `${error.path}: ${error.message}`, exitCode: 1 }
  }
}

export function runMain(program: Effect.Effect<number | void, AppError>): Effect.Effect<void> {
  return Effect.matchEffect(program, {
    onFailure: error =>
      Effect.sync(() => {
        const formatted = formatError(error)
        if (formatted.message) {
          currentProcess().stderr.write(`${formatted.message}\n`)
        }
        currentProcess().exit(formatted.exitCode)
      }),
    onSuccess: code =>
      Effect.sync(() => {
        if (typeof code === "number" && code !== 0) {
          currentProcess().exit(code)
        }
      }),
  })
}
