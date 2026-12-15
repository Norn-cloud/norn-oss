/**
 * Ergonomic Effect builders and dual-mode provider/binding primitives for `@norn/reconcile`:
 * - `Namespace` ambient Effect service (`withNamespace("billing", eff)`)
 * - `defineStack`, `declareResource`, `declareAction` (with `Captures` reactive capture support)
 * - `ProviderLayer.dual` (lazy memoized `local`/`live` variants + `localDataPlane`/`liveDataPlane`)
 * - `physicalName` deterministic length-bounded naming helper
 * - `defineBinding` (`BindingService` dual deploy-time wiring + runtime call + `CapabilityGraph`)
 */
import { Context, Data, Deferred, Duration, Effect, Exit, Layer, Redacted } from "effect"
import { hashInput, type BindingEntry } from "./diff.ts"
import {
  formatFqn,
  makeNamespace,
  namespaceSegments,
  type FQN,
  type NamespaceNode,
} from "./fqn.ts"
import {
  outputProxy,
  resourceOutput,
  type OutputExpr,
  type OutputProxy,
  type ResourceExpr,
} from "./output.ts"
import type { ActionDeclaration, ResourceDeclaration, StackSpec } from "./plan.ts"
import type { FormerFqn, RemovalPolicy } from "./policies.ts"
import {
  defineProvider,
  ProviderRegistryLayer,
  type AnyProviderService,
  type ProviderRegistry,
  type ProviderService,
} from "./provider.ts"
import type { ProviderMode } from "./state.ts"

// ---------------------------------------------------------------------------
// 1. Ambient `Namespace` Effect Service
// ---------------------------------------------------------------------------

export interface NamespaceServiceShape {
  readonly node: NamespaceNode | undefined
}

export class Namespace extends Context.Service<Namespace, NamespaceServiceShape>()(
  "@norn/reconcile/Namespace",
) {}

/** Read the active ambient `NamespaceNode` (or `undefined` at stack root). */
export const currentNamespace: Effect.Effect<NamespaceNode | undefined> = Effect.serviceOption(
  Namespace,
).pipe(Effect.map((opt) => (opt._tag === "Some" ? opt.value.node : undefined)))

/** Build a `Layer` providing a root `Namespace`. */
export function NamespaceLayer(segments: string | readonly string[]): Layer.Layer<Namespace> {
  const list = typeof segments === "string" ? segments.split("/").filter((s) => s.length > 0) : segments
  return Layer.succeed(Namespace, { node: makeNamespace(list) })
}

/**
 * Scope nested resource/action declarations inside one or more namespace segments,
 * auto-prefixing onto any enclosing `Namespace`.
 */
export function withNamespace<A, E, R>(
  segments: string | readonly string[],
  effect: Effect.Effect<A, E, R>,
): Effect.Effect<A, E, Exclude<R, Namespace>> {
  const parts =
    typeof segments === "string"
      ? segments.split("/").filter((s) => s.length > 0)
      : segments.filter((s) => s.length > 0)

  return Effect.gen(function* () {
    const parent = yield* currentNamespace
    const combined = makeNamespace([...namespaceSegments(parent), ...parts])
    return yield* Effect.provideService(effect, Namespace, { node: combined })
  })
}

// ---------------------------------------------------------------------------
// 2. Capability Graph & Dual Deploy/Runtime `defineBinding` (`BindingService`)
// ---------------------------------------------------------------------------

export interface CapabilityEdge {
  readonly from: FQN
  readonly to: FQN
  readonly tag: string
  readonly sid: string
  readonly permissions?: readonly string[] | undefined
  readonly metadata?: Readonly<Record<string, unknown>> | undefined
}

export interface CapabilityGraph {
  readonly edges: readonly CapabilityEdge[]
  readonly outgoing: (fqn: FQN) => readonly CapabilityEdge[]
  readonly incoming: (fqn: FQN) => readonly CapabilityEdge[]
  readonly hasCapability: (from: FQN, to: FQN, tag: string) => boolean
}

