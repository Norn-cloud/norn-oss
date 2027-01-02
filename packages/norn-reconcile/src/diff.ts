import { Duration, Effect, Layer, Redacted } from "effect"

/** Required fields: `id`. Optional fields: `type`. */
export interface DeletedItem {
  readonly id: string
  readonly type?: string | undefined
}

/** Required fields: `action`. Optional fields: `stables`. */
export interface NoopDiff {
  readonly action: "noop"
  readonly stables?: readonly string[] | undefined
}

/** Required fields: `action`. Optional fields: `stables`, `deletes`. */
export interface UpdateDiff {
  readonly action: "update"
  readonly stables?: readonly string[] | undefined
  readonly deletes?: readonly DeletedItem[] | undefined
}

/** Required fields: `action`. Optional fields: `deleteFirst`. */
export interface ReplaceDiff {
  readonly action: "replace"
  readonly deleteFirst?: boolean | undefined
}

export type Diff = NoopDiff | UpdateDiff | ReplaceDiff

/** Required fields: `sid`, `tag`, `data`. */
export interface BindingEntry {
  readonly sid: string
  readonly tag: string
  readonly data: unknown
}

export type BindingAction = "create" | "update" | "delete" | "noop"

/** Required fields: `sid`, `tag`, `action`. Optional fields: `old`, `next`. */
export interface BindingDiff {
  readonly sid: string
  readonly tag: string
  readonly action: BindingAction
  readonly old?: BindingEntry | undefined
  readonly next?: BindingEntry | undefined
}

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
  ancestors: Set<object>,
  memo: Map<object, unknown>,
  state: { sawCycle: boolean },
): unknown {
  if (value === null || value === undefined) return value
  if (typeof value === "function" || typeof value === "symbol") return undefined
  if (typeof value !== "object") return value
  if (isPreservedOpaque(value)) return value

  if (mode === "unresolved" && isExprLike(value)) return undefined
  if (isEffectOrLayerLike(value)) return undefined
  if (mode === "effects" && isExprLike(value)) return value

  if (ancestors.has(value)) {
    state.sawCycle = true
    return undefined
  }
  if (memo.has(value)) {
    return memo.get(value)
  }

  if (Array.isArray(value)) {
    const prevSawCycle = state.sawCycle
    state.sawCycle = false
    ancestors.add(value)
    const out: unknown[] = []
    for (let i = 0; i < value.length; i += 1) {
      out.push(stripWalk(value[i], mode, ancestors, memo, state))
    }
    ancestors.delete(value)
    const subSawCycle = state.sawCycle
    state.sawCycle = prevSawCycle || subSawCycle
    if (!subSawCycle) {
      memo.set(value, out)
    }
    return out
  }

  if (!isPlainObject(value)) {
    return undefined
  }

  const prevSawCycle = state.sawCycle
  state.sawCycle = false
  ancestors.add(value)
  const out: Record<string, unknown> = {}
  const keys = Object.keys(value)
  for (let i = 0; i < keys.length; i += 1) {
    const key = keys[i]!
    const cleaned = stripWalk(value[key], mode, ancestors, memo, state)
    if (cleaned !== undefined) {
      defineOwnProperty(out, key, cleaned)
    }
  }
  ancestors.delete(value)
  const subSawCycle = state.sawCycle
  state.sawCycle = prevSawCycle || subSawCycle
  if (!subSawCycle) {
    memo.set(value, out)
  }
  return out
}

export function stripUnresolved<T>(value: T): T {
  return stripWalk(value, "unresolved", new Set(), new Map(), { sawCycle: false }) as T
}

export function stripEffects<T>(value: T): T {
  return stripWalk(value, "effects", new Set(), new Map(), { sawCycle: false }) as T
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = ""
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i] ?? 0)
  }
  return btoa(binary)
}

/** Optional fields: `stripNullish`. */
export interface CanonicalizeOptions {
  readonly stripNullish?: boolean | undefined
}

