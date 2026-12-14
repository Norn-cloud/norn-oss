#!/usr/bin/env bun
/** Acquire checksum-pinned interoperability test schemas outside the source tree. */
import { homedir } from "node:os"
import { basename, join, relative, resolve } from "node:path"
import { inflateRawSync } from "node:zlib"
import {
  type AppError,
  type EnvMap,
  Effect,
  Result,
  ScriptError,
  currentEnv,
  currentProcess,
  ensureDir,
  mkdirSync,
  mkdtempSync,
  readFileBytes,
  readFileText,
  renameSync,
  repoRootFromScript,
  request,
  rmSync,
  runMain,
  sha256Bytes,
  writeFileBytes,
  writeFileSync,
} from "../ci/lib/runtime.ts"

export const ROOT = repoRootFromScript(import.meta.dir, 2)

export interface InteropPin {
  readonly url: string
  readonly sha256: string
  readonly extractTo?: string
  readonly members?: Readonly<Record<string, string>>
}

interface LockFile {
  readonly interop: Readonly<Record<string, InteropPin>>
}

export type FetchPinFn = (url: string, accept: string) => Effect.Effect<Uint8Array, AppError>

export interface AcquireOptions {
  readonly root?: string
  readonly env?: EnvMap
  readonly fetchFn?: FetchPinFn
}

function isSameOrInside(parent: string, child: string): boolean {
  const rel = relative(parent, child)
  return rel === "" || (!rel.startsWith("..") && !rel.startsWith("/"))
}

function expandHome(raw: string): string {
  if (raw === "~") return homedir()
  if (raw.startsWith("~/")) return join(homedir(), raw.slice(2))
  return raw
}

function parseDataUrl(url: string): Effect.Effect<Uint8Array, ScriptError> {
  const comma = url.indexOf(",")
  if (comma === -1) {
    return Effect.fail(new ScriptError({ message: `malformed data URL: ${url}` }))
  }
  const meta = url.slice(5, comma)
  const payload = url.slice(comma + 1)
  if (meta.endsWith(";base64")) {
    return Effect.succeed(new Uint8Array(Buffer.from(payload, "base64")))
  }
  return Effect.try({
    try: () => new Uint8Array(Buffer.from(decodeURIComponent(payload), "utf8")),
    catch: cause => new ScriptError({ message: `invalid data URL encoding: ${String(cause)}` }),
  })
}

export function fetchBytes(
  url: string,
  accept: string,
  attempts = 5,
): Effect.Effect<Uint8Array, AppError> {
  if (url.startsWith("data:")) {
    return parseDataUrl(url)
  }
  const headers = {
    "User-Agent": "Norn-runtime-test-inputs/1.0",
    Accept: accept,
  }
  const attemptFetch = (attempt: number): Effect.Effect<Uint8Array, AppError> =>
    Effect.gen(function* () {
      const outcome = yield* Effect.result(
        Effect.gen(function* () {
          const response = yield* request(url, {
            headers,
            signal: AbortSignal.timeout(60_000),
          }).pipe(Effect.mapError(cause => new ScriptError({ message: `${url}: ${String(cause)}` })))
          if (!response.ok) {
            return yield* Effect.fail(
              new ScriptError({ message: `${url}: HTTP ${response.status} ${response.statusText}` }),
            )
          }
          const buf = yield* Effect.tryPromise({
            try: () => response.arrayBuffer(),
            catch: cause => new ScriptError({ message: `${url}: ${String(cause)}` }),
          })
          return new Uint8Array(buf)
        }),
      )
      if (Result.isSuccess(outcome)) {
        return outcome.success
      }
      if (attempt >= attempts - 1) {
        return yield* Effect.fail(outcome.failure)
      }
      yield* Effect.sleep(`${2 ** (attempt + 1)} seconds`)
      return yield* attemptFetch(attempt + 1)
    })
  return attemptFetch(0)
}

export function cacheDir(opts?: { readonly root?: string; readonly env?: EnvMap }): Effect.Effect<string | undefined, ScriptError> {
  return Effect.suspend(() => {
    const env = opts?.env ?? currentEnv()
    const raw = env.NORN_INTEROP_CACHE ?? ""
    if (!raw) return Effect.succeed(undefined)
    const root = resolve(opts?.root ?? ROOT)
    const path = resolve(expandHome(raw))
    if (isSameOrInside(root, path)) {
      return Effect.fail(new ScriptError({ message: "NORN_INTEROP_CACHE must remain outside the source tree" }))
    }
    return Effect.succeed(path)
  })
}

