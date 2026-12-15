/**
 * 7-state crash-safe resource state machine (`creating`, `created`, `updating`, `updated`,
 * `deleting`, `replacing`, `replaced`), action state (`running`, `ran`), `StateStore`
 * Effect service, `StateAccess` read-only enforcement, and `InMemoryStateStore`.
 */
import { Context, Data, Effect, Layer, Random, Ref } from "effect"
import type { BindingEntry } from "./diff.ts"
import type { FQN, NamespaceNode } from "./fqn.ts"
import type { PersistedRefs } from "./output.ts"
import type { RemovalPolicy } from "./policies.ts"

export type ProviderMode = "local" | "live"

// ---------------------------------------------------------------------------
// Resource & Action State Machine
// ---------------------------------------------------------------------------

export interface ResourceStateBase {
  readonly kind?: "resource" | undefined
  readonly fqn: FQN
  readonly logicalId: string
  readonly namespace?: NamespaceNode | undefined
  readonly resourceType: string
  /** Stable across creates/updates/renames; rotates ONLY on replacement. */
  readonly instanceId: string
  readonly providerVersion: number
  readonly downstream: readonly FQN[]
  readonly props: unknown
  readonly bindings: readonly BindingEntry[]
  readonly removalPolicy?: RemovalPolicy | undefined
  /** Set when a resource reuses a former FQN whose previous row was migrated elsewhere. */
  readonly adoptionBlocked?: "migrated-fqn" | undefined
  /** True when `attr === undefined` and persisted props still had unresolved non-Effect refs. */
  readonly propsIncomplete?: true | undefined
  /** Concrete provider mode stamped on dual-mode providers (`undefined` for mode-agnostic). */
  readonly providerMode?: ProviderMode | undefined
  /** Persisted upstream reference paths used by `Drift` to patch recreated references. */
  readonly refs?: PersistedRefs | undefined
  /** Transient flag set on read when persisted secret encoding differs from active `StateEncryption`. */
  readonly storedInOldForm?: true | undefined
}

export interface UpdatingOldSnapshot {
  readonly props: unknown
  readonly bindings: readonly BindingEntry[]
  readonly attr: Record<string, unknown> | undefined
  readonly removalPolicy?: RemovalPolicy | undefined
}

export interface CreatingResourceState extends ResourceStateBase {
  readonly status: "creating"
  readonly attr: Record<string, unknown> | undefined
}

export interface CreatedResourceState extends ResourceStateBase {
  readonly status: "created"
  readonly attr: Record<string, unknown>
}

export interface UpdatingResourceState extends ResourceStateBase {
  readonly status: "updating"
  readonly attr: Record<string, unknown> | undefined
  readonly adopting?: true | undefined
  readonly old: UpdatingOldSnapshot
}

export interface UpdatedResourceState extends ResourceStateBase {
  readonly status: "updated"
  readonly attr: Record<string, unknown>
}

export interface DeletingResourceState extends ResourceStateBase {
  readonly status: "deleting"
  readonly attr: Record<string, unknown> | undefined
}

export type ReplacementOldResourceState =
  | CreatingResourceState
  | CreatedResourceState
  | UpdatingResourceState
  | UpdatedResourceState
  | DeletingResourceState
  | ReplacingResourceState
  | ReplacedResourceState

export interface ReplacingResourceState extends ResourceStateBase {
  readonly status: "replacing"
  readonly attr: Record<string, unknown> | undefined
  readonly old: ReplacementOldResourceState
  readonly deleteFirst: boolean
}

export interface ReplacedResourceState extends ResourceStateBase {
  readonly status: "replaced"
  readonly attr: Record<string, unknown>
  readonly old: ReplacementOldResourceState
  readonly deleteFirst: boolean
}

export type ResourceState =
  | CreatingResourceState
  | CreatedResourceState
  | UpdatingResourceState
  | UpdatedResourceState
  | DeletingResourceState
  | ReplacingResourceState
  | ReplacedResourceState

