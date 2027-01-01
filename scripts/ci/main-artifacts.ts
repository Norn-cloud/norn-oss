import { createHash, timingSafeEqual } from "node:crypto"
import { dirname, join, resolve } from "node:path"
import { inflateRawSync } from "node:zlib"
import {
  type AppError,
  type EnvMap,
  Effect,
  Option,
  Result,
  ScriptError,
  chmodSync,
  copyFileSync,
  currentEnv,
  currentProcess,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  runMain,
  writeFileSync,
  writeLine,
  writeStderr,
} from "./lib/runtime.ts"
import { MAX_CONTROLS_ENTRIES, MAX_CONTROLS_UNCOMPRESSED_BYTES, commitControls } from "./runtime-controls.ts"

export const MAX_COMPRESSED_BYTES = 16 * 1024 * 1024
export const MAX_VERDICT_UNCOMPRESSED_BYTES = 16 * 1024 * 1024
export const MAX_GATE_UNCOMPRESSED_BYTES = 32 * 1024 * 1024
export const MAX_LEAN_UNCOMPRESSED_BYTES = 4 * 1024 * 1024
export const MAX_VERDICT_ENTRIES = 256
export const MAX_GATE_ENTRIES = 2
export const MAX_LEAN_ENTRIES = 2
export const MAX_QUALIFYING_RUNS = 5
export const MAX_SCANNED_MAIN_RUNS = 20
export const MAX_CHECK_CACHES_ATTEMPTS = 3
export const DEFAULT_REQUEST_TIMEOUT_MS = 30_000
export const DEFAULT_RETRY_DELAY_MS = 1_000
export const DEFAULT_API_BASE = "https://api.github.com"
export const GATE_KEY_VERSION = "norn-gate-key/v1"
export const LEAN_KEY_VERSION = "norn-lean-key/v1"
export const LEAN_KEY_FILES: readonly string[] = [
  "crates/norn-checker/src/proof_policy.json",
  "verification/assurance/Adaptive.lean",
  "verification/assurance/Assurance.lean",
  "verification/assurance/Audit.lean",
  "verification/assurance/Composition.lean",
  "verification/assurance/Counterexamples.lean",
  "verification/assurance/Domains.lean",
  "verification/assurance/Interfaces.lean",
  "verification/assurance/ProofUses.lean",
  "verification/assurance/Rules.lean",
  "verification/assurance/Semantics.lean",
  "verification/assurance/Specification.lean",
  "verification/assurance/Trace.lean",
  "verification/assurance/audit.py",
  "verification/assurance/check.sh",
  "verification/assurance/libraries.py",
  "verification/assurance/modules.py",
  "verification/assurance/snapshot.py",
  "verification/assurance/upstream.py",
  "verification/kernel-l1/lean-toolchain",
]

const REPO_PATTERN = /^[\w.-]+\/[\w.-]+$/
const SHA40_PATTERN = /^[0-9a-f]{40}$/
const SHA64_PATTERN = /^[0-9a-f]{64}$/
const DIGEST_PATTERN = /^sha256:([0-9a-f]{64})$/
const VERDICT_FILENAME_PATTERN = /^([0-9a-f]{64})\.json$/
const POSITIVE_INT_PATTERN = /^[1-9]\d*$/
const REDIRECT_STATUSES = new Set([301, 302, 303, 307, 308])
const MAX_ARTIFACT_PAGES = 5

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256)
  for (let i = 0; i < 256; i += 1) {
    let c = i
    for (let j = 0; j < 8; j += 1) {
      c = (c & 1) !== 0 ? (0xedb88320 ^ (c >>> 1)) >>> 0 : c >>> 1
    }
    table[i] = c >>> 0
  }
  return table
})()

export type VerdictKind = "verus" | "spock" | "controls"
export type ArtifactKind = VerdictKind | "gate" | "lean" | "runtime-controls"
export type FetchFn = (input: string, init?: RequestInit) => Promise<Response>

export interface ZipEntry {
  readonly name: string
  readonly data: Uint8Array
}

export interface ZipLimits {
  readonly maxEntries: number
  readonly maxUncompressedBytes: number
}

export interface RunQualificationContext {
  readonly repo: string
  readonly workflowId: number
  readonly isMainPush: boolean
  readonly headSha: string
}

export interface FetchOptions {
  readonly kind: ArtifactKind
  readonly repo: string
  readonly event: string
  readonly ref: string
  readonly headSha: string
  readonly baseSha: string
  readonly dest: string
  readonly headRepo?: string
  readonly gateKey?: string
  readonly leanKey?: string
  readonly controlInputs?: string
  readonly output?: string
  readonly summary?: string
  readonly token?: string
  readonly apiBase?: string
  readonly requestTimeoutMs?: number
  readonly fetchFn?: FetchFn
  readonly log?: (line: string) => void
}

export interface FetchResult {
  readonly hit: boolean
  readonly reason: string
  readonly runId?: number
  readonly headSha?: string
  readonly attempt?: number
  readonly artifactId?: number
  readonly fileCount?: number
}

export interface CheckCachesOptions {
  readonly repo: string
  readonly event: string
  readonly ref: string
  readonly prNumber?: string
  readonly headRef?: string
  readonly headRepo?: string
  readonly token?: string
  readonly apiBase?: string
  readonly requestTimeoutMs?: number
  readonly retryDelayMs?: number
  readonly fetchFn?: FetchFn
  readonly log?: (line: string) => void
}

export interface CheckCachesResult {
  readonly ok: boolean
  readonly checkedRefs: readonly string[]
  readonly reason: string
}

function failScript(message: string, exitCode = 1): Effect.Effect<never, ScriptError> {
  return Effect.fail(new ScriptError({ message, exitCode }))
}

function formatCause(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause)
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function sha256Buffer(data: Uint8Array): Buffer {
  return createHash("sha256").update(data).digest()
}

function sha256Hex(data: Uint8Array): string {
  return sha256Buffer(data).toString("hex")
}

function hexEqualConstantTime(actualHex: string, expectedHex: string): boolean {
  if (!SHA64_PATTERN.test(actualHex) || !SHA64_PATTERN.test(expectedHex)) {
    return false
  }
  return timingSafeEqual(Buffer.from(actualHex, "hex"), Buffer.from(expectedHex, "hex"))
}

export function crc32(data: Uint8Array): number {
  let crc = 0xffffffff
  for (let i = 0; i < data.length; i += 1) {
    crc = (CRC32_TABLE[(crc ^ data[i]!) & 0xff]! ^ (crc >>> 8)) >>> 0
  }
  return (crc ^ 0xffffffff) >>> 0
}

function readU64Safe(view: DataView, offset: number): Effect.Effect<number, ScriptError> {
  const value = view.getBigUint64(offset, true)
  if (value > BigInt(Number.MAX_SAFE_INTEGER)) {
    return failScript("ZIP64 integer exceeds safe range")
  }
  return Effect.succeed(Number(value))
}

function parseZip64Extra(
  extra: Uint8Array,
  needUncompressed: boolean,
  needCompressed: boolean,
  needOffset: boolean,
): Effect.Effect<{ readonly uncompressed?: number; readonly compressed?: number; readonly offset?: number }, ScriptError> {
  return Effect.gen(function* () {
    const view = new DataView(extra.buffer, extra.byteOffset, extra.byteLength)
    let pos = 0
    while (pos + 4 <= extra.length) {
      const headerId = view.getUint16(pos, true)
      const size = view.getUint16(pos + 2, true)
      pos += 4
      if (pos + size > extra.length) {
        return yield* failScript("Malformed ZIP extra field")
      }
      if (headerId === 0x0001) {
        let inner = pos
        const end = pos + size
        let uncompressed: number | undefined
        let compressed: number | undefined
        let offset: number | undefined
        if (needUncompressed) {
          if (inner + 8 > end) return yield* failScript("Truncated ZIP64 uncompressed size")
          uncompressed = yield* readU64Safe(view, inner)
          inner += 8
        }
        if (needCompressed) {
          if (inner + 8 > end) return yield* failScript("Truncated ZIP64 compressed size")
          compressed = yield* readU64Safe(view, inner)
          inner += 8
        }
        if (needOffset) {
          if (inner + 8 > end) return yield* failScript("Truncated ZIP64 local header offset")
          offset = yield* readU64Safe(view, inner)
        }
        return { uncompressed, compressed, offset }
      }
      pos += size
    }
    return yield* failScript("Missing ZIP64 extra field")
  })
}

function decodeUtf8Strict(bytes: Uint8Array): Effect.Effect<string, ScriptError> {
  return Effect.try({
    try: () => new TextDecoder("utf-8", { fatal: true }).decode(bytes),
    catch: cause => new ScriptError({ message: `Invalid UTF-8: ${formatCause(cause)}`, exitCode: 1 }),
  })
}

function parseJsonUnknown(text: string): Effect.Effect<unknown, ScriptError> {
  return Effect.try({
    try: () => JSON.parse(text) as unknown,
    catch: cause => new ScriptError({ message: `Invalid JSON: ${formatCause(cause)}`, exitCode: 1 }),
  })
}

