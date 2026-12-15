/**
 * Lazy `Output<A>` expression graph for cross-resource dependencies, proxy-based
 * attribute chaining, template interpolation, dynamic `flatMap`, plan-time memoized
 * `effectOutput` (`ArtifactStore`), cross-stack `stackOutputRef`, external `lookupOutput`,
 * stable-attribute propagation, partial precreate evaluation, and persisted reference
 * tracking for drift repair.
 */
import { Context, Data, Deferred, Duration, Effect, Exit, Layer, Redacted } from "effect"
import { deepEqual, EXPR_SYMBOL, hashInput } from "./diff.ts"
import type { FQN } from "./fqn.ts"
import type { ProviderMode } from "./state.ts"

// ---------------------------------------------------------------------------
// Reference metadata persisted on state rows for Drift re-resolution
// ---------------------------------------------------------------------------

export interface RecordedRef {
  readonly fqn: FQN
  /** Path inside the upstream resource's `attr` object (empty when computed/root). */
  readonly attr: readonly string[]
  /** Path inside the consumer's `props` or `binding.data` where the value lives. */
  readonly path: readonly (string | number)[]
  /** True when derived through `map` / `all` / `flatMap` / `effect` and therefore cannot be patched without re-running the program. */
  readonly computed: boolean
}

export interface PersistedRefs {
  readonly props?: readonly RecordedRef[] | undefined
  readonly bindings?: Readonly<Record<string, readonly RecordedRef[]>> | undefined
}

// ---------------------------------------------------------------------------
// Per-deploy ArtifactStore memo service for `EffectExpr` & `LookupExpr`
// ---------------------------------------------------------------------------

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

export interface ArtifactStoreHandle {
  readonly store: ArtifactStoreShape
  readonly layer: Layer.Layer<ArtifactStore>
}

/**
 * Create a concurrency-safe per-deploy `ArtifactStore` memo.
 * Concurrent calls with the same key deduplicate on an in-flight `Deferred` so
 * expensive build/hash/lookup effects execute at most once per deploy.
 */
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

// ---------------------------------------------------------------------------
// Expression ADT
// ---------------------------------------------------------------------------

export interface ResourceExpr<A = Record<string, unknown>> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "resource"
  readonly fqn: FQN
  /** Concrete attributes proven stable across an update/force-reconcile. */
  readonly stables?: Readonly<Record<string, unknown>> | undefined
  readonly _type?: () => A
}

export interface PropExpr<A = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "prop"
  readonly base: OutputExpr<unknown>
  readonly key: string
  readonly _type?: () => A
}

export interface ApplyExpr<A = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "apply"
  readonly base: OutputExpr<unknown>
  readonly fn: (value: unknown) => A
  readonly _type?: () => A
}

export interface FlatMapExpr<A = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "flatMap"
  readonly base: OutputExpr<unknown>
  readonly fn: (value: unknown) => A | OutputExpr<A>
  readonly _type?: () => A
}

export interface AllExpr<A = readonly unknown[]> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "all"
  readonly items: readonly OutputExpr<unknown>[]
  readonly _type?: () => A
}

export interface LiteralExpr<A = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "literal"
  readonly value: A
  readonly _type?: () => A
}

export interface RefExpr<A = Record<string, unknown>> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "ref"
  readonly fqn: FQN
  readonly stack?: string | undefined
  readonly stage?: string | undefined
  /** Bound to a resource declared in the same stack during Phase 1 of planning. */
  readonly bound?: boolean | undefined
  readonly _type?: () => A
}

export interface EffectExpr<A = unknown, E = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "effect"
  readonly base?: OutputExpr<unknown> | undefined
  readonly effect: (input: unknown) => Effect.Effect<A, E>
  /** Deterministic cache prefix combined with canonical base input hash in `ArtifactStore`. */
  readonly cacheKey: string
  readonly _type?: () => A
}

export interface StackRefExpr<A = unknown> {
  readonly [EXPR_SYMBOL]: true
  readonly kind: "stackRef"
  readonly stack: string
  readonly stage?: string | undefined
  readonly _type?: () => A
}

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

/** Either a concrete value `A` or a lazy `OutputExpr<A>`. */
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

// ---------------------------------------------------------------------------
// Proxy-based attribute chaining (`outputProxy`)
// ---------------------------------------------------------------------------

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

/** Unwrap an `outputProxy`-wrapped expression back to its underlying plain `OutputExpr`. */
export function unwrapOutputExpr<A>(expr: OutputExpr<A>): OutputExpr<A> {
  const rec = expr as unknown as Record<symbol, unknown>
  const inner = rec[PROXY_TARGET_SYMBOL]
  return isExpr(inner) ? (inner as OutputExpr<A>) : expr
}

