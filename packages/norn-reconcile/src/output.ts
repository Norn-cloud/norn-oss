/**
 * Lazy `Output<A>` expression graph for cross-resource dependencies, stable-attribute
 * propagation, partial precreate evaluation, and persisted reference tracking for drift repair.
 */
import { Data, Duration, Redacted } from "effect"
import { EXPR_SYMBOL } from "./diff.ts"
import type { FQN } from "./fqn.ts"

// ---------------------------------------------------------------------------
// Reference metadata persisted on state rows for Drift re-resolution
// ---------------------------------------------------------------------------

export interface RecordedRef {
  readonly fqn: FQN
  /** Path inside the upstream resource's `attr` object (empty when computed/root). */
  readonly attr: readonly string[]
  /** Path inside the consumer's `props` or `binding.data` where the value lives. */
  readonly path: readonly (string | number)[]
  /** True when derived through `map` / `all` and therefore cannot be patched without re-running the program. */
  readonly computed: boolean
}

export interface PersistedRefs {
  readonly props?: readonly RecordedRef[] | undefined
  readonly bindings?: Readonly<Record<string, readonly RecordedRef[]>> | undefined
}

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

export type OutputExpr<A = unknown> =
  | ResourceExpr<A>
  | PropExpr<A>
  | ApplyExpr<A>
  | AllExpr<A>
  | LiteralExpr<A>
  | RefExpr<A>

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

// ---------------------------------------------------------------------------
// Constructors
// ---------------------------------------------------------------------------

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
  return { [EXPR_SYMBOL]: true, kind: "prop", base, key }
}

export function mapOutput<I, O>(base: OutputExpr<I>, fn: (value: I) => O): ApplyExpr<O> {
  return {
    [EXPR_SYMBOL]: true,
    kind: "apply",
    base,
    fn: (value: unknown) => fn(value as I),
  }
}

export function allOutputs<const T extends readonly OutputExpr<unknown>[]>(
  items: T,
): AllExpr<readonly unknown[]> {
  return { [EXPR_SYMBOL]: true, kind: "all", items }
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
  return { ...ref, bound: true }
}

// ---------------------------------------------------------------------------
// Plain-data & opacity helpers
// ---------------------------------------------------------------------------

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

function collectUpstreamFromExpr(expr: OutputExpr<unknown>, out: Set<FQN>): void {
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

function collectRefsFromExpr(expr: OutputExpr<unknown>, out: RefExpr<unknown>[]): void {
  switch (expr.kind) {
    case "ref":
      out.push(expr)
      return
    case "prop":
    case "apply":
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
    case "resource":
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
  const walkExpr = (expr: OutputExpr<unknown>): OutputExpr<unknown> => {
    switch (expr.kind) {
      case "ref":
        return shouldBind(expr) ? bindRefExpr(expr) : expr
      case "prop":
        return { ...expr, base: walkExpr(expr.base) }
      case "apply":
        return { ...expr, base: walkExpr(expr.base) }
      case "all":
        return { ...expr, items: expr.items.map(walkExpr) }
      case "literal":
        return { ...expr, value: walk(expr.value, new Set()) }
      case "resource":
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
      out[k] = walk(item, next)
    }
    return out
  }

  return walk(value, new Set()) as T
}

// ---------------------------------------------------------------------------
// Recorded reference extraction for Drift repair
// ---------------------------------------------------------------------------

function extractDirectPath(
  expr: OutputExpr<unknown>,
): { readonly fqn: FQN; readonly attr: readonly string[] } | undefined {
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
  expr: OutputExpr<unknown>,
  out: { readonly fqn: FQN; readonly attr: readonly string[] }[],
): void {
  const direct = extractDirectPath(expr)
  if (direct !== undefined) {
    out.push(direct)
    return
  }
  switch (expr.kind) {
    case "prop":
    case "apply":
      collectComputedLeafRefs(expr.base, out)
      return
    case "all":
      for (const item of expr.items) {
        collectComputedLeafRefs(item, out)
      }
      return
    case "literal":
    case "resource":
    case "ref":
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

  const base: Record<string, unknown> =
    typeof target === "object" && target !== null ? { ...(target as Record<string, unknown>) } : {}
  const key = String(head)
  base[key] = setIn(base[key], rest, value)
  return base as T
}

// ---------------------------------------------------------------------------
// Evaluation: strict (`evaluate`), partial (`evaluateAvailable`), and stable materialization
// ---------------------------------------------------------------------------

function evalExpr(
  expr: OutputExpr<unknown>,
  outputs: ReadonlyMap<FQN, unknown>,
  strict: boolean,
): { readonly resolved: boolean; readonly value: unknown } {
  switch (expr.kind) {
    case "literal":
      return { resolved: true, value: expr.value }

    case "resource": {
      if (outputs.has(expr.fqn)) {
        return { resolved: true, value: outputs.get(expr.fqn) }
      }
      if (strict) {
        return { resolved: false, value: expr }
      }
      return { resolved: false, value: expr }
    }

    case "ref": {
      if (outputs.has(expr.fqn)) {
        return { resolved: true, value: outputs.get(expr.fqn) }
      }
      return { resolved: false, value: expr }
    }

    case "prop": {
      const base = evalExpr(expr.base, outputs, strict)
      if (!base.resolved) {
        // Check if base is a ResourceExpr with concrete stables containing this key
        if (
          !strict &&
          isExpr(base.value) &&
          base.value.kind === "resource" &&
          base.value.stables !== undefined &&
          expr.key in base.value.stables
        ) {
          return { resolved: true, value: base.value.stables[expr.key] }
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
          value: isExpr(base.value) ? { ...expr, base: base.value } : expr,
        }
      }
      return { resolved: true, value: expr.fn(base.value) }
    }

    case "all": {
      const values: unknown[] = []
      let allResolved = true
      const nextItems: OutputExpr<unknown>[] = []
      for (const item of expr.items) {
        const res = evalExpr(item, outputs, strict)
        if (!res.resolved) {
          allResolved = false
          nextItems.push(isExpr(res.value) ? res.value : item)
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
    out[k] = walkEvaluate(item, outputs, strict, next, missing)
  }
  return out
}

/**
 * Evaluate every `OutputExpr` in `value` using `outputs`.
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
 * (and `PropExpr` / `ApplyExpr` reading solely those stables) with concrete values
 * so `provider.diff` and `havePropsChanged` see stable identities without leaking
 * them into persisted `applyProps`.
 */
export function materializeStableRefs<T>(value: T): T {
  const evalStableExpr = (
    expr: OutputExpr<unknown>,
  ): { readonly ok: boolean; readonly value: unknown } => {
    switch (expr.kind) {
      case "literal":
        return { ok: true, value: expr.value }
      case "resource":
      case "ref":
        // Never over-resolve a bare ResourceExpr to its partial `stables` map;
        // only explicit `prop(resourceExpr, key)` reads for a stable key materialize.
        return { ok: false, value: expr }
      case "prop": {
        if (
          expr.base.kind === "resource" &&
          expr.base.stables !== undefined &&
          expr.key in expr.base.stables
        ) {
          return { ok: true, value: expr.base.stables[expr.key] }
        }
        const inner = evalStableExpr(expr.base)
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
      out[k] = walk(item, next)
    }
    return out
  }

  return walk(value, new Set()) as T
}