export function makeCapabilityGraph(edges: readonly CapabilityEdge[]): CapabilityGraph {
  const sorted = [...edges].sort((a, b) => {
    const ka = `${a.from}\0${a.to}\0${a.tag}\0${a.sid}`
    const kb = `${b.from}\0${b.to}\0${b.tag}\0${b.sid}`
    return ka < kb ? -1 : ka > kb ? 1 : 0
  })
  return {
    edges: sorted,
    outgoing: (fqn) => sorted.filter((e) => e.from === fqn),
    incoming: (fqn) => sorted.filter((e) => e.to === fqn),
    hasCapability: (from, to, tag) =>
      sorted.some((e) => e.from === from && e.to === to && e.tag === tag),
  }
}

export class MissingBindingHandlerError extends Data.TaggedError("MissingBindingHandlerError")<{
  readonly tag: string
  readonly message: string
}> {}

export interface BindingHandlerEntry {
  readonly tag: string
  readonly call: (target: unknown, request: unknown) => Effect.Effect<unknown, unknown>
}

export interface BindingServiceShape {
  readonly call: (
    tag: string,
    target: unknown,
    request: unknown,
  ) => Effect.Effect<unknown, unknown>
  readonly hasHandler: (tag: string) => boolean
  readonly listTags: () => readonly string[]
}

export class BindingService extends Context.Service<BindingService, BindingServiceShape>()(
  "@norn/reconcile/BindingService",
) {}

/** Compose one or more `defineBinding` definitions into a single runtime `BindingService` Layer. */
export function makeBindingServiceLayer(
  handlers: readonly { readonly handler: BindingHandlerEntry }[],
): Layer.Layer<BindingService> {
  const byTag = new Map<string, BindingHandlerEntry>()
  for (const item of handlers) {
    byTag.set(item.handler.tag, item.handler)
  }
  return Layer.succeed(BindingService, {
    call: (tag, target, request) => {
      const entry = byTag.get(tag)
      if (entry === undefined) {
        return Effect.fail(
          new MissingBindingHandlerError({
            tag,
            message: `No runtime BindingService handler registered for capability tag '${tag}'.`,
          }),
        )
      }
      return entry.call(target, request)
    },
    hasHandler: (tag) => byTag.has(tag),
    listTags: () => [...byTag.keys()].sort(),
  })
}

export interface BindingDefinition<Target, DataPayload, Req, Res, E = unknown> {
  readonly tag: string
  readonly permissions?: readonly string[] | undefined
  /** Produce deploy-time `BindingEntry` wiring payload from the target handle/descriptor. */
  readonly wire: (target: Target) => {
    readonly sid?: string | undefined
    readonly targetFqn?: FQN | undefined
    readonly data: DataPayload
    readonly metadata?: Readonly<Record<string, unknown>> | undefined
  }
  /** Runtime capability handler executed via `BindingService` or `binding.call`. */
  readonly runtime: (input: {
    readonly target: Target
    readonly request: Req
  }) => Effect.Effect<Res, E>
}

export interface DefinedBinding<Target, DataPayload, Req, Res, E = unknown> {
  readonly tag: string
  readonly permissions?: readonly string[] | undefined
  /** Pure deploy-time `BindingEntry` builder (does not require `StackCollector`). */
  readonly entry: (target: Target) => BindingEntry
  /** Deploy-time binding attachment that also records the edge in the stack's `CapabilityGraph`. */
  readonly attach: (
    consumer: FQN | ResourceHandle<Record<string, unknown>>,
    target: Target,
  ) => Effect.Effect<BindingEntry, never, StackCollector>
  /** Runtime capability invocation (routes through ambient `BindingService` when registered, else runs default `runtime`). */
  readonly call: (target: Target, request: Req) => Effect.Effect<Res, E>
  /** Single-handler `BindingService` Layer for this capability. */
  readonly layer: Layer.Layer<BindingService>
  readonly handler: BindingHandlerEntry
  readonly _dataType?: () => DataPayload
}

function inferTargetFqn(target: unknown): FQN {
  if (typeof target === "object" && target !== null) {
    const rec = target as Record<string, unknown>
    if (typeof rec.fqn === "string" && rec.fqn.length > 0) {
      return rec.fqn
    }
  }
  return "external"
}

