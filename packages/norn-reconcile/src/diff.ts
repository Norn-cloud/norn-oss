/**
 * Diff contracts, canonical structural equality, binding deduplication/diffing,
 * and cycle-safe unresolved/Effect leaf stripping.
 */
import { Duration, Effect, Layer, Redacted } from "effect"

// ---------------------------------------------------------------------------
// Diff types
// ---------------------------------------------------------------------------

export interface DeletedItem {
  readonly id: string
  readonly type?: string | undefined
}

export interface NoopDiff {
  readonly action: "noop"
  /** Attributes that remain unchanged even when `--force` re-reconciles this resource. */
  readonly stables?: readonly string[] | undefined
}

export interface UpdateDiff {
  readonly action: "update"
  /** Attributes guaranteed stable across this update (overrides provider-level `stables`). */
  readonly stables?: readonly string[] | undefined
  /** Sub-items removed as part of this update (informational for previews/events). */
  readonly deletes?: readonly DeletedItem[] | undefined
}

export interface ReplaceDiff {
  readonly action: "replace"
  /** When true, delete the previous generation before creating the replacement. */
  readonly deleteFirst?: boolean | undefined
}

export type Diff = NoopDiff | UpdateDiff | ReplaceDiff

// ---------------------------------------------------------------------------
// Binding shapes & diffing
// ---------------------------------------------------------------------------

export interface BindingEntry {
  /** Stable identifier distinguishing multiple bindings attached to the same resource. */
  readonly sid: string
  /** Resource or capability tag (e.g. `"aws:s3:bucket-read"` or `"norn:action:invoke"`). */
  readonly tag: string
  /** Binding payload (may contain `Output` expressions before apply-time evaluation). */
  readonly data: unknown
}

export type BindingAction = "create" | "update" | "delete" | "noop"

export interface BindingDiff {
  readonly sid: string
  readonly tag: string
  readonly action: BindingAction
  readonly old?: BindingEntry | undefined
  readonly next?: BindingEntry | undefined
}

/**
 * Deduplicate bindings by `sid` (last declaration wins) and sort deterministically by `sid`.
 */
export function dedupeBindings(
  bindings: readonly BindingEntry[] | undefined,
): readonly BindingEntry[] {
  if (bindings === undefined || bindings.length === 0) return []
  const bySid = new Map<string, BindingEntry>()
  for (const entry of bindings) {
    bySid.set(entry.sid, entry)
  }
  return [...bySid.values()].sort((a, b) => (a.sid < b.sid ? -1 : a.sid > b.sid ? 1 : 0))
}

/** Compute deterministic per-`sid` binding diffs between prior and desired binding sets. */
export function diffBindings(
  olds: readonly BindingEntry[] | undefined,
  news: readonly BindingEntry[] | undefined,
): readonly BindingDiff[] {
  const prevMap = new Map<string, BindingEntry>()
  for (const b of dedupeBindings(olds)) {
    prevMap.set(b.sid, b)
  }
  const nextMap = new Map<string, BindingEntry>()
  for (const b of dedupeBindings(news)) {
    nextMap.set(b.sid, b)
  }

  const allSids = [...new Set([...prevMap.keys(), ...nextMap.keys()])].sort()
  const out: BindingDiff[] = []
  for (const sid of allSids) {
    const oldEntry = prevMap.get(sid)
    const nextEntry = nextMap.get(sid)
    if (oldEntry === undefined && nextEntry !== undefined) {
      out.push({ sid, tag: nextEntry.tag, action: "create", next: nextEntry })
    } else if (oldEntry !== undefined && nextEntry === undefined) {
      out.push({ sid, tag: oldEntry.tag, action: "delete", old: oldEntry })
    } else if (oldEntry !== undefined && nextEntry !== undefined) {
      const changed =
        oldEntry.tag !== nextEntry.tag ||
        !deepEqual(stripUnresolved(oldEntry.data), stripUnresolved(nextEntry.data), {
          stripNullish: true,
        })
      out.push({
        sid,
        tag: nextEntry.tag,
        action: changed ? "update" : "noop",
        old: oldEntry,
        next: nextEntry,
      })
    }
  }
  return out
}

// ---------------------------------------------------------------------------
// Unresolved & Effect stripping (ancestor-path cycle safe, diamond preserving)
// ---------------------------------------------------------------------------

export const EXPR_SYMBOL: unique symbol = Symbol.for("@norn/reconcile/Expr")

function isExprLike(value: unknown): boolean {
  return (
    typeof value === "object" &&
    value !== null &&
    EXPR_SYMBOL in value
  )
}

function isEffectOrLayerLike(value: unknown): boolean {
  if (typeof value !== "object" || value === null) return false
  if (Effect.isEffect(value) || Layer.isLayer(value)) return true
  const rec = value as Record<string, unknown>
  return rec._id === "Effect" || rec._id === "Layer" || rec._id === "Context"
}