export function parseZipStrict(
  bytes: Uint8Array,
  limits: ZipLimits,
): Effect.Effect<readonly ZipEntry[], ScriptError> {
  return Effect.gen(function* () {
    if (bytes.length < 22) {
      return yield* failScript("Archive is smaller than ZIP end-of-central-directory record")
    }
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
    const minEocdPos = Math.max(0, bytes.length - 65557)
    let eocdPos = -1
    for (let pos = bytes.length - 22; pos >= minEocdPos; pos -= 1) {
      if (view.getUint32(pos, true) === 0x06054b50) {
        const commentLen = view.getUint16(pos + 20, true)
        if (pos + 22 + commentLen === bytes.length) {
          eocdPos = pos
          break
        }
      }
    }
    if (eocdPos < 0) {
      return yield* failScript("Missing ZIP end-of-central-directory record")
    }

    let diskNumber = view.getUint16(eocdPos + 4, true)
    let cdStartDisk = view.getUint16(eocdPos + 6, true)
    let entriesOnDisk = view.getUint16(eocdPos + 8, true)
    let totalEntries = view.getUint16(eocdPos + 10, true)
    let cdSize = view.getUint32(eocdPos + 12, true)
    let cdOffset = view.getUint32(eocdPos + 16, true)

    const needsZip64 =
      diskNumber === 0xffff ||
      cdStartDisk === 0xffff ||
      entriesOnDisk === 0xffff ||
      totalEntries === 0xffff ||
      cdSize === 0xffffffff ||
      cdOffset === 0xffffffff

    if (needsZip64) {
      const locatorPos = eocdPos - 20
      if (locatorPos < 0 || view.getUint32(locatorPos, true) !== 0x07064b50) {
        return yield* failScript("Missing ZIP64 end-of-central-directory locator")
      }
      const zip64Disk = view.getUint32(locatorPos + 4, true)
      const totalDisks = view.getUint32(locatorPos + 16, true)
      if (zip64Disk !== 0 || totalDisks !== 1) {
        return yield* failScript("Multi-disk ZIP64 archives are not supported")
      }
      const zip64Pos = yield* readU64Safe(view, locatorPos + 8)
      if (zip64Pos + 56 > locatorPos || view.getUint32(zip64Pos, true) !== 0x06064b50) {
        return yield* failScript("Invalid ZIP64 end-of-central-directory record")
      }
      diskNumber = view.getUint32(zip64Pos + 16, true)
      cdStartDisk = view.getUint32(zip64Pos + 20, true)
      entriesOnDisk = yield* readU64Safe(view, zip64Pos + 24)
      totalEntries = yield* readU64Safe(view, zip64Pos + 32)
      cdSize = yield* readU64Safe(view, zip64Pos + 40)
      cdOffset = yield* readU64Safe(view, zip64Pos + 48)
    }

    if (diskNumber !== 0 || cdStartDisk !== 0 || entriesOnDisk !== totalEntries) {
      return yield* failScript("Multi-disk ZIP archives are not supported")
    }
    if (totalEntries > limits.maxEntries) {
      return yield* failScript(`Archive entry count ${totalEntries} exceeds limit ${limits.maxEntries}`)
    }
    const cdEnd = cdOffset + cdSize
    if (cdOffset < 0 || cdSize < 0 || cdEnd > eocdPos) {
      return yield* failScript("Central directory bounds exceed archive size")
    }

    const seenNames = new Set<string>()
    const entries: ZipEntry[] = []
    let totalUncompressed = 0
    let cursor = cdOffset

    for (let i = 0; i < totalEntries; i += 1) {
      if (cursor + 46 > cdEnd || view.getUint32(cursor, true) !== 0x02014b50) {
        return yield* failScript("Invalid central directory header")
      }
      const versionMadeBy = view.getUint16(cursor + 4, true)
      const hostOs = versionMadeBy >>> 8
      const flags = view.getUint16(cursor + 8, true)
      if ((flags & 0x0001) !== 0 || (flags & 0x0040) !== 0) {
        return yield* failScript("Encrypted ZIP entries are not supported")
      }
      const method = view.getUint16(cursor + 10, true)
      if (method !== 0 && method !== 8) {
        return yield* failScript(`Unsupported ZIP compression method ${method}`)
      }
      const expectedCrc = view.getUint32(cursor + 16, true)
      let compressedSize = view.getUint32(cursor + 20, true)
      let uncompressedSize = view.getUint32(cursor + 24, true)
      const nameLen = view.getUint16(cursor + 28, true)
      const extraLen = view.getUint16(cursor + 30, true)
      const commentLen = view.getUint16(cursor + 32, true)
      const externalAttrs = view.getUint32(cursor + 38, true)
      let localHeaderOffset = view.getUint32(cursor + 42, true)

      const nameStart = cursor + 46
      const extraStart = nameStart + nameLen
      const commentStart = extraStart + extraLen
      const nextCursor = commentStart + commentLen
      if (nextCursor > cdEnd) {
        return yield* failScript("Truncated central directory entry")
      }

      const nameBytes = bytes.subarray(nameStart, extraStart)
      const name = yield* decodeUtf8Strict(nameBytes)
      if (
        name.length === 0 ||
        name === "." ||
        name === ".." ||
        name.includes("\0") ||
        name.includes("/") ||
        name.includes("\\")
      ) {
        return yield* failScript(`Disallowed ZIP entry name: ${JSON.stringify(name)}`)
      }
      if (seenNames.has(name)) {
        return yield* failScript(`Duplicate ZIP entry name: ${name}`)
      }
      seenNames.add(name)

      const unixType = (externalAttrs >>> 16) & 0o170000
      if (unixType === 0o120000) {
        return yield* failScript(`Symbolic link entry rejected: ${name}`)
      }
      if (unixType !== 0 && unixType !== 0o100000) {
        return yield* failScript(`Non-regular entry rejected: ${name}`)
      }
      if (hostOs === 0 && (externalAttrs & 0x10) !== 0) {
        return yield* failScript(`Directory entry rejected: ${name}`)
      }

      if (
        uncompressedSize === 0xffffffff ||
        compressedSize === 0xffffffff ||
        localHeaderOffset === 0xffffffff
      ) {
        const z64 = yield* parseZip64Extra(
          bytes.subarray(extraStart, commentStart),
          uncompressedSize === 0xffffffff,
          compressedSize === 0xffffffff,
          localHeaderOffset === 0xffffffff,
        )
        if (z64.uncompressed !== undefined) uncompressedSize = z64.uncompressed
        if (z64.compressed !== undefined) compressedSize = z64.compressed
        if (z64.offset !== undefined) localHeaderOffset = z64.offset
      }

      if (totalUncompressed + uncompressedSize > limits.maxUncompressedBytes) {
        return yield* failScript("Archive uncompressed size exceeds limit")
      }

      if (localHeaderOffset < 0 || localHeaderOffset + 30 > cdOffset) {
        return yield* failScript("Local file header offset out of range")
      }
      if (view.getUint32(localHeaderOffset, true) !== 0x04034b50) {
        return yield* failScript("Invalid local file header signature")
      }
      const lfhFlags = view.getUint16(localHeaderOffset + 6, true)
      if ((lfhFlags & 0x0001) !== 0 || (lfhFlags & 0x0040) !== 0) {
        return yield* failScript("Encrypted local ZIP entry rejected")
      }
      const lfhMethod = view.getUint16(localHeaderOffset + 8, true)
      if (lfhMethod !== method) {
        return yield* failScript("Compression method mismatch between local and central headers")
      }
      const lfhNameLen = view.getUint16(localHeaderOffset + 26, true)
      const lfhExtraLen = view.getUint16(localHeaderOffset + 28, true)
      const lfhNameStart = localHeaderOffset + 30
      const lfhNameEnd = lfhNameStart + lfhNameLen
      if (lfhNameEnd > cdOffset || lfhNameLen !== nameLen) {
        return yield* failScript("Filename length mismatch between local and central headers")
      }
      for (let k = 0; k < nameLen; k += 1) {
        if (bytes[lfhNameStart + k] !== nameBytes[k]) {
          return yield* failScript("Filename mismatch between local and central headers")
        }
      }
      const dataStart = lfhNameEnd + lfhExtraLen
      const dataEnd = dataStart + compressedSize
      if (dataEnd > cdOffset) {
        return yield* failScript("Compressed entry bounds exceed central directory offset")
      }

      let content: Uint8Array
      if (method === 0) {
        if (compressedSize !== uncompressedSize) {
          return yield* failScript("Stored entry compressed and uncompressed sizes differ")
        }
        content = bytes.slice(dataStart, dataEnd)
      } else {
        const remaining = limits.maxUncompressedBytes - totalUncompressed
        const inflated = yield* Effect.try({
          try: () => inflateRawSync(bytes.subarray(dataStart, dataEnd), { maxOutputLength: remaining }),
          catch: cause => new ScriptError({ message: `Deflate decode failed: ${formatCause(cause)}`, exitCode: 1 }),
        })
        content = new Uint8Array(inflated.buffer, inflated.byteOffset, inflated.byteLength)
        if (content.length !== uncompressedSize) {
          return yield* failScript("Inflated entry length does not match central directory size")
        }
      }

      if (crc32(content) !== expectedCrc) {
        return yield* failScript(`CRC mismatch for entry ${name}`)
      }

      totalUncompressed += content.length
      if (totalUncompressed > limits.maxUncompressedBytes) {
        return yield* failScript("Archive uncompressed size exceeds limit")
      }

      entries.push({ name, data: content })
      cursor = nextCursor
    }

    if (cursor !== cdEnd) {
      return yield* failScript("Unexpected trailing bytes in central directory")
    }

    return entries
  })
}