/**
 * Define a dual deploy-time / runtime capability binding:
 * - At deploy time, `.attach(consumer, target)` produces a `BindingEntry` and records a
 *   `CapabilityEdge` in the stack's `CapabilityGraph`.
 * - At runtime, `.call(target, request)` invokes the capability via `BindingService` (if provided)
 *   or directly via the binding's `runtime` handler.
 */
export function defineBinding<Target, DataPayload, Req, Res, E = unknown>(
  definition: BindingDefinition<Target, DataPayload, Req, Res, E>,
): DefinedBinding<Target, DataPayload, Req, Res, E> {
  const buildWired = (target: Target) => {
    const wired = definition.wire(target)
    const targetFqn = wired.targetFqn ?? inferTargetFqn(target)
    const sid = wired.sid ?? `${definition.tag}:${targetFqn}`
    return {
      sid,
      targetFqn,
      entry: {
        sid,
        tag: definition.tag,
        data: wired.data,
      } satisfies BindingEntry,
      metadata: wired.metadata,
    }
  }

  const handler: BindingHandlerEntry = {
    tag: definition.tag,
    call: (target, request) =>
      definition.runtime({
        target: target as Target,
        request: request as Req,
      }),
  }

  const layer = makeBindingServiceLayer([{ handler }])

  return {
    tag: definition.tag,
    ...(definition.permissions !== undefined ? { permissions: definition.permissions } : {}),
    entry: (target) => buildWired(target).entry,
    attach: (consumer, target) =>
      Effect.gen(function* () {
        const collector = yield* StackCollector
        const ns = yield* currentNamespace
        const fromFqn =
          typeof consumer === "string"
            ? consumer.includes("/") || ns === undefined
              ? consumer
              : formatFqn(ns, consumer)
            : consumer.fqn
        const wired = buildWired(target)
        yield* collector.recordCapability({
          from: fromFqn,
          to: wired.targetFqn,
          tag: definition.tag,
          sid: wired.sid,
          ...(definition.permissions !== undefined ? { permissions: definition.permissions } : {}),
          ...(wired.metadata !== undefined ? { metadata: wired.metadata } : {}),
        })
        return wired.entry
      }),
    call: (target, request) =>
      Effect.serviceOption(BindingService).pipe(
        Effect.flatMap((opt) => {
          if (opt._tag === "Some" && opt.value.hasHandler(definition.tag)) {
            return opt.value.call(definition.tag, target, request) as Effect.Effect<Res, E>
          }
          return definition.runtime({ target, request })
        }),
      ),
    layer,
    handler,
  }
}

// ---------------------------------------------------------------------------
// 3. `defineStack`, `declareResource`, `declareAction` (+ `Captures`)
// ---------------------------------------------------------------------------

export const CAPTURES_SYMBOL: unique symbol = Symbol.for("@norn/reconcile/Captures")

export interface CapturesBag<C extends Record<string, unknown> = Record<string, unknown>> {
  readonly [CAPTURES_SYMBOL]: true
  readonly values: C
}

/** Wrap a typed record of values / `OutputExpr`s as reactive Action `Captures`. */
export function captures<const C extends Record<string, unknown>>(values: C): CapturesBag<C> {
  return { [CAPTURES_SYMBOL]: true, values }
}

export function isCapturesBag(value: unknown): value is CapturesBag<Record<string, unknown>> {
  return typeof value === "object" && value !== null && CAPTURES_SYMBOL in value
}

/** Recursively unwrap `OutputExpr<V>` leaves into their concrete resolved types `V`. */
export type UnwrapInput<T> =
  T extends OutputExpr<infer V>
    ? V
    : T extends Date | Uint8Array | Duration.Duration | Redacted.Redacted<unknown>
      ? T
      : T extends readonly (infer Item)[]
        ? readonly UnwrapInput<Item>[]
        : T extends Record<string, unknown>
          ? { readonly [K in keyof T]: UnwrapInput<T[K]> }
          : T

