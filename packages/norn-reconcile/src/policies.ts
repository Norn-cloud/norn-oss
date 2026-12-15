/**
 * Resource lifecycle policies:
 * - Adoption & ownership (`Unowned`, `unownedUnlessPrevious`, `Unresolved`, `AdoptPolicy`)
 * - Removal protection (`RemovalPolicy`: `"destroy" | "retain" | "protect"`)
 * - FQN migration / rename history (`RenamePolicy`, `renamedFrom`)
 */
import { Context, Data, Effect, Layer } from "effect"
import { formatFqn, type FQN, type NamespaceNode } from "./fqn.ts"

// ---------------------------------------------------------------------------
// Adoption & ownership
// ---------------------------------------------------------------------------

export const UNOWNED_SYMBOL: unique symbol = Symbol.for("@norn/reconcile/Unowned")
export const UNRESOLVED_SYMBOL: unique symbol = Symbol.for("@norn/reconcile/Unresolved")

/** Branded attributes indicating an existing physical resource not owned by this stack/stage. */
export type UnownedValue<A extends Record<string, unknown>> = A & {
  readonly [UNOWNED_SYMBOL]: true
}

/**
 * Tag a `read` or `observe` result as belonging to someone else (or outside the current stack/stage).
 * The marker is non-enumerable so JSON serialization and `Object.keys` stay clean, while
 * `stripUnowned` creates a clean shallow copy without the symbol before persisting state.
 */
export function Unowned<A extends Record<string, unknown>>(attrs: A): UnownedValue<A> {
  const copy: Record<string, unknown> = { ...attrs }
  Object.defineProperty(copy, UNOWNED_SYMBOL, {
    value: true,
    enumerable: false,
    configurable: true,
  })
  return copy as UnownedValue<A>
}

/** Type guard for an `Unowned(...)`-branded provider observation. */
export function isUnowned(value: unknown): value is UnownedValue<Record<string, unknown>> {
  return (
    typeof value === "object" &&
    value !== null &&
    UNOWNED_SYMBOL in value &&
    (value as Record<symbol, unknown>)[UNOWNED_SYMBOL] === true
  )
}

/** Strip the `Unowned` brand before storing attributes in state or returning them to callers. */
export function stripUnowned<A>(value: A): A extends UnownedValue<infer Inner> ? Inner : A {
  if (!isUnowned(value)) return value as A extends UnownedValue<infer Inner> ? Inner : A
  return { ...value } as A extends UnownedValue<infer Inner> ? Inner : A
}

/**
 * Mark an observed resource as `Unowned` unless its identity matches `previous`
 * (the prior generation's attributes during a delete-first replacement reusing its own identity).
 */
export function unownedUnlessPrevious<A extends Record<string, unknown>>(
  attrs: A,
  previous: Record<string, unknown> | undefined,
  key: keyof A & string,
): A | UnownedValue<A> {
  if (previous !== undefined && previous[key] !== undefined && previous[key] === attrs[key]) {
    return attrs
  }
  return Unowned(attrs)
}

/** Sentinel returned by `provider.observe` when the resource identity depends on unresolved outputs. */
export interface UnresolvedMarker {
  readonly [UNRESOLVED_SYMBOL]: true
}

export const Unresolved: UnresolvedMarker = Object.freeze({
  [UNRESOLVED_SYMBOL]: true as const,
})

/** Type guard for the `Unresolved` observation sentinel. */
export function isUnresolved(value: unknown): value is UnresolvedMarker {
  return (
    typeof value === "object" &&
    value !== null &&
    UNRESOLVED_SYMBOL in value &&
    (value as Record<symbol, unknown>)[UNRESOLVED_SYMBOL] === true
  )
}

/** Raised when a physical resource exists, is marked `Unowned`, and adoption is not enabled. */
export class OwnedBySomeoneElse extends Data.TaggedError("OwnedBySomeoneElse")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly message: string
}> {}

/**
 * Raised before deleting the old generation of a delete-first replacement in a cycle
 * when the replacement's target identity is still unresolved and adoption is disabled.
 */
export class UnverifiableReplacement extends Data.TaggedError("UnverifiableReplacement")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly message: string
}> {}

/** Raised when an operation needs a concrete physical identity that is still unresolved. */
export class UnresolvedIdentity extends Data.TaggedError("UnresolvedIdentity")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly message: string
}> {}