function collectGateFiles(
  root: string,
  dirRel: string,
  out: string[],
): Effect.Effect<void, ScriptError> {
  return Effect.gen(function* () {
    const fullDir = join(root, dirRel)
    if (!existsSync(fullDir)) {
      return
    }
    const dirStat = yield* Effect.try({
      try: () => lstatSync(fullDir),
      catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
    })
    if (dirStat.isSymbolicLink() || !dirStat.isDirectory()) {
      return yield* failScript(`Expected regular directory at ${dirRel}`)
    }
    const items = yield* Effect.try({
      try: () =>
        readdirSync(fullDir, { withFileTypes: true }).sort((a, b) =>
          a.name < b.name ? -1 : a.name > b.name ? 1 : 0,
        ),
      catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
    })
    for (const item of items) {
      const childRel = `${dirRel}/${item.name}`
      if (childRel === "crates/norn-skeleton-guard/target") {
        continue
      }
      const childFull = join(root, childRel)
      const st = yield* Effect.try({
        try: () => lstatSync(childFull),
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      })
      if (st.isSymbolicLink()) {
        return yield* failScript(`Symbolic link not allowed in gate-key input: ${childRel}`)
      }
      if (st.isDirectory()) {
        yield* collectGateFiles(root, childRel, out)
      } else if (st.isFile()) {
        out.push(childRel)
      }
    }
  })
}

export function computeGateKey(options: {
  readonly root: string
  readonly os: string
  readonly arch: string
  readonly toolchain: string
}): Effect.Effect<string, ScriptError> {
  return Effect.gen(function* () {
    const root = resolve(options.root)
    for (const [label, value] of [
      ["os", options.os],
      ["arch", options.arch],
      ["toolchain", options.toolchain],
    ] as const) {
      if (!value || /[\s\0/]/.test(value)) {
        return yield* failScript(`Invalid ${label} value for gate-key`)
      }
    }

    const guardDir = join(root, "crates/norn-skeleton-guard")
    if (!existsSync(guardDir)) {
      return yield* failScript(`Missing crates/norn-skeleton-guard under ${root}`)
    }

    const files: string[] = []
    yield* collectGateFiles(root, "crates/norn-skeleton-guard", files)
    yield* collectGateFiles(root, ".cargo", files)
    files.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))

    const hash = createHash("sha256")
    hash.update(`${GATE_KEY_VERSION}\0`)
    hash.update(options.os)
    hash.update("\0")
    hash.update(options.arch)
    hash.update("\0")
    hash.update(options.toolchain)
    hash.update("\0")

    for (const relPath of files) {
      const content = yield* Effect.try({
        try: () => readFileSync(join(root, relPath)),
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      })
      hash.update("F\0")
      hash.update(relPath)
      hash.update("\0")
      hash.update(String(content.length))
      hash.update("\0")
      hash.update(content)
      hash.update("\0")
    }

    return `${options.os}-${options.arch}-${options.toolchain}-${hash.digest("hex")}`
  })
}

export function stageGate(options: {
  readonly bin: string
  readonly key: string
  readonly outDir: string
}): Effect.Effect<{ readonly key: string; readonly sha256: string }, ScriptError> {
  return Effect.gen(function* () {
    const binPath = resolve(options.bin)
    const st = yield* Effect.try({
      try: () => lstatSync(binPath),
      catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
    })
    if (st.isSymbolicLink() || !st.isFile()) {
      return yield* failScript(`Gate binary is not a regular file: ${options.bin}`)
    }
    if (!options.key || /[\s\0/]/.test(options.key)) {
      return yield* failScript("Invalid gate key")
    }
    const bytes = yield* Effect.try({
      try: () => readFileSync(binPath),
      catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
    })
    const digest = sha256Hex(bytes)
    const outDir = resolve(options.outDir)
    yield* Effect.try({
      try: () => {
        rmSync(outDir, { recursive: true, force: true })
        mkdirSync(outDir, { recursive: true })
        const destBin = join(outDir, "norn-gate")
        copyFileSync(binPath, destBin)
        chmodSync(destBin, 0o755)
        writeFileSync(
          join(outDir, "manifest.json"),
          `${JSON.stringify({ schema: 1, key: options.key, sha256: digest })}\n`,
          "utf8",
        )
      },
      catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
    })
    return { key: options.key, sha256: digest }
  })
}

export function computeLeanKey(options: {
  readonly root: string
  readonly version: string
  readonly digest: string
}): Effect.Effect<string, ScriptError> {
  return Effect.gen(function* () {
    const root = resolve(options.root)
    if (!options.version || /[\s\0/]/.test(options.version)) {
      return yield* failScript("Invalid version value for lean-key")
    }
    if (!SHA64_PATTERN.test(options.digest)) {
      return yield* failScript("Invalid digest value for lean-key")
    }

    const hash = createHash("sha256")
    hash.update(`${LEAN_KEY_VERSION}\0`)
    hash.update(options.version)
    hash.update("\0")
    hash.update(options.digest)
    hash.update("\0")

    for (const relPath of LEAN_KEY_FILES) {
      const fullPath = join(root, relPath)
      if (!existsSync(fullPath)) {
        return yield* failScript(`Missing lean-key input: ${relPath}`)
      }
      const st = yield* Effect.try({
        try: () => lstatSync(fullPath),
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      })
      if (st.isSymbolicLink() || !st.isFile()) {
        return yield* failScript(`Lean input is not a regular file: ${relPath}`)
      }
      const content = yield* Effect.try({
        try: () => readFileSync(fullPath),
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      })
      hash.update("F\0")
      hash.update(relPath)
      hash.update("\0")
      hash.update(String(content.length))
      hash.update("\0")
      hash.update(content)
      hash.update("\0")
    }

    return `${options.version}-${hash.digest("hex")}`
  })
}

function validateLeanReport(rawBytes: Uint8Array): Effect.Effect<void, ScriptError> {
  return Effect.gen(function* () {
    const text = yield* decodeUtf8Strict(rawBytes)
    const parsed = yield* parseJsonUnknown(text)
    if (!isPlainObject(parsed)) {
      return yield* failScript("Lean report is not a JSON object")
    }
    if (parsed.status !== "passed") {
      return yield* failScript("Lean report did not pass")
    }
    if (!isNonEmptyString(parsed.lean)) {
      return yield* failScript("Lean report is missing toolchain version")
    }
    if (!isPlainObject(parsed.input_sha256) || !isPlainObject(parsed.source_sha256)) {
      return yield* failScript("Lean report is missing input digests")
    }
  })
}

export function stageLean(options: {
  readonly report: string
  readonly key: string
  readonly outDir: string
}): Effect.Effect<{ readonly key: string; readonly sha256: string }, ScriptError> {
  return Effect.gen(function* () {
    const reportPath = resolve(options.report)
    const st = yield* Effect.try({
      try: () => lstatSync(reportPath),
      catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
    })
    if (st.isSymbolicLink() || !st.isFile()) {
      return yield* failScript(`Lean report is not a regular file: ${options.report}`)
    }
    if (!options.key || /[\s\0/]/.test(options.key)) {
      return yield* failScript("Invalid lean key")
    }
    const bytes = yield* Effect.try({
      try: () => readFileSync(reportPath),
      catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
    })
    yield* validateLeanReport(bytes)
    const digest = sha256Hex(bytes)
    const outDir = resolve(options.outDir)
    yield* Effect.try({
      try: () => {
        rmSync(outDir, { recursive: true, force: true })
        mkdirSync(outDir, { recursive: true })
        writeFileSync(join(outDir, "lean.json"), bytes)
        writeFileSync(
          join(outDir, "manifest.json"),
          `${JSON.stringify({ schema: 1, key: options.key, sha256: digest })}\n`,
          "utf8",
        )
      },
      catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
    })
    return { key: options.key, sha256: digest }
  })
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.length > 0
}

function isStringArray(value: unknown): value is readonly string[] {
  return Array.isArray(value) && value.every(item => typeof item === "string")
}

