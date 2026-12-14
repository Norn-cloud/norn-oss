/** Shared helpers for the 5-pillar empirical proof and cross-oracle benchmark suite. */
import { createServer } from "node:net"
import { basename, join, resolve } from "node:path"
import {
  type AppError,
  Clock,
  Effect,
  type EnvMap,
  Result,
  ScriptError,
  getEnv,
  isExecutableFile,
  isRegularFile,
  repoRootFromScript,
  request,
  runCapture,
  sha256Bytes,
  which,
} from "../ci/lib/runtime.ts"

export const SEED = 20261205
export const REPO_ROOT = repoRootFromScript(import.meta.dir, 2)

export interface ToolPaths {
  readonly nornCli: string
  readonly solverOracleCli: string
  readonly questionOracleCli: string
}

export type JsonRecord = Record<string, unknown>

export function isRecord(value: unknown): value is JsonRecord {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

export function sortKeys(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(sortKeys)
  }
  if (isRecord(value)) {
    const out: JsonRecord = {}
    for (const key of Object.keys(value).sort()) {
      out[key] = sortKeys(value[key])
    }
    return out
  }
  return value
}

export function stringifySorted(value: unknown): string {
  return JSON.stringify(sortKeys(value), null, 2)
}

function findBinary(
  envVar: string,
  candidates: readonly string[],
  fallbackCmd?: string,
): Effect.Effect<string, ScriptError> {
  return Effect.suspend(() => {
    const override = getEnv(envVar)
    if (override) {
      const path = resolve(override)
      if (isRegularFile(path)) {
        return Effect.succeed(path)
      }
      return Effect.fail(new ScriptError({ message: `${envVar}=${override} does not exist` }))
    }
    for (const candidate of candidates) {
      if (isExecutableFile(candidate)) {
        return Effect.succeed(candidate)
      }
    }
    if (fallbackCmd) {
      const found = which(fallbackCmd)
      if (found) {
        return Effect.succeed(found)
      }
    }
    const checked = candidates.join(", ")
    return Effect.fail(
      new ScriptError({
        message:
          `Binary for ${envVar} not found. Checked: ${checked}. ` +
          "Build with `cargo build --release -p norn-cli` and " +
          "`cargo build --release -p norn-projections --example solver_oracle_cli` and " +
          "`cargo build --release -p norn-cell --example question_oracle_cli`.",
      }),
    )
  })
}

export function discoverTools(repoRoot: string = REPO_ROOT): Effect.Effect<ToolPaths, ScriptError> {
  return Effect.gen(function* () {
    const targetDir = getEnv("CARGO_TARGET_DIR") || join(repoRoot, "target")
    const nornCli = yield* findBinary(
      "NORN_BIN",
      [join(targetDir, "release/norn"), join(targetDir, "debug/norn")],
      "norn",
    )
    const solverOracleCli = yield* findBinary("NORN_SOLVER_ORACLE_BIN", [
      join(targetDir, "release/examples/solver_oracle_cli"),
      join(targetDir, "debug/examples/solver_oracle_cli"),
    ])
    const questionOracleCli = yield* findBinary("NORN_QUESTION_ORACLE_BIN", [
      join(targetDir, "release/examples/question_oracle_cli"),
      join(targetDir, "debug/examples/question_oracle_cli"),
    ])
    return { nornCli, solverOracleCli, questionOracleCli }
  })
}

export interface SeededRng {
  readonly nextUint32: () => number
  readonly randint: (min: number, max: number) => number
  readonly choice: <T>(items: readonly T[]) => T
}

/** Deterministic PRNG seeded from the fixed benchmark seed (Mulberry32). */
export function seededRng(salt = 0): SeededRng {
  let state = (SEED + salt) >>> 0
  const nextUint32 = (): number => {
    state = (state + 0x6d2b79f5) >>> 0
    let t = Math.imul(state ^ (state >>> 15), 1 | state)
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
    return (t ^ (t >>> 14)) >>> 0
  }
  const randint = (min: number, max: number): number => {
    const span = max - min + 1
    return min + (nextUint32() % span)
  }
  const choice = <T>(items: readonly T[]): T => {
    const idx = nextUint32() % items.length
    return items[idx] as T
  }
  return { nextUint32, randint, choice }
}

export function sha256Hex(data: Uint8Array | string): string {
  return sha256Bytes(data)
}

export interface ExactDecimal {
  readonly unscaled: bigint
  readonly scale: number
}

export function parseDecimal(raw: string): Effect.Effect<ExactDecimal, ScriptError> {
  return Effect.suspend(() => {
    const trimmed = raw.trim()
    const match = /^([+-]?)(\d+)(?:\.(\d+))?$/.exec(trimmed)
    if (!match) {
      return Effect.fail(new ScriptError({ message: `invalid decimal literal: ${raw}` }))
    }
    const sign = match[1] === "-" ? -1n : 1n
    const whole = match[2] ?? "0"
    const frac = match[3] ?? ""
    const unscaled = sign * BigInt(whole + frac)
    return Effect.succeed({ unscaled, scale: frac.length })
  })
}

export function decimalFromCents(cents: bigint): ExactDecimal {
  return { unscaled: cents, scale: 2 }
}

export function formatDecimal(dec: ExactDecimal): string {
  const neg = dec.unscaled < 0n
  const abs = neg ? -dec.unscaled : dec.unscaled
  if (dec.scale === 0) return `${neg ? "-" : ""}${abs.toString()}`
  const digits = abs.toString().padStart(dec.scale + 1, "0")
  const split = digits.length - dec.scale
  return `${neg ? "-" : ""}${digits.slice(0, split)}.${digits.slice(split)}`
}

function pow10(exp: number): bigint {
  return 10n ** BigInt(exp)
}