export type ResourceStatus = ResourceState["status"]

export interface ActionStateBase {
  readonly kind: "action"
  readonly fqn: FQN
  readonly logicalId: string
  readonly namespace?: NamespaceNode | undefined
  readonly actionType: string
  readonly downstream: readonly FQN[]
  readonly inputHash: string
  readonly input: unknown
  /** Transient flag set on read when persisted secret encoding differs from active `StateEncryption`. */
  readonly storedInOldForm?: true | undefined
}

export interface RunningActionState extends ActionStateBase {
  readonly status: "running"
  readonly output?: unknown | undefined
}

export interface RanActionState extends ActionStateBase {
  readonly status: "ran"
  readonly output: unknown
}

export type ActionState = RunningActionState | RanActionState

export type StageStateRow = ResourceState | ActionState

export function isActionState(row: StageStateRow | undefined): row is ActionState {
  return row !== undefined && row.kind === "action"
}

export function isResourceState(row: StageStateRow | undefined): row is ResourceState {
  return row !== undefined && row.kind !== "action"
}

// ---------------------------------------------------------------------------
// Replacement chain & provider-mode helpers
// ---------------------------------------------------------------------------

/** Infer the concrete mode stamped on a resource row (legacy unstamped rows infer from `dev:`). */
export function stampedMode(state: ResourceState): ProviderMode {
  if (state.providerMode !== undefined) return state.providerMode
  const attr = state.attr
  if (attr !== undefined) {
    for (const value of Object.values(attr)) {
      if (typeof value === "string" && value.startsWith("dev:")) {
        return "local"
      }
    }
  }
  return "live"
}

/** True iff a dual-mode provider's desired mode differs from the persisted row's stamped mode. */
export function hasModeSwitched(
  desiredMode: ProviderMode | undefined,
  state: ResourceState | undefined,
): boolean {
  if (desiredMode === undefined || state === undefined) return false
  return stampedMode(state) !== desiredMode
}

/** Walk the `.old` replacement chain starting at `state`, returning oldest-last order. */
export function collectOldChain(state: ResourceState): readonly ResourceState[] {
  const out: ResourceState[] = []
  let current: ResourceState | undefined = state
  const seen = new Set<ResourceState>()
  while (current !== undefined && !seen.has(current)) {
    seen.add(current)
    out.push(current)
    if (current.status === "replacing" || current.status === "replaced") {
      current = current.old
    } else {
      break
    }
  }
  return out
}

/** Union `downstream` across a resource and every generation in its `.old` chain. */
export function collectDownstreamAcrossChain(state: ResourceState): readonly FQN[] {
  const merged = new Set<FQN>()
  for (const gen of collectOldChain(state)) {
    for (const dep of gen.downstream) {
      merged.add(dep)
    }
  }
  return [...merged].sort()
}

/**
 * Collect every persisted attribute snapshot across a resource row, its `updating.old`
 * baseline, and every generation in its `replacing`/`replaced` `.old` chain.
 */
export function collectResourceAttrsAcrossChain(
  state: ResourceState,
): readonly { readonly resourceType: string; readonly attr: Record<string, unknown> }[] {
  const out: { readonly resourceType: string; readonly attr: Record<string, unknown> }[] = []
  for (const gen of collectOldChain(state)) {
    if (gen.attr !== undefined) {
      out.push({ resourceType: gen.resourceType, attr: gen.attr })
    }
    if (gen.status === "updating" && gen.old.attr !== undefined) {
      out.push({ resourceType: gen.resourceType, attr: gen.old.attr })
    }
  }
  return out
}

/**
 * Pick the newest old generation in a `replacing` or `replaced` row whose `instanceId`
 * is not already in `inProgress` (from an earlier `DeleteInProgress`).
 */