function isCanonicalOmitted(value: unknown, stripNullish: boolean): boolean {
  return (
    value === undefined ||
    typeof value === "function" ||
    typeof value === "symbol" ||
    (stripNullish && value === null)
  )
}

function canonicalWalk(
  value: unknown,
  stripNullish: boolean,
  ancestors: Set<object>,
  memo: Map<object, unknown>,
  state: { sawCycle: boolean },
): unknown {
  if (value === undefined || typeof value === "function" || typeof value === "symbol") {
    return undefined
  }
  if (value === null) return stripNullish ? undefined : null
  if (typeof value === "bigint") return { __nornType: "bigint", value: value.toString() }
  if (typeof value === "number") {
    if (Number.isNaN(value)) return { __nornType: "number", value: "NaN" }
    if (value === Number.POSITIVE_INFINITY) return { __nornType: "number", value: "Infinity" }
    if (value === Number.NEGATIVE_INFINITY) return { __nornType: "number", value: "-Infinity" }
    if (Object.is(value, -0)) return 0
    return value
  }
  if (typeof value !== "object") return value

  if (Redacted.isRedacted(value)) {
    return {
      __nornType: "redacted",
      value: canonicalWalk(Redacted.value(value), stripNullish, ancestors, memo, state),
    }
  }
  if (Duration.isDuration(value)) {
    return {
      __nornType: "duration",
      nanos: Duration.toNanos(value)?.toString() ?? "infinity",
    }
  }
  if (value instanceof Date) {
    return {
      __nornType: "date",
      iso: Number.isNaN(value.getTime()) ? "Invalid Date" : value.toISOString(),
    }
  }
  if (value instanceof Uint8Array) {
    return { __nornType: "bytes", base64: bytesToBase64(value) }
  }

  if (ancestors.has(value)) {
    state.sawCycle = true
    return { __nornType: "cycle" }
  }
  if (memo.has(value)) {
    return memo.get(value)
  }

  if (Array.isArray(value)) {
    const prevSawCycle = state.sawCycle
    state.sawCycle = false
    ancestors.add(value)
    const out: unknown[] = []
    for (let i = 0; i < value.length; i += 1) {
      const normalized = canonicalWalk(value[i], stripNullish, ancestors, memo, state)
      out.push(normalized === undefined ? null : normalized)
    }
    ancestors.delete(value)
    const subSawCycle = state.sawCycle
    state.sawCycle = prevSawCycle || subSawCycle
    if (!subSawCycle) {
      memo.set(value, out)
    }
    return out
  }

  const prevSawCycle = state.sawCycle
  state.sawCycle = false
  ancestors.add(value)
  const keys = Object.keys(value).sort()
  const out: Record<string, unknown> = {}
  const rec = value as Record<string, unknown>
  for (let i = 0; i < keys.length; i += 1) {
    const key = keys[i]!
    const normalized = canonicalWalk(rec[key], stripNullish, ancestors, memo, state)
    if (normalized !== undefined) {
      defineOwnProperty(out, key, normalized)
    }
  }
  ancestors.delete(value)
  const subSawCycle = state.sawCycle
  state.sawCycle = prevSawCycle || subSawCycle
  const wrapped: unknown = Object.hasOwn(out, "__nornType")
    ? { __nornType: "object", value: out }
    : out
  if (!subSawCycle) {
    memo.set(value, wrapped)
  }
  return wrapped
}

export function canonicalize(value: unknown, options?: CanonicalizeOptions): unknown {
  return canonicalWalk(value, options?.stripNullish === true, new Set(), new Map(), { sawCycle: false })
}

export function canonicalString(value: unknown, options?: CanonicalizeOptions): string {
  const normalized = canonicalize(value, options)
  return JSON.stringify(normalized) ?? "undefined"
}

function hasEqualPair(
  equalPairs: Map<object, object | Set<object>>,
  a: object,
  b: object,
): boolean {
  const entry = equalPairs.get(a)
  if (entry === undefined) return false
  if (entry instanceof Set) return entry.has(b)
  return entry === b
}