/**
 * Wrap any `OutputExpr<A>` in a lazy property-chaining Proxy so `db.id` or
 * `db.endpoint.host` constructs nested `PropExpr` nodes without losing `OutputExpr` identity.
 */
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

// ---------------------------------------------------------------------------
// Constructors
// ---------------------------------------------------------------------------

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

/**
 * Tagged template helper composing concrete values and lazy `OutputExpr`s into
 * a single string `OutputExpr<string>` (e.g. ``interpolate`https://${host}/api` ``).
 */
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

/**
 * Plan-time Effect expression memoized per deploy in `ArtifactStore`.
 * Runs once per `(cacheKey)` across plan passes and apply.
 */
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

/**
 * Reactive Effect expression that depends on an upstream `OutputExpr<I>` and memoizes
 * results per `(cacheKey, hashInput(resolvedInput))` in `ArtifactStore`.
 */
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

/**
 * Reference the persisted stack output (`stateStore.getOutput`) of another stack/stage.
 */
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

/**
 * Read-only external resource lookup resolved via `provider.lookup(query)`.
 * Fails with `LookupOfManagedResourceError` if the looked-up physical resource
 * is already managed by a persisted state row in the current stack/stage.
 */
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

/** Compute the deterministic `ArtifactStore` cache key for an `EffectExpr` and its resolved input. */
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

/**
 * Determine whether a read-only `lookup` result refers to the same physical resource
 * as an existing managed row's persisted `attr`.
 */