export function nextOldGeneration(
  state: ReplacingResourceState | ReplacedResourceState,
  inProgress: ReadonlySet<string>,
): ResourceState | undefined {
  let cursor: ResourceState | undefined = state.old
  const seen = new Set<ResourceState>()
  while (cursor !== undefined && !seen.has(cursor)) {
    seen.add(cursor)
    if (!inProgress.has(cursor.instanceId)) {
      return cursor
    }
    if (cursor.status === "replacing" || cursor.status === "replaced") {
      cursor = cursor.old
    } else {
      return undefined
    }
  }
  return undefined
}

/**
 * Remove the generation matching `targetInstanceId` from a `replacing`/`replaced` `.old` chain.
 * When the last old generation is removed, collapses `replaced -> created` and `replacing -> creating`.
 */
export function withoutGeneration(
  state: ReplacingResourceState | ReplacedResourceState,
  targetInstanceId: string,
): ResourceState {
  const spliceChain = (node: ResourceState): ResourceState | undefined => {
    if (node.instanceId === targetInstanceId) {
      if (node.status === "replacing" || node.status === "replaced") {
        return node.old
      }
      return undefined
    }
    if (node.status === "replacing" || node.status === "replaced") {
      const nextOld = spliceChain(node.old)
      if (nextOld === undefined) {
        if (node.status === "replaced") {
          const { old: _old, deleteFirst: _df, ...rest } = node
          return { ...rest, status: "created" }
        }
        const { old: _old, deleteFirst: _df, ...rest } = node
        return { ...rest, status: "creating" }
      }
      return { ...node, old: nextOld }
    }
    return node
  }

  const nextOld = spliceChain(state.old)
  if (nextOld === undefined) {
    if (state.status === "replaced") {
      const { old: _old, deleteFirst: _df, ...rest } = state
      return { ...rest, status: "created" }
    }
    const { old: _old, deleteFirst: _df, ...rest } = state
    return { ...rest, status: "creating" }
  }
  return { ...state, old: nextOld }
}

/** Generate a deterministic-under-`Random.withSeed` 128-bit hex instance ID. */
export const generateInstanceId: Effect.Effect<string> = Effect.gen(function* () {
  const a = yield* Random.nextIntBetween(0, 0x100000000)
  const b = yield* Random.nextIntBetween(0, 0x100000000)
  const c = yield* Random.nextIntBetween(0, 0x100000000)
  const d = yield* Random.nextIntBetween(0, 0x100000000)
  const hex = (n: number): string => (n >>> 0).toString(16).padStart(8, "0")
  return `${hex(a)}-${hex(b).slice(0, 4)}-${hex(b).slice(4, 8)}-${hex(c).slice(0, 4)}-${hex(c).slice(4, 8)}${hex(d)}`
})

/** Generate a fresh instance ID guaranteed distinct from every ID in `avoid`. */
export function generateDistinctInstanceId(avoid: ReadonlySet<string>): Effect.Effect<string> {
  return Effect.gen(function* () {
    let candidate = yield* generateInstanceId
    while (avoid.has(candidate)) {
      candidate = yield* generateInstanceId
    }
    return candidate
  })
}

// ---------------------------------------------------------------------------
// StateAccess & StateStore Effect Service
// ---------------------------------------------------------------------------

export type StateAccess = "read-write" | "read-only"

export class StateAccessService extends Context.Service<
  StateAccessService,
  { readonly mode: StateAccess }
>()("@norn/reconcile/StateAccess") {}

export const StateAccessLayer = (mode: StateAccess): Layer.Layer<StateAccessService> =>
  Layer.succeed(StateAccessService, { mode })

export const currentStateAccess: Effect.Effect<StateAccess> = Effect.serviceOption(
  StateAccessService,
).pipe(Effect.map((opt) => (opt._tag === "Some" ? opt.value.mode : "read-write")))

export class ReadOnlyStateError extends Data.TaggedError("ReadOnlyStateError")<{
  readonly operation: string
  readonly message: string
}> {}