function recordEqualPair(
  equalPairs: Map<object, object | Set<object>>,
  a: object,
  b: object,
): void {
  const entry = equalPairs.get(a)
  if (entry === undefined) {
    equalPairs.set(a, b)
    return
  }
  if (entry === b) return
  if (entry instanceof Set) {
    entry.add(b)
    return
  }
  equalPairs.set(a, new Set<object>([entry, b]))
}

function deepEqualWalk(
  a: unknown,
  b: unknown,
  stripNullish: boolean,
  ancestorsA: Set<object>,
  ancestorsB: Set<object>,
  equalPairs: Map<object, object | Set<object>>,
  state: { sawCycle: boolean },
): boolean {
  const aOmitted = isCanonicalOmitted(a, stripNullish)
  const bOmitted = isCanonicalOmitted(b, stripNullish)
  if (aOmitted || bOmitted) {
    return aOmitted && bOmitted
  }

  if (a === null || b === null) {
    return a === b
  }

  const typeA = typeof a
  const typeB = typeof b
  if (typeA !== "object" || typeB !== "object") {
    if (typeA !== typeB) return false
    if (typeA === "number") {
      if (a === b) return true
      return Number.isNaN(a as number) && Number.isNaN(b as number)
    }
    return a === b
  }

  const objA = a as object
  const objB = b as object

  const protoA: unknown = Object.getPrototypeOf(objA)
  const protoB: unknown = Object.getPrototypeOf(objB)
  const bothPlain =
    (protoA === Object.prototype || protoA === null) &&
    (protoB === Object.prototype || protoB === null)

  if (!bothPlain) {
    const aRed = Redacted.isRedacted(objA)
    const bRed = Redacted.isRedacted(objB)
    if (aRed || bRed) {
      if (!aRed || !bRed) return false
      return deepEqualWalk(
        Redacted.value(objA),
        Redacted.value(objB),
        stripNullish,
        ancestorsA,
        ancestorsB,
        equalPairs,
        state,
      )
    }

    const aDur = Duration.isDuration(objA)
    const bDur = Duration.isDuration(objB)
    if (aDur || bDur) {
      if (!aDur || !bDur) return false
      if (objA === objB) return true
      return Duration.equals(objA, objB)
    }

    const aDate = objA instanceof Date
    const bDate = objB instanceof Date
    if (aDate || bDate) {
      if (!aDate || !bDate) return false
      if (objA === objB) return true
      const ta = objA.getTime()
      const tb = objB.getTime()
      return ta === tb || (Number.isNaN(ta) && Number.isNaN(tb))
    }

    const aBytes = objA instanceof Uint8Array
    const bBytes = objB instanceof Uint8Array
    if (aBytes || bBytes) {
      if (!aBytes || !bBytes) return false
      if (objA === objB) return true
      if (objA.length !== objB.length) return false
      for (let i = 0; i < objA.length; i += 1) {
        if (objA[i] !== objB[i]) return false
      }
      return true
    }
  }

  const aCyc = ancestorsA.has(objA)
  const bCyc = ancestorsB.has(objB)
  if (aCyc || bCyc) {
    state.sawCycle = true
    return aCyc && bCyc
  }

  if (hasEqualPair(equalPairs, objA, objB)) {
    return true
  }

  const aArr = Array.isArray(objA)
  const bArr = Array.isArray(objB)
  if (aArr || bArr) {
    if (!aArr || !bArr) return false
    const arrA = objA as readonly unknown[]
    const arrB = objB as readonly unknown[]
    if (arrA.length !== arrB.length) return false
    const prevSawCycle = state.sawCycle
    state.sawCycle = false
    ancestorsA.add(objA)
    ancestorsB.add(objB)
    let matched = true
    for (let i = 0; i < arrA.length; i += 1) {
      const ia = isCanonicalOmitted(arrA[i], stripNullish) ? null : arrA[i]
      const ib = isCanonicalOmitted(arrB[i], stripNullish) ? null : arrB[i]
      if (ia === null || ib === null) {
        if (ia !== ib) {
          matched = false
          break
        }
      } else if (!deepEqualWalk(ia, ib, stripNullish, ancestorsA, ancestorsB, equalPairs, state)) {
        matched = false
        break
      }
    }
    ancestorsA.delete(objA)
    ancestorsB.delete(objB)
    const subSawCycle = state.sawCycle
    state.sawCycle = prevSawCycle || subSawCycle
    if (matched && !subSawCycle) {
      recordEqualPair(equalPairs, objA, objB)
    }
    return matched
  }

  const recA = objA as Record<string, unknown>
  const recB = objB as Record<string, unknown>
  const keysA = Object.keys(recA)
  const keysB = Object.keys(recB)
  const prevSawCycle = state.sawCycle
  state.sawCycle = false
  ancestorsA.add(objA)
  ancestorsB.add(objB)
  let matched = true
  let countA = 0
  for (let i = 0; i < keysA.length; i += 1) {
    const key = keysA[i]!
    const valA = recA[key]
    if (isCanonicalOmitted(valA, stripNullish)) continue
    countA += 1
    if (!Object.prototype.propertyIsEnumerable.call(recB, key)) {
      matched = false
      break
    }
    const valB = recB[key]
    if (isCanonicalOmitted(valB, stripNullish)) {
      matched = false
      break
    }
    if (!deepEqualWalk(valA, valB, stripNullish, ancestorsA, ancestorsB, equalPairs, state)) {
      matched = false
      break
    }
  }
  if (matched && !(countA === keysA.length && countA === keysB.length)) {
    let countB = 0
    for (let i = 0; i < keysB.length; i += 1) {
      const key = keysB[i]!
      if (!isCanonicalOmitted(recB[key], stripNullish)) {
        countB += 1
        if (countB > countA) {
          matched = false
          break
        }
      }
    }
    if (countB !== countA) {
      matched = false
    }
  }
  ancestorsA.delete(objA)
  ancestorsB.delete(objB)
  const subSawCycle = state.sawCycle
  state.sawCycle = prevSawCycle || subSawCycle
  if (matched && !subSawCycle) {
    recordEqualPair(equalPairs, objA, objB)
  }
  return matched
}