/** Defect raised when `provider.observe` returns `Unresolved` despite all props being resolved. */
export class UnresolvedObservation extends Data.TaggedError("UnresolvedObservation")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly message: string
}> {}

/** Stack-wide adoption default service (`adopt: true` enables taking over `Unowned` resources). */
export class AdoptPolicy extends Context.Service<
  AdoptPolicy,
  { readonly adopt: boolean }
>()("@norn/reconcile/AdoptPolicy") {}

export const AdoptPolicyLayer = (adopt: boolean): Layer.Layer<AdoptPolicy> =>
  Layer.succeed(AdoptPolicy, { adopt })

export const currentAdoptPolicy: Effect.Effect<boolean> = Effect.serviceOption(AdoptPolicy).pipe(
  Effect.map((opt) => (opt._tag === "Some" ? opt.value.adopt : false)),
)

// ---------------------------------------------------------------------------
// Removal policy
// ---------------------------------------------------------------------------

export type RemovalPolicy = "destroy" | "retain" | "protect"

/**
 * Raised at plan time before any cloud mutation when a `RemovalPolicy: "protect"` resource
 * would be deleted, replaced, or overwritten by an action.
 */
export class ProtectedResource extends Data.TaggedError("ProtectedResource")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly operation: "delete" | "replace" | "overwrite"
  readonly message: string
}> {}

/**
 * Returns true if the state row carries `removalPolicy: "protect"` either directly
 * or on its pre-update baseline (`status === "updating"`).
 */
export function isProtectedState(
  state:
    | {
        readonly removalPolicy?: RemovalPolicy | undefined
        readonly status?: string | undefined
        readonly old?: { readonly removalPolicy?: RemovalPolicy | undefined } | undefined
      }
    | undefined,
): boolean {
  if (state === undefined) return false
  if (state.removalPolicy === "protect") return true
  if (state.status === "updating" && state.old?.removalPolicy === "protect") return true
  return false
}

// ---------------------------------------------------------------------------
// Rename / FQN migration policy
// ---------------------------------------------------------------------------

/** A former resource identity: either namespace-relative logical ID or absolute `{ fqn }`. */
export type FormerFqn = string | { readonly fqn: FQN }

export const RENAME_POLICY_KEY = "renamedFrom" as const

/** Build a rename history list from one or more former logical IDs or absolute `{ fqn }` refs. */
export function renamedFrom(...entries: readonly FormerFqn[]): readonly FormerFqn[] {
  return entries
}

/** Resolve namespace-relative and absolute `FormerFqn` entries to deduplicated canonical FQNs. */
export function resolveFormerFqns(
  entries: readonly FormerFqn[] | undefined,
  namespace: NamespaceNode | undefined,
  currentFqn: FQN,
): readonly FQN[] {
  if (entries === undefined || entries.length === 0) return []
  const seen = new Set<FQN>()
  const out: FQN[] = []
  for (const entry of entries) {
    const resolved =
      typeof entry === "string" ? formatFqn(namespace, entry) : entry.fqn
    if (resolved === currentFqn || seen.has(resolved)) continue
    seen.add(resolved)
    out.push(resolved)
  }
  return out
}

/** Strip policy-only `renamedFrom` key from a resource props bag before diffing or persistence. */
export function omitRenamePolicy<T extends Record<string, unknown>>(
  props: T,
): Omit<T, typeof RENAME_POLICY_KEY> {
  if (!(RENAME_POLICY_KEY in props)) {
    return props
  }
  const next: Record<string, unknown> = {}
  for (const [key, value] of Object.entries(props)) {
    if (key === RENAME_POLICY_KEY) continue
    next[key] = value
  }
  return next as Omit<T, typeof RENAME_POLICY_KEY>
}

export class RenameConflictError extends Data.TaggedError("RenameConflictError")<{
  readonly formerFqn: FQN
  readonly claimants: readonly FQN[]
  readonly message: string
}> {}

export class RenameCycleError extends Data.TaggedError("RenameCycleError")<{
  readonly fqns: readonly FQN[]
  readonly message: string
}> {}

export class RenameTypeMismatchError extends Data.TaggedError("RenameTypeMismatchError")<{
  readonly fqn: FQN
  readonly expectedTypes: readonly string[]
  readonly actualType: string
  readonly message: string
}> {}
