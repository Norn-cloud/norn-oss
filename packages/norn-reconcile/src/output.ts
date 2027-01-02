import { Context, Data, Deferred, Duration, Effect, Exit, Layer, Redacted } from "effect"
import { deepEqual, EXPR_SYMBOL, hashInput } from "./diff.ts"
import type { FQN } from "./fqn.ts"
import type { ProviderMode } from "./state.ts"

/** Required fields: `fqn`, `attr`, `path`, `computed`. */
export interface RecordedRef {
  readonly fqn: FQN
  readonly attr: readonly string[]
  readonly path: readonly (string | number)[]
  readonly computed: boolean
}

/** Optional fields: `props`, `bindings`. */
export interface PersistedRefs {
  readonly props?: readonly RecordedRef[] | undefined
  readonly bindings?: Readonly<Record<string, readonly RecordedRef[]>> | undefined
}

/** Required fields: `getOrCompute`, `get`, `has`, `clear`, `size`. */
export interface ArtifactStoreShape {
  readonly getOrCompute: <A, E>(
    key: string,
    compute: () => Effect.Effect<A, E>,
  ) => Effect.Effect<A, E>
  readonly get: (key: string) => Effect.Effect<unknown>
  readonly has: (key: string) => Effect.Effect<boolean>
  readonly clear: Effect.Effect<void>
  readonly size: Effect.Effect<number>
}

export class ArtifactStore extends Context.Service<ArtifactStore, ArtifactStoreShape>()(
  "@norn/reconcile/ArtifactStore",
) {}

/** Required fields: `store`, `layer`. */
export interface ArtifactStoreHandle {
  readonly store: ArtifactStoreShape
  readonly layer: Layer.Layer<ArtifactStore>
}

export const makeArtifactStore: Effect.Effect<ArtifactStoreHandle> = Effect.sync(() => {
  const inflight = new Map<string, Deferred.Deferred<unknown, unknown>>()
  const values = new Map<string, unknown>()

  const store: ArtifactStoreShape = {
    getOrCompute: <A, E>(
      key: string,
      compute: () => Effect.Effect<A, E>,
    ): Effect.Effect<A, E> =>
      Effect.uninterruptibleMask((restore) =>
        Effect.suspend(() => {
          if (values.has(key)) {
            return Effect.succeed(values.get(key) as A)
          }
          const existing = inflight.get(key)
          if (existing !== undefined) {
            return restore(Deferred.await(existing) as Effect.Effect<A, E>)
          }
          const gate = Deferred.makeUnsafe<unknown, unknown>()
          inflight.set(key, gate)
          return restore(Effect.suspend(compute)).pipe(
            Effect.onExit((exit) => {
              if (inflight.get(key) === gate) {
                inflight.delete(key)
              }
              if (Exit.isSuccess(exit)) {
                values.set(key, exit.value)
                return Deferred.succeed(gate, exit.value).pipe(Effect.asVoid)
              }
              return Deferred.failCause(gate, exit.cause).pipe(Effect.asVoid)
            }),
          )
        }),
      ),

    get: (key) => Effect.sync(() => values.get(key)),
    has: (key) => Effect.sync(() => values.has(key)),
    clear: Effect.sync(() => {
      inflight.clear()
      values.clear()
    }),
    size: Effect.sync(() => values.size),
  }

  return {
    store,
    layer: Layer.succeed(ArtifactStore, store),
  }
})

/** Required fields: `kind`, `fqn`. Optional fields: `stables`, `_type`. */
export interface ResourceExpr<A = Record<string, unknown>> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "resource"
  readonly fqn: FQN
  readonly stables?: Readonly<Record<string, unknown>> | undefined
  readonly _type?: () => A
}

/** Required fields: `kind`, `base`, `key`. Optional fields: `_type`. */
export interface PropExpr<A = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "prop"
  readonly base: OutputExpr<unknown>
  readonly key: string
  readonly _type?: () => A
}

/** Required fields: `kind`, `base`, `fn`. Optional fields: `_type`. */
export interface ApplyExpr<A = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "apply"
  readonly base: OutputExpr<unknown>
  readonly fn: (value: unknown) => A
  readonly _type?: () => A
}

/** Required fields: `kind`, `base`, `fn`. Optional fields: `_type`. */
export interface FlatMapExpr<A = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "flatMap"
  readonly base: OutputExpr<unknown>
  readonly fn: (value: unknown) => A | OutputExpr<A>
  readonly _type?: () => A
}

/** Required fields: `kind`, `items`. Optional fields: `_type`. */
export interface AllExpr<A = readonly unknown[]> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "all"
  readonly items: readonly OutputExpr<unknown>[]
  readonly _type?: () => A
}

/** Required fields: `kind`, `value`. Optional fields: `_type`. */
export interface LiteralExpr<A = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "literal"
  readonly value: A
  readonly _type?: () => A
}

/** Required fields: `kind`, `fqn`. Optional fields: `stack`, `stage`, `bound`, `_type`. */
export interface RefExpr<A = Record<string, unknown>> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "ref"
  readonly fqn: FQN
  readonly stack?: string | undefined
  readonly stage?: string | undefined
  readonly bound?: boolean | undefined
  readonly _type?: () => A
}