export class StateStoreError extends Data.TaggedError("StateStoreError")<{
  readonly operation: string
  readonly message: string
  readonly cause?: unknown | undefined
}> {}

export interface StateScope {
  readonly stack: string
  readonly stage: string
}

export interface StateStoreShape {
  readonly list: (scope: StateScope) => Effect.Effect<readonly FQN[], StateStoreError>
  readonly get: (
    scope: StateScope & { readonly fqn: FQN },
  ) => Effect.Effect<StageStateRow | undefined, StateStoreError>
  readonly set: (
    scope: StateScope & { readonly fqn: FQN; readonly value: StageStateRow },
  ) => Effect.Effect<void, StateStoreError | ReadOnlyStateError>
  readonly delete: (
    scope: StateScope & { readonly fqn: FQN },
  ) => Effect.Effect<void, StateStoreError | ReadOnlyStateError>
  readonly getReplacedResources: (
    scope: StateScope,
  ) => Effect.Effect<readonly (ReplacingResourceState | ReplacedResourceState)[], StateStoreError>
  readonly getOutput: (
    scope: StateScope,
  ) => Effect.Effect<unknown, StateStoreError>
  readonly setOutput: (
    scope: StateScope & { readonly value: unknown },
  ) => Effect.Effect<void, StateStoreError | ReadOnlyStateError>
  readonly deleteStack: (
    scope: StateScope,
  ) => Effect.Effect<void, StateStoreError | ReadOnlyStateError>
}

export class StateStore extends Context.Service<StateStore, StateStoreShape>()(
  "@norn/reconcile/StateStore",
) {}

/** Guard helper for StateStore implementations to enforce `StateAccess === "read-only"`. */
export function assertWritable(operation: string): Effect.Effect<void, ReadOnlyStateError> {
  return currentStateAccess.pipe(
    Effect.flatMap((mode) =>
      mode === "read-only"
        ? Effect.fail(
            new ReadOnlyStateError({
              operation,
              message: `Refused state mutation '${operation}' while StateAccess is 'read-only'.`,
            }),
          )
        : Effect.void,
    ),
  )
}

// ---------------------------------------------------------------------------
// InMemoryStateStore (transactional Ref-backed store for tests & embedded use)
// ---------------------------------------------------------------------------

interface InMemoryBucket {
  readonly rows: Map<FQN, StageStateRow>
  output: unknown
  hasOutput: boolean
}

export interface InMemoryStateHandle {
  readonly store: StateStoreShape
  readonly layer: Layer.Layer<StateStore>
  readonly snapshot: (scope: StateScope) => Effect.Effect<ReadonlyMap<FQN, StageStateRow>>
  readonly seed: (scope: StateScope, rows: readonly StageStateRow[]) => Effect.Effect<void>
}

function scopeKey(scope: StateScope): string {
  return `${scope.stack}\0${scope.stage}`
}