function isPreservedOpaque(value: unknown): boolean {
  return (
    value instanceof Date ||
    value instanceof Uint8Array ||
    Duration.isDuration(value) ||
    Redacted.isRedacted(value)
  )
}

function defineOwnProperty(
  target: Record<string, unknown>,
  key: string,
  value: unknown,
): void {
  Object.defineProperty(target, key, {
    value,
    enumerable: true,
    writable: true,
    configurable: true,
  })
}

function isPlainObject(value: object): value is Record<string, unknown> {
  const proto: unknown = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function stripWalk(
  value: unknown,
  mode: "unresolved" | "effects",
  ancestors: ReadonlySet<object>,
): unknown {
  if (value === null || value === undefined) return value
  if (typeof value === "function" || typeof value === "symbol") return undefined
  if (typeof value !== "object") return value
  if (isPreservedOpaque(value)) return value

  if (mode === "unresolved" && isExprLike(value)) return undefined
  if (isEffectOrLayerLike(value)) return undefined
  if (mode === "effects" && isExprLike(value)) return value

  if (ancestors.has(value)) return undefined

  const nextAncestors = new Set(ancestors)
  nextAncestors.add(value)

  if (Array.isArray(value)) {
    const out: unknown[] = []
    for (const item of value) {
      out.push(stripWalk(item, mode, nextAncestors))
    }
    return out
  }

  if (!isPlainObject(value)) {
    // Non-plain runtime class instances (handles, sockets, clients) cannot be persisted.
    return undefined
  }

  const out: Record<string, unknown> = {}
  for (const [key, item] of Object.entries(value)) {
    const cleaned = stripWalk(item, mode, nextAncestors)
    if (cleaned !== undefined) {
      defineOwnProperty(out, key, cleaned)
    }
  }
  return out
}

/**
 * Strip unresolved Output expressions, Effect/Layer/Context leaves, functions, and non-plain
 * runtime handles while preserving shared DAG diamonds and opaque value types
 * (`Date`, `Uint8Array`, `Duration`, `Redacted`).
 */
export function stripUnresolved<T>(value: T): T {
  return stripWalk(value, "unresolved", new Set()) as T
}

/**
 * Strip only Effect/Layer/Context leaves and functions while keeping unresolved `Output`
 * expressions intact so `isResolved(stripEffects(props))` distinguishes runtime handlers
 * from genuinely unresolved dependency outputs.
 */
export function stripEffects<T>(value: T): T {
  return stripWalk(value, "effects", new Set()) as T
}

// ---------------------------------------------------------------------------
// Canonicalization & deep equality
// ---------------------------------------------------------------------------

function bytesToBase64(bytes: Uint8Array): string {
  let binary = ""
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i] ?? 0)
  }
  return btoa(binary)
}

export interface CanonicalizeOptions {
  readonly stripNullish?: boolean | undefined
}

function canonicalWalk(
  value: unknown,
  stripNullish: boolean,
  ancestors: ReadonlySet<object>,
): unknown {
  if (value === undefined) return undefined
  if (value === null) return stripNullish ? undefined : null
  if (typeof value === "bigint") return { __nornType: "bigint", value: value.toString() }
  if (typeof value === "number") {
    if (Number.isNaN(value)) return { __nornType: "number", value: "NaN" }
    if (Object.is(value, -0)) return 0
    return value
  }
  if (typeof value !== "object") return value

  if (Redacted.isRedacted(value)) {
    return {
      __nornType: "redacted",
      value: canonicalWalk(Redacted.value(value), stripNullish, ancestors),
    }
  }
  if (Duration.isDuration(value)) {
    return {
      __nornType: "duration",
      nanos: Duration.toNanos(value)?.toString() ?? "infinity",
    }
  }
  if (value instanceof Date) {
    return { __nornType: "date", iso: value.toISOString() }
  }
  if (value instanceof Uint8Array) {
    return { __nornType: "bytes", base64: bytesToBase64(value) }
  }

  if (ancestors.has(value)) return { __nornType: "cycle" }
  const nextAncestors = new Set(ancestors)
  nextAncestors.add(value)

  if (Array.isArray(value)) {
    return value.map((item) => {
      const normalized = canonicalWalk(item, stripNullish, nextAncestors)
      return normalized === undefined ? null : normalized
    })
  }

  const keys = Object.keys(value).sort()
  const out: Record<string, unknown> = {}
  for (const key of keys) {
    const raw = (value as Record<string, unknown>)[key]
    const normalized = canonicalWalk(raw, stripNullish, nextAncestors)
    if (normalized !== undefined) {
      defineOwnProperty(out, key, normalized)
    }
  }
  return out
}

/** Produce a deterministic JSON-compatible canonical form with sorted object keys. */
export function canonicalize(value: unknown, options?: CanonicalizeOptions): unknown {
  return canonicalWalk(value, options?.stripNullish === true, new Set())
}