export function matchesManagedResourceAttr(
  persistedAttr: Record<string, unknown>,
  lookupResult: Record<string, unknown>,
  identityKeys?: readonly string[] | undefined,
): boolean {
  const explicitKeys = identityKeys
  if (explicitKeys !== undefined && explicitKeys.length > 0) {
    for (const key of explicitKeys) {
      if (
        key in persistedAttr &&
        key in lookupResult &&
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
    const a = persistedAttr[key]
    const b = lookupResult[key]
    if (isNonEmptyIdentityValue(a) && isNonEmptyIdentityValue(b)) {
      comparedPrimary = true
      if (a === b) return true
    }
  }
  if (!comparedPrimary) {
    const aName = persistedAttr.name
    const bName = lookupResult.name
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

// ---------------------------------------------------------------------------
// Plain-data & opacity helpers
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Inspection: isResolved, collectUpstream, collectRefs, collectReferences
// ---------------------------------------------------------------------------

function isResolvedWalk(value: unknown, ancestors: ReadonlySet<object>): boolean {
  if (value === null || value === undefined || typeof value !== "object") return true
  if (isExpr(value)) return false
  if (isOpaqueLeaf(value)) return true
  if (ancestors.has(value)) return true

  const next = new Set(ancestors)
  next.add(value)

  if (Array.isArray(value)) {
    for (const item of value) {
      if (!isResolvedWalk(item, next)) return false
    }
    return true
  }

  if (!isPlainRecord(value)) return true

  for (const item of Object.values(value)) {
    if (!isResolvedWalk(item, next)) return false
  }
  return true
}

/** Returns true iff no unresolved `OutputExpr` leaves remain anywhere in `value`. */
export function isResolved(value: unknown): boolean {
  return isResolvedWalk(value, new Set())
}

function collectUpstreamFromExpr(rawExpr: OutputExpr<unknown>, out: Set<FQN>): void {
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
      collectUpstreamFromExpr(expr.base, out)
      return
    case "all":
      for (const item of expr.items) {
        collectUpstreamFromExpr(item, out)
      }
      return
    case "literal":
      collectUpstreamWalk(expr.value, out, new Set())
      return
    case "effect":
      if (expr.base !== undefined) {
        collectUpstreamFromExpr(expr.base, out)
      }
      return
    case "lookup":
      collectUpstreamWalk(expr.query, out, new Set())
      return
    case "stackRef":
      return
  }
}

function collectUpstreamWalk(
  value: unknown,
  out: Set<FQN>,
  ancestors: ReadonlySet<object>,
): void {
  if (value === null || value === undefined || typeof value !== "object") return
  if (isExpr(value)) {
    collectUpstreamFromExpr(value, out)
    return
  }
  if (isOpaqueLeaf(value) || ancestors.has(value)) return

  const next = new Set(ancestors)
  next.add(value)

  if (Array.isArray(value)) {
    for (const item of value) {
      collectUpstreamWalk(item, out, next)
    }
    return
  }

  if (!isPlainRecord(value)) return

  for (const item of Object.values(value)) {
    collectUpstreamWalk(item, out, next)
  }
}

/** Collect all upstream resource/action FQNs referenced by `OutputExpr` leaves in `value`. */
export function collectUpstream(value: unknown): ReadonlySet<FQN> {
  const out = new Set<FQN>()
  collectUpstreamWalk(value, out, new Set())
  return out
}

function collectRefsFromExpr(rawExpr: OutputExpr<unknown>, out: RefExpr<unknown>[]): void {
  const expr = unwrapOutputExpr(rawExpr)
  switch (expr.kind) {
    case "ref":
      out.push(expr)
      return
    case "prop":
    case "apply":
    case "flatMap":
      collectRefsFromExpr(expr.base, out)
      return
    case "all":
      for (const item of expr.items) {
        collectRefsFromExpr(item, out)
      }
      return
    case "literal":
      collectRefsWalk(expr.value, out, new Set())
      return
    case "effect":
      if (expr.base !== undefined) {
        collectRefsFromExpr(expr.base, out)
      }
      return
    case "lookup":
      collectRefsWalk(expr.query, out, new Set())
      return
    case "resource":
    case "stackRef":
      return
  }
}

function collectRefsWalk(
  value: unknown,
  out: RefExpr<unknown>[],
  ancestors: ReadonlySet<object>,
): void {
  if (value === null || value === undefined || typeof value !== "object") return
  if (isExpr(value)) {
    collectRefsFromExpr(value, out)
    return
  }
  if (isOpaqueLeaf(value) || ancestors.has(value)) return
  const next = new Set(ancestors)
  next.add(value)
  if (Array.isArray(value)) {
    for (const item of value) collectRefsWalk(item, out, next)
    return
  }
  if (!isPlainRecord(value)) return
  for (const item of Object.values(value)) collectRefsWalk(item, out, next)
}

/** Collect all `RefExpr` nodes anywhere inside `value`. */
export function collectRefs(value: unknown): readonly RefExpr<unknown>[] {
  const out: RefExpr<unknown>[] = []
  collectRefsWalk(value, out, new Set())
  return out
}

/** Rebind matching same-stack `RefExpr` nodes in `value` to declared resources. */
export function rebindSameStackRefs<T>(
  value: T,
  shouldBind: (ref: RefExpr<unknown>) => boolean,
): T {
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
        return { ...expr, value: walk(expr.value, new Set()) }
      case "effect":
        return expr.base !== undefined ? { ...expr, base: walkExpr(expr.base) } : expr
      case "lookup":
        return { ...expr, query: walk(expr.query, new Set()) }
      case "resource":
      case "stackRef":
        return expr
    }
  }

  const walk = (v: unknown, ancestors: ReadonlySet<object>): unknown => {
    if (v === null || v === undefined || typeof v !== "object") return v
    if (isExpr(v)) return walkExpr(v)
    if (isOpaqueLeaf(v) || ancestors.has(v)) return v
    const next = new Set(ancestors)
    next.add(v)
    if (Array.isArray(v)) return v.map((item) => walk(item, next))
    if (!isPlainRecord(v)) return v
    const out: Record<string, unknown> = {}
    for (const [k, item] of Object.entries(v)) {
      defineOwnProperty(out, k, walk(item, next))
    }
    return out
  }

  return walk(value, new Set()) as T
}

// ---------------------------------------------------------------------------
// Recorded reference extraction for Drift repair
// ---------------------------------------------------------------------------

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
  ancestors: ReadonlySet<object>,
): void {
  if (value === null || value === undefined || typeof value !== "object") return
  if (isExpr(value)) {
    const direct = extractDirectPath(value)
    if (direct !== undefined) {
      out.push({ fqn: direct.fqn, attr: direct.attr, path, computed: false })
      return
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
    return
  }
  if (isOpaqueLeaf(value) || ancestors.has(value)) return
  const next = new Set(ancestors)
  next.add(value)
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) {
      collectReferencesWalk(value[i], [...path, i], out, next)
    }
    return
  }
  if (!isPlainRecord(value)) return
  for (const [key, item] of Object.entries(value)) {
    collectReferencesWalk(item, [...path, key], out, next)
  }
}

/** Extract all direct and computed upstream references inside a declaration tree. */
export function collectReferences(value: unknown): readonly RecordedRef[] {
  const out: RecordedRef[] = []
  collectReferencesWalk(value, [], out, new Set())
  return out
}

// ---------------------------------------------------------------------------
// Path helpers (for Drift reference patching)
// ---------------------------------------------------------------------------

