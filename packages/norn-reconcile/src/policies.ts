import { Context, Data, Effect, Layer } from "effect"
import { formatFqn, type FQN, type NamespaceNode } from "./fqn.ts"

export const UNOWNED_SYMBOL: unique symbol = Symbol.for("@norn/reconcile/Unowned")
export const UNRESOLVED_SYMBOL: unique symbol = Symbol.for("@norn/reconcile/Unresolved")

export type UnownedValue<A extends Record<string, unknown>> = A & {
  readonly [UNOWNED_SYMBOL]: true
}

export function Unowned<A extends Record<string, unknown>>(attrs: A): UnownedValue<A> {
  const copy: Record<string, unknown> = { ...attrs }
  Object.defineProperty(copy, UNOWNED_SYMBOL, {
    value: true,
    enumerable: false,
    configurable: true,
  })
  return copy as UnownedValue<A>
}

export function isUnowned(value: unknown): value is UnownedValue<Record<string, unknown>> {
  return (
    typeof value === "object" &&
    value !== null &&
    UNOWNED_SYMBOL in value &&
    (value as Record<symbol, unknown>)[UNOWNED_SYMBOL] === true
  )
}

export function stripUnowned<A>(value: A): A extends UnownedValue<infer Inner> ? Inner : A {
  if (!isUnowned(value)) return value as A extends UnownedValue<infer Inner> ? Inner : A
  return { ...value } as A extends UnownedValue<infer Inner> ? Inner : A
}

export function unownedUnlessPrevious<A extends Record<string, unknown>>(
  attrs: A,
  previous: Record<string, unknown> | undefined,
  key: keyof A & string,
): A | UnownedValue<A> {
  if (
    previous !== undefined &&
    Object.hasOwn(previous, key) &&
    Object.hasOwn(attrs, key) &&
    previous[key] !== undefined &&
    previous[key] === attrs[key]
  ) {
    return attrs
  }
  return Unowned(attrs)
}

export interface UnresolvedMarker {
  readonly [UNRESOLVED_SYMBOL]: true
}

export const Unresolved: UnresolvedMarker = Object.freeze({
  [UNRESOLVED_SYMBOL]: true as const,
})

export function isUnresolved(value: unknown): value is UnresolvedMarker {
  return (
    typeof value === "object" &&
    value !== null &&
    UNRESOLVED_SYMBOL in value &&
    (value as Record<symbol, unknown>)[UNRESOLVED_SYMBOL] === true
  )
}

export class OwnedBySomeoneElse extends Data.TaggedError("OwnedBySomeoneElse")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly message: string
}> {}

export class UnverifiableReplacement extends Data.TaggedError("UnverifiableReplacement")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly message: string
}> {}

export class UnresolvedIdentity extends Data.TaggedError("UnresolvedIdentity")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly message: string
}> {}

export class UnresolvedObservation extends Data.TaggedError("UnresolvedObservation")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly message: string
}> {}

export class AdoptPolicy extends Context.Service<
  AdoptPolicy,
  { readonly adopt: boolean }
>()("@norn/reconcile/AdoptPolicy") {}

export const AdoptPolicyLayer = (adopt: boolean): Layer.Layer<AdoptPolicy> =>
  Layer.succeed(AdoptPolicy, { adopt })

export const currentAdoptPolicy: Effect.Effect<boolean> = Effect.serviceOption(AdoptPolicy).pipe(
  Effect.map((opt) => (opt._tag === "Some" ? opt.value.adopt : false)),
)

export type RemovalPolicy = "destroy" | "retain" | "protect"

export class ProtectedResource extends Data.TaggedError("ProtectedResource")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly operation: "delete" | "replace" | "overwrite"
  readonly message: string
}> {}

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

export type FormerFqn = string | { readonly fqn: FQN }

export const RENAME_POLICY_KEY = "renamedFrom" as const

export function renamedFrom(...entries: readonly FormerFqn[]): readonly FormerFqn[] {
  return entries
}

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

export function omitRenamePolicy<T extends Record<string, unknown>>(
  props: T,
): Omit<T, typeof RENAME_POLICY_KEY> {
  if (!Object.hasOwn(props, RENAME_POLICY_KEY)) {
    return props
  }
  const next: Record<string, unknown> = {}
  for (const [key, value] of Object.entries(props)) {
    if (key === RENAME_POLICY_KEY) continue
    defineOwnProperty(next, key, value)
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
