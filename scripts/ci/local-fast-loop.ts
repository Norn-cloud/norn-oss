#!/usr/bin/env bun
/**
 * Local fast-verification loop with low RAM, zero linking, and cached proof delegation.
 *
 * Runs up to four stages reusing `norn-gate` as the single source of truth for guards
 * and proof suites:
 *
 * 1. `gate`  -- `norn-gate local --fast` (or `norn-gate check --no-cargo --only <subset>`),
 *               skipped cleanly if `norn-gate` is not installed.
 * 2. `spock` -- Bootstraps checksum-pinned Spock `v0.18.0` and Z3 `4.15.4.0` under
 *               `$NORN_TOOLS_DIR` (default `~/.cache/norn-tools`) and delegates to
 *               `norn-gate prove --spock --json`.
 * 3. `verus` -- Bootstraps checksum-pinned Verus `0.2026.11.22.1ce6a59` under
 *               `$NORN_TOOLS_DIR` and delegates to `norn-gate prove --verus --json`.
 * 4. `cargo` -- `cargo check` (or `cargo clippy` with `--clippy`) with
 *               `RUSTUP_TOOLCHAIN=1.100.0` and zero linking (never `build`/`test`/`run`,
 *               never `--target-dir`, `--release`, `-j`/`--jobs`, or `+toolchain`).
 *
 * Examples:
 *   bun scripts/ci/local-fast-loop.ts --crate norn-core
 *   bun scripts/ci/local-fast-loop.ts --proofs-only
 *   bun scripts/ci/local-fast-loop.ts --skip-cargo
 *   bun scripts/ci/local-fast-loop.ts --bootstrap-only
 *   bun scripts/ci/local-fast-loop.ts --crate norn-core --clippy --json
 */