/** Required fields: `kind`, `effect`, `cacheKey`. Optional fields: `base`, `_type`. */
export interface EffectExpr<A = unknown, E = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "effect"
  readonly base?: OutputExpr<unknown> | undefined
  readonly effect: (input: unknown) => Effect.Effect<A, E>
  readonly cacheKey: string
  readonly _type?: () => A
}

/** Required fields: `kind`, `stack`. Optional fields: `stage`, `_type`. */
export interface StackRefExpr<A = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "stackRef"
  readonly stack: string
  readonly stage?: string | undefined
  readonly _type?: () => A
}

/** Required fields: `kind`, `resourceType`, `query`. Optional fields: `mode`, `identityKeys`, `_type`. */
export interface LookupExpr<A = Record<string, unknown>> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "lookup"
  readonly resourceType: string
  readonly query: unknown
  readonly mode?: ProviderMode | undefined
  readonly identityKeys?: readonly string[] | undefined
  readonly _type?: () => A
}

export type OutputExpr<A = unknown> =
  | ResourceExpr<A>
  | PropExpr<A>
  | ApplyExpr<A>
  | FlatMapExpr<A>
  | AllExpr<A>
  | LiteralExpr<A>
  | RefExpr<A>
  | EffectExpr<A, unknown>
  | StackRefExpr<A>
  | LookupExpr<A>

export type Input<A> = A | OutputExpr<A>

export class UnresolvedOutputError extends Data.TaggedError("UnresolvedOutputError")<{
  readonly fqn: FQN
  readonly message: string
}> {}

export class InvalidReferenceError extends Data.TaggedError("InvalidReferenceError")<{
  readonly fqn: FQN
  readonly stack?: string | undefined
  readonly stage?: string | undefined
  readonly message: string
}> {}

export class LookupNotFoundError extends Data.TaggedError("LookupNotFoundError")<{
  readonly resourceType: string
  readonly query: unknown
  readonly message: string
}> {}

const PROXY_TARGET_SYMBOL: unique symbol = Symbol.for("@norn/reconcile/OutputProxyTarget")

type ReservedExprKey =
  | "kind"
  | "fqn"
  | "stables"
  | "base"
  | "key"
  | "fn"
  | "items"
  | "value"
  | "stack"
  | "stage"
  | "bound"
  | "effect"
  | "cacheKey"
  | "resourceType"
  | "query"
  | "mode"
  | "identityKeys"
  | "_type"
  | "then"
  | "toJSON"
  | "valueOf"
  | "toString"
  | "toLocaleString"
  | "hasOwnProperty"
  | "isPrototypeOf"
  | "propertyIsEnumerable"
  | "constructor"
  | "__proto__"

type ProxyChainedFields<A> = [A] extends [readonly unknown[]]
  ? unknown
  : [A] extends [Record<string, unknown>]
    ? {
        readonly [K in keyof A as string extends K
          ? never
          : K extends string
            ? K extends ReservedExprKey
              ? never
              : K
            : never]: OutputProxy<A[K], PropExpr<A[K]>>
      }
    : unknown

export type OutputProxy<A, E extends OutputExpr<A> = OutputExpr<A>> = E & ProxyChainedFields<A>

const NON_CHAINABLE_PROPERTIES: ReadonlySet<string> = new Set([
  "then",
  "toJSON",
  "valueOf",
  "toString",
  "constructor",
  "__proto__",
  "prototype",
])

export function unwrapOutputExpr<A>(expr: OutputExpr<A>): OutputExpr<A> {
  const rec = expr as unknown as Record<symbol, unknown>
  const inner = rec[PROXY_TARGET_SYMBOL]
  return isExpr(inner) ? (inner as OutputExpr<A>) : expr
}

export function outputProxy<A, E extends OutputExpr<A> = OutputExpr<A>>(
  expr: E,
): OutputProxy<A, E> {
  const raw = unwrapOutputExpr(expr) as E
  const proxy = new Proxy(raw as unknown as Record<PropertyKey, unknown>, {
    get(target, propKey, receiver) {
      if (propKey === PROXY_TARGET_SYMBOL) return target
      if (propKey === EXPR_SYMBOL) return true
      if (typeof propKey === "symbol") {
        return Reflect.get(target, propKey, receiver)
      }
      if (
        NON_CHAINABLE_PROPERTIES.has(propKey) ||
        propKey in Object.prototype ||
        Object.prototype.hasOwnProperty.call(target, propKey)
      ) {
        return Reflect.get(target, propKey, receiver)
      }
      return outputProxy(prop(target as unknown as OutputExpr<unknown>, propKey))
    },
  })
  return proxy as unknown as OutputProxy<A, E>
}

let nextEffectExprCounter = 0

export function isExpr(value: unknown): value is OutputExpr<unknown> {
  return typeof value === "object" && value !== null && EXPR_SYMBOL in value
}