export interface StackCollectorShape {
  readonly stack: string
  readonly stage: string
  readonly addResource: (decl: ResourceDeclaration) => Effect.Effect<void>
  readonly addAction: (decl: ActionDeclaration) => Effect.Effect<void>
  readonly recordCapability: (edge: CapabilityEdge) => Effect.Effect<void>
}

export class StackCollector extends Context.Service<StackCollector, StackCollectorShape>()(
  "@norn/reconcile/StackCollector",
) {}

export interface ResourceHandle<A extends Record<string, unknown> = Record<string, unknown>> {
  readonly fqn: FQN
  readonly logicalId: string
  readonly namespace: NamespaceNode | undefined
  readonly type: string
  /** Proxy-chained attribute output (`db.attr.id`, `db.attr.endpoint.host`). */
  readonly attr: OutputProxy<A, ResourceExpr<A>>
  /** Alias for `attr` (root `ResourceExpr<A>` proxy). */
  readonly output: OutputProxy<A, ResourceExpr<A>>
}

export interface DeclareResourceOptions {
  readonly bindings?: readonly BindingEntry[] | undefined
  readonly adopt?: boolean | undefined
  readonly removalPolicy?: RemovalPolicy | undefined
  readonly renamedFrom?: readonly FormerFqn[] | undefined
  readonly mode?: ProviderMode | undefined
}

/**
 * Declare a managed resource inside `defineStack`, automatically inheriting the ambient
 * `Namespace` and returning a typed `ResourceHandle<A>` with proxy-chained `.attr`.
 */
export function declareResource<
  A extends Record<string, unknown> = Record<string, unknown>,
  P extends Record<string, unknown> = Record<string, unknown>,
>(
  logicalId: string,
  type: string,
  props: P,
  options?: DeclareResourceOptions,
): Effect.Effect<ResourceHandle<A>, never, StackCollector> {
  return Effect.gen(function* () {
    const collector = yield* StackCollector
    const ns = yield* currentNamespace
    const fqn = formatFqn(ns, logicalId)

    yield* collector.addResource({
      logicalId,
      namespace: ns,
      fqn,
      type,
      props,
      ...(options?.bindings !== undefined ? { bindings: options.bindings } : {}),
      ...(options?.adopt !== undefined ? { adopt: options.adopt } : {}),
      ...(options?.removalPolicy !== undefined ? { removalPolicy: options.removalPolicy } : {}),
      ...(options?.renamedFrom !== undefined ? { renamedFrom: options.renamedFrom } : {}),
      ...(options?.mode !== undefined ? { mode: options.mode } : {}),
    })

    const expr = outputProxy<A, ResourceExpr<A>>(resourceOutput<A>(fqn))
    return {
      fqn,
      logicalId,
      namespace: ns,
      type,
      attr: expr,
      output: expr,
    }
  })
}

export interface ActionHandle<O = unknown> {
  readonly fqn: FQN
  readonly logicalId: string
  readonly namespace: NamespaceNode | undefined
  readonly type: string
  readonly output: OutputProxy<O, ResourceExpr<O>>
}

export interface DeclareActionOptions<
  I,
  O,
  E = unknown,
  C extends Record<string, unknown> = Record<string, never>,
> {
  readonly type?: string | undefined
  readonly input?: I | undefined
  /** Reactive captured values or `OutputExpr`s hashed with input and passed resolved to `run`. */
  readonly captures?: C | CapturesBag<C> | undefined
  readonly run: (
    input: UnwrapInput<I>,
    captured: UnwrapInput<C>,
  ) => Effect.Effect<O, E>
}

/**
 * Declare a cached side-effecting action inside `defineStack` with ambient `Namespace`
 * and reactive `Captures` support.
 */
export function declareAction<
  O,
  I = undefined,
  E = unknown,
  C extends Record<string, unknown> = Record<string, never>,
