/**
 * Resource provider contract, dual-mode (`local` / `live`) routing, legacy alias resolution,
 * and `ProviderRegistry` Effect service.
 */
import { Context, Data, Effect, Layer, Option } from "effect"
import type { BindingEntry, Diff } from "./diff.ts"
import type { FQN } from "./fqn.ts"
import type { UnownedValue, UnresolvedMarker } from "./policies.ts"
import type { ProviderMode } from "./state.ts"

// ---------------------------------------------------------------------------
// Provider Errors
// ---------------------------------------------------------------------------

/**
 * Raised at plan time when a persisted state row references a resource type with no
 * registered provider (or alias). Refuses to proceed so physical resources are never stranded.
 */
export class MissingProviderError extends Data.TaggedError("MissingProviderError")<{
  readonly resourceType: string
  readonly fqn: FQN
  readonly message: string
}> {}

export function missingProviderError(resourceType: string, fqn: FQN): MissingProviderError {
  return new MissingProviderError({
    resourceType,
    fqn,
    message:
      `No provider is registered for resource type '${resourceType}' (state row '${fqn}'). ` +
      `Re-register the provider or declare '${resourceType}' in the replacement provider's aliases.`,
  })
}

/**
 * A started deletion that the external provider cannot finish synchronously.
 * During replacement GC, the old generation stays in state and is retried on the next apply;
 * during explicit destroy or orphan delete, this fails the operation.
 */
export class DeleteInProgress extends Data.TaggedError("DeleteInProgress")<{
  readonly fqn?: FQN | undefined
  readonly message: string
}> {}

/** Raised when a read-only `lookup` targets a resource already managed by this stack. */
export class LookupOfManagedResourceError extends Data.TaggedError("LookupOfManagedResourceError")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly message: string
}> {}

// ---------------------------------------------------------------------------
// Provider Contract
// ---------------------------------------------------------------------------

export interface ProviderCallMeta {
  readonly id: string
  readonly fqn: FQN
  readonly instanceId: string
  readonly stack: string
  readonly stage: string
}

export interface DiffInput<P = Record<string, unknown>, A = Record<string, unknown>>
  extends ProviderCallMeta {
  readonly olds: P
  readonly news: P
  readonly output: A
  readonly oldBindings: readonly BindingEntry[]
  readonly newBindings: readonly BindingEntry[]
  /** True when `--force` is active so providers can still emit stable attributes on NoopDiff. */
  readonly force?: boolean | undefined
}

export interface ReconcileInput<P = Record<string, unknown>, A = Record<string, unknown>>
  extends ProviderCallMeta {
  readonly news: P
  /** `undefined` on initial create, post-adoption reconcile, and replacement create. */
  readonly olds: P | undefined
  /** Prior live attributes (`undefined` on fresh create; precreate stub or observed attr otherwise). */
  readonly output: A | undefined
  readonly bindings: readonly BindingEntry[]
  /** True when the resource carries `RemovalPolicy: "protect"`. */
  readonly protected: boolean
  readonly op: "create" | "update"
}

export interface ReadInput<P = Record<string, unknown>, A = Record<string, unknown>>
  extends ProviderCallMeta {
  readonly olds: P | undefined
  readonly output: A | undefined
}

export interface ObserveInput<P = Record<string, unknown>, A = Record<string, unknown>>
  extends ProviderCallMeta {
  readonly news: P
  readonly previous?: A | undefined
}

export interface PrecreateInput<P = Record<string, unknown>> extends ProviderCallMeta {
  readonly news: P
  readonly bindings: readonly BindingEntry[]
}

export interface DeleteInput<P = Record<string, unknown>, A = Record<string, unknown>>
  extends ProviderCallMeta {
  readonly olds: P
  readonly output: A
  readonly bindings: readonly BindingEntry[]
}

export type ReadResult<A extends Record<string, unknown> = Record<string, unknown>> =
  | A
  | UnownedValue<A>
  | undefined

export type ObserveResult<A extends Record<string, unknown> = Record<string, unknown>> =
  | A
  | UnownedValue<A>
  | UnresolvedMarker
  | undefined

export interface ProviderService<
  P = Record<string, unknown>,
  A extends Record<string, unknown> = Record<string, unknown>,
  E = unknown,