export function resourceOutput<A = Record<string, unknown>>(
  fqn: FQN,
  stables?: Readonly<Record<string, unknown>>,
): ResourceExpr<A> {
  return stables === undefined
    ? { [EXPR_SYMBOL]: true, kind: "resource", fqn }
    : { [EXPR_SYMBOL]: true, kind: "resource", fqn, stables }
}

export function prop<A = unknown>(base: OutputExpr<unknown>, key: string): PropExpr<A> {
  return { [EXPR_SYMBOL]: true, kind: "prop", base: unwrapOutputExpr(base), key }
}

export function mapOutput<I, O>(base: OutputExpr<I>, fn: (value: I) => O): ApplyExpr<O> {
  return {
    [EXPR_SYMBOL]: true,
    kind: "apply",
    base: unwrapOutputExpr(base),
    fn: (value: unknown) => fn(value as I),
  }
}

export function flatMapOutput<I, O>(
  base: OutputExpr<I>,
  fn: (value: I) => O | OutputExpr<O>,
): OutputProxy<O, FlatMapExpr<O>> {
  return outputProxy<O, FlatMapExpr<O>>({
    [EXPR_SYMBOL]: true,
    kind: "flatMap",
    base: unwrapOutputExpr(base),
    fn: (value: unknown) => fn(value as I),
  })
}

export function allOutputs<const T extends readonly OutputExpr<unknown>[]>(
  items: T,
): AllExpr<readonly unknown[]> {
  return {
    [EXPR_SYMBOL]: true,
    kind: "all",
    items: items.map((item) => unwrapOutputExpr(item)),
  }
}

export function literalOutput<A>(value: A): LiteralExpr<A> {
  return { [EXPR_SYMBOL]: true, kind: "literal", value }
}

export function refOutput<A = Record<string, unknown>>(
  fqn: FQN,
  options?: { readonly stack?: string | undefined; readonly stage?: string | undefined },
): RefExpr<A> {
  return {
    [EXPR_SYMBOL]: true,
    kind: "ref",
    fqn,
    ...(options?.stack !== undefined ? { stack: options.stack } : {}),
    ...(options?.stage !== undefined ? { stage: options.stage } : {}),
  }
}

export function bindRefExpr<A>(ref: RefExpr<A>): RefExpr<A> {
  const raw = unwrapOutputExpr(ref) as RefExpr<A>
  return { ...raw, bound: true }
}

export function interpolate(
  strings: TemplateStringsArray,
  ...values: readonly unknown[]
): OutputExpr<string> {
  const hasExpr = values.some((v) => isExpr(v))
  if (!hasExpr) {
    let out = strings[0] ?? ""
    for (let i = 0; i < values.length; i += 1) {
      out += String(values[i]) + (strings[i + 1] ?? "")
    }
    return literalOutput(out)
  }

  const exprItems: OutputExpr<unknown>[] = values.map((v) =>
    isExpr(v) ? unwrapOutputExpr(v) : literalOutput(v),
  )
  return mapOutput(allOutputs(exprItems), (resolved) => {
    let out = strings[0] ?? ""
    for (let i = 0; i < resolved.length; i += 1) {
      out += String(resolved[i]) + (strings[i + 1] ?? "")
    }
    return out
  })
}

export function effectOutput<A, E = never>(
  effect: Effect.Effect<A, E>,
  options?: { readonly cacheKey?: string | undefined },
): OutputProxy<A, EffectExpr<A, E>> {
  const cacheKey = options?.cacheKey ?? `effect#auto:${++nextEffectExprCounter}`
  return outputProxy<A, EffectExpr<A, E>>({
    [EXPR_SYMBOL]: true,
    kind: "effect",
    effect: () => effect,
    cacheKey,
  })
}

export function mapEffectOutput<I, O, E = never>(
  base: OutputExpr<I>,
  fn: (value: I) => Effect.Effect<O, E>,
  options?: { readonly cacheKey?: string | undefined },
): OutputProxy<O, EffectExpr<O, E>> {
  const cacheKey = options?.cacheKey ?? `mapEffect#auto:${++nextEffectExprCounter}`
  return outputProxy<O, EffectExpr<O, E>>({
    [EXPR_SYMBOL]: true,
    kind: "effect",
    base: unwrapOutputExpr(base),
    effect: (value: unknown) => fn(value as I),
    cacheKey,
  })
}

export function stackOutputRef<A = unknown>(
  stack: string,
  options?: { readonly stage?: string | undefined },
): OutputProxy<A, StackRefExpr<A>> {
  return outputProxy<A, StackRefExpr<A>>({
    [EXPR_SYMBOL]: true,
    kind: "stackRef",
    stack,
    ...(options?.stage !== undefined ? { stage: options.stage } : {}),
  })
}

export function lookupOutput<
  A extends Record<string, unknown> = Record<string, unknown>,
  P = unknown,
