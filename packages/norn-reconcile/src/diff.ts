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
      out[key] = cleaned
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
      out[key] = normalized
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

/**
 * Default property diff predicate: returns true when desired props differ from prior props
 * after stripping unresolved/Effect leaves and treating omitted/nullish fields symmetrically.
 */
export function havePropsChanged(olds: unknown, news: unknown): boolean {
  return !deepEqual(stripUnresolved(olds), stripUnresolved(news), { stripNullish: true })
}

/** Compute a deterministic hex digest for action input caching and change detection. */
export function hashInput(value: unknown): string {
  const encoded = canonicalString(stripUnresolved(value), { stripNullish: false })
  const hasher = new Bun.CryptoHasher("sha256")
  hasher.update(encoded)
  return `sha256:${hasher.digest("hex")}`
}