export function cached(
  name: string,
  digest: string,
  opts?: { readonly root?: string; readonly env?: EnvMap },
): Effect.Effect<Uint8Array | undefined, ScriptError> {
  return Effect.gen(function* () {
    const directory = yield* cacheDir(opts)
    if (directory === undefined) return undefined
    const readRes = yield* Effect.result(readFileBytes(join(directory, name)))
    if (Result.isFailure(readRes)) return undefined
    return sha256Bytes(readRes.success) === digest ? readRes.success : undefined
  })
}

export function store(
  name: string,
  raw: Uint8Array,
  opts?: { readonly root?: string; readonly env?: EnvMap },
): Effect.Effect<void, ScriptError> {
  return Effect.gen(function* () {
    const directory = yield* cacheDir(opts)
    if (directory === undefined) return
    yield* Effect.result(
      Effect.try({
        try: () => {
          mkdirSync(directory, { recursive: true })
          const temporary = mkdtempSync(join(directory, ".norn-interop-"))
          const pending = join(temporary, "schema")
          writeFileSync(pending, raw)
          renameSync(pending, join(directory, name))
          rmSync(temporary, { recursive: true, force: true })
        },
        catch: () => "best-effort-cache",
      }),
    )
  })
}

function readZipMembers(raw: Uint8Array): Effect.Effect<Map<string, Uint8Array>, ScriptError> {
  return Effect.try({
    try: () => {
      const view = new DataView(raw.buffer, raw.byteOffset, raw.byteLength)
      // Locate End of Central Directory (0x06054b50) scanning backwards from the end.
      const minEocd = Math.max(0, raw.byteLength - 22 - 65535)
      let eocdOffset = -1
      for (let pos = raw.byteLength - 22; pos >= minEocd; pos--) {
        if (view.getUint32(pos, true) === 0x06054b50) {
          eocdOffset = pos
          break
        }
      }
      if (eocdOffset === -1) {
        return new Map<string, Uint8Array>()
      }
      const totalEntries = view.getUint16(eocdOffset + 10, true)
      const cdOffset = view.getUint32(eocdOffset + 16, true)
      const entries = new Map<string, Uint8Array>()
      const decoder = new TextDecoder("utf-8")
      let cursor = cdOffset
      for (let i = 0; i < totalEntries; i++) {
        if (cursor + 46 > raw.byteLength || view.getUint32(cursor, true) !== 0x02014b50) {
          break
        }
        const method = view.getUint16(cursor + 10, true)
        const compressedSize = view.getUint32(cursor + 20, true)
        const nameLen = view.getUint16(cursor + 28, true)
        const extraLen = view.getUint16(cursor + 30, true)
        const commentLen = view.getUint16(cursor + 32, true)
        const localHeaderOffset = view.getUint32(cursor + 42, true)
        const name = decoder.decode(raw.subarray(cursor + 46, cursor + 46 + nameLen))
        cursor += 46 + nameLen + extraLen + commentLen

        if (localHeaderOffset + 30 > raw.byteLength || view.getUint32(localHeaderOffset, true) !== 0x04034b50) {
          continue
        }
        const localNameLen = view.getUint16(localHeaderOffset + 26, true)
        const localExtraLen = view.getUint16(localHeaderOffset + 28, true)
        const dataStart = localHeaderOffset + 30 + localNameLen + localExtraLen
        const compressed = raw.subarray(dataStart, dataStart + compressedSize)
        if (method === 0) {
          entries.set(name, new Uint8Array(compressed))
        } else if (method === 8) {
          entries.set(name, new Uint8Array(inflateRawSync(compressed)))
        }
      }
      return entries
    },
    catch: cause => new ScriptError({ message: `failed to read zip archive: ${String(cause)}` }),
  })
}