/** Deterministic canonical JSON string for equality comparisons and input hashing. */
export function canonicalString(value: unknown, options?: CanonicalizeOptions): string {
  const normalized = canonicalize(value, options)
  return JSON.stringify(normalized) ?? "undefined"
}

/** Deep structural equality over canonicalized values (`Redacted` by value, `Uint8Array` by bytes). */
export function deepEqual(
  a: unknown,
  b: unknown,
  options?: CanonicalizeOptions,
): boolean {
  return canonicalString(a, options) === canonicalString(b, options)
}

function containsExprWalk(value: unknown, ancestors: ReadonlySet<object>): boolean {
  if (value === null || value === undefined || typeof value !== "object") return false
  if (isExprLike(value)) return true
  if (isPreservedOpaque(value) || isEffectOrLayerLike(value) || ancestors.has(value)) return false
  const next = new Set(ancestors)
  next.add(value)
  if (Array.isArray(value)) {
    for (const item of value) {
      if (containsExprWalk(item, next)) return true
    }
    return false
  }
  if (!isPlainObject(value)) return false
  for (const item of Object.values(value)) {
    if (containsExprWalk(item, next)) return true
  }
  return false
}

/**
 * Default property diff predicate: returns true when desired props contain any unresolved
 * Output expression (cannot prove equality at plan time) or differ from prior props after
 * stripping Effect leaves while preserving `null` vs `undefined` transitions.
 */
export function havePropsChanged(olds: unknown, news: unknown): boolean {
  if (containsExprWalk(news, new Set())) return true
  return !deepEqual(stripUnresolved(olds), stripUnresolved(news), { stripNullish: false })
}

// Portable FIPS 180-4 SHA-256 (zero runtime dependency: works on Bun, Node, Workers, browsers)
const SHA256_K: readonly number[] = [
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]

function sha256Hex(utf8: string): string {
  const bytes = new TextEncoder().encode(utf8)
  const bitLen = bytes.length * 8
  const paddedLen = Math.ceil((bytes.length + 9) / 64) * 64
  const buf = new Uint8Array(paddedLen)
  buf.set(bytes)
  buf[bytes.length] = 0x80
  const view = new DataView(buf.buffer)
  view.setUint32(paddedLen - 8, Math.floor(bitLen / 0x100000000), false)
  view.setUint32(paddedLen - 4, bitLen >>> 0, false)

  let h0 = 0x6a09e667
  let h1 = 0xbb67ae85
  let h2 = 0x3c6ef372
  let h3 = 0xa54ff53a
  let h4 = 0x510e527f
  let h5 = 0x9b05688c
  let h6 = 0x1f83d9ab
  let h7 = 0x5be0cd19
  const w = new Uint32Array(64)

  const rotr = (x: number, n: number): number => (x >>> n) | (x << (32 - n))

  for (let offset = 0; offset < paddedLen; offset += 64) {
    for (let i = 0; i < 16; i += 1) {
      w[i] = view.getUint32(offset + i * 4, false)
    }
    for (let i = 16; i < 64; i += 1) {
      const s0 = rotr(w[i - 15] ?? 0, 7) ^ rotr(w[i - 15] ?? 0, 18) ^ ((w[i - 15] ?? 0) >>> 3)
      const s1 = rotr(w[i - 2] ?? 0, 17) ^ rotr(w[i - 2] ?? 0, 19) ^ ((w[i - 2] ?? 0) >>> 10)
      w[i] = ((w[i - 16] ?? 0) + s0 + (w[i - 7] ?? 0) + s1) >>> 0
    }
    let a = h0
    let b = h1
    let c = h2
    let d = h3
    let e = h4
    let f = h5
    let g = h6
    let h = h7
    for (let i = 0; i < 64; i += 1) {
      const s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)
      const ch = (e & f) ^ (~e & g)
      const t1 = (h + s1 + ch + (SHA256_K[i] ?? 0) + (w[i] ?? 0)) >>> 0
      const s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)
      const maj = (a & b) ^ (a & c) ^ (b & c)
      const t2 = (s0 + maj) >>> 0
      h = g
      g = f
      f = e
      e = (d + t1) >>> 0
      d = c
      c = b
      b = a
      a = (t1 + t2) >>> 0
    }
    h0 = (h0 + a) >>> 0
    h1 = (h1 + b) >>> 0
    h2 = (h2 + c) >>> 0
    h3 = (h3 + d) >>> 0
    h4 = (h4 + e) >>> 0
    h5 = (h5 + f) >>> 0
    h6 = (h6 + g) >>> 0
    h7 = (h7 + h) >>> 0
  }

  return [h0, h1, h2, h3, h4, h5, h6, h7]
    .map((n) => n.toString(16).padStart(8, "0"))
    .join("")
}

/** Compute a deterministic, runtime-portable SHA-256 hex digest for action input caching. */
export function hashInput(value: unknown): string {
  const encoded = canonicalString(stripUnresolved(value), { stripNullish: false })
  return `sha256:${sha256Hex(encoded)}`
}