function validateControlPayload(
  expectedKey: string,
  expectedId: string,
  payload: unknown,
): Effect.Effect<void, ScriptError> {
  if (!isPlainObject(payload)) {
    return failScript(`Controls verdict ${expectedKey} is missing a payload object`)
  }
  if (payload.kind === "control-module") {
    if (!isNonEmptyString(payload.module)) {
      return failScript(`Controls verdict ${expectedKey} has invalid module name`)
    }
    if (expectedId !== `verus-control:module:${payload.module}`) {
      return failScript(`Controls verdict ${expectedKey} id does not match module payload`)
    }
    if (typeof payload.module_sha256 !== "string" || !SHA64_PATTERN.test(payload.module_sha256)) {
      return failScript(`Controls verdict ${expectedKey} has invalid module_sha256`)
    }
    if (!isPlainObject(payload.controls)) {
      return failScript(`Controls verdict ${expectedKey} has invalid controls map`)
    }
    for (const [name, record] of Object.entries(payload.controls)) {
      if (!isNonEmptyString(name) || !isPlainObject(record)) {
        return failScript(`Controls verdict ${expectedKey} has invalid control record`)
      }
      if (
        !isNonEmptyString(record.law) ||
        record.module !== payload.module ||
        !isNonEmptyString(record.function) ||
        typeof record.mutant_sha256 !== "string" ||
        !SHA64_PATTERN.test(record.mutant_sha256) ||
        !isNonEmptyString(record.failure)
      ) {
        return failScript(`Controls verdict ${expectedKey} has invalid control record ${name}`)
      }
    }
    return Effect.void
  }
  if (payload.kind === "control-bridge") {
    if (payload.group !== "handoff" && payload.group !== "local_composition") {
      return failScript(`Controls verdict ${expectedKey} has invalid bridge group`)
    }
    if (!isNonEmptyString(payload.name)) {
      return failScript(`Controls verdict ${expectedKey} has invalid bridge name`)
    }
    if (expectedId !== `verus-control:${payload.group}:${payload.name}`) {
      return failScript(`Controls verdict ${expectedKey} id does not match bridge payload`)
    }
    const bridge = payload.bridge
    if (!isPlainObject(bridge)) {
      return failScript(`Controls verdict ${expectedKey} is missing bridge record`)
    }
    if (
      !isNonEmptyString(bridge.link) ||
      !isNonEmptyString(bridge.scope) ||
      !isNonEmptyString(bridge.implementation_correspondence) ||
      !isPlainObject(bridge.inputs_sha256) ||
      !isPlainObject(bridge.queries) ||
      !isPlainObject(bridge.rejected_mutants) ||
      !isStringArray(bridge.assumptions) ||
      !isStringArray(bridge.open_steps)
    ) {
      return failScript(`Controls verdict ${expectedKey} has malformed bridge record`)
    }
    for (const [relPath, digest] of Object.entries(bridge.inputs_sha256)) {
      if (!isNonEmptyString(relPath) || typeof digest !== "string" || !SHA64_PATTERN.test(digest)) {
        return failScript(`Controls verdict ${expectedKey} has invalid bridge input digest`)
      }
    }
    for (const [symbol, query] of Object.entries(bridge.queries)) {
      if (
        !isNonEmptyString(symbol) ||
        !isPlainObject(query) ||
        !isNonEmptyString(query.mode) ||
        typeof query.statement_sha256 !== "string" ||
        !SHA64_PATTERN.test(query.statement_sha256)
      ) {
        return failScript(`Controls verdict ${expectedKey} has invalid bridge query record`)
      }
    }
    for (const [mutantName, mutant] of Object.entries(bridge.rejected_mutants)) {
      if (
        !isNonEmptyString(mutantName) ||
        !isPlainObject(mutant) ||
        !isNonEmptyString(mutant.function) ||
        typeof mutant.mutant_sha256 !== "string" ||
        !SHA64_PATTERN.test(mutant.mutant_sha256)
      ) {
        return failScript(`Controls verdict ${expectedKey} has invalid bridge mutant record`)
      }
    }
    return Effect.void
  }
  return failScript(`Controls verdict ${expectedKey} has unsupported payload kind`)
}

function validateVerdictPayload(
  expectedKey: string,
  rawBytes: Uint8Array,
  kind: VerdictKind = "verus",
): Effect.Effect<void, ScriptError> {
  return Effect.gen(function* () {
    const text = yield* decodeUtf8Strict(rawBytes)
    const parsed = yield* parseJsonUnknown(text)
    if (!isPlainObject(parsed)) {
      return yield* failScript(`Verdict ${expectedKey} is not a JSON object`)
    }
    if (typeof parsed.schema !== "number" || !Number.isInteger(parsed.schema) || parsed.schema < 1) {
      return yield* failScript(`Verdict ${expectedKey} has invalid schema`)
    }
    if (typeof parsed.id !== "string" || parsed.id.length === 0) {
      return yield* failScript(`Verdict ${expectedKey} has invalid id`)
    }
    if (parsed.key !== expectedKey) {
      return yield* failScript(`Verdict ${expectedKey} key does not match filename`)
    }
    if (parsed.passed !== true) {
      return yield* failScript(`Verdict ${expectedKey} did not pass`)
    }
    if (kind === "controls") {
      yield* validateControlPayload(expectedKey, parsed.id, parsed.payload)
    } else if (parsed.payload !== undefined) {
      return yield* failScript(`Verdict ${expectedKey} has unexpected payload for ${kind}`)
    }
  })
}

export function pruneVerdicts(options: {
  readonly kind?: VerdictKind
  readonly report: string
  readonly proofDir: string
  readonly outDir: string
}): Effect.Effect<{ readonly keys: readonly string[] }, ScriptError> {
  return Effect.gen(function* () {
    const kind = options.kind ?? "verus"
    const rawReport = yield* Effect.try({
      try: () => readFileSync(resolve(options.report), "utf8"),
      catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
    })
    const parsed = yield* parseJsonUnknown(rawReport)
    if (!isPlainObject(parsed) || !Array.isArray(parsed.units) || parsed.units.length === 0) {
      return yield* failScript("Proof report contains no units")
    }
    const keySet = new Set<string>()
    for (const unit of parsed.units) {
      if (!isPlainObject(unit) || typeof unit.key !== "string" || !SHA64_PATTERN.test(unit.key)) {
        return yield* failScript("Proof report contains an invalid unit key")
      }
      if (typeof unit.id !== "string" || unit.id.length === 0) {
        return yield* failScript("Proof report contains an invalid unit id")
      }
      keySet.add(unit.key)
    }

    const keys = [...keySet].sort()
    const proofDir = resolve(options.proofDir)
    const validated: Array<{ readonly key: string; readonly bytes: Buffer }> = []

    for (const key of keys) {
      const srcPath = join(proofDir, `${key}.json`)
      if (!existsSync(srcPath)) {
        return yield* failScript(`Missing verdict file for unit key ${key}`)
      }
      const st = yield* Effect.try({
        try: () => lstatSync(srcPath),
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      })
      if (st.isSymbolicLink() || !st.isFile()) {
        return yield* failScript(`Verdict path is not a regular file: ${key}.json`)
      }
      const bytes = yield* Effect.try({
        try: () => readFileSync(srcPath),
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      })
      yield* validateVerdictPayload(key, bytes, kind)
      validated.push({ key, bytes })
    }

    const outDir = resolve(options.outDir)
    yield* Effect.try({
      try: () => {
        rmSync(outDir, { recursive: true, force: true })
        mkdirSync(outDir, { recursive: true })
        for (const item of validated) {
          writeFileSync(join(outDir, `${item.key}.json`), item.bytes)
        }
      },
      catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
    })
    return { keys }
  })
}

function githubHeaders(token: string): Record<string, string> {
  return {
    Authorization: `Bearer ${token}`,
    Accept: "application/vnd.github+json",
    "X-GitHub-Api-Version": "2022-11-28",
    "User-Agent": "norn-ci-main-artifacts",
  }
}

export function isAllowedDownloadUrl(downloadUrl: string, apiBase: string, repo: string): boolean {
  const normalizedBase = apiBase.replace(/\/+$/, "")
  const expectedPrefix = `${normalizedBase}/repos/${repo}/actions/artifacts/`
  if (!downloadUrl.startsWith(expectedPrefix)) {
    return false
  }
  const parsed = Effect.runSync(
    Effect.result(
      Effect.try({
        try: () => ({ target: new URL(downloadUrl), base: new URL(normalizedBase) }),
        catch: () => "invalid-url",
      }),
    ),
  )
  if (Result.isFailure(parsed)) {
    return false
  }
  const { target, base } = parsed.success
  if (target.protocol !== "https:" || target.origin !== base.origin) {
    return false
  }
  const expectedPathPrefix = `${base.pathname.replace(/\/+$/, "")}/repos/${repo}/actions/artifacts/`
  return target.pathname.startsWith(expectedPathPrefix)
}

function fetchWithTimeout(
  fetchFn: FetchFn,
  url: string,
  init: RequestInit,
  timeoutMs: number,
): Effect.Effect<Response, ScriptError> {
  return Effect.tryPromise({
    try: () => fetchFn(url, { ...init, signal: AbortSignal.timeout(timeoutMs) }),
    catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
  }).pipe(
    Effect.timeoutOption(`${timeoutMs} millis`),
    Effect.flatMap(opt =>
      Option.isSome(opt)
        ? Effect.succeed(opt.value)
        : failScript(`request timed out after ${timeoutMs}ms`),
    ),
  )
}