/** Read a nested property path from an object/array; returns `undefined` if missing. */
export function getIn(target: unknown, path: readonly (string | number)[]): unknown {
  let current: unknown = target
  for (const segment of path) {
    if (current === null || current === undefined || typeof current !== "object") {
      return undefined
    }
    if (Array.isArray(current)) {
      const idx = typeof segment === "number" ? segment : Number(segment)
      current = current[idx]
    } else {
      current = (current as Record<string, unknown>)[String(segment)]
    }
  }
  return current
}

/** Immutably patch a nested property path inside an object/array. */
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
  defineOwnProperty(base, key, setIn(base[key], rest, value))
  return base as T
}

// ---------------------------------------------------------------------------
// Evaluation: strict (`evaluate`), partial (`evaluateAvailable`), and stable materialization
// ---------------------------------------------------------------------------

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
      // Effectful/store/provider expressions require the Effect-aware planner/apply evaluator.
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
          if (resBase.stables !== undefined && expr.key in resBase.stables) {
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
          value: (base.value as Record<string, unknown>)[expr.key],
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
      const walked = walkEvaluate(next, outputs, strict, new Set(), missingNested)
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
  ancestors: ReadonlySet<object>,
  missing: FQN[],
): unknown {
  if (value === null || value === undefined || typeof value !== "object") return value
  if (isExpr(value)) {
    const res = evalExpr(value, outputs, strict)
    if (!res.resolved && strict) {
      recordMissingFromUnresolved(res.value, outputs, missing)
    }
    return res.value
  }
  if (isOpaqueLeaf(value)) return value
  if (ancestors.has(value)) return undefined
  const next = new Set(ancestors)
  next.add(value)
  if (Array.isArray(value)) {
    return value.map((item) => walkEvaluate(item, outputs, strict, next, missing))
  }
  if (!isPlainRecord(value)) return value
  const out: Record<string, unknown> = {}
  for (const [k, item] of Object.entries(value)) {
    defineOwnProperty(out, k, walkEvaluate(item, outputs, strict, next, missing))
  }
  return out
}

/**
 * Evaluate every pure `OutputExpr` in `value` using `outputs`.
 * Returns `{ ok: true, value }` or `{ ok: false, missingFqn }` without throwing.
 */
export function evaluateOutputs<T>(
  value: T,
  outputs: ReadonlyMap<FQN, unknown>,
): { readonly ok: true; readonly value: T } | { readonly ok: false; readonly missingFqn: FQN } {
  const missing: FQN[] = []
  const evaluated = walkEvaluate(value, outputs, true, new Set(), missing)
  if (missing.length > 0) {
    return { ok: false, missingFqn: missing[0] ?? "" }
  }
  return { ok: true, value: evaluated as T }
}

/**
 * Partially evaluate `OutputExpr` leaves whose upstreams are already present in `outputs`,
 * leaving unavailable references intact (used for cycle `precreate` props).
 */
export function evaluateAvailable<T>(
  value: T,
  outputs: ReadonlyMap<FQN, unknown>,
): T {
  return walkEvaluate(value, outputs, false, new Set(), []) as T
}

/**
 * Lossy diff-only projection that replaces any `ResourceExpr` carrying `.stables`
 * (and `PropExpr` / `ApplyExpr` / `FlatMapExpr` reading solely those stables) with
 * concrete values so `provider.diff` and `havePropsChanged` see stable identities
 * without leaking them into persisted `applyProps`.
 */
export function materializeStableRefs<T>(value: T): T {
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
          expr.key in rawBase.stables
        ) {
          return { ok: true, value: rawBase.stables[expr.key] }
        }
        const inner = evalStableExpr(rawBase)
        if (inner.ok && inner.value !== null && typeof inner.value === "object") {
          const rec = inner.value as Record<string, unknown>
          if (expr.key in rec) {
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
          const walked = walk(next, new Set())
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

  const walk = (v: unknown, ancestors: ReadonlySet<object>): unknown => {
    if (v === null || v === undefined || typeof v !== "object") return v
    if (isExpr(v)) return evalStableExpr(v).value
    if (isOpaqueLeaf(v)) return v
    if (ancestors.has(v)) return undefined
    const next = new Set(ancestors)
    next.add(v)
    if (Array.isArray(v)) return v.map((item) => walk(item, next))
    if (!isPlainRecord(v)) return v
    const out: Record<string, unknown> = {}
    for (const [k, item] of Object.entries(v)) {
      defineOwnProperty(out, k, walk(item, next))
    }
    return out
  }

  return walk(value, new Set()) as T
}