import { createHash } from "node:crypto"
import { homedir } from "node:os"
import { dirname, isAbsolute, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import {
  chmodSync,
  existsSync,
  mkdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "../../tools/norn-ts/src/file-system.ts"
import { isExecutableFile } from "./lib/runtime.ts"
import { currentProcess, exit } from "../../tools/norn-ts/src/runtime-process.ts"
import {
  Clock,
  Console,
  Context,
  Data,
  Effect,
  Option,
  Schema,
  environment,
  request,
} from "../../tools/norn-ts/src/script-runtime.ts"

export const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..")

export const RUST_TOOLCHAIN = "1.100.0"
export const VERUS_TOOLCHAIN = "1.100.0-x86_64-unknown-linux-gnu"

export const VERUS_VERSION = "0.2026.11.22.1ce6a59"
export const VERUS_ASSET = `verus-${VERUS_VERSION}-x86-linux.zip`
export const VERUS_URL = `https://github.com/verus-lang/verus/releases/download/release/${VERUS_VERSION}/${VERUS_ASSET}`
export const VERUS_SHA256 = "c955d5958877f4f907cce80aa996d4239a481984829d82e325938c7bf242b0db"

export const SPOCK_VERSION = "v0.18.0"
export const SPOCK_ASSET = "spock-x86_64-unknown-linux-musl.tar.gz"
export const SPOCK_URL = `https://github.com/leostera/spock/releases/download/${SPOCK_VERSION}/${SPOCK_ASSET}`
export const SPOCK_SHA256 = "f7ae5ca79a7386361ebc39b60920ed438e6a8679867cfeaae2e8efba856f08ee"

export const Z3_PIP_VERSION = "4.15.4.0"
export const Z3_DISPLAY_VERSION = "4.15.4"
export const Z3_WHEEL_URL =
  "https://files.pythonhosted.org/packages/21/c9/bb51a96af0091324c81b803f16c49f719f9f6ea0b0bb52200f5c97ec4892/z3_solver-4.15.4.0-py3-none-manylinux_2_17_x86_64.manylinux2014_x86_64.whl"
export const Z3_WHEEL_SHA256 = "7e103a6f203f505b8b8b8e5c931cc407c95b61556512d4921c1ddc0b3f41b08e"
export const Z3_WHEEL_MEMBER = `z3_solver-${Z3_PIP_VERSION}.data/data/bin/z3`

export const ALLOWED_CARGO_SUBCOMMANDS: ReadonlySet<string> = new Set(["check", "clippy"])
export const FORBIDDEN_CARGO_FLAGS: ReadonlySet<string> = new Set([
  "--target-dir",
  "--release",
  "-j",
  "--jobs",
])

const GateProofReport = Schema.Struct({
  ok: Schema.Boolean,
  key: Schema.String,
  elapsed_ms: Schema.Finite,
  units: Schema.Array(
    Schema.Struct({
      id: Schema.String,
      key: Schema.String,
      outcome: Schema.Literals(["cached", "proved", "failed", "missing"]),
      elapsed_ms: Schema.Finite,
      failure: Schema.NullOr(Schema.String),
    }),
  ),
})

export class CliUsageError extends Data.TaggedError("CliUsageError")<{
  readonly message: string
}> {}

export class CargoPolicyError extends Data.TaggedError("CargoPolicyError")<{
  readonly message: string
}> {}

export class ToolVerificationError extends Data.TaggedError("ToolVerificationError")<{
  readonly message: string
}> {}

export class ProcessError extends Data.TaggedError("ProcessError")<{
  readonly command: readonly string[]
  readonly message: string
}> {}

export type FastLoopError = CliUsageError | CargoPolicyError | ToolVerificationError | ProcessError

export interface CommandSpec {
  readonly cmd: readonly string[]
  readonly cwd: string
  readonly envOverrides?: Readonly<Record<string, string>>
  readonly stdinText?: string
}

export interface CommandResult {
  readonly exitCode: number
  readonly stdout: string
  readonly stderr: string
  readonly wallSeconds: number
  readonly peakRssKib: number
}

export type StageStatus = "pass" | "fail" | "skip"

export interface StageResult {
  readonly name: "gate" | "spock" | "verus" | "cargo"
  readonly status: StageStatus
  readonly wallSeconds: number
  readonly peakRssKib: number
  readonly detail: string
  readonly itemsChecked: number
}

export interface CliOptions {
  readonly root: string
  readonly toolsDir: string
  readonly nornGate: string | undefined
  readonly baseRef: string | undefined
  readonly gateOnly: string | undefined
  readonly skipGate: boolean
  readonly skipSpock: boolean
  readonly skipVerus: boolean
  readonly skipCargo: boolean
  readonly proofsOnly: boolean
  readonly coldProofs: boolean
  readonly cachedOnlyProofs: boolean
  readonly crates: readonly string[]
  readonly clippy: boolean
  readonly allTargets: boolean
  readonly bootstrapOnly: boolean
  readonly noDownload: boolean
  readonly json: boolean
  readonly verbose: boolean
  readonly help: boolean
}

export interface CommandRunnerService {
  readonly run: (spec: CommandSpec) => Effect.Effect<CommandResult, ProcessError>
  readonly which: (binary: string) => Effect.Effect<string | undefined>
}

const bunCommandRunner: CommandRunnerService = {
  run: spec =>
    Effect.gen(function* () {
      const startNs = yield* Clock.currentTimeNanos
      const argv =
        spec.envOverrides && Object.keys(spec.envOverrides).length > 0
          ? [
              "env",
              ...Object.entries(spec.envOverrides).map(([key, value]) => `${key}=${value}`),
              ...spec.cmd,
            ]
          : [...spec.cmd]

      const proc = yield* Effect.try({
        try: () =>
          Bun.spawn(argv, {
            cwd: spec.cwd,
            stdin: spec.stdinText !== undefined ? new TextEncoder().encode(spec.stdinText) : "ignore",
            stdout: "pipe",
            stderr: "pipe",
          }),
        catch: cause => new ProcessError({ command: spec.cmd, message: String(cause) }),
      })

      const [exitCode, stdout, stderr] = yield* Effect.tryPromise({
        try: () =>
          Promise.all([
            proc.exited,
            new Response(proc.stdout).text(),
            new Response(proc.stderr).text(),
          ]),
        catch: cause => new ProcessError({ command: spec.cmd, message: String(cause) }),
      })

      const endNs = yield* Clock.currentTimeNanos
      const wallSeconds = Number(endNs - startNs) / 1e9
      const maxRssBytes = proc.resourceUsage()?.maxRSS ?? 0
      const peakRssKib = Math.round(maxRssBytes / 1024)

      return { exitCode, stdout, stderr, wallSeconds, peakRssKib }
    }),
  which: binary => Effect.sync(() => Bun.which(binary) ?? undefined),
}

export const CommandRunner = Context.Reference<CommandRunnerService>("norn/scripts/FastLoopRunner", {
  defaultValue: () => bunCommandRunner,
})

export function defaultToolsDir(
  env: Readonly<Record<string, string | undefined>> = environment("NORN_TOOLS_DIR"),
): string {
  const override = env.NORN_TOOLS_DIR
  if (override && override.trim().length > 0) {
    return resolve(override.replace(/^~(?=\/|$)/, homedir()))
  }
  return join(homedir(), ".cache", "norn-tools")
}

export function sha256Bytes(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex")
}

export function sha256File(path: string): Effect.Effect<string, ToolVerificationError> {
  return Effect.try({
    try: () => sha256Bytes(readFileSync(path)),
    catch: cause => new ToolVerificationError({ message: `failed to hash ${path}: ${String(cause)}` }),
  })
}

function isExecutable(path: string): boolean {
  return isExecutableFile(path)
}

export const HELP_TEXT = [
  "Usage: bun scripts/ci/local-fast-loop.ts [OPTIONS]",
  "",
  "Options:",
  "  --root <DIR>             Repository root (default: repo root)",
  "  --tools-dir <DIR>        Pinned tool cache dir (default: $NORN_TOOLS_DIR or ~/.cache/norn-tools)",
  "  --norn-gate <BIN>        Explicit norn-gate binary path",
  "  --base <REF>             Base ref forwarded to norn-gate local/check",
  "  --gate-only <LIST>       Comma-separated guard subset forwarded to norn-gate check --only",
  "  --skip-gate              Skip Stage 1 (norn-gate local --fast)",
  "  --skip-spock             Skip Stage 2 (norn-gate prove --spock)",
  "  --skip-verus             Skip Stage 3 (norn-gate prove --verus)",
  "  --skip-cargo             Skip Stage 4 (cargo check/clippy)",
  "  --proofs-only            Run only Spock + Verus (equivalent to --skip-gate --skip-cargo)",
  "  --cold                   Forward --cold to norn-gate prove",
  "  --cached-only            Forward --cached-only to norn-gate prove",
  "  --crate <NAME>           Scope cargo check/clippy to crate (-p <NAME>); repeatable",
  "  --clippy                 Run cargo clippy instead of cargo check",
  "  --all-targets            Pass --all-targets to cargo check/clippy",
  "  --bootstrap-only         Install/verify checksum-pinned Verus, Spock, and Z3, then exit",
  "  --no-download            Fail if cached checksum-pinned tools are missing (offline mode)",
  "  --json                   Emit structured JSON summary to stdout",
  "  --verbose                Stream per-stage details to stderr",
  "  -h, --help               Show this help text",
].join("\n")

export function parseCliArgs(
  argv: readonly string[],
  defaultRoot: string = REPO_ROOT,
  defaultTools: string = defaultToolsDir(),
): Effect.Effect<CliOptions, CliUsageError> {
  let root = defaultRoot
  let toolsDir = defaultTools
  let nornGate: string | undefined
  let baseRef: string | undefined
  let gateOnly: string | undefined
  let skipGate = false
  let skipSpock = false
  let skipVerus = false
  let skipCargo = false
  let proofsOnly = false
  let coldProofs = false
  let cachedOnlyProofs = false
  const crates: string[] = []
  let clippy = false
  let allTargets = false
  let bootstrapOnly = false
  let noDownload = false
  let json = false
  let verbose = false
  let help = false

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    if (arg === undefined) continue
    const takeValue = (): string | undefined => {
      const value = argv[i + 1]
      if (value === undefined || value.startsWith("-")) return undefined
      i += 1
      return value
    }

    switch (arg) {
      case "-h":
      case "--help":
        help = true
        break
      case "--root": {
        const value = takeValue()
        if (value === undefined) return Effect.fail(new CliUsageError({ message: `${arg} requires a value` }))
        root = resolve(value)
        break
      }
      case "--tools-dir": {
        const value = takeValue()
        if (value === undefined) return Effect.fail(new CliUsageError({ message: `${arg} requires a value` }))
        toolsDir = resolve(value.replace(/^~(?=\/|$)/, homedir()))
        break
      }
      case "--norn-gate": {
        const value = takeValue()
        if (value === undefined) return Effect.fail(new CliUsageError({ message: `${arg} requires a value` }))
        nornGate = value
        break
      }
      case "--base": {
        const value = takeValue()
        if (value === undefined) return Effect.fail(new CliUsageError({ message: `${arg} requires a value` }))
        baseRef = value
        break
      }
      case "--gate-only": {
        const value = takeValue()
        if (value === undefined) return Effect.fail(new CliUsageError({ message: `${arg} requires a value` }))
        gateOnly = value
        break
      }
      case "--crate": {
        const value = takeValue()
        if (value === undefined) return Effect.fail(new CliUsageError({ message: `${arg} requires a value` }))
        crates.push(value)
        break
      }
      case "--skip-gate":
        skipGate = true
        break
      case "--skip-spock":
        skipSpock = true
        break
      case "--skip-verus":
        skipVerus = true
        break
      case "--skip-cargo":
        skipCargo = true
        break
      case "--proofs-only":
        proofsOnly = true
        break
      case "--cold":
        coldProofs = true
        break
      case "--cached-only":
        cachedOnlyProofs = true
        break
      case "--clippy":
        clippy = true
        break
      case "--all-targets":
        allTargets = true
        break
      case "--bootstrap-only":
        bootstrapOnly = true
        break
      case "--no-download":
        noDownload = true
        break
      case "--json":
        json = true
        break
      case "--verbose":
        verbose = true
        break
      default:
        return Effect.fail(new CliUsageError({ message: `unknown argument: ${arg}` }))
    }
  }

  return Effect.succeed({
    root,
    toolsDir,
    nornGate,
    baseRef,
    gateOnly,
    skipGate,
    skipSpock,
    skipVerus,
    skipCargo,
    proofsOnly,
    coldProofs,
    cachedOnlyProofs,
    crates,
    clippy,
    allTargets,
    bootstrapOnly,
    noDownload,
    json,
    verbose,
    help,
  })
}

export function validateCargoCommand(cmd: readonly string[]): Effect.Effect<readonly string[], CargoPolicyError> {
  if (cmd.length < 2 || cmd[0] !== "cargo") {
    return Effect.fail(new CargoPolicyError({ message: `expected cargo command, got: ${cmd.join(" ")}` }))
  }
  const subcommand = cmd[1] ?? ""
  if (!ALLOWED_CARGO_SUBCOMMANDS.has(subcommand)) {
    return Effect.fail(
      new CargoPolicyError({
        message: `forbidden cargo subcommand '${subcommand}'; only check/clippy are allowed locally`,
      }),
    )
  }
  for (const token of cmd.slice(1)) {
    if (token.startsWith("+")) {
      return Effect.fail(
        new CargoPolicyError({
          message: `forbidden +toolchain token '${token}'; use RUSTUP_TOOLCHAIN env instead`,
        }),
      )
    }
    const flag = token.split("=", 1)[0] ?? token
    if (FORBIDDEN_CARGO_FLAGS.has(flag)) {
      return Effect.fail(
        new CargoPolicyError({
          message: `forbidden cargo flag '${token}' (incompatible with zero-link shared-cache shim)`,
        }),
      )
    }
  }
  return Effect.succeed(cmd)
}

export function buildCargoCommand(
  crates: readonly string[],
  clippy: boolean = false,
  allTargets: boolean = false,
): Effect.Effect<readonly string[], CargoPolicyError> {
  const cmd: string[] = ["cargo", clippy ? "clippy" : "check"]
  if (crates.length > 0) {
    for (const crate of crates) {
      if (crate.length === 0 || crate.startsWith("-") || crate.startsWith("+") || /\s/.test(crate)) {
        return Effect.fail(new CargoPolicyError({ message: `invalid crate name '${crate}'` }))
      }
      cmd.push("-p", crate)
    }
  } else {
    cmd.push("--workspace")
  }
  if (allTargets) {
    cmd.push("--all-targets")
  }
  return validateCargoCommand(cmd)
}

export function downloadVerified(
  url: string,
  destPath: string,
  expectedSha256: string,
  allowDownload: boolean,
): Effect.Effect<string, ToolVerificationError> {
  return Effect.gen(function* () {
    if (existsSync(destPath)) {
      const actual = yield* sha256File(destPath)
      if (actual === expectedSha256) return destPath
      if (!allowDownload) {
        return yield* new ToolVerificationError({
          message: `cached archive ${destPath} has sha256 ${actual}, expected ${expectedSha256} (--no-download set)`,
        })
      }
      rmSync(destPath, { force: true })
    }
    if (!allowDownload) {
      return yield* new ToolVerificationError({
        message: `missing cached archive ${destPath} and --no-download is set`,
      })
    }

    mkdirSync(dirname(destPath), { recursive: true })
    const response = yield* request(url).pipe(
      Effect.mapError(cause => new ToolVerificationError({ message: `download failed for ${url}: ${String(cause)}` })),
    )
    if (!response.ok) {
      return yield* new ToolVerificationError({
        message: `HTTP ${response.status} downloading ${url}`,
      })
    }
    const bytes = yield* Effect.tryPromise({
      try: () => response.arrayBuffer().then(buf => new Uint8Array(buf)),
      catch: cause => new ToolVerificationError({ message: `failed reading body from ${url}: ${String(cause)}` }),
    })
    const actual = sha256Bytes(bytes)
    if (actual !== expectedSha256) {
      return yield* new ToolVerificationError({
        message: `sha256 mismatch for ${url}: got ${actual}, expected ${expectedSha256}`,
      })
    }
    const tmpPath = `${destPath}.tmp-${process.pid}`
    yield* Effect.try({
      try: () => {
        writeFileSync(tmpPath, bytes)
        renameSync(tmpPath, destPath)
      },
      catch: cause => {
        rmSync(tmpPath, { force: true })
        return new ToolVerificationError({ message: `failed writing ${destPath}: ${String(cause)}` })
      },
    })
    return destPath
  })
}

const VerifiedInstallMarker = Schema.Struct({
  archiveSha256: Schema.String,
  binaries: Schema.Record(Schema.String, Schema.String),
})

function verifyCachedInstall(
  markerPath: string,
  expectedArchiveSha256: string,
  binaries: Readonly<Record<string, string>>,
): Effect.Effect<boolean, ToolVerificationError> {
  return Effect.gen(function* () {
    for (const binPath of Object.values(binaries)) {
      if (!isExecutable(binPath)) return false
    }
    if (!existsSync(markerPath)) return false
    const raw = yield* Effect.try({
      try: () => readFileSync(markerPath, "utf8"),
      catch: cause => new ToolVerificationError({ message: `failed reading ${markerPath}: ${String(cause)}` }),
    })
    const decoded = Schema.decodeOption(Schema.fromJsonString(VerifiedInstallMarker))(raw)
    if (Option.isNone(decoded) || decoded.value.archiveSha256 !== expectedArchiveSha256) {
      return false
    }
    for (const [name, binPath] of Object.entries(binaries)) {
      const expectedBinSha = decoded.value.binaries[name]
      if (!expectedBinSha) return false
      const actualBinSha = yield* sha256File(binPath)
      if (actualBinSha !== expectedBinSha) return false
    }
    return true
  })
}

function writeVerifiedInstall(
  markerPath: string,
  archiveSha256: string,
  binaries: Readonly<Record<string, string>>,
): Effect.Effect<void, ToolVerificationError> {
  return Effect.gen(function* () {
    const hashes: Record<string, string> = {}
    for (const [name, binPath] of Object.entries(binaries)) {
      hashes[name] = yield* sha256File(binPath)
    }
    yield* Effect.try({
      try: () =>
        writeFileSync(markerPath, `${JSON.stringify({ archiveSha256, binaries: hashes }, null, 2)}\n`),
      catch: cause => new ToolVerificationError({ message: `failed writing ${markerPath}: ${String(cause)}` }),
    })
  })
}

export function ensureVerus(
  toolsDir: string,
  allowDownload: boolean,
  cwd: string,
): Effect.Effect<{ readonly verusRoot: string; readonly verusBin: string; readonly verusZ3: string }, FastLoopError> {
  return Effect.gen(function* () {
    const verusDir = join(toolsDir, "verus", VERUS_VERSION)
    const verusRoot = join(verusDir, "verus-x86-linux")
    const verusBin = join(verusRoot, "verus")
    const verusZ3 = join(verusRoot, "z3")
    const markerPath = join(verusDir, ".verified.json")
    if (yield* verifyCachedInstall(markerPath, VERUS_SHA256, { verus: verusBin, z3: verusZ3 })) {
      return { verusRoot, verusBin, verusZ3 }
    }
    const archive = yield* downloadVerified(
      VERUS_URL,
      join(toolsDir, "archives", VERUS_ASSET),
      VERUS_SHA256,
      allowDownload,
    )
    mkdirSync(verusDir, { recursive: true })
    rmSync(verusRoot, { recursive: true, force: true })
    const runner = yield* CommandRunner
    const res = yield* runner.run({ cmd: ["unzip", "-q", "-o", archive, "-d", verusDir], cwd })
    if (res.exitCode !== 0) {
      return yield* new ToolVerificationError({
        message: `failed to extract Verus (${res.exitCode}): ${res.stderr.trim() || res.stdout.trim()}`,
      })
    }
    if (!isExecutable(verusBin) || !isExecutable(verusZ3)) {
      return yield* new ToolVerificationError({
        message: `extracted Verus missing expected executables under ${verusRoot}`,
      })
    }
    yield* writeVerifiedInstall(markerPath, VERUS_SHA256, { verus: verusBin, z3: verusZ3 })
    return { verusRoot, verusBin, verusZ3 }
  })
}

export function ensureSpock(
  toolsDir: string,
  allowDownload: boolean,
  cwd: string,
): Effect.Effect<string, FastLoopError> {
  return Effect.gen(function* () {
    const spockDir = join(toolsDir, "spock", SPOCK_VERSION)
    const spockBin = join(spockDir, "spock")
    const markerPath = join(spockDir, ".verified.json")
    if (yield* verifyCachedInstall(markerPath, SPOCK_SHA256, { spock: spockBin })) {
      return spockBin
    }
    const archive = yield* downloadVerified(
      SPOCK_URL,
      join(toolsDir, "archives", SPOCK_ASSET),
      SPOCK_SHA256,
      allowDownload,
    )
    mkdirSync(spockDir, { recursive: true })
    const runner = yield* CommandRunner
    const res = yield* runner.run({ cmd: ["tar", "-xzf", archive, "-C", spockDir, "spock"], cwd })
    if (res.exitCode !== 0) {
      return yield* new ToolVerificationError({
        message: `failed to extract Spock (${res.exitCode}): ${res.stderr.trim() || res.stdout.trim()}`,
      })
    }
    chmodSync(spockBin, 0o755)
    if (!isExecutable(spockBin)) {
      return yield* new ToolVerificationError({ message: `extracted Spock missing executable ${spockBin}` })
    }
    yield* writeVerifiedInstall(markerPath, SPOCK_SHA256, { spock: spockBin })
    return spockBin
  })
}

export function ensureSpockZ3(
  toolsDir: string,
  allowDownload: boolean,
  cwd: string,
): Effect.Effect<string, FastLoopError> {
  return Effect.gen(function* () {
    const z3Dir = join(toolsDir, "z3", Z3_PIP_VERSION, "bin")
    const z3Bin = join(z3Dir, "z3")
    const markerPath = join(toolsDir, "z3", Z3_PIP_VERSION, ".verified.json")
    if (yield* verifyCachedInstall(markerPath, Z3_WHEEL_SHA256, { z3: z3Bin })) {
      return z3Bin
    }
    const archive = yield* downloadVerified(
      Z3_WHEEL_URL,
      join(toolsDir, "archives", `z3_solver-${Z3_PIP_VERSION}.whl`),
      Z3_WHEEL_SHA256,
      allowDownload,
    )
    mkdirSync(z3Dir, { recursive: true })
    const runner = yield* CommandRunner
    const res = yield* runner.run({ cmd: ["unzip", "-o", "-j", "-q", archive, Z3_WHEEL_MEMBER, "-d", z3Dir], cwd })
    if (res.exitCode !== 0) {
      return yield* new ToolVerificationError({
        message: `failed to extract Z3 (${res.exitCode}): ${res.stderr.trim() || res.stdout.trim()}`,
      })
    }
    chmodSync(z3Bin, 0o755)
    if (!isExecutable(z3Bin)) {
      return yield* new ToolVerificationError({ message: `extracted Z3 missing executable ${z3Bin}` })
    }
    yield* writeVerifiedInstall(markerPath, Z3_WHEEL_SHA256, { z3: z3Bin })
    return z3Bin
  })
}

export function resolveGateBinary(
  root: string,
  explicit: string | undefined,
): Effect.Effect<string | undefined, ToolVerificationError> {
  return Effect.gen(function* () {
    if (explicit !== undefined) {
      const resolved = isAbsolute(explicit) ? explicit : resolve(root, explicit)
      if (!isExecutable(resolved)) {
        return yield* new ToolVerificationError({
          message: `explicit --norn-gate binary is missing or not executable: ${resolved}`,
        })
      }
      return resolved
    }
    const env = environment("NORN_GATE_BIN")
    const candidates = [
      env.NORN_GATE_BIN,
      join(root, "crates/norn-skeleton-guard/target/release/norn-gate"),
      join(root, "target/release/norn-gate"),
    ]
    for (const candidate of candidates) {
      if (!candidate) continue
      const resolved = isAbsolute(candidate) ? candidate : resolve(root, candidate)
      if (isExecutable(resolved)) return resolved
    }
    const runner = yield* CommandRunner
    return yield* runner.which("norn-gate")
  })
}

export function decodeGateProofReport(rawStdout: string) {
  const trimmed = rawStdout.trim()
  const direct = Schema.decodeOption(Schema.fromJsonString(GateProofReport))(trimmed)
  if (Option.isSome(direct)) return direct
  // `norn-gate prove` runs the `verus-manifest` check first, which prints a human
  // summary line (`OK ...`) to stdout before appending the pretty-printed JSON report.
  const jsonStart = trimmed.indexOf("\n{")
  if (jsonStart >= 0) {
    return Schema.decodeOption(Schema.fromJsonString(GateProofReport))(trimmed.slice(jsonStart + 1))
  }
  return Option.none()
}

function logVerboseStage(stage: string, res: CommandResult, verbose: boolean): Effect.Effect<void> {
  if (!verbose) return Effect.void
  const parts: string[] = []
  if (res.stdout.trim().length > 0) parts.push(res.stdout.trimEnd())
  if (res.stderr.trim().length > 0) parts.push(res.stderr.trimEnd())
  if (parts.length === 0) return Effect.void
  return Console.error(`[${stage}]\n${parts.join("\n")}`)
}

function summarizeProofStage(
  stage: "spock" | "verus",
  res: CommandResult,
): StageResult {
  const decoded = decodeGateProofReport(res.stdout)
  if (Option.isSome(decoded)) {
    const report = decoded.value
    const cached = report.units.filter(u => u.outcome === "cached").length
    const proved = report.units.filter(u => u.outcome === "proved").length
    const failed = report.units.filter(u => u.outcome === "failed").length
    const missing = report.units.filter(u => u.outcome === "missing").length
    const status: StageStatus = res.exitCode === 0 && report.ok ? "pass" : "fail"
    const failures = report.units
      .filter(u => u.failure !== null)
      .map(u => `${u.id}: ${u.failure}`)
      .slice(0, 2)
    const counts = `${report.units.length} units (${cached} cached, ${proved} proved, ${failed} failed, ${missing} missing)`
    const detail = failures.length > 0 ? `${counts}: ${failures.join("; ")}` : counts
    return {
      name: stage,
      status,
      wallSeconds: res.wallSeconds,
      peakRssKib: res.peakRssKib,
      detail,
      itemsChecked: report.units.length,
    }
  }
  const tail = (res.stderr.trim() || res.stdout.trim()).split("\n").slice(-2).join(" | ")
  return {
    name: stage,
    status: "fail",
    wallSeconds: res.wallSeconds,
    peakRssKib: res.peakRssKib,
    detail: `norn-gate prove --${stage} failed (rc=${res.exitCode}): ${tail || "no JSON report"}`,
    itemsChecked: 0,
  }
}

function runGateStage(root: string, gateBin: string | undefined, options: CliOptions): Effect.Effect<StageResult, ProcessError> {
  return Effect.gen(function* () {
    if (!gateBin) {
      return {
        name: "gate",
        status: "skip",
        wallSeconds: 0,
        peakRssKib: 0,
        detail: "norn-gate not found (install norn-gate or pass --norn-gate)",
        itemsChecked: 0,
      }
    }
    const cmd: string[] = options.gateOnly
      ? [gateBin, "check", "--no-cargo", "--root", root, "--only", options.gateOnly]
      : [gateBin, "local", "--fast", "--root", root]
    if (options.baseRef) {
      cmd.push("--base", options.baseRef)
    }
    const runner = yield* CommandRunner
    const res = yield* runner.run({
      cmd,
      cwd: root,
      envOverrides: { RUSTUP_TOOLCHAIN: RUST_TOOLCHAIN },
    })
    yield* logVerboseStage("gate", res, options.verbose)
    const tail = (res.stdout.trim() || res.stderr.trim()).split("\n").slice(-2).join(" | ")
    return {
      name: "gate",
      status: res.exitCode === 0 ? "pass" : "fail",
      wallSeconds: res.wallSeconds,
      peakRssKib: res.peakRssKib,
      detail: res.exitCode === 0 ? tail || "norn-gate OK" : `rc=${res.exitCode}: ${tail}`,
      itemsChecked: 1,
    }
  })
}

function runProveStage(
  stage: "spock" | "verus",
  root: string,
  gateBin: string | undefined,
  options: CliOptions,
  envOverrides: Readonly<Record<string, string>>,
  extraArgs: readonly string[],
): Effect.Effect<StageResult, ProcessError> {
  return Effect.gen(function* () {
    if (!gateBin) {
      return {
        name: stage,
        status: "fail",
        wallSeconds: 0,
        peakRssKib: 0,
        detail: `norn-gate required for --${stage} proofs (install norn-gate or pass --norn-gate)`,
        itemsChecked: 0,
      }
    }
    const cmd: string[] = [gateBin, "prove", `--${stage}`, "--root", root, "--json", ...extraArgs]
    if (options.coldProofs) cmd.push("--cold")
    if (options.cachedOnlyProofs) cmd.push("--cached-only")
    const runner = yield* CommandRunner
    const res = yield* runner.run({ cmd, cwd: root, envOverrides })
    yield* logVerboseStage(stage, res, options.verbose)
    return summarizeProofStage(stage, res)
  })
}

function runCargoStage(
  root: string,
  crates: readonly string[],
  clippy: boolean,
  allTargets: boolean,
  verbose: boolean,
): Effect.Effect<StageResult, CargoPolicyError | ProcessError> {
  return Effect.gen(function* () {
    const cmd = yield* buildCargoCommand(crates, clippy, allTargets)
    const runner = yield* CommandRunner
    const res = yield* runner.run({
      cmd,
      cwd: root,
      envOverrides: { RUSTUP_TOOLCHAIN: RUST_TOOLCHAIN },
    })
    yield* logVerboseStage("cargo", res, verbose)
    const label = cmd.join(" ")
    if (res.exitCode === 0) {
      return {
        name: "cargo",
        status: "pass",
        wallSeconds: res.wallSeconds,
        peakRssKib: res.peakRssKib,
        detail: label,
        itemsChecked: 1,
      }
    }
    const tail = (res.stderr.trim() || res.stdout.trim()).split("\n").slice(-3).join(" | ")
    return {
      name: "cargo",
      status: "fail",
      wallSeconds: res.wallSeconds,
      peakRssKib: res.peakRssKib,
      detail: `${label} failed (rc=${res.exitCode}): ${tail}`,
      itemsChecked: 1,
    }
  })
}

export function formatSummaryTable(results: readonly StageResult[], totalWallSeconds: number): string {
  const lines: string[] = [
    "Stage    Status   Wall (s)   Peak RSS (MiB)   Details",
    "-------  -------  ---------  ---------------  ----------------------------------------",
  ]
  let maxRssKib = 0
  for (const item of results) {
    maxRssKib = Math.max(maxRssKib, item.peakRssKib)
    const rssMib = (item.peakRssKib / 1024).toFixed(1)
    lines.push(
      `${item.name.padEnd(7)}  ${item.status.toUpperCase().padEnd(7)}  ${item.wallSeconds.toFixed(2).padStart(9)}  ${rssMib.padStart(15)}  ${item.detail}`,
    )
  }
  lines.push("-------  -------  ---------  ---------------  ----------------------------------------")
  lines.push(
    `${"TOTAL".padEnd(7)}  ${"".padEnd(7)}  ${totalWallSeconds.toFixed(2).padStart(9)}  ${(maxRssKib / 1024).toFixed(1).padStart(15)}`,
  )
  return lines.join("\n")
}

export function runFastLoop(
  options: CliOptions,
): Effect.Effect<{ readonly ok: boolean; readonly output: string }, FastLoopError> {
  return Effect.gen(function* () {
    if (options.help) {
      return { ok: true, output: HELP_TEXT }
    }

    const allowDownload = !options.noDownload
    if (options.bootstrapOnly) {
      const verus = yield* ensureVerus(options.toolsDir, allowDownload, options.root)
      const spockBin = yield* ensureSpock(options.toolsDir, allowDownload, options.root)
      const spockZ3 = yield* ensureSpockZ3(options.toolsDir, allowDownload, options.root)
      const payload = {
        toolsDir: options.toolsDir,
        verusRoot: verus.verusRoot,
        verusBin: verus.verusBin,
        verusZ3: verus.verusZ3,
        spockBin,
        spockZ3,
      }
      const output = options.json
        ? JSON.stringify(payload, null, 2)
        : Object.entries(payload)
            .map(([key, value]) => `${key}: ${value}`)
            .join("\n")
      return { ok: true, output }
    }

    const runGate = !(options.skipGate || options.proofsOnly)
    const runSpock = !options.skipSpock
    const runVerus = !options.skipVerus
    const runCargo = !(options.skipCargo || options.proofsOnly)
    const gateBin = yield* resolveGateBinary(options.root, options.nornGate)
    const basePath = environment("PATH").PATH ?? ""

    const startNs = yield* Clock.currentTimeNanos
    const results: StageResult[] = []

    if (runGate) {
      results.push(yield* runGateStage(options.root, gateBin, options))
    }

    if (runSpock) {
      const spockBin = yield* ensureSpock(options.toolsDir, allowDownload, options.root)
      const spockZ3 = yield* ensureSpockZ3(options.toolsDir, allowDownload, options.root)
      results.push(
        yield* runProveStage(
          "spock",
          options.root,
          gateBin,
          options,
          {
            SPOCK_BIN: spockBin,
            PATH: `${dirname(spockZ3)}:${dirname(spockBin)}:${basePath}`,
          },
          ["--spock-bin", spockBin],
        ),
      )
    }

    if (runVerus) {
      const verus = yield* ensureVerus(options.toolsDir, allowDownload, options.root)
      results.push(
        yield* runProveStage(
          "verus",
          options.root,
          gateBin,
          options,
          {
            RUSTUP_TOOLCHAIN: VERUS_TOOLCHAIN,
            VERUS_ROOT: verus.verusRoot,
            VERUS_Z3_PATH: verus.verusZ3,
            VERUS_USE_RUSTUP: "1",
            PATH: `${verus.verusRoot}:${basePath}`,
          },
          [],
        ),
      )
    }

    if (runCargo) {
      results.push(
        yield* runCargoStage(options.root, options.crates, options.clippy, options.allTargets, options.verbose),
      )
    }

    const endNs = yield* Clock.currentTimeNanos
    const totalWallSeconds = Number(endNs - startNs) / 1e9
    const ok = results.every(item => item.status !== "fail")
    const peakRssKib = results.reduce((acc, item) => Math.max(acc, item.peakRssKib), 0)

    const output = options.json
      ? JSON.stringify(
          {
            ok,
            totalWallSeconds: Number(totalWallSeconds.toFixed(3)),
            peakRssKib,
            stages: results,
          },
          null,
          2,
        )
      : formatSummaryTable(results, totalWallSeconds)

    return { ok, output }
  })
}

const main = Effect.gen(function* () {
  const options = yield* parseCliArgs(currentProcess().argv.slice(2))
  const outcome = yield* runFastLoop(options)
  yield* Console.log(outcome.output)
  if (!outcome.ok) exit(1)
}).pipe(
  Effect.catch((error: FastLoopError) =>
    Console.error(`[${error._tag}] ${error.message}`).pipe(Effect.andThen(Effect.sync(() => exit(2)))),
  ),
)

if (import.meta.main) {
  void Effect.runPromise(main)
}