function fetchJson(
  fetchFn: FetchFn,
  url: string,
  token: string,
  timeoutMs: number,
): Effect.Effect<{ readonly status: number; readonly data: unknown }, ScriptError> {
  return Effect.gen(function* () {
    const response = yield* fetchWithTimeout(
      fetchFn,
      url,
      { method: "GET", headers: githubHeaders(token), redirect: "error" },
      timeoutMs,
    )
    if (response.status !== 200) {
      return { status: response.status, data: null }
    }
    const data = yield* Effect.tryPromise({
      try: () => response.json() as Promise<unknown>,
      catch: cause => new ScriptError({ message: `JSON response parse error: ${formatCause(cause)}`, exitCode: 1 }),
    }).pipe(
      Effect.timeoutOption(`${timeoutMs} millis`),
      Effect.flatMap(opt =>
        Option.isSome(opt)
          ? Effect.succeed(opt.value)
          : failScript(`JSON response timed out after ${timeoutMs}ms`),
      ),
    )
    return { status: 200, data }
  })
}

function readBoundedBody(
  response: Response,
  timeoutMs: number,
): Effect.Effect<Uint8Array, ScriptError> {
  return Effect.gen(function* () {
    const contentLengthHeader = response.headers.get("content-length")
    if (contentLengthHeader !== null && /^\d+$/.test(contentLengthHeader)) {
      const declared = Number(contentLengthHeader)
      if (declared > MAX_COMPRESSED_BYTES) {
        if (response.body) {
          yield* Effect.ignore(Effect.promise(() => response.body!.cancel()))
        }
        return yield* failScript(
          `Artifact compressed size ${declared} exceeds limit ${MAX_COMPRESSED_BYTES}`,
        )
      }
    }
    if (!response.body) {
      const raw = yield* Effect.tryPromise({
        try: () => response.arrayBuffer().then(buf => new Uint8Array(buf)),
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      })
      if (raw.byteLength > MAX_COMPRESSED_BYTES) {
        return yield* failScript(
          `Artifact compressed size ${raw.byteLength} exceeds limit ${MAX_COMPRESSED_BYTES}`,
        )
      }
      return raw
    }
    const reader = response.body.getReader()
    const chunks: Uint8Array[] = []
    let total = 0
    while (true) {
      const step = yield* Effect.tryPromise({
        try: () => reader.read(),
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      })
      if (step.done) break
      const chunk = step.value
      total += chunk.byteLength
      if (total > MAX_COMPRESSED_BYTES) {
        yield* Effect.ignore(Effect.promise(() => reader.cancel()))
        return yield* failScript(`Artifact compressed size exceeds limit ${MAX_COMPRESSED_BYTES}`)
      }
      chunks.push(chunk)
    }
    const out = new Uint8Array(total)
    let offset = 0
    for (const chunk of chunks) {
      out.set(chunk, offset)
      offset += chunk.byteLength
    }
    return out
  }).pipe(
    Effect.timeoutOption(`${timeoutMs} millis`),
    Effect.flatMap(opt =>
      Option.isSome(opt)
        ? Effect.succeed(opt.value)
        : failScript(`artifact download body timed out after ${timeoutMs}ms`),
    ),
  )
}

function downloadArtifactZip(
  fetchFn: FetchFn,
  downloadUrl: string,
  apiBase: string,
  repo: string,
  token: string,
  timeoutMs: number,
): Effect.Effect<Uint8Array, ScriptError> {
  return Effect.gen(function* () {
    if (!isAllowedDownloadUrl(downloadUrl, apiBase, repo)) {
      return yield* failScript("Artifact download URL does not match expected API prefix")
    }
    const redirectRes = yield* fetchWithTimeout(
      fetchFn,
      downloadUrl,
      { method: "GET", headers: githubHeaders(token), redirect: "manual" },
      timeoutMs,
    )
    if (!REDIRECT_STATUSES.has(redirectRes.status)) {
      return yield* failScript(
        `Expected redirect from artifact download endpoint, received ${redirectRes.status}`,
      )
    }
    const location = redirectRes.headers.get("location")
    if (!location || !location.startsWith("https://")) {
      return yield* failScript("Artifact redirect location must use https")
    }
    const blobRes = yield* fetchWithTimeout(
      fetchFn,
      location,
      { method: "GET", redirect: "error" },
      timeoutMs,
    )
    if (blobRes.status !== 200) {
      return yield* failScript(`Artifact blob download failed with status ${blobRes.status}`)
    }
    return yield* readBoundedBody(blobRes, timeoutMs)
  })
}

export function isQualifyingMainRun(
  candidate: unknown,
  ctx: RunQualificationContext,
): candidate is {
  readonly id: number
  readonly head_sha: string
  readonly run_attempt: number
} {
  if (!isPlainObject(candidate)) return false
  const repoObj = candidate.repository
  if (!isPlainObject(repoObj) || repoObj.full_name !== ctx.repo) return false
  if (candidate.workflow_id !== ctx.workflowId) return false
  if (candidate.path !== ".github/workflows/ci.yml") return false
  if (candidate.event !== "push") return false
  if (candidate.head_branch !== "main") return false
  if (candidate.status !== "completed") return false
  if (candidate.conclusion !== "success") return false
  if (typeof candidate.head_sha !== "string" || !SHA40_PATTERN.test(candidate.head_sha)) return false
  if (ctx.isMainPush && candidate.head_sha === ctx.headSha) return false
  if (
    typeof candidate.id !== "number" ||
    !Number.isSafeInteger(candidate.id) ||
    candidate.id <= 0
  ) {
    return false
  }
  if (
    typeof candidate.run_attempt !== "number" ||
    !Number.isSafeInteger(candidate.run_attempt) ||
    candidate.run_attempt <= 0
  ) {
    return false
  }
  return true
}

export function isValidAncestryCompare(compareData: unknown, runHeadSha: string): boolean {
  if (!isPlainObject(compareData)) return false
  const compareStatus = compareData.status
  if (compareStatus !== "ahead" && compareStatus !== "identical") return false
  const mergeBase = compareData.merge_base_commit
  if (!isPlainObject(mergeBase) || mergeBase.sha !== runHeadSha) return false
  if (compareData.base_commit !== undefined) {
    const baseCommit = compareData.base_commit
    if (!isPlainObject(baseCommit) || baseCommit.sha !== runHeadSha) return false
  }
  return true
}

interface VerifiedArtifact {
  readonly id: number
  readonly name: string
  readonly attempt: number
  readonly digestHex: string
  readonly archiveDownloadUrl: string
}

function artifactPrefix(kind: ArtifactKind): string {
  if (kind === "verus") return "proof-verdicts-verus"
  if (kind === "spock") return "proof-verdicts-spock"
  if (kind === "controls") return "proof-verdicts-controls"
  if (kind === "lean") return "proof-verdicts-lean"
  if (kind === "runtime-controls") return "proof-verdicts-runtime-controls"
  return "main-norn-gate"
}

function selectRunArtifact(
  artifacts: readonly unknown[],
  prefix: string,
  apiBase: string,
  repo: string,
  runId: number,
  runHeadSha: string,
  runAttempt: number,
):
  | { readonly status: "none" }
  | { readonly status: "refuse"; readonly reason: string }
  | { readonly status: "selected"; readonly artifact: VerifiedArtifact } {
  const namePattern = new RegExp(`^${prefix}-([1-9]\\d*)$`)
  const matching: Array<{ readonly raw: Record<string, unknown>; readonly attempt: number }> = []

  for (const item of artifacts) {
    if (!isPlainObject(item)) continue
    if (item.expired !== false) continue
    if (typeof item.name !== "string") continue
    const match = namePattern.exec(item.name)
    if (!match) continue
    const attempt = Number(match[1])
    if (!Number.isSafeInteger(attempt) || attempt <= 0) continue
    matching.push({ raw: item, attempt })
  }

  if (matching.length === 0) {
    return { status: "none" }
  }

  const eligible = matching.filter(entry => entry.attempt <= runAttempt)
  if (eligible.length === 0) {
    return { status: "refuse", reason: `artifact attempt exceeds run attempt ${runAttempt}` }
  }

  let maxAttempt = 0
  for (const entry of eligible) {
    if (entry.attempt > maxAttempt) {
      maxAttempt = entry.attempt
    }
  }

  const winners = eligible.filter(entry => entry.attempt === maxAttempt)
  if (winners.length !== 1) {
    return { status: "refuse", reason: `duplicate artifacts for attempt ${maxAttempt}` }
  }

  const chosen = winners[0]!.raw
  const wfRun = chosen.workflow_run
  if (
    !isPlainObject(wfRun) ||
    wfRun.id !== runId ||
    wfRun.head_sha !== runHeadSha ||
    wfRun.head_branch !== "main"
  ) {
    return { status: "refuse", reason: "artifact workflow_run metadata mismatch" }
  }
  if (typeof chosen.id !== "number" || !Number.isSafeInteger(chosen.id) || chosen.id <= 0) {
    return { status: "refuse", reason: "artifact id invalid" }
  }
  if (typeof chosen.digest !== "string") {
    return { status: "refuse", reason: "artifact digest missing" }
  }
  const digestMatch = DIGEST_PATTERN.exec(chosen.digest)
  if (!digestMatch) {
    return { status: "refuse", reason: "artifact digest format invalid" }
  }
  if (
    typeof chosen.archive_download_url !== "string" ||
    !isAllowedDownloadUrl(chosen.archive_download_url, apiBase, repo)
  ) {
    return { status: "refuse", reason: "artifact download URL does not match expected API prefix" }
  }

  return {
    status: "selected",
    artifact: {
      id: chosen.id,
      name: String(chosen.name),
      attempt: maxAttempt,
      digestHex: digestMatch[1]!,
      archiveDownloadUrl: chosen.archive_download_url,
    },
  }
}