/** Create an isolated in-memory `StateStore` with full `StateAccess` read-only enforcement. */
export const makeInMemoryStateStore: Effect.Effect<InMemoryStateHandle> = Effect.gen(function* () {
  const bucketsRef = yield* Ref.make(new Map<string, InMemoryBucket>())

  const getBucket = (
    map: Map<string, InMemoryBucket>,
    scope: StateScope,
    create: boolean,
  ): InMemoryBucket | undefined => {
    const key = scopeKey(scope)
    let bucket = map.get(key)
    if (bucket === undefined && create) {
      bucket = { rows: new Map(), output: undefined, hasOutput: false }
      map.set(key, bucket)
    }
    return bucket
  }

  const store: StateStoreShape = {
    list: (scope) =>
      Ref.get(bucketsRef).pipe(
        Effect.map((map) => {
          const bucket = getBucket(map, scope, false)
          return bucket === undefined ? [] : [...bucket.rows.keys()].sort()
        }),
      ),

    get: ({ stack, stage, fqn }) =>
      Ref.get(bucketsRef).pipe(
        Effect.map((map) => getBucket(map, { stack, stage }, false)?.rows.get(fqn)),
      ),

    set: ({ stack, stage, fqn, value }) =>
      assertWritable(`set(${fqn})`).pipe(
        Effect.flatMap(() =>
          Ref.update(bucketsRef, (map) => {
            const nextMap = new Map(map)
            const prev = getBucket(nextMap, { stack, stage }, false)
            const nextRows = new Map(prev?.rows ?? [])
            nextRows.set(fqn, value)
            nextMap.set(scopeKey({ stack, stage }), {
              rows: nextRows,
              output: prev?.output,
              hasOutput: prev?.hasOutput ?? false,
            })
            return nextMap
          }),
        ),
      ),

    delete: ({ stack, stage, fqn }) =>
      assertWritable(`delete(${fqn})`).pipe(
        Effect.flatMap(() =>
          Ref.update(bucketsRef, (map) => {
            const key = scopeKey({ stack, stage })
            const prev = map.get(key)
            if (prev === undefined) return map
            const nextMap = new Map(map)
            const nextRows = new Map(prev.rows)
            nextRows.delete(fqn)
            nextMap.set(key, {
              rows: nextRows,
              output: prev.output,
              hasOutput: prev.hasOutput,
            })
            return nextMap
          }),
        ),
      ),

    getReplacedResources: (scope) =>
      Ref.get(bucketsRef).pipe(
        Effect.map((map) => {
          const bucket = getBucket(map, scope, false)
          if (bucket === undefined) return []
          const out: (ReplacingResourceState | ReplacedResourceState)[] = []
          for (const row of bucket.rows.values()) {
            if (
              isResourceState(row) &&
              (row.status === "replacing" || row.status === "replaced")
            ) {
              out.push(row)
            }
          }
          return out.sort((a, b) => (a.fqn < b.fqn ? -1 : a.fqn > b.fqn ? 1 : 0))
        }),
      ),

    getOutput: (scope) =>
      Ref.get(bucketsRef).pipe(
        Effect.map((map) => getBucket(map, scope, false)?.output),
      ),

    setOutput: ({ stack, stage, value }) =>
      assertWritable("setOutput").pipe(
        Effect.flatMap(() =>
          Ref.update(bucketsRef, (map) => {
            const nextMap = new Map(map)
            const prev = getBucket(nextMap, { stack, stage }, false)
            nextMap.set(scopeKey({ stack, stage }), {
              rows: new Map(prev?.rows ?? []),
              output: value,
              hasOutput: true,
            })
            return nextMap
          }),
        ),
      ),

    deleteStack: (scope) =>
      assertWritable("deleteStack").pipe(
        Effect.flatMap(() =>
          Ref.update(bucketsRef, (map) => {
            const key = scopeKey(scope)
            const prev = map.get(key)
            if (prev === undefined) return map
            const nextMap = new Map(map)
            if (prev.rows.size === 0) {
              nextMap.delete(key)
            } else {
              nextMap.set(key, {
                rows: new Map(prev.rows),
                output: undefined,
                hasOutput: false,
              })
            }
            return nextMap
          }),
        ),
      ),
  }

  return {
    store,
    layer: Layer.succeed(StateStore, store),
    snapshot: (scope) =>
      Ref.get(bucketsRef).pipe(
        Effect.map((map) => new Map(getBucket(map, scope, false)?.rows ?? [])),
      ),
    seed: (scope, rows) =>
      Ref.update(bucketsRef, (map) => {
        const nextMap = new Map(map)
        const prev = getBucket(nextMap, scope, false)
        const nextRows = new Map(prev?.rows ?? [])
        for (const row of rows) {
          nextRows.set(row.fqn, row)
        }
        nextMap.set(scopeKey(scope), {
          rows: nextRows,
          output: prev?.output,
          hasOutput: prev?.hasOutput ?? false,
        })
        return nextMap
      }),
  }
})