/** An archive pin lists the members tests read, each with its own digest; only those members are written, under plain names. */
export function extract(
  raw: Uint8Array,
  pin: InteropPin,
  directory: string,
): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    yield* ensureDir(directory)
    const members = pin.members ?? {}
    const entries = yield* readZipMembers(raw)
    for (const [member, digest] of Object.entries(members)) {
      if (basename(member) !== member || member.includes("/") || member.includes("\\") || member === "." || member === "..") {
        return yield* Effect.fail(new ScriptError({ message: `archive member must be a plain name: ${member}` }))
      }
      const data = entries.get(member)
      if (data === undefined) {
        return yield* Effect.fail(new ScriptError({ message: `archive member missing: ${member}` }))
      }
      if (sha256Bytes(data) !== digest) {
        return yield* Effect.fail(new ScriptError({ message: `pinned archive member digest mismatch: ${member}` }))
      }
      yield* writeFileBytes(join(directory, member), data)
    }
  })
}

export function loadPin(
  name: string,
  pin: InteropPin,
  opts?: AcquireOptions,
): Effect.Effect<readonly [string, InteropPin, Uint8Array], AppError> {
  return Effect.gen(function* () {
    let raw = yield* cached(name, pin.sha256, opts)
    if (raw === undefined) {
      const accept = name.endsWith(".ttl")
        ? "text/turtle"
        : "application/json, application/rdf+xml;q=0.9, */*;q=0.1"
      const fetcher = opts?.fetchFn ?? fetchBytes
      raw = yield* fetcher(pin.url, accept)
      if (sha256Bytes(raw) !== pin.sha256) {
        return yield* Effect.fail(new ScriptError({ message: `pinned interop digest mismatch: ${name}` }))
      }
      yield* store(name, raw, opts)
    }
    return [name, pin, raw] as const
  })
}

function parseLockFile(text: string): Effect.Effect<LockFile, ScriptError> {
  return Effect.try({
    try: () => JSON.parse(text) as LockFile,
    catch: cause => new ScriptError({ message: `invalid lockfile JSON: ${String(cause)}` }),
  })
}

export function acquireInterop(
  output: string,
  opts?: AcquireOptions,
): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const root = resolve(opts?.root ?? ROOT)
    const lockPath = join(root, "scripts/importers/erpnext-runtime.lock.json")
    const lockText = yield* readFileText(lockPath)
    const lock = yield* parseLockFile(lockText)
    const items = Object.entries(lock.interop)
    // Bound simultaneous requests across the independent schema hosts.
    // Publish and extract in lockfile order, propagating each worker error.
    const loaded = yield* Effect.all(
      items.map(([name, pin]) => loadPin(name, pin, opts)),
      { concurrency: 4 },
    )
    for (const [name, pin, raw] of loaded) {
      yield* writeFileBytes(join(output, name), raw)
      if (pin.members !== undefined && pin.extractTo !== undefined) {
        yield* extract(raw, pin, join(output, pin.extractTo))
      }
    }
  })
}

function parseCli(argv: readonly string[]): Effect.Effect<{ readonly output: string }, ScriptError> {
  return Effect.suspend(() => {
    let output: string | undefined
    let interopOnly = false
    for (let i = 0; i < argv.length; i++) {
      const arg = argv[i]
      if (arg === "--output") {
        output = argv[++i]
      } else if (arg?.startsWith("--output=")) {
        output = arg.slice("--output=".length)
      } else if (arg === "--interop-only") {
        interopOnly = true
      } else if (arg === "-h" || arg === "--help") {
        return Effect.fail(
          new ScriptError({
            message: "usage: erpnext-runtime.ts --output DIR --interop-only",
            exitCode: 0,
          }),
        )
      } else {
        return Effect.fail(new ScriptError({ message: `unexpected argument: ${arg}`, exitCode: 2 }))
      }
    }
    if (!output) {
      return Effect.fail(new ScriptError({ message: "the following arguments are required: --output", exitCode: 2 }))
    }
    if (!interopOnly) {
      return Effect.fail(new ScriptError({ message: "the following arguments are required: --interop-only", exitCode: 2 }))
    }
    return Effect.succeed({ output })
  })
}

const main = Effect.gen(function* () {
  const { output: rawOutput } = yield* parseCli(currentProcess().argv.slice(2))
  const output = resolve(rawOutput)
  if (isSameOrInside(ROOT, output)) {
    return yield* Effect.fail(
      new ScriptError({ message: "upstream test inputs must remain outside the source tree" }),
    )
  }
  yield* ensureDir(output)
  yield* acquireInterop(output)
})

if (import.meta.main) {
  await Effect.runPromise(runMain(main))
}
