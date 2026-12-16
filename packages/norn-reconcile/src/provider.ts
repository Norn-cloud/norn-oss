import { Context, Data, Effect, Layer, Option } from "effect"
import type { BindingEntry, Diff } from "./diff.ts"
import type { FQN } from "./fqn.ts"
import type { UnownedValue, UnresolvedMarker } from "./policies.ts"
import type { ProviderMode } from "./state.ts"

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

export class DeleteInProgress extends Data.TaggedError("DeleteInProgress")<{
  readonly fqn?: FQN | undefined
  readonly message: string
}> {}

export class LookupOfManagedResourceError extends Data.TaggedError("LookupOfManagedResourceError")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly message: string
}> {}

/** Required fields: `id`, `fqn`, `instanceId`, `stack`, `stage`. */
export interface ProviderCallMeta {
  readonly id: string
  readonly fqn: FQN
  readonly instanceId: string
  readonly stack: string
  readonly stage: string
}

/** Required fields: `olds`, `news`, `output`, `oldBindings`, `newBindings`. Optional fields: `force`. */
export interface DiffInput<P = Record<string, unknown>, A = Record<string, unknown>>
  extends ProviderCallMeta {
  readonly olds: P
  readonly news: P
  readonly output: A
  readonly oldBindings: readonly BindingEntry[]
  readonly newBindings: readonly BindingEntry[]
  readonly force?: boolean | undefined
}

/** Required fields: `news`, `olds`, `output`, `bindings`, `protected`, `op`. */
export interface ReconcileInput<P = Record<string, unknown>, A = Record<string, unknown>>
  extends ProviderCallMeta {
  readonly news: P
  readonly olds: P | undefined
  readonly output: A | undefined
  readonly bindings: readonly BindingEntry[]
  readonly protected: boolean
  readonly op: "create" | "update"
}

/** Required fields: `olds`, `output`. */
export interface ReadInput<P = Record<string, unknown>, A = Record<string, unknown>>
  extends ProviderCallMeta {
  readonly olds: P | undefined
  readonly output: A | undefined
}

/** Required fields: `news`. Optional fields: `previous`. */
export interface ObserveInput<P = Record<string, unknown>, A = Record<string, unknown>>
  extends ProviderCallMeta {
  readonly news: P
  readonly previous?: A | undefined
}

/** Required fields: `news`, `bindings`. */
export interface PrecreateInput<P = Record<string, unknown>> extends ProviderCallMeta {
  readonly news: P
  readonly bindings: readonly BindingEntry[]
}

/** Required fields: `olds`, `output`, `bindings`. */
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

/** Required fields: `type`, `reconcile`, `delete`. Optional fields: `aliases`, `version`, `stables`, `modes`, `diff`, `read`, `observe`, `precreate`, `lookup`, `list`. */
export interface ProviderService<
  P = Record<string, unknown>,
  A extends Record<string, unknown> = Record<string, unknown>,
  E = unknown,
> {
  readonly type: string
  readonly aliases?: readonly string[] | undefined
  readonly version?: number | undefined
  readonly stables?: readonly string[] | undefined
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

export class DefaultProviderMode extends Context.Service<
  DefaultProviderMode,
  { readonly mode: ProviderMode }
>()("@norn/reconcile/DefaultProviderMode") {}

export const DefaultProviderModeLayer = (mode: ProviderMode): Layer.Layer<DefaultProviderMode> =>
  Layer.succeed(DefaultProviderMode, { mode })

export const currentDefaultProviderMode: Effect.Effect<ProviderMode> = Effect.serviceOption(
  DefaultProviderMode,
).pipe(Effect.map((opt) => (opt._tag === "Some" ? opt.value.mode : "live")))

/** Required fields: `findRegistration`, `find`, `listTypes`. */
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

export function resolveProviderForMode(
  service: AnyProviderService,
  mode: ProviderMode | undefined,
): Effect.Effect<AnyProviderService> {
  if (mode !== undefined && service.modes !== undefined) {
    return service.modes[mode]
  }
  return Effect.succeed(service)
}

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

export function ProviderRegistryLayer(
  providers: readonly AnyProviderService[],
): Layer.Layer<ProviderRegistry> {
  return Layer.succeed(ProviderRegistry, makeProviderRegistry(providers))
}

export function defineProvider<
  P,
  A extends Record<string, unknown>,
  E = unknown,
>(provider: ProviderService<P, A, E>): AnyProviderService {
  return provider as unknown as AnyProviderService
}