function listRunArtifacts(
  fetchFn: FetchFn,
  apiBase: string,
  repo: string,
  runId: number,
  token: string,
  timeoutMs: number,
): Effect.Effect<readonly unknown[] | null, ScriptError> {
  return Effect.gen(function* () {
    const all: unknown[] = []
    let expectedTotal: number | null = null

    for (let page = 1; page <= MAX_ARTIFACT_PAGES; page += 1) {
      const url = `${apiBase}/repos/${repo}/actions/runs/${runId}/artifacts?per_page=100&page=${page}`
      const res = yield* fetchJson(fetchFn, url, token, timeoutMs)
      if (res.status !== 200 || !isPlainObject(res.data)) {
        return null
      }
      const totalCount = res.data.total_count
      const items = res.data.artifacts
      if (
        typeof totalCount !== "number" ||
        !Number.isInteger(totalCount) ||
        totalCount < 0 ||
        !Array.isArray(items)
      ) {
        return null
      }
      expectedTotal = totalCount
      all.push(...items)
      if (all.length >= expectedTotal || items.length === 0) {
        break
      }
    }

    if (expectedTotal === null || all.length < expectedTotal) {
      return null
    }
    return all
  })
}

function withStagingDir<A>(
  parentDir: string,
  use: (stagingDir: string) => Effect.Effect<A, ScriptError>,
): Effect.Effect<A, ScriptError> {
  return Effect.acquireUseRelease(
    Effect.try({
      try: () => {
        mkdirSync(parentDir, { recursive: true })
        return mkdtempSync(join(parentDir, ".main-artifacts-stage-"))
      },
      catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
    }),
    use,
    stagingDir =>
      Effect.sync(() => {
        if (existsSync(stagingDir)) {
          rmSync(stagingDir, { recursive: true, force: true })
        }
      }),
  )
}

function validateAndCommitVerdicts(
  entries: readonly ZipEntry[],
  destDir: string,
  kind: VerdictKind,
): Effect.Effect<number, ScriptError> {
  return Effect.gen(function* () {
    if (entries.length === 0) {
      return yield* failScript("Verdict archive contains no files")
    }
    for (const entry of entries) {
      const match = VERDICT_FILENAME_PATTERN.exec(entry.name)
      if (!match) {
        return yield* failScript(`Unexpected verdict filename: ${entry.name}`)
      }
      yield* validateVerdictPayload(match[1]!, entry.data, kind)
    }

    const resolvedDest = resolve(destDir)
    const parentDir = dirname(resolvedDest)
    yield* withStagingDir(parentDir, stagingDir =>
      Effect.try({
        try: () => {
          for (const entry of entries) {
            writeFileSync(join(stagingDir, entry.name), entry.data)
          }
          if (!existsSync(resolvedDest)) {
            renameSync(stagingDir, resolvedDest)
          } else {
            for (const entry of entries) {
              renameSync(join(stagingDir, entry.name), join(resolvedDest, entry.name))
            }
          }
        },
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      }),
    )
    return entries.length
  })
}

function validateAndCommitGate(
  entries: readonly ZipEntry[],
  expectedGateKey: string,
  destPath: string,
): Effect.Effect<number, ScriptError> {
  return Effect.gen(function* () {
    if (entries.length !== 2) {
      return yield* failScript(`Gate archive must contain exactly 2 files, found ${entries.length}`)
    }
    const byName = new Map<string, Uint8Array>()
    for (const entry of entries) {
      byName.set(entry.name, entry.data)
    }
    const manifestBytes = byName.get("manifest.json")
    const binaryBytes = byName.get("norn-gate")
    if (!manifestBytes || !binaryBytes) {
      return yield* failScript("Gate archive must contain manifest.json and norn-gate")
    }
    const manifestText = yield* decodeUtf8Strict(manifestBytes)
    const manifest = yield* parseJsonUnknown(manifestText)
    if (!isPlainObject(manifest)) {
      return yield* failScript("Gate manifest is not a JSON object")
    }
    if (manifest.schema !== 1) {
      return yield* failScript("Unsupported gate manifest schema")
    }
    if (typeof manifest.key !== "string" || manifest.key !== expectedGateKey) {
      return yield* failScript("Gate key does not match current sources")
    }
    if (typeof manifest.sha256 !== "string" || !SHA64_PATTERN.test(manifest.sha256)) {
      return yield* failScript("Invalid gate manifest digest")
    }
    const actualBinaryDigest = sha256Hex(binaryBytes)
    if (!hexEqualConstantTime(actualBinaryDigest, manifest.sha256)) {
      return yield* failScript("Gate binary digest does not match manifest")
    }

    const resolvedDest = resolve(destPath)
    const parentDir = dirname(resolvedDest)
    yield* withStagingDir(parentDir, stagingDir =>
      Effect.try({
        try: () => {
          const stagedBin = join(stagingDir, "norn-gate")
          writeFileSync(stagedBin, binaryBytes)
          chmodSync(stagedBin, 0o755)
          renameSync(stagedBin, resolvedDest)
        },
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      }),
    )
    return 1
  })
}

function validateAndCommitLean(
  entries: readonly ZipEntry[],
  expectedLeanKey: string,
  destPath: string,
): Effect.Effect<number, ScriptError> {
  return Effect.gen(function* () {
    if (entries.length !== 2) {
      return yield* failScript(`Lean archive must contain exactly 2 files, found ${entries.length}`)
    }
    const byName = new Map<string, Uint8Array>()
    for (const entry of entries) {
      byName.set(entry.name, entry.data)
    }
    const manifestBytes = byName.get("manifest.json")
    const reportBytes = byName.get("lean.json")
    if (!manifestBytes || !reportBytes) {
      return yield* failScript("Lean archive must contain manifest.json and lean.json")
    }
    const manifestText = yield* decodeUtf8Strict(manifestBytes)
    const manifest = yield* parseJsonUnknown(manifestText)
    if (!isPlainObject(manifest)) {
      return yield* failScript("Lean manifest is not a JSON object")
    }
    if (manifest.schema !== 1) {
      return yield* failScript("Unsupported lean manifest schema")
    }
    if (typeof manifest.key !== "string" || manifest.key !== expectedLeanKey) {
      return yield* failScript("Lean key does not match current sources")
    }
    if (typeof manifest.sha256 !== "string" || !SHA64_PATTERN.test(manifest.sha256)) {
      return yield* failScript("Invalid lean manifest digest")
    }
    const actualReportDigest = sha256Hex(reportBytes)
    if (!hexEqualConstantTime(actualReportDigest, manifest.sha256)) {
      return yield* failScript("Lean report digest does not match manifest")
    }
    yield* validateLeanReport(reportBytes)

    const resolvedDest = resolve(destPath)
    const parentDir = dirname(resolvedDest)
    yield* withStagingDir(parentDir, stagingDir =>
      Effect.try({
        try: () => {
          const stagedReport = join(stagingDir, "lean.json")
          writeFileSync(stagedReport, reportBytes)
          renameSync(stagedReport, resolvedDest)
        },
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      }),
    )
    return 1
  })
}

function appendLineSafe(path: string | undefined, line: string): void {
  if (!path) return
  writeFileSync(path, `${line}\n`, { encoding: "utf8", flag: "a" })
}