>(
  resourceType: string,
  query: P,
  options?: {
    readonly mode?: ProviderMode | undefined
    readonly identityKeys?: readonly string[] | undefined
  },
): OutputProxy<A, LookupExpr<A>> {
  return outputProxy<A, LookupExpr<A>>({
    [EXPR_SYMBOL]: true,
    kind: "lookup",
    resourceType,
    query,
    ...(options?.mode !== undefined ? { mode: options.mode } : {}),
    ...(options?.identityKeys !== undefined ? { identityKeys: options.identityKeys } : {}),
  })
}

export function effectExprCacheKey(expr: EffectExpr<unknown, unknown>, resolvedBase: unknown): string {
  return expr.base === undefined
    ? `effect:${expr.cacheKey}`
    : `effect:${expr.cacheKey}:${hashInput(resolvedBase)}`
}

const DEFAULT_PRIMARY_IDENTITY_KEYS: readonly string[] = ["id", "arn", "urn", "physicalId"]

function isNonEmptyIdentityValue(value: unknown): boolean {
  if (value === null || value === undefined) return false
  if (typeof value === "string") return value.length > 0
  return true
}

export function matchesManagedResourceAttr(
  persistedAttr: Record<string, unknown>,
  lookupResult: Record<string, unknown>,
  identityKeys?: readonly string[] | undefined,
): boolean {
  const explicitKeys = identityKeys
  if (explicitKeys !== undefined && explicitKeys.length > 0) {
    for (const key of explicitKeys) {
      if (
        Object.hasOwn(persistedAttr, key) &&
        Object.hasOwn(lookupResult, key) &&
        isNonEmptyIdentityValue(persistedAttr[key]) &&
        isNonEmptyIdentityValue(lookupResult[key]) &&
        deepEqual(persistedAttr[key], lookupResult[key])
      ) {
        return true
      }
    }
    return false
  }

  let comparedPrimary = false
  for (const key of DEFAULT_PRIMARY_IDENTITY_KEYS) {
    if (!Object.hasOwn(persistedAttr, key) || !Object.hasOwn(lookupResult, key)) continue
    const a = persistedAttr[key]
    const b = lookupResult[key]
    if (isNonEmptyIdentityValue(a) && isNonEmptyIdentityValue(b)) {
      comparedPrimary = true
      if (a === b) return true
    }
  }
  if (!comparedPrimary) {
    const aName = Object.hasOwn(persistedAttr, "name") ? persistedAttr.name : undefined
    const bName = Object.hasOwn(lookupResult, "name") ? lookupResult.name : undefined
    if (typeof aName === "string" && aName.length > 0 && aName === bName) {
      return true
    }
    if (
      Object.values(persistedAttr).some(isNonEmptyIdentityValue) &&
      deepEqual(persistedAttr, lookupResult)
    ) {
      return true
    }
  }
  return false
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

function isOpaqueLeaf(value: object): boolean {
  return (
    value instanceof Date ||
    value instanceof Uint8Array ||
    Duration.isDuration(value) ||
    Redacted.isRedacted(value)
  )
}

function isPlainRecord(value: object): value is Record<string, unknown> {
  const proto: unknown = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function isResolvedWalk(value: unknown, visited: Set<object>): boolean {
  if (value === null || value === undefined || typeof value !== "object") return true
  if (isExpr(value)) return false
  if (isOpaqueLeaf(value)) return true
  if (visited.has(value)) return true

  visited.add(value)

  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) {
      if (!isResolvedWalk(value[i], visited)) return false
    }
    return true
  }

  if (!isPlainRecord(value)) return true

  const keys = Object.keys(value)
  for (let i = 0; i < keys.length; i += 1) {
    if (!isResolvedWalk(value[keys[i]!], visited)) return false
  }
  return true
}

export function isResolved(value: unknown): boolean {
  return isResolvedWalk(value, new Set())
}

function collectUpstreamFromExpr(
  rawExpr: OutputExpr<unknown>,
  out: Set<FQN>,
  visited: Set<object>,
): void {
  const expr = unwrapOutputExpr(rawExpr)
  switch (expr.kind) {
    case "resource":
      out.add(expr.fqn)
      return
    case "ref":
      if (expr.bound === true) {
        out.add(expr.fqn)
      }
      return
    case "prop":
    case "apply":
    case "flatMap":
      collectUpstreamFromExpr(expr.base, out, visited)
      return
    case "all":
      for (const item of expr.items) {
        collectUpstreamFromExpr(item, out, visited)
      }
      return
    case "literal":
      collectUpstreamWalk(expr.value, out, visited)
      return
    case "effect":
      if (expr.base !== undefined) {
        collectUpstreamFromExpr(expr.base, out, visited)
      }
      return
    case "lookup":
      collectUpstreamWalk(expr.query, out, visited)
      return
    case "stackRef":
      return
  }
}

function collectUpstreamWalk(
  value: unknown,
  out: Set<FQN>,
  visited: Set<object>,
): void {
  if (value === null || value === undefined || typeof value !== "object") return
  if (isExpr(value)) {
    collectUpstreamFromExpr(value, out, visited)
    return
  }
  if (isOpaqueLeaf(value) || visited.has(value)) return

  visited.add(value)

  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) {
      collectUpstreamWalk(value[i], out, visited)
    }
    return
  }

  if (!isPlainRecord(value)) return

  const keys = Object.keys(value)
  for (let i = 0; i < keys.length; i += 1) {
    collectUpstreamWalk(value[keys[i]!], out, visited)
  }
}