> {
  /** Canonical resource type string (e.g. `"polar:product"`, `"cloudflare:r2-bucket"`). */
  readonly type: string
  /** Legacy type names migrated seamlessly to this provider without replacing physical resources. */
  readonly aliases?: readonly string[] | undefined
  /** Schema/provider version stamped onto persisted state rows. */
  readonly version?: number | undefined
  /** Attribute keys guaranteed stable across updates unless overridden by `diff.stables`. */
  readonly stables?: readonly string[] | undefined
  /** Dual-mode variants (`local` emulator vs `live` cloud); omitted for mode-agnostic providers. */
  readonly modes?: {
    readonly local: Effect.Effect<ProviderService<P, A, E>>
    readonly live: Effect.Effect<ProviderService<P, A, E>>
  } | undefined

  readonly diff?: ((input: DiffInput<P, A>) => Effect.Effect<Diff | undefined, E>) | undefined
  readonly read?: ((input: ReadInput<P, A>) => Effect.Effect<ReadResult<A>, E>) | undefined
  readonly observe?: ((input: ObserveInput<P, A>) => Effect.Effect<ObserveResult<A>, E>) | undefined
  readonly precreate?: ((input: PrecreateInput<P>) => Effect.Effect<A, E>) | undefined
  readonly reconcile: (input: ReconcileInput<P, A>) => Effect.Effect<A, E>
  readonly delete: (input: DeleteInput<P, A>) => Effect.Effect<void, E | DeleteInProgress>
  readonly lookup?: ((query: P) => Effect.Effect<A | undefined, E>) | undefined
  readonly list?: (() => Effect.Effect<readonly A[], E>) | undefined
}

export type AnyProviderService = ProviderService<unknown, Record<string, unknown>, unknown>

// ---------------------------------------------------------------------------
// DefaultProviderMode & ProviderRegistry Effect Services
// ---------------------------------------------------------------------------

export class DefaultProviderMode extends Context.Service<
  DefaultProviderMode,
  { readonly mode: ProviderMode }
>()("@norn/reconcile/DefaultProviderMode") {}

export const DefaultProviderModeLayer = (mode: ProviderMode): Layer.Layer<DefaultProviderMode> =>
  Layer.succeed(DefaultProviderMode, { mode })

export const currentDefaultProviderMode: Effect.Effect<ProviderMode> = Effect.serviceOption(
  DefaultProviderMode,
).pipe(Effect.map((opt) => (opt._tag === "Some" ? opt.value.mode : "live")))

export interface ProviderRegistryShape {
  readonly findRegistration: (resourceType: string) => Option.Option<AnyProviderService>
  readonly find: (
    resourceType: string,
    mode?: ProviderMode,
  ) => Effect.Effect<Option.Option<AnyProviderService>>
  readonly listTypes: () => readonly string[]
}

export class ProviderRegistry extends Context.Service<
  ProviderRegistry,
  ProviderRegistryShape
>()("@norn/reconcile/ProviderRegistry") {}

/** Resolve a concrete provider variant for `mode` (or the registration itself if mode-agnostic). */
export function resolveProviderForMode(
  service: AnyProviderService,
  mode: ProviderMode | undefined,
): Effect.Effect<AnyProviderService> {
  if (mode !== undefined && service.modes !== undefined) {
    return service.modes[mode]
  }
  return Effect.succeed(service)
}

/** Build a `ProviderRegistry` from a list of providers (supporting canonical types and `aliases`). */
export function makeProviderRegistry(
  providers: readonly AnyProviderService[],
): ProviderRegistryShape {
  const byType = new Map<string, AnyProviderService>()
  const byAlias = new Map<string, AnyProviderService>()

  for (const provider of providers) {
    byType.set(provider.type, provider)
    if (provider.aliases !== undefined) {
      for (const alias of provider.aliases) {
        if (!byAlias.has(alias)) {
          byAlias.set(alias, provider)
        }
      }
    }
  }

  const findRegistration = (resourceType: string): Option.Option<AnyProviderService> => {
    const direct = byType.get(resourceType)
    if (direct !== undefined) return Option.some(direct)
    const aliased = byAlias.get(resourceType)
    if (aliased !== undefined) return Option.some(aliased)
    return Option.none()
  }

  return {
    findRegistration,
    find: (resourceType, mode) =>
      Effect.gen(function* () {
        const reg = findRegistration(resourceType)
        if (Option.isNone(reg)) return Option.none()
        const effectiveMode = mode ?? (yield* currentDefaultProviderMode)
        const resolved = yield* resolveProviderForMode(reg.value, effectiveMode)
        return Option.some(resolved)
      }),
    listTypes: () => [...byType.keys()].sort(),
  }
}

/** Provide a `ProviderRegistry` Layer from a list of typed providers. */
export function ProviderRegistryLayer(
  providers: readonly AnyProviderService[],
): Layer.Layer<ProviderRegistry> {
  return Layer.succeed(ProviderRegistry, makeProviderRegistry(providers))
}

/** Helper to define a strongly-typed `ProviderService` widened cleanly to `AnyProviderService`. */
export function defineProvider<
  P,
  A extends Record<string, unknown>,
  E = unknown,
>(provider: ProviderService<P, A, E>): AnyProviderService {
  return provider as unknown as AnyProviderService
}