export function fetchFromMain(options: FetchOptions): Effect.Effect<FetchResult> {
  const log = options.log ?? (line => {
    currentProcess().stdout.write(`${line}\n`)
  })
  const fetchFn = options.fetchFn ?? fetch
  const apiBase = (options.apiBase ?? DEFAULT_API_BASE).replace(/\/+$/, "")
  const timeoutMs = options.requestTimeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS

  const cold = (reason: string): FetchResult => {
    appendLineSafe(options.output, "hit=false")
    log(`::notice::Running ${options.kind} cold (${reason}).`)
    appendLineSafe(options.summary, `Ran ${options.kind} cold (${reason}).`)
    return { hit: false, reason }
  }

  const runFetch = Effect.gen(function* () {
    const isPr = options.event === "pull_request"
    const isMainPush = options.event === "push" && options.ref === "refs/heads/main"
    if (!isPr && !isMainPush) {
      return cold(`event ${options.event} on ${options.ref} runs cold`)
    }
    if ((options.kind === "lean" || options.kind === "runtime-controls") && !isPr) {
      return cold(`${options.kind} only reuses on pull_request (event ${options.event} on ${options.ref} runs cold)`)
    }
    if (isPr && (!options.headRepo || options.headRepo !== options.repo)) {
      return cold("pull request head repository differs from base repository")
    }
    if (!REPO_PATTERN.test(options.repo)) {
      return cold("invalid repository identifier")
    }
    if (!SHA40_PATTERN.test(options.headSha) || !SHA40_PATTERN.test(options.baseSha)) {
      return cold("invalid commit SHA")
    }
    if (options.kind === "gate" && !options.gateKey) {
      return cold("missing gate key")
    }
    if (options.kind === "lean" && !options.leanKey) {
      return cold("missing lean key")
    }
    if (options.kind === "runtime-controls" && !options.controlInputs) {
      return cold("missing runtime control inputs")
    }
    if (!options.token) {
      return cold("missing GH_TOKEN")
    }

    const workflowRes = yield* fetchJson(
      fetchFn,
      `${apiBase}/repos/${options.repo}/actions/workflows/ci.yml`,
      options.token,
      timeoutMs,
    )
    if (workflowRes.status !== 200 || !isPlainObject(workflowRes.data)) {
      return cold(`workflow lookup returned status ${workflowRes.status}`)
    }
    const workflowId = workflowRes.data.id
    const workflowPath = workflowRes.data.path
    if (
      workflowPath !== ".github/workflows/ci.yml" ||
      typeof workflowId !== "number" ||
      !Number.isSafeInteger(workflowId) ||
      workflowId <= 0
    ) {
      return cold("workflow metadata mismatch")
    }

    const runsRes = yield* fetchJson(
      fetchFn,
      `${apiBase}/repos/${options.repo}/actions/workflows/${workflowId}/runs?branch=main&event=push&status=completed&per_page=${MAX_SCANNED_MAIN_RUNS}`,
      options.token,
      timeoutMs,
    )
    if (
      runsRes.status !== 200 ||
      !isPlainObject(runsRes.data) ||
      !Array.isArray(runsRes.data.workflow_runs)
    ) {
      return cold(`workflow runs lookup returned status ${runsRes.status}`)
    }

    const prefix = artifactPrefix(options.kind)
    const runCtx: RunQualificationContext = {
      repo: options.repo,
      workflowId,
      isMainPush,
      headSha: options.headSha,
    }
    let scannedRuns = 0
    let runsWithArtifacts = 0

    for (const candidate of runsRes.data.workflow_runs) {
      if (!isQualifyingMainRun(candidate, runCtx)) {
        continue
      }
      if (scannedRuns >= MAX_SCANNED_MAIN_RUNS) {
        break
      }

      const compareRes = yield* fetchJson(
        fetchFn,
        `${apiBase}/repos/${options.repo}/compare/${candidate.head_sha}...${options.baseSha}`,
        options.token,
        timeoutMs,
      )
      if (compareRes.status !== 200 || !isValidAncestryCompare(compareRes.data, candidate.head_sha)) {
        continue
      }

      scannedRuns += 1

      const artifacts = yield* listRunArtifacts(
        fetchFn,
        apiBase,
        options.repo,
        candidate.id,
        options.token,
        timeoutMs,
      )
      if (artifacts === null) {
        return cold(`failed to list artifacts for main run ${candidate.id}`)
      }

      if (artifacts.length === 0) {
        continue
      }

      runsWithArtifacts += 1

      const selection = selectRunArtifact(
        artifacts,
        prefix,
        apiBase,
        options.repo,
        candidate.id,
        candidate.head_sha,
        candidate.run_attempt,
      )
      if (selection.status === "none") {
        if (runsWithArtifacts >= MAX_QUALIFYING_RUNS) {
          break
        }
        continue
      }
      if (selection.status === "refuse") {
        return cold(selection.reason)
      }

      const zipBytes = yield* downloadArtifactZip(
        fetchFn,
        selection.artifact.archiveDownloadUrl,
        apiBase,
        options.repo,
        options.token,
        timeoutMs,
      )
      const actualZipDigest = sha256Hex(zipBytes)
      if (!hexEqualConstantTime(actualZipDigest, selection.artifact.digestHex)) {
        return cold("artifact archive digest mismatch")
      }

      const entries = yield* parseZipStrict(zipBytes, {
        maxEntries:
          options.kind === "gate"
            ? MAX_GATE_ENTRIES
            : options.kind === "lean"
              ? MAX_LEAN_ENTRIES
              : options.kind === "runtime-controls"
                ? MAX_CONTROLS_ENTRIES
                : MAX_VERDICT_ENTRIES,
        maxUncompressedBytes:
          options.kind === "gate"
            ? MAX_GATE_UNCOMPRESSED_BYTES
            : options.kind === "lean"
              ? MAX_LEAN_UNCOMPRESSED_BYTES
              : options.kind === "runtime-controls"
                ? MAX_CONTROLS_UNCOMPRESSED_BYTES
                : MAX_VERDICT_UNCOMPRESSED_BYTES,
      })

      const fileCount =
        options.kind === "gate"
          ? yield* validateAndCommitGate(entries, options.gateKey!, options.dest)
          : options.kind === "lean"
            ? yield* validateAndCommitLean(entries, options.leanKey!, options.dest)
            : options.kind === "runtime-controls"
              ? (yield* commitControls(entries, options.controlInputs!, options.dest)).length
              : yield* validateAndCommitVerdicts(entries, options.dest, options.kind)

      appendLineSafe(options.output, "hit=true")
      const summaryLine = `Reused ${options.kind} from main run #${candidate.id} (commit \`${candidate.head_sha.slice(0, 12)}\`, attempt ${selection.artifact.attempt}, artifact ${selection.artifact.id}, ${fileCount} ${fileCount === 1 ? "file" : "files"}).`
      log(summaryLine)
      appendLineSafe(options.summary, summaryLine)
      return {
        hit: true,
        reason: "reused from main run",
        runId: candidate.id,
        headSha: candidate.head_sha,
        attempt: selection.artifact.attempt,
        artifactId: selection.artifact.id,
        fileCount,
      }
    }

    return cold("no matching artifact on a qualifying main run")
  })

  return runFetch.pipe(
    Effect.catch(error => Effect.succeed(cold(error.message))),
  )
}

export function resolveCacheCheckRefs(options: {
  readonly repo: string
  readonly event: string
  readonly ref: string
  readonly prNumber?: string
  readonly headRef?: string
  readonly headRepo?: string
}):
  | { readonly ok: true; readonly refs: readonly string[] }
  | { readonly ok: false; readonly reason: string } {
  if (options.event === "pull_request") {
    if (!options.prNumber || !POSITIVE_INT_PATTERN.test(options.prNumber)) {
      return { ok: false, reason: "missing or invalid pull request number" }
    }
    const refs = [`refs/pull/${options.prNumber}/merge`]
    const sameRepo = Boolean(options.headRepo) && options.headRepo === options.repo
    if (sameRepo && options.headRef && options.headRef !== "main" && options.headRef !== "staging") {
      refs.push(`refs/heads/${options.headRef}`)
    }
    return { ok: true, refs }
  }
  if (options.ref === "refs/heads/main" || options.ref === "refs/heads/staging") {
    return { ok: true, refs: [] }
  }
  if (!options.ref) {
    return { ok: false, reason: "missing ref for cache check" }
  }
  return { ok: true, refs: [options.ref] }
}

type CacheProbeOutcome =
  | { readonly kind: "ok" }
  | { readonly kind: "retryable"; readonly reason: string }
  | { readonly kind: "fatal"; readonly reason: string }