export function collectUpstream(value: unknown): ReadonlySet<FQN> {
  const out = new Set<FQN>()
  collectUpstreamWalk(value, out, new Set())
  return out
}

function collectRefsFromExpr(
  rawExpr: OutputExpr<unknown>,
  out: RefExpr<unknown>[],
  visited: Set<object>,
): void {
  const expr = unwrapOutputExpr(rawExpr)
  switch (expr.kind) {
    case "ref":
      out.push(expr)
      return
    case "prop":
    case "apply":
    case "flatMap":
      collectRefsFromExpr(expr.base, out, visited)
      return
    case "all":
      for (const item of expr.items) {
        collectRefsFromExpr(item, out, visited)
      }
      return
    case "literal":
      collectRefsWalk(expr.value, out, visited)
      return
    case "effect":
      if (expr.base !== undefined) {
        collectRefsFromExpr(expr.base, out, visited)
      }
      return
    case "lookup":
      collectRefsWalk(expr.query, out, visited)
      return
    case "resource":
    case "stackRef":
      return
  }
}

function collectRefsWalk(
  value: unknown,
  out: RefExpr<unknown>[],
  visited: Set<object>,
): void {
  if (value === null || value === undefined || typeof value !== "object") return
  if (isExpr(value)) {
    collectRefsFromExpr(value, out, visited)
    return
  }
  if (isOpaqueLeaf(value) || visited.has(value)) return
  visited.add(value)
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) {
      collectRefsWalk(value[i], out, visited)
    }
    return
  }
  if (!isPlainRecord(value)) return
  const keys = Object.keys(value)
  for (let i = 0; i < keys.length; i += 1) {
    collectRefsWalk(value[keys[i]!], out, visited)
  }
}

export function collectRefs(value: unknown): readonly RefExpr<unknown>[] {
  const out: RefExpr<unknown>[] = []
  collectRefsWalk(value, out, new Set())
  return out
}

export function rebindSameStackRefs<T>(
  value: T,
  shouldBind: (ref: RefExpr<unknown>) => boolean,
): T {
  const ancestors = new Set<object>()
  const memo = new Map<object, unknown>()
  const state = { sawCycle: false }

  const walkExpr = (rawExpr: OutputExpr<unknown>): OutputExpr<unknown> => {
    const expr = unwrapOutputExpr(rawExpr)
    switch (expr.kind) {
      case "ref":
        return shouldBind(expr) ? bindRefExpr(expr) : expr
      case "prop":
        return { ...expr, base: walkExpr(expr.base) }
      case "apply":
        return { ...expr, base: walkExpr(expr.base) }
      case "flatMap":
        return { ...expr, base: walkExpr(expr.base) }
      case "all":
        return { ...expr, items: expr.items.map(walkExpr) }
      case "literal":
        return { ...expr, value: walk(expr.value) }
      case "effect":
        return expr.base !== undefined ? { ...expr, base: walkExpr(expr.base) } : expr
      case "lookup":
        return { ...expr, query: walk(expr.query) }
      case "resource":
      case "stackRef":
        return expr
    }
  }

  const walk = (v: unknown): unknown => {
    if (v === null || v === undefined || typeof v !== "object") return v
    if (isExpr(v)) return walkExpr(v)
    if (isOpaqueLeaf(v)) return v
    if (ancestors.has(v)) {
      state.sawCycle = true
      return v
    }
    if (memo.has(v)) return memo.get(v)
    if (Array.isArray(v)) {
      const prevSawCycle = state.sawCycle
      state.sawCycle = false
      ancestors.add(v)
      const out: unknown[] = []
      for (let i = 0; i < v.length; i += 1) {
        out.push(walk(v[i]))
      }
      ancestors.delete(v)
      const subSawCycle = state.sawCycle
      state.sawCycle = prevSawCycle || subSawCycle
      if (!subSawCycle) memo.set(v, out)
      return out
    }
    if (!isPlainRecord(v)) return v
    const prevSawCycle = state.sawCycle
    state.sawCycle = false
    ancestors.add(v)
    const out: Record<string, unknown> = {}
    const keys = Object.keys(v)
    for (let i = 0; i < keys.length; i += 1) {
      const k = keys[i]!
      defineOwnProperty(out, k, walk(v[k]))
    }
    ancestors.delete(v)
    const subSawCycle = state.sawCycle
    state.sawCycle = prevSawCycle || subSawCycle
    if (!subSawCycle) memo.set(v, out)
    return out
  }

  return walk(value) as T
}

function extractDirectPath(
  rawExpr: OutputExpr<unknown>,
): { readonly fqn: FQN; readonly attr: readonly string[] } | undefined {
  const expr = unwrapOutputExpr(rawExpr)
  if (expr.kind === "resource") {
    return { fqn: expr.fqn, attr: [] }
  }
  if (expr.kind === "ref" && expr.bound === true) {
    return { fqn: expr.fqn, attr: [] }
  }
  if (expr.kind === "prop") {
    const inner = extractDirectPath(expr.base)
    if (inner === undefined) return undefined
    return { fqn: inner.fqn, attr: [...inner.attr, expr.key] }
  }
  return undefined
}