>(
  logicalId: string,
  options: DeclareActionOptions<I, O, E, C>,
): Effect.Effect<ActionHandle<O>, never, StackCollector> {
  return Effect.gen(function* () {
    const collector = yield* StackCollector
    const ns = yield* currentNamespace
    const fqn = formatFqn(ns, logicalId)
    const actionType = options.type ?? "action"
    const hasCaptures = options.captures !== undefined
    const rawCaptures = hasCaptures
      ? isCapturesBag(options.captures)
        ? options.captures.values
        : options.captures
      : undefined

    const combinedInput: unknown = hasCaptures
      ? { input: options.input, captures: rawCaptures }
      : options.input

    yield* collector.addAction({
      logicalId,
      namespace: ns,
      fqn,
      type: actionType,
      input: combinedInput,
      run: (resolved) => {
        if (hasCaptures && typeof resolved === "object" && resolved !== null) {
          const envelope = resolved as { readonly input: unknown; readonly captures: unknown }
          return options.run(
            envelope.input as UnwrapInput<I>,
            envelope.captures as UnwrapInput<C>,
          )
        }
        return options.run(
          resolved as UnwrapInput<I>,
          {} as UnwrapInput<C>,
        )
      },
    })

    return {
      fqn,
      logicalId,
      namespace: ns,
      type: actionType,
      output: outputProxy<O, ResourceExpr<O>>(resourceOutput<O>(fqn)),
    }
  })
}

export interface DefinedStack<Out = unknown> {
  readonly stack: string
  readonly stage: string
  readonly spec: StackSpec
  readonly output: Out
  readonly capabilityGraph: CapabilityGraph
}

/**
 * Execute an Effect stack declaration program, collecting resources, actions,
 * stack output, and `CapabilityGraph` edges into a canonical `StackSpec`.
 */
export function defineStack<Out = undefined, E = never, R = never>(
  config: { readonly stack: string; readonly stage: string },
  program: Effect.Effect<Out, E, R | StackCollector>,
): Effect.Effect<DefinedStack<Out>, E, Exclude<R, StackCollector | Namespace>> {
  return Effect.gen(function* () {
    const resources: ResourceDeclaration[] = []
    const actions: ActionDeclaration[] = []
    const capabilities: CapabilityEdge[] = []

    const collector: StackCollectorShape = {
      stack: config.stack,
      stage: config.stage,
      addResource: (decl) =>
        Effect.sync(() => {
          resources.push(decl)
        }),
      addAction: (decl) =>
        Effect.sync(() => {
          actions.push(decl)
        }),
      recordCapability: (edge) =>
        Effect.sync(() => {
          capabilities.push(edge)
        }),
    }

    const baseLayer = Layer.merge(
      Layer.succeed(StackCollector, collector),
      Layer.succeed(Namespace, { node: undefined }),
    )
    const output = yield* program.pipe(Effect.provide(baseLayer))

    const spec: StackSpec = {
      stack: config.stack,
      stage: config.stage,
      resources,
      actions,
      ...(output !== undefined ? { output } : {}),
    }

    return {
      stack: config.stack,
      stage: config.stage,
      spec,
      output,
      capabilityGraph: makeCapabilityGraph(capabilities),
    }
  })
}

// ---------------------------------------------------------------------------
// 4. `ProviderLayer.dual` (Lazy Memoized `local` / `live` + Data Plane Descriptors)
// ---------------------------------------------------------------------------

export interface DataPlaneDescriptor {
  readonly mode: ProviderMode
  readonly kind: string
  readonly endpoint?: string | undefined
  readonly env?: Readonly<Record<string, string>> | undefined
  readonly metadata?: Readonly<Record<string, unknown>> | undefined
}

export interface DualProviderSpec<
  P = Record<string, unknown>,
  A extends Record<string, unknown> = Record<string, unknown>,
  E = unknown,
> {
  readonly type: string
  readonly aliases?: readonly string[] | undefined
  readonly version?: number | undefined
  readonly stables?: readonly string[] | undefined
  readonly local: Effect.Effect<Omit<ProviderService<P, A, E>, "type" | "modes">>
  readonly live: Effect.Effect<Omit<ProviderService<P, A, E>, "type" | "modes">>
  readonly localDataPlane?: DataPlaneDescriptor | undefined
  readonly liveDataPlane?: DataPlaneDescriptor | undefined
}

export interface DualProviderBundle<
  P = Record<string, unknown>,
  A extends Record<string, unknown> = Record<string, unknown>,
  E = unknown,