export function decimalEquals(a: ExactDecimal, b: ExactDecimal): boolean {
  const maxScale = Math.max(a.scale, b.scale)
  return a.unscaled * pow10(maxScale - a.scale) === b.unscaled * pow10(maxScale - b.scale)
}

export function decimalAbsDiff(a: ExactDecimal, b: ExactDecimal): ExactDecimal {
  const maxScale = Math.max(a.scale, b.scale)
  const diff = a.unscaled * pow10(maxScale - a.scale) - b.unscaled * pow10(maxScale - b.scale)
  return { unscaled: diff < 0n ? -diff : diff, scale: maxScale }
}

export function decimalGreaterThan(a: ExactDecimal, b: ExactDecimal): boolean {
  const maxScale = Math.max(a.scale, b.scale)
  return a.unscaled * pow10(maxScale - a.scale) > b.unscaled * pow10(maxScale - b.scale)
}

export function decimalLessOrEqual(a: ExactDecimal, b: ExactDecimal): boolean {
  const maxScale = Math.max(a.scale, b.scale)
  return a.unscaled * pow10(maxScale - a.scale) <= b.unscaled * pow10(maxScale - b.scale)
}

export function parseJsonRecord(text: string, label: string): Effect.Effect<JsonRecord, ScriptError> {
  return Effect.try({
    try: () => {
      const parsed = JSON.parse(text) as unknown
      return isRecord(parsed) ? parsed : {}
    },
    catch: cause => new ScriptError({ message: `${label}: invalid JSON: ${String(cause)}` }),
  })
}

export function runCmd(
  args: readonly [string, ...string[]],
  opts?: { readonly cwd?: string; readonly stdinText?: string; readonly env?: EnvMap },
) {
  return runCapture(args, {
    ...(opts?.cwd !== undefined ? { cwd: opts.cwd } : {}),
    ...(opts?.stdinText !== undefined ? { stdin: opts.stdinText } : {}),
    ...(opts?.env !== undefined ? { env: opts.env } : {}),
  })
}

export function runJsonOracle(
  binary: string,
  payload: JsonRecord,
): Effect.Effect<JsonRecord, ScriptError> {
  return Effect.gen(function* () {
    const proc = yield* runCmd([binary], { stdinText: JSON.stringify(payload) })
    if (proc.exitCode !== 0) {
      return yield* Effect.fail(
        new ScriptError({
          message: `${basename(binary)} exited with ${proc.exitCode}: stderr=${proc.stderr.trim()} stdout=${proc.stdout.trim()}`,
        }),
      )
    }
    return yield* parseJsonRecord(proc.stdout, basename(binary))
  })
}

export function pickFreeLoopbackPort(): Effect.Effect<number, ScriptError> {
  return Effect.callback<number, ScriptError>(resume => {
    const server = createServer()
    server.on("error", err => {
      resume(Effect.fail(new ScriptError({ message: `failed to bind loopback port: ${err.message}` })))
    })
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address()
      const port = typeof addr === "object" && addr !== null ? addr.port : 0
      server.close(() => {
        if (port > 0) {
          resume(Effect.succeed(port))
        } else {
          resume(Effect.fail(new ScriptError({ message: "failed to resolve ephemeral loopback port" })))
        }
      })
    })
    return Effect.sync(() => {
      server.close()
    })
  })
}

export interface HttpResponse {
  readonly status: number
  readonly body: Uint8Array
}

export function httpRequest(
  host: string,
  port: number,
  method: string,
  path: string,
  opts?: {
    readonly headers?: Readonly<Record<string, string>>
    readonly body?: Uint8Array | string | null
    readonly timeoutMs?: number
  },
): Effect.Effect<HttpResponse, ScriptError> {
  return Effect.gen(function* () {
    const reqHeaders: Record<string, string> = { ...opts?.headers }
    const body = opts?.body
    if (body !== undefined && body !== null && !("Content-Type" in reqHeaders)) {
      reqHeaders["Content-Type"] = "application/json"
    }
    const url = `http://${host}:${port}${path}`
    const response = yield* request(url, {
      method,
      headers: reqHeaders,
      ...(body !== undefined && body !== null
        ? { body: typeof body === "string" ? body : new Uint8Array(body) }
        : {}),
      signal: AbortSignal.timeout(opts?.timeoutMs ?? 10_000),
    }).pipe(Effect.mapError(cause => new ScriptError({ message: `${method} ${url}: ${String(cause)}` })))
    const buf = yield* Effect.tryPromise({
      try: () => response.arrayBuffer(),
      catch: cause => new ScriptError({ message: `${method} ${url}: ${String(cause)}` }),
    })
    return { status: response.status, body: new Uint8Array(buf) }
  })
}

export function waitForHealth(
  host: string,
  port: number,
  token: string,
  deadlineMs = 20_000,
): Effect.Effect<void, ScriptError> {
  return Effect.gen(function* () {
    const start = yield* Clock.currentTimeMillis
    const end = start + deadlineMs
    let lastErr = ""
    while ((yield* Clock.currentTimeMillis) < end) {
      const res = yield* Effect.result(
        httpRequest(host, port, "GET", "/health", {
          headers: { "X-Norn-Dev-Token": token },
          timeoutMs: 2_000,
        }),
      )
      if (Result.isSuccess(res)) {
        if (res.success.status === 200) return
        lastErr = `status=${res.success.status} body=${new TextDecoder().decode(res.success.body)}`
      } else {
        lastErr = res.failure.message
      }
      yield* Effect.sleep("50 millis")
    }
    return yield* Effect.fail(
      new ScriptError({ message: `norn dev at ${host}:${port} did not become healthy: ${lastErr}` }),
    )
  })
}

export type BenchEffect = Effect.Effect<JsonRecord, AppError>