function collectComputedLeafRefs(
  rawExpr: OutputExpr<unknown>,
  out: { readonly fqn: FQN; readonly attr: readonly string[] }[],
): void {
  const expr = unwrapOutputExpr(rawExpr)
  const direct = extractDirectPath(expr)
  if (direct !== undefined) {
    out.push(direct)
    return
  }
  switch (expr.kind) {
    case "prop":
    case "apply":
    case "flatMap":
      collectComputedLeafRefs(expr.base, out)
      return
    case "all":
      for (const item of expr.items) {
        collectComputedLeafRefs(item, out)
      }
      return
    case "effect":
      if (expr.base !== undefined) {
        collectComputedLeafRefs(expr.base, out)
      }
      return
    case "lookup":
      for (const fqn of collectUpstream(expr.query)) {
        out.push({ fqn, attr: [] })
      }
      return
    case "literal":
    case "resource":
    case "ref":
    case "stackRef":
      return
  }
}

function collectReferencesWalk(
  value: unknown,
  path: readonly (string | number)[],
  out: RecordedRef[],
  ancestors: Set<object>,
  resolvedClean: Set<object>,
): boolean {
  if (value === null || value === undefined || typeof value !== "object") return false
  if (isExpr(value)) {
    const direct = extractDirectPath(value)
    if (direct !== undefined) {
      out.push({ fqn: direct.fqn, attr: direct.attr, path, computed: false })
      return true
    }
    const leaves: { readonly fqn: FQN; readonly attr: readonly string[] }[] = []
    collectComputedLeafRefs(value, leaves)
    if (leaves.length > 0) {
      for (const leaf of leaves) {
        out.push({ fqn: leaf.fqn, attr: leaf.attr, path, computed: true })
      }
    } else {
      for (const fqn of collectUpstream(value)) {
        out.push({ fqn, attr: [], path, computed: true })
      }
    }
    return true
  }
  if (isOpaqueLeaf(value)) return false
  if (ancestors.has(value)) return true
  if (resolvedClean.has(value)) return false
  ancestors.add(value)
  let hasExprOrCycle = false
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) {
      if (collectReferencesWalk(value[i], [...path, i], out, ancestors, resolvedClean)) {
        hasExprOrCycle = true
      }
    }
  } else if (isPlainRecord(value)) {
    const keys = Object.keys(value)
    for (let i = 0; i < keys.length; i += 1) {
      const key = keys[i]!
      if (collectReferencesWalk(value[key], [...path, key], out, ancestors, resolvedClean)) {
        hasExprOrCycle = true
      }
    }
  }
  ancestors.delete(value)
  if (!hasExprOrCycle) {
    resolvedClean.add(value)
  }
  return hasExprOrCycle
}

export function collectReferences(value: unknown): readonly RecordedRef[] {
  const out: RecordedRef[] = []
  collectReferencesWalk(value, [], out, new Set(), new Set())
  return out
}

export function getIn(target: unknown, path: readonly (string | number)[]): unknown {
  let current: unknown = target
  for (const segment of path) {
    if (current === null || current === undefined || typeof current !== "object") {
      return undefined
    }
    if (Array.isArray(current)) {
      const idx = typeof segment === "number" ? segment : Number(segment)
      current = Number.isInteger(idx) && idx >= 0 && idx < current.length ? current[idx] : undefined
    } else {
      const key = String(segment)
      current = Object.hasOwn(current, key) ? (current as Record<string, unknown>)[key] : undefined
    }
  }
  return current
}

export function setIn<T>(
  target: T,
  path: readonly (string | number)[],
  value: unknown,
): T {
  if (path.length === 0) return value as T
  const [head, ...rest] = path
  if (head === undefined) return value as T

  if (Array.isArray(target)) {
    const idx = typeof head === "number" ? head : Number(head)
    const copy = [...target]
    copy[idx] = setIn(copy[idx], rest, value)
    return copy as unknown as T
  }

  const base: Record<string, unknown> = {}
  if (typeof target === "object" && target !== null) {
    for (const [k, v] of Object.entries(target as Record<string, unknown>)) {
      defineOwnProperty(base, k, v)
    }
  }
  const key = String(head)
  const prevChild = Object.hasOwn(base, key) ? base[key] : undefined
  defineOwnProperty(base, key, setIn(prevChild, rest, value))
  return base as T
}