> {
  readonly type: string
  readonly provider: AnyProviderService
  readonly typedProvider: ProviderService<P, A, E>
  readonly localDataPlane?: DataPlaneDescriptor | undefined
  readonly liveDataPlane?: DataPlaneDescriptor | undefined
  readonly dataPlaneFor: (mode: ProviderMode) => DataPlaneDescriptor | undefined
  readonly layer: Layer.Layer<ProviderRegistry>
}

function memoizeLazyProvider<P, A extends Record<string, unknown>, E>(
  meta: {
    readonly type: string
    readonly aliases?: readonly string[] | undefined
    readonly version?: number | undefined
    readonly stables?: readonly string[] | undefined
  },
  factory: Effect.Effect<Omit<ProviderService<P, A, E>, "type" | "modes">>,
): Effect.Effect<ProviderService<P, A, E>> {
  let cached: ProviderService<P, A, E> | undefined = undefined
  let inflight: Deferred.Deferred<ProviderService<P, A, E>> | undefined = undefined

  return Effect.uninterruptibleMask((restore) =>
    Effect.suspend(() => {
      if (cached !== undefined) {
        return Effect.succeed(cached)
      }
      if (inflight !== undefined) {
        return restore(Deferred.await(inflight))
      }
      const gate = Deferred.makeUnsafe<ProviderService<P, A, E>>()
      inflight = gate
      return restore(factory).pipe(
        Effect.map(
          (impl): ProviderService<P, A, E> => ({
            ...impl,
            type: meta.type,
            ...(meta.aliases !== undefined ? { aliases: meta.aliases } : {}),
            ...(meta.version !== undefined ? { version: meta.version } : {}),
            ...(meta.stables !== undefined ? { stables: meta.stables } : {}),
          }),
        ),
        Effect.onExit((exit) => {
          if (inflight === gate) {
            inflight = undefined
          }
          if (Exit.isSuccess(exit)) {
            cached = exit.value
            return Deferred.succeed(gate, exit.value).pipe(Effect.asVoid)
          }
          return Deferred.failCause(gate, exit.cause).pipe(Effect.asVoid)
        }),
      )
    }),
  )
}

/**
 * Build a dual-mode provider bundle whose `local` and `live` variants are lazily constructed
 * on first use and memoized across concurrent lookups, alongside optional data-plane descriptors.
 */
export function makeDualProvider<
  P = Record<string, unknown>,
  A extends Record<string, unknown> = Record<string, unknown>,
  E = unknown,
>(spec: DualProviderSpec<P, A, E>): DualProviderBundle<P, A, E> {
  const sharedMeta = {
    type: spec.type,
    aliases: spec.aliases,
    version: spec.version,
    stables: spec.stables,
  }
  const localVariant = memoizeLazyProvider(sharedMeta, spec.local)
  const liveVariant = memoizeLazyProvider(sharedMeta, spec.live)

  const typedProvider: ProviderService<P, A, E> = {
    type: spec.type,
    ...(spec.aliases !== undefined ? { aliases: spec.aliases } : {}),
    ...(spec.version !== undefined ? { version: spec.version } : {}),
    ...(spec.stables !== undefined ? { stables: spec.stables } : {}),
    modes: {
      local: localVariant,
      live: liveVariant,
    },
    // Fallback delegates to live if invoked directly outside mode resolution
    reconcile: (input) => liveVariant.pipe(Effect.flatMap((p) => p.reconcile(input))),
    delete: (input) => liveVariant.pipe(Effect.flatMap((p) => p.delete(input))),
  }

  const provider = defineProvider(typedProvider)
  return {
    type: spec.type,
    provider,
    typedProvider,
    ...(spec.localDataPlane !== undefined ? { localDataPlane: spec.localDataPlane } : {}),
    ...(spec.liveDataPlane !== undefined ? { liveDataPlane: spec.liveDataPlane } : {}),
    dataPlaneFor: (mode) => (mode === "local" ? spec.localDataPlane : spec.liveDataPlane),
    layer: ProviderRegistryLayer([provider]),
  }
}