function probeCacheRef(
  fetchFn: FetchFn,
  apiBase: string,
  repo: string,
  targetRef: string,
  token: string,
  timeoutMs: number,
): Effect.Effect<CacheProbeOutcome> {
  const url = `${apiBase}/repos/${repo}/actions/caches?ref=${encodeURIComponent(targetRef)}&per_page=100`
  return fetchWithTimeout(
    fetchFn,
    url,
    { method: "GET", headers: githubHeaders(token), redirect: "error" },
    timeoutMs,
  ).pipe(
    Effect.flatMap(response => {
      if (response.status >= 500 && response.status <= 599) {
        return Effect.succeed<CacheProbeOutcome>({
          kind: "retryable",
          reason: `caches API returned status ${response.status} for ${targetRef}`,
        })
      }
      if (response.status === 403) {
        return Effect.succeed<CacheProbeOutcome>({
          kind: "fatal",
          reason: `caches API returned status 403 for ${targetRef} (rate limit or missing permission (actions: read); re-run this job once)`,
        })
      }
      if (response.status === 429) {
        return Effect.succeed<CacheProbeOutcome>({
          kind: "fatal",
          reason: `caches API returned status 429 for ${targetRef} (rate limit, re-run this job)`,
        })
      }
      if (response.status !== 200) {
        return Effect.succeed<CacheProbeOutcome>({
          kind: "fatal",
          reason: `caches API returned status ${response.status} for ${targetRef}`,
        })
      }
      return Effect.tryPromise({
        try: () => response.json() as Promise<unknown>,
        catch: cause => new ScriptError({ message: formatCause(cause), exitCode: 1 }),
      }).pipe(
        Effect.timeoutOption(`${timeoutMs} millis`),
        Effect.flatMap(opt => {
          if (Option.isNone(opt)) {
            return Effect.succeed<CacheProbeOutcome>({
              kind: "retryable",
              reason: `caches API body timed out for ${targetRef}`,
            })
          }
          const data = opt.value
          if (!isPlainObject(data)) {
            return Effect.succeed<CacheProbeOutcome>({
              kind: "fatal",
              reason: `invalid caches API response for ${targetRef}`,
            })
          }
          const totalCount = data.total_count
          const caches = data.actions_caches
          if (
            typeof totalCount !== "number" ||
            !Number.isInteger(totalCount) ||
            totalCount < 0 ||
            !Array.isArray(caches)
          ) {
            return Effect.succeed<CacheProbeOutcome>({
              kind: "fatal",
              reason: `invalid caches API response for ${targetRef}`,
            })
          }
          if (totalCount > 0 || caches.length > 0) {
            return Effect.succeed<CacheProbeOutcome>({
              kind: "fatal",
              reason: `found ${totalCount} cache entries (${caches.length} listed) on ${targetRef}`,
            })
          }
          return Effect.succeed<CacheProbeOutcome>({ kind: "ok" })
        }),
        Effect.catch(error =>
          Effect.succeed<CacheProbeOutcome>({
            kind: "fatal",
            reason: `invalid caches API JSON for ${targetRef}: ${error.message}`,
          }),
        ),
      )
    }),
    Effect.catch(error =>
      Effect.succeed<CacheProbeOutcome>({
        kind: "retryable",
        reason: `caches API request error for ${targetRef}: ${error.message}`,
      }),
    ),
  )
}

export function checkCaches(options: CheckCachesOptions): Effect.Effect<CheckCachesResult> {
  const log = options.log ?? (line => {
    currentProcess().stdout.write(`${line}\n`)
  })
  const fetchFn = options.fetchFn ?? fetch
  const apiBase = (options.apiBase ?? DEFAULT_API_BASE).replace(/\/+$/, "")
  const timeoutMs = options.requestTimeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS
  const retryDelayMs = options.retryDelayMs ?? DEFAULT_RETRY_DELAY_MS

  return Effect.gen(function* () {
    const resolved = resolveCacheCheckRefs(options)
    if (!resolved.ok) {
      log(`::error::Cache check failed: ${resolved.reason}`)
      return { ok: false, checkedRefs: [], reason: resolved.reason }
    }
    if (resolved.refs.length === 0) {
      log("Cache check skipped on writer branch.")
      return { ok: true, checkedRefs: [], reason: "writer branch" }
    }
    if (!REPO_PATTERN.test(options.repo)) {
      log("::error::Cache check failed: invalid repository identifier")
      return { ok: false, checkedRefs: resolved.refs, reason: "invalid repository identifier" }
    }
    if (!options.token) {
      log("::error::Cache check failed: missing GH_TOKEN")
      return { ok: false, checkedRefs: resolved.refs, reason: "missing GH_TOKEN" }
    }

    for (const targetRef of resolved.refs) {
      let lastReason = ""
      let passed = false
      for (let attempt = 1; attempt <= MAX_CHECK_CACHES_ATTEMPTS; attempt += 1) {
        const outcome = yield* probeCacheRef(
          fetchFn,
          apiBase,
          options.repo,
          targetRef,
          options.token,
          timeoutMs,
        )
        if (outcome.kind === "ok") {
          passed = true
          break
        }
        lastReason = outcome.reason
        if (outcome.kind === "fatal") {
          log(`::error::Cache check failed: ${lastReason}`)
          return { ok: false, checkedRefs: resolved.refs, reason: lastReason }
        }
        if (attempt < MAX_CHECK_CACHES_ATTEMPTS && retryDelayMs > 0) {
          yield* Effect.sleep(`${retryDelayMs} millis`)
        }
      }
      if (!passed) {
        log(`::error::Cache check failed: ${lastReason}`)
        return { ok: false, checkedRefs: resolved.refs, reason: lastReason }
      }
    }

    log(`Verified empty branch cache state for: ${resolved.refs.join(", ")}`)
    return { ok: true, checkedRefs: resolved.refs, reason: "empty" }
  })
}

function parseFlags(args: readonly string[]): Effect.Effect<Map<string, string>, ScriptError> {
  const flags = new Map<string, string>()
  for (let i = 0; i < args.length; i += 1) {
    const token = args[i]!
    if (!token.startsWith("--")) {
      return failScript(`Unexpected positional argument: ${token}`)
    }
    const name = token.slice(2)
    if (i + 1 >= args.length) {
      return failScript(`Missing value for --${name}`)
    }
    flags.set(name, args[i + 1]!)
    i += 1
  }
  return Effect.succeed(flags)
}

function requireFlag(flags: Map<string, string>, name: string): Effect.Effect<string, ScriptError> {
  const value = flags.get(name)
  if (value === undefined || value.length === 0) {
    return failScript(`Missing required flag --${name}`)
  }
  return Effect.succeed(value)
}

export function runCli(
  argv: readonly string[],
  env: EnvMap = currentEnv(),
  fetchFn?: FetchFn,
): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const subcommand = argv[0]
    if (!subcommand) {
      yield* writeStderr("Usage: main-artifacts.ts <gate-key|stage-gate|lean-key|stage-lean|prune-verdicts|fetch|check-caches> [...]\n")
      return 1
    }
    const flags = yield* parseFlags(argv.slice(1))

    if (subcommand === "gate-key") {
      const key = yield* computeGateKey({
        root: yield* requireFlag(flags, "root"),
        os: yield* requireFlag(flags, "os"),
        arch: yield* requireFlag(flags, "arch"),
        toolchain: yield* requireFlag(flags, "toolchain"),
      })
      yield* writeLine(key)
      return 0
    }

    if (subcommand === "stage-gate") {
      yield* stageGate({
        bin: yield* requireFlag(flags, "bin"),
        key: yield* requireFlag(flags, "key"),
        outDir: yield* requireFlag(flags, "out-dir"),
      })
      return 0
    }

    if (subcommand === "lean-key") {
      const key = yield* computeLeanKey({
        root: yield* requireFlag(flags, "root"),
        version: yield* requireFlag(flags, "version"),
        digest: yield* requireFlag(flags, "digest"),
      })
      yield* writeLine(key)
      return 0
    }

    if (subcommand === "stage-lean") {
      yield* stageLean({
        report: yield* requireFlag(flags, "report"),
        key: yield* requireFlag(flags, "key"),
        outDir: yield* requireFlag(flags, "out-dir"),
      })
      return 0
    }

    if (subcommand === "prune-verdicts") {
      const rawKind = flags.get("kind") ?? "verus"
      if (rawKind !== "verus" && rawKind !== "spock" && rawKind !== "controls") {
        return yield* failScript(`Invalid --kind for prune-verdicts: ${rawKind}`)
      }
      yield* pruneVerdicts({
        kind: rawKind,
        report: yield* requireFlag(flags, "report"),
        proofDir: yield* requireFlag(flags, "proof-dir"),
        outDir: yield* requireFlag(flags, "out-dir"),
      })
      return 0
    }

    if (subcommand === "fetch") {
      const kind = yield* requireFlag(flags, "kind")
      if (
        kind !== "verus" && kind !== "spock" && kind !== "controls" && kind !== "gate" && kind !== "lean" &&
        kind !== "runtime-controls"
      ) {
        return yield* failScript(`Invalid --kind: ${kind}`)
      }
      yield* fetchFromMain({
        kind,
        repo: yield* requireFlag(flags, "repo"),
        event: yield* requireFlag(flags, "event"),
        ref: yield* requireFlag(flags, "ref"),
        headSha: flags.get("head-sha") ?? "",
        baseSha: flags.get("base-sha") ?? "",
        dest: yield* requireFlag(flags, "dest"),
        headRepo: flags.get("head-repo"),
        gateKey: flags.get("gate-key"),
        leanKey: flags.get("lean-key"),
        controlInputs: flags.get("control-inputs"),
        output: flags.get("output"),
        summary: flags.get("summary"),
        token: env.GH_TOKEN,
        apiBase: env.GITHUB_API_URL || DEFAULT_API_BASE,
        fetchFn,
      })
      return 0
    }

    if (subcommand === "check-caches") {
      const result = yield* checkCaches({
        repo: yield* requireFlag(flags, "repo"),
        event: yield* requireFlag(flags, "event"),
        ref: flags.get("ref") ?? "",
        prNumber: flags.get("pr-number"),
        headRef: flags.get("head-ref"),
        headRepo: flags.get("head-repo"),
        token: env.GH_TOKEN,
        apiBase: env.GITHUB_API_URL || DEFAULT_API_BASE,
        fetchFn,
      })
      return result.ok ? 0 : 1
    }

    yield* writeStderr(`Unknown subcommand: ${subcommand}\n`)
    return 1
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runCli(currentProcess().argv.slice(2), currentEnv())))
}