function evalExpr(
  rawExpr: OutputExpr<unknown>,
  outputs: ReadonlyMap<FQN, unknown>,
  strict: boolean,
): { readonly resolved: boolean; readonly value: unknown } {
  const expr = unwrapOutputExpr(rawExpr)
  switch (expr.kind) {
    case "literal":
      return { resolved: true, value: expr.value }

    case "resource": {
      if (outputs.has(expr.fqn)) {
        return { resolved: true, value: outputs.get(expr.fqn) }
      }
      return { resolved: false, value: expr }
    }

    case "ref": {
      if (outputs.has(expr.fqn)) {
        return { resolved: true, value: outputs.get(expr.fqn) }
      }
      return { resolved: false, value: expr }
    }

    case "effect":
    case "stackRef":
    case "lookup":
      return { resolved: false, value: expr }

    case "prop": {
      const base = evalExpr(expr.base, outputs, strict)
      if (!base.resolved) {
        if (
          !strict &&
          isExpr(base.value) &&
          unwrapOutputExpr(base.value).kind === "resource"
        ) {
          const resBase = unwrapOutputExpr(base.value) as ResourceExpr<unknown>
          if (resBase.stables !== undefined && Object.hasOwn(resBase.stables, expr.key)) {
            return { resolved: true, value: resBase.stables[expr.key] }
          }
        }
        return {
          resolved: false,
          value: isExpr(base.value) ? prop(base.value, expr.key) : expr,
        }
      }
      if (base.value !== null && typeof base.value === "object") {
        return {
          resolved: true,
          value: Object.hasOwn(base.value, expr.key)
            ? (base.value as Record<string, unknown>)[expr.key]
            : undefined,
        }
      }
      return { resolved: true, value: undefined }
    }

    case "apply": {
      const base = evalExpr(expr.base, outputs, strict)
      if (!base.resolved) {
        return {
          resolved: false,
          value: isExpr(base.value) ? { ...expr, base: unwrapOutputExpr(base.value) } : expr,
        }
      }
      return { resolved: true, value: expr.fn(base.value) }
    }

    case "flatMap": {
      const base = evalExpr(expr.base, outputs, strict)
      if (!base.resolved) {
        return {
          resolved: false,
          value: isExpr(base.value) ? { ...expr, base: unwrapOutputExpr(base.value) } : expr,
        }
      }
      const next = expr.fn(base.value)
      if (isExpr(next)) {
        return evalExpr(next, outputs, strict)
      }
      const missingNested: FQN[] = []
      const walked = walkEvaluate(next, outputs, strict, new Set(), new Map(), missingNested, {
        sawCycle: false,
        sawMissing: false,
      })
      if (missingNested.length > 0 || !isResolved(walked)) {
        return { resolved: false, value: walked }
      }
      return { resolved: true, value: walked }
    }

    case "all": {
      const values: unknown[] = []
      let allResolved = true
      const nextItems: OutputExpr<unknown>[] = []
      for (const item of expr.items) {
        const res = evalExpr(item, outputs, strict)
        if (!res.resolved) {
          allResolved = false
          nextItems.push(isExpr(res.value) ? unwrapOutputExpr(res.value) : item)
        } else {
          values.push(res.value)
          nextItems.push(literalOutput(res.value))
        }
      }
      if (!allResolved) {
        return { resolved: false, value: allOutputs(nextItems) }
      }
      return { resolved: true, value: values }
    }
  }
}

function recordMissingFromUnresolved(
  value: unknown,
  outputs: ReadonlyMap<FQN, unknown>,
  missing: FQN[],
): void {
  let recorded = false
  for (const fqn of collectUpstream(value)) {
    if (!outputs.has(fqn)) {
      missing.push(fqn)
      recorded = true
    }
  }
  if (!recorded) {
    for (const ref of collectRefs(value)) {
      if (!outputs.has(ref.fqn)) {
        missing.push(ref.fqn)
        recorded = true
      }
    }
  }
  if (!recorded) {
    missing.push("<unresolved>")
  }
}

function walkEvaluate(
  value: unknown,
  outputs: ReadonlyMap<FQN, unknown>,
  strict: boolean,
  ancestors: Set<object>,
  memo: Map<object, unknown>,
  missing: FQN[],
  state: { sawCycle: boolean; sawMissing: boolean },
): unknown {
  if (value === null || value === undefined || typeof value !== "object") return value
  if (isExpr(value)) {
    const res = evalExpr(value, outputs, strict)
    if (!res.resolved) {
      state.sawMissing = true
      if (strict) {
        recordMissingFromUnresolved(res.value, outputs, missing)
      }
    }
    return res.value
  }
  if (isOpaqueLeaf(value)) return value
  if (ancestors.has(value)) {
    state.sawCycle = true
    return undefined
  }
  if (memo.has(value)) return memo.get(value)
  if (Array.isArray(value)) {
    const prevCycle = state.sawCycle
    const prevMissing = state.sawMissing
    state.sawCycle = false
    state.sawMissing = false
    ancestors.add(value)
    const out: unknown[] = []
    for (let i = 0; i < value.length; i += 1) {
      out.push(walkEvaluate(value[i], outputs, strict, ancestors, memo, missing, state))
    }
    ancestors.delete(value)
    const subCycle = state.sawCycle
    const subMissing = state.sawMissing
    state.sawCycle = prevCycle || subCycle
    state.sawMissing = prevMissing || subMissing
    if (!subCycle && !subMissing) memo.set(value, out)
    return out
  }
  if (!isPlainRecord(value)) return value
  const prevCycle = state.sawCycle
  const prevMissing = state.sawMissing
  state.sawCycle = false
  state.sawMissing = false
  ancestors.add(value)
  const out: Record<string, unknown> = {}
  const keys = Object.keys(value)
  for (let i = 0; i < keys.length; i += 1) {
    const k = keys[i]!
    defineOwnProperty(out, k, walkEvaluate(value[k], outputs, strict, ancestors, memo, missing, state))
  }
  ancestors.delete(value)
  const subCycle = state.sawCycle
  const subMissing = state.sawMissing
  state.sawCycle = prevCycle || subCycle
  state.sawMissing = prevMissing || subMissing
  if (!subCycle && !subMissing) memo.set(value, out)
  return out
}