export type ProviderInput =
  | AnyProviderService
  | { readonly provider: AnyProviderService }

function unwrapProviderInput(input: ProviderInput): AnyProviderService {
  return "provider" in input ? input.provider : input
}

export const ProviderLayer = {
  dual: makeDualProvider,
  single: <P, A extends Record<string, unknown>, E = unknown>(
    provider: ProviderService<P, A, E>,
  ): Layer.Layer<ProviderRegistry> => ProviderRegistryLayer([defineProvider(provider)]),
  merge: (...items: readonly ProviderInput[]): Layer.Layer<ProviderRegistry> =>
    ProviderRegistryLayer(items.map(unwrapProviderInput)),
} as const

// ---------------------------------------------------------------------------
// 5. `physicalName` Deterministic Suffix Helper
// ---------------------------------------------------------------------------

export interface PhysicalNameOptions {
  readonly stack: string
  readonly stage: string
  readonly fqn: FQN
  readonly instanceId?: string | undefined
  /** Optional explicit human prefix override (defaults to `stack-stage-fqn`). */
  readonly prefix?: string | undefined
  /** Maximum total length (default: 63, DNS/bucket safe). */
  readonly maxLength?: number | undefined
  /** Separator character (default: "-"). */
  readonly separator?: string | undefined
  /** Deterministic hex suffix length between 4 and 32 (default: 8). */
  readonly hashLength?: number | undefined
  /** Convert output to lowercase ASCII (default: true). */
  readonly lowercase?: boolean | undefined
}

function sanitizeSlug(raw: string, separator: string, lowercase: boolean): string {
  const normalized = lowercase ? raw.toLowerCase() : raw
  let out = ""
  let prevWasSep = true
  for (let i = 0; i < normalized.length; i += 1) {
    const ch = normalized[i] ?? ""
    const isAlnum =
      (ch >= "a" && ch <= "z") ||
      (ch >= "A" && ch <= "Z") ||
      (ch >= "0" && ch <= "9")
    if (isAlnum) {
      out += ch
      prevWasSep = false
    } else if (!prevWasSep && separator.length > 0) {
      out += separator
      prevWasSep = true
    }
  }
  if (separator.length > 0 && out.endsWith(separator)) {
    out = out.slice(0, out.length - separator.length)
  }
  return out
}

/**
 * Compute a deterministic, collision-resistant, length-bounded physical resource name
 * with a SHA-256 hex suffix derived from `(stack, stage, fqn, instanceId)`.
 */
export function physicalName(options: PhysicalNameOptions): string {
  const separator = options.separator ?? "-"
  const lowercase = options.lowercase ?? true
  const rawMaxLength =
    options.maxLength !== undefined && Number.isFinite(options.maxLength)
      ? options.maxLength
      : 63
  const rawHashLength =
    options.hashLength !== undefined && Number.isFinite(options.hashLength)
      ? options.hashLength
      : 8
  const maxLength = Math.max(8, Math.floor(rawMaxLength))
  const hashLength = Math.max(4, Math.min(32, Math.floor(rawHashLength)))

  const digest = hashInput({
    stack: options.stack,
    stage: options.stage,
    fqn: options.fqn,
    instanceId: options.instanceId ?? "",
  })
  const hex = digest.startsWith("sha256:") ? digest.slice("sha256:".length) : digest
  const suffix = hex.slice(0, hashLength)

  const rawPrefix =
    options.prefix ?? `${options.stack}${separator}${options.stage}${separator}${options.fqn}`
  const slug = sanitizeSlug(rawPrefix, separator, lowercase)

  const maxPrefixLen = maxLength - suffix.length - separator.length
  if (maxPrefixLen <= 0 || slug.length === 0) {
    return suffix.slice(0, maxLength)
  }

  let trimmed = slug.slice(0, maxPrefixLen)
  if (separator.length > 0 && trimmed.endsWith(separator)) {
    trimmed = trimmed.slice(0, trimmed.length - separator.length)
  }
  return trimmed.length === 0 ? suffix.slice(0, maxLength) : `${trimmed}${separator}${suffix}`
}