export function deepEqual(
  a: unknown,
  b: unknown,
  options?: CanonicalizeOptions,
): boolean {
  if (Object.is(a, b)) return true
  const stripNullish = options?.stripNullish === true
  const aOmitted = isCanonicalOmitted(a, stripNullish)
  const bOmitted = isCanonicalOmitted(b, stripNullish)
  if (aOmitted || bOmitted) return aOmitted && bOmitted
  if (a === null || b === null) return a === b
  const typeA = typeof a
  const typeB = typeof b
  if (typeA !== "object" || typeB !== "object") {
    if (typeA !== typeB) return false
    if (typeA === "number") {
      return a === b || (Number.isNaN(a as number) && Number.isNaN(b as number))
    }
    return a === b
  }
  return deepEqualWalk(
    a,
    b,
    stripNullish,
    new Set(),
    new Set(),
    new Map(),
    { sawCycle: false },
  )
}

function containsExprWalk(value: unknown, visited: Set<object>): boolean {
  if (value === null || value === undefined || typeof value !== "object") return false
  if (isExprLike(value)) return true
  if (isPreservedOpaque(value) || isEffectOrLayerLike(value) || visited.has(value)) return false
  visited.add(value)
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) {
      if (containsExprWalk(value[i], visited)) return true
    }
    return false
  }
  if (!isPlainObject(value)) return false
  const keys = Object.keys(value)
  for (let i = 0; i < keys.length; i += 1) {
    if (containsExprWalk(value[keys[i]!], visited)) return true
  }
  return false
}

export function havePropsChanged(olds: unknown, news: unknown): boolean {
  if (containsExprWalk(news, new Set())) return true
  return !deepEqual(stripUnresolved(olds), stripUnresolved(news), { stripNullish: false })
}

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

export function hashInput(value: unknown): string {
  const encoded = canonicalString(stripUnresolved(value), { stripNullish: false })
  return `sha256:${sha256Hex(encoded)}`
}