export function evaluateOutputs<T>(
  value: T,
  outputs: ReadonlyMap<FQN, unknown>,
): { readonly ok: true; readonly value: T } | { readonly ok: false; readonly missingFqn: FQN } {
  const missing: FQN[] = []
  const evaluated = walkEvaluate(value, outputs, true, new Set(), new Map(), missing, {
    sawCycle: false,
    sawMissing: false,
  })
  if (missing.length > 0) {
    return { ok: false, missingFqn: missing[0] ?? "" }
  }
  return { ok: true, value: evaluated as T }
}

export function evaluateAvailable<T>(
  value: T,
  outputs: ReadonlyMap<FQN, unknown>,
): T {
  return walkEvaluate(value, outputs, false, new Set(), new Map(), [], {
    sawCycle: false,
    sawMissing: false,
  }) as T
}

export function materializeStableRefs<T>(value: T): T {
  const ancestors = new Set<object>()
  const memo = new Map<object, unknown>()
  const state = { sawCycle: false }

  const evalStableExpr = (
    rawExpr: OutputExpr<unknown>,
  ): { readonly ok: boolean; readonly value: unknown } => {
    const expr = unwrapOutputExpr(rawExpr)
    switch (expr.kind) {
      case "literal":
        return { ok: true, value: expr.value }
      case "resource":
      case "ref":
      case "effect":
      case "stackRef":
      case "lookup":
        return { ok: false, value: expr }
      case "prop": {
        const rawBase = unwrapOutputExpr(expr.base)
        if (
          rawBase.kind === "resource" &&
          rawBase.stables !== undefined &&
          Object.hasOwn(rawBase.stables, expr.key)
        ) {
          return { ok: true, value: rawBase.stables[expr.key] }
        }
        const inner = evalStableExpr(rawBase)
        if (inner.ok && inner.value !== null && typeof inner.value === "object") {
          const rec = inner.value as Record<string, unknown>
          if (Object.hasOwn(rec, expr.key)) {
            return { ok: true, value: rec[expr.key] }
          }
        }
        return { ok: false, value: expr }
      }
      case "apply": {
        const inner = evalStableExpr(expr.base)
        if (inner.ok) {
          return { ok: true, value: expr.fn(inner.value) }
        }
        return { ok: false, value: expr }
      }
      case "flatMap": {
        const inner = evalStableExpr(expr.base)
        if (inner.ok) {
          const next = expr.fn(inner.value)
          if (isExpr(next)) {
            return evalStableExpr(next)
          }
          const walked = walk(next)
          return isResolved(walked)
            ? { ok: true, value: walked }
            : { ok: false, value: walked }
        }
        return { ok: false, value: expr }
      }
      case "all": {
        const out: unknown[] = []
        for (const item of expr.items) {
          const res = evalStableExpr(item)
          if (!res.ok) return { ok: false, value: expr }
          out.push(res.value)
        }
        return { ok: true, value: out }
      }
    }
  }

  const walk = (v: unknown): unknown => {
    if (v === null || v === undefined || typeof v !== "object") return v
    if (isExpr(v)) return evalStableExpr(v).value
    if (isOpaqueLeaf(v)) return v
    if (ancestors.has(v)) {
      state.sawCycle = true
      return undefined
    }
    if (memo.has(v)) return memo.get(v)
    if (Array.isArray(v)) {
      const prevCycle = state.sawCycle
      state.sawCycle = false
      ancestors.add(v)
      const out: unknown[] = []
      for (let i = 0; i < v.length; i += 1) {
        out.push(walk(v[i]))
      }
      ancestors.delete(v)
      const subCycle = state.sawCycle
      state.sawCycle = prevCycle || subCycle
      if (!subCycle) memo.set(v, out)
      return out
    }
    if (!isPlainRecord(v)) return v
    const prevCycle = state.sawCycle
    state.sawCycle = false
    ancestors.add(v)
    const out: Record<string, unknown> = {}
    const keys = Object.keys(v)
    for (let i = 0; i < keys.length; i += 1) {
      const k = keys[i]!
      defineOwnProperty(out, k, walk(v[k]))
    }
    ancestors.delete(v)
    const subCycle = state.sawCycle
    state.sawCycle = prevCycle || subCycle
    if (!subCycle) memo.set(v, out)
    return out
  }

  return walk(value) as T
}
