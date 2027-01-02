import { Cause, Clock, Data, Effect, Layer, Ref, Semaphore } from "effect"
import { applyPlan, type ApplyOptions, type ApplyResult } from "./apply.ts"
import { detectDrift, repairDrift, type DriftOptions, type DriftResult } from "./drift.ts"
import {
  EventSink,
  formatFailureMessage,
  makeCollectingEventSink,
  type ReconcileEvent,
} from "./events.ts"
import type { FQN } from "./fqn.ts"
import {
  makeDestroyPlan,
  makePlan,
  type Plan,
  type PlanOptions,
  type StackSpec,
} from "./plan.ts"
import { ProviderRegistry } from "./provider.ts"
import {
  assertWritable,
  isResourceState,
  StateAccessLayer,
  StateStore,
  StateStoreError,
  type ReplacedResourceState,
  type ReplacingResourceState,
  type StageStateRow,
  type StateScope,
  type StateStoreShape,
} from "./state.ts"

/** Required fields: `listKeys`, `getRecord`, `putRecord`, `deleteRecord`. */
export interface NornCellEntityAdapter {
  readonly listKeys: (prefix: string) => Effect.Effect<readonly string[], unknown>
  readonly getRecord: (key: string) => Effect.Effect<unknown, unknown>
  readonly putRecord: (key: string, value: unknown) => Effect.Effect<void, unknown>
  readonly deleteRecord: (key: string) => Effect.Effect<void, unknown>
}

function resourcePrefix(scope: StateScope): string {
  return `reconcile/${encodeURIComponent(scope.stack)}/${encodeURIComponent(scope.stage)}/row/`
}

function resourceKey(scope: StateScope, fqn: FQN): string {
  return `${resourcePrefix(scope)}${fqn}`
}

function outputKey(scope: StateScope): string {
  return `reconcile/${encodeURIComponent(scope.stack)}/${encodeURIComponent(scope.stage)}/output`
}

function mapCellError(operation: string) {
  return (cause: unknown): StateStoreError =>
    new StateStoreError({
      operation,
      cause,
      message: `Norn cell state operation '${operation}' failed: ${formatFailureMessage(cause)}`,
    })
}

export function makeNornCellStateStore(adapter: NornCellEntityAdapter): {
  readonly store: StateStoreShape
  readonly layer: Layer.Layer<StateStore>
} {
  const store: StateStoreShape = {
    list: (scope) => {
      const prefix = resourcePrefix(scope)
      return adapter.listKeys(prefix).pipe(
        Effect.map((keys) =>
          keys
            .filter((k) => k.startsWith(prefix))
            .map((k) => k.slice(prefix.length))
            .sort(),
        ),
        Effect.mapError(mapCellError("list")),
      )
    },

    get: ({ stack, stage, fqn }) =>
      adapter.getRecord(resourceKey({ stack, stage }, fqn)).pipe(
        Effect.map((raw) => (raw === undefined || raw === null ? undefined : (raw as StageStateRow))),
        Effect.mapError(mapCellError(`get(${fqn})`)),
      ),

    set: ({ stack, stage, fqn, value }) =>
      assertWritable(`set(${fqn})`).pipe(
        Effect.flatMap(() =>
          adapter
            .putRecord(resourceKey({ stack, stage }, fqn), value)
            .pipe(Effect.mapError(mapCellError(`set(${fqn})`))),
        ),
      ),

    delete: ({ stack, stage, fqn }) =>
      assertWritable(`delete(${fqn})`).pipe(
        Effect.flatMap(() =>
          adapter
            .deleteRecord(resourceKey({ stack, stage }, fqn))
            .pipe(Effect.mapError(mapCellError(`delete(${fqn})`))),
        ),
      ),

    getReplacedResources: (scope) =>
      store.list(scope).pipe(
        Effect.flatMap((fqns) =>
          Effect.forEach(
            fqns,
            (fqn) => store.get({ ...scope, fqn }),
            { concurrency: "unbounded" },
          ),
        ),
        Effect.map((rows) => {
          const out: (ReplacingResourceState | ReplacedResourceState)[] = []
          for (const row of rows) {
            if (
              row !== undefined &&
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
      adapter.getRecord(outputKey(scope)).pipe(Effect.mapError(mapCellError("getOutput"))),

    setOutput: ({ stack, stage, value }) =>
      assertWritable("setOutput").pipe(
        Effect.flatMap(() =>
          adapter
            .putRecord(outputKey({ stack, stage }), value)
            .pipe(Effect.mapError(mapCellError("setOutput"))),
        ),
      ),

    deleteStack: (scope) =>
      assertWritable("deleteStack").pipe(
        Effect.flatMap(() =>
          adapter
            .deleteRecord(outputKey(scope))
            .pipe(Effect.mapError(mapCellError("deleteStack"))),
        ),
      ),
  }

  return {
    store,
    layer: Layer.succeed(StateStore, store),
  }
}

/** Required fields: `operationId`, `tenant`, `world`, `run`, `attempt`, `deadlineMillis`, `fencing`, `signal`. */
export interface ReconcilePerformerContext {
  readonly operationId: string
  readonly tenant: string
  readonly world: string
  readonly run: { readonly runId: string; readonly generation: number }
  readonly attempt: number
  readonly deadlineMillis: number
  readonly fencing: { readonly token: string; readonly issuedAtMillis: number }
  readonly signal: AbortSignal
}

export type ReconcileOperation = "plan" | "apply" | "destroy" | "drift-detect" | "drift-repair"

/** Required fields: `op`, `stack`, `stage`. Optional fields: `force`, `include`, `exclude`, `only`. */
export interface ReconcilePerformerInput {
  readonly op: ReconcileOperation
  readonly stack: string
  readonly stage: string
  readonly force?: boolean | undefined
  readonly include?: readonly FQN[] | undefined
  readonly exclude?: readonly FQN[] | undefined
  readonly only?: readonly FQN[] | undefined
}

/** Required fields: `op`, `stack`, `stage`, `operationId`, `eventCount`. Optional fields: `plannedResources`, `plannedDeletions`, `convergedRounds`, `driftedCount`, `missingCount`, `repairedCount`, `recreatedCount`. */
export interface ReconcilePerformerSummary {
  readonly op: ReconcileOperation
  readonly stack: string
  readonly stage: string
  readonly operationId: string
  readonly plannedResources?: number | undefined
  readonly plannedDeletions?: number | undefined
  readonly convergedRounds?: number | undefined
  readonly driftedCount?: number | undefined
  readonly missingCount?: number | undefined
  readonly repairedCount?: number | undefined
  readonly recreatedCount?: number | undefined
  readonly eventCount: number
}

export class ReconcilePerformerError extends Data.TaggedError("ReconcilePerformerError")<{
  readonly code: string
  readonly detail: Readonly<Record<string, unknown>>
  readonly message: string
}> {}

const TERMINAL_DOMAIN_ERROR_TAGS: ReadonlySet<string> = new Set([
  "ProtectedResource",
  "OwnedBySomeoneElse",
  "UnverifiableReplacement",
  "UnresolvedIdentity",
  "UnresolvedObservation",
  "UnresolvedOutputError",
  "NonConvergentApplyError",
  "DuplicateFqnError",
  "DeclarationCycleError",
  "RefCycleError",
  "UnsatisfiedResourceCycle",
  "InvalidResourceSelection",
  "UnsafeSelectionBoundary",
  "DeleteResourceHasDownstreamDependencies",
  "MissingProviderError",
  "LookupOfManagedResourceError",
  "LookupNotFoundError",
  "StateEncryptionError",
  "RenameConflictError",
  "RenameCycleError",
  "RenameTypeMismatchError",
  "InvalidReferenceError",
  "DriftStaleReferenceError",
  "ReadOnlyStateError",
])

function toTerminalPerformerError(error: unknown): ReconcilePerformerError | undefined {
  if (typeof error !== "object" || error === null) return undefined
  const rec = error as Record<string, unknown>
  const tag = rec._tag
  if (typeof tag === "string" && TERMINAL_DOMAIN_ERROR_TAGS.has(tag)) {
    const detail: Record<string, unknown> = { tag }
    if (typeof rec.fqn === "string") detail.fqn = rec.fqn
    if (typeof rec.resourceType === "string") detail.resourceType = rec.resourceType
    if (typeof rec.operation === "string") detail.operation = rec.operation
    return new ReconcilePerformerError({
      code: `reconcile.${tag}`,
      detail,
      message: formatFailureMessage(error),
    })
  }
  return undefined
}

/** Required fields: `id`, `version`, `manifest`, `resolveSpec`. Optional fields: `applyOptions`. */
export interface ReconcilePerformerConfig {
  readonly id: string
  readonly version: string
  readonly manifest: `sha256:${string}`
  readonly resolveSpec: (input: ReconcilePerformerInput) => Effect.Effect<StackSpec, unknown>
  readonly applyOptions?: ApplyOptions | undefined
}

export function createReconcilePerformer(config: ReconcilePerformerConfig): {
  readonly id: string
  readonly version: string
  readonly manifest: `sha256:${string}`
  readonly execute: (
    input: ReconcilePerformerInput,
    ctx: ReconcilePerformerContext,
  ) => Effect.Effect<ReconcilePerformerSummary, unknown, StateStore | ProviderRegistry>
} {
  return {
    id: config.id,
    version: config.version,
    manifest: config.manifest,
    execute: (input, ctx) =>
      Effect.gen(function* () {
        const collector = yield* makeCollectingEventSink

        const runBody = Effect.gen(function* () {
          switch (input.op) {
            case "plan": {
              const spec = yield* config.resolveSpec(input)
              const plan = yield* makePlan(spec, {
                force: input.force,
                include: input.include,
                exclude: input.exclude,
              }).pipe(Effect.provide(StateAccessLayer("read-only")))
              const events = yield* collector.events
              return {
                op: input.op,
                stack: input.stack,
                stage: input.stage,
                operationId: ctx.operationId,
                plannedResources: Object.keys(plan.resources).length,
                plannedDeletions: Object.keys(plan.deletions).length,
                eventCount: events.length,
              } satisfies ReconcilePerformerSummary
            }
            case "apply": {
              const spec = yield* config.resolveSpec(input)
              const plan = yield* makePlan(spec, {
                force: input.force,
                include: input.include,
                exclude: input.exclude,
              })
              const result = yield* applyPlan(plan, config.applyOptions)
              const events = yield* collector.events
              return {
                op: input.op,
                stack: input.stack,
                stage: input.stage,
                operationId: ctx.operationId,
                plannedResources: Object.keys(plan.resources).length,
                plannedDeletions: Object.keys(plan.deletions).length,
                convergedRounds: result.convergedRounds,
                eventCount: events.length,
              } satisfies ReconcilePerformerSummary
            }
            case "destroy": {
              const plan = yield* makeDestroyPlan(
                { stack: input.stack, stage: input.stage },
                { include: input.include, exclude: input.exclude },
              )
              const result = yield* applyPlan(plan, config.applyOptions)
              const events = yield* collector.events
              return {
                op: input.op,
                stack: input.stack,
                stage: input.stage,
                operationId: ctx.operationId,
                plannedDeletions: Object.keys(plan.deletions).length,
                convergedRounds: result.convergedRounds,
                eventCount: events.length,
              } satisfies ReconcilePerformerSummary
            }
            case "drift-detect": {
              const res = yield* detectDrift({
                stack: input.stack,
                stage: input.stage,
                only: input.only,
                retry: config.applyOptions?.retry,
              })
              const events = yield* collector.events
              return {
                op: input.op,
                stack: input.stack,
                stage: input.stage,
                operationId: ctx.operationId,
                driftedCount: res.driftedCount,
                missingCount: res.missingCount,
                eventCount: events.length,
              } satisfies ReconcilePerformerSummary
            }
            case "drift-repair": {
              const res = yield* repairDrift({
                stack: input.stack,
                stage: input.stage,
                only: input.only,
                retry: config.applyOptions?.retry,
              })
              const events = yield* collector.events
              return {
                op: input.op,
                stack: input.stack,
                stage: input.stage,
                operationId: ctx.operationId,
                repairedCount: res.repairedCount,
                recreatedCount: res.recreatedCount,
                eventCount: events.length,
              } satisfies ReconcilePerformerSummary
            }
            default: {
              const unknownOp: never = input.op
              return yield* Effect.fail(
                new ReconcilePerformerError({
                  code: "reconcile.InvalidOperation",
                  detail: { op: unknownOp },
                  message: `Unsupported reconcile operation '${String(unknownOp)}'.`,
                }),
              )
            }
          }
        }).pipe(Effect.provide(collector.layer))

        return yield* runBody.pipe(
          Effect.catchCause((cause) => {
            const squashed = Cause.squash(cause)
            const terminal = toTerminalPerformerError(squashed)
            if (terminal !== undefined) {
              return Effect.fail(terminal)
            }
            return Effect.failCause(cause)
          }),
        )
      }),
  }
}

export class FencingMismatchError extends Data.TaggedError("FencingMismatchError")<{
  readonly expectedEpoch: number
  readonly receivedEpoch: number
  readonly message: string
}> {}

/** Required fields: `epoch`, `token`. */
export interface ActorFencing {
  readonly epoch: number
  readonly token: string
}

/** Required fields: `actorId`, `busy`, `currentOp`, `lastEpoch`, `lastToken`, `lastCompletedAtMillis`, `totalRuns`, `listenerErrors`. */
export interface ReconcilerActorStatus {
  readonly actorId: string
  readonly busy: boolean
  readonly currentOp: ReconcileOperation | undefined
  readonly lastEpoch: number
  readonly lastToken: string | undefined
  readonly lastCompletedAtMillis: number | undefined
  readonly totalRuns: number
  readonly listenerErrors: number
}

export type ReconcileEventListener = (event: ReconcileEvent) => void

/** Required fields: `actorId`, `status`, `subscribe`, `plan`, `apply`, `destroy`, `driftDetect`, `driftRepair`. */
export interface ReconcilerActor {
  readonly actorId: string
  readonly status: Effect.Effect<ReconcilerActorStatus>
  readonly subscribe: (listener: ReconcileEventListener) => Effect.Effect<Effect.Effect<void>>
  readonly plan: (
    spec: StackSpec,
    options?: PlanOptions,
  ) => Effect.Effect<Plan, unknown, StateStore | ProviderRegistry>
  readonly apply: (
    spec: StackSpec,
    options?: {
      readonly fencing?: ActorFencing | undefined
      readonly plan?: PlanOptions | undefined
      readonly apply?: ApplyOptions | undefined
    },
  ) => Effect.Effect<{ readonly plan: Plan; readonly result: ApplyResult }, unknown, StateStore | ProviderRegistry>
  readonly destroy: (
    scope: StateScope,
    options?: {
      readonly fencing?: ActorFencing | undefined
      readonly apply?: ApplyOptions | undefined
    },
  ) => Effect.Effect<{ readonly plan: Plan; readonly result: ApplyResult }, unknown, StateStore | ProviderRegistry>
  readonly driftDetect: (
    options: DriftOptions,
  ) => Effect.Effect<DriftResult, unknown, StateStore | ProviderRegistry>
  readonly driftRepair: (
    options: DriftOptions & { readonly fencing?: ActorFencing | undefined },
  ) => Effect.Effect<DriftResult, unknown, StateStore | ProviderRegistry>
}

export function createReconcilerActor(actorId: string): Effect.Effect<ReconcilerActor> {
  return Effect.gen(function* () {
    const mutex = yield* Semaphore.make(1)
    const statusRef = yield* Ref.make<ReconcilerActorStatus>({
      actorId,
      busy: false,
      currentOp: undefined,
      lastEpoch: 0,
      lastToken: undefined,
      lastCompletedAtMillis: undefined,
      totalRuns: 0,
      listenerErrors: 0,
    })
    const listenersRef = yield* Ref.make<ReadonlySet<ReconcileEventListener>>(new Set())

    const fanoutSinkLayer = Layer.succeed(EventSink, {
      emit: (event) =>
        Ref.get(listenersRef).pipe(
          Effect.flatMap((listeners) => {
            let errorCount = 0
            for (const listener of listeners) {
              try {
                listener(event)
              } catch {
                errorCount += 1
              }
            }
            return errorCount > 0
              ? Ref.update(statusRef, (prev) => ({
                  ...prev,
                  listenerErrors: prev.listenerErrors + errorCount,
                }))
              : Effect.void
          }),
        ),
    })

    const verifyFencing = (
      fencing: ActorFencing | undefined,
    ): Effect.Effect<void, FencingMismatchError> =>
      Effect.gen(function* () {
        const st = yield* Ref.get(statusRef)
        if (fencing === undefined) {
          if (st.lastToken !== undefined || st.lastEpoch > 0) {
            return yield* Effect.fail(
              new FencingMismatchError({
                expectedEpoch: st.lastEpoch,
                receivedEpoch: 0,
                message: `Missing fencing token for fenced actor '${actorId}' (current epoch ${st.lastEpoch}).`,
              }),
            )
          }
          return
        }
        if (typeof fencing !== "object" || fencing === null) {
          return yield* Effect.fail(
            new FencingMismatchError({
              expectedEpoch: Math.max(1, st.lastEpoch),
              receivedEpoch: 0,
              message: `Invalid fencing payload for actor '${actorId}'; expected an object with positive safe integer epoch and non-empty string token.`,
            }),
          )
        }
        if (!Number.isSafeInteger(fencing.epoch) || fencing.epoch < 1) {
          return yield* Effect.fail(
            new FencingMismatchError({
              expectedEpoch: Math.max(1, st.lastEpoch),
              receivedEpoch: fencing.epoch,
              message: `Invalid fencing epoch ${String(fencing.epoch)} for actor '${actorId}'; epoch must be a positive safe integer.`,
            }),
          )
        }
        if (typeof fencing.token !== "string" || fencing.token.length === 0) {
          return yield* Effect.fail(
            new FencingMismatchError({
              expectedEpoch: Math.max(1, st.lastEpoch),
              receivedEpoch: fencing.epoch,
              message: `Invalid fencing token for actor '${actorId}'; token must be a non-empty string.`,
            }),
          )
        }
        if (fencing.epoch < st.lastEpoch) {
          return yield* Effect.fail(
            new FencingMismatchError({
              expectedEpoch: st.lastEpoch,
              receivedEpoch: fencing.epoch,
              message: `Stale fencing epoch ${fencing.epoch} < current epoch ${st.lastEpoch} for actor '${actorId}'.`,
            }),
          )
        }
        if (
          fencing.epoch === st.lastEpoch &&
          st.lastToken !== undefined &&
          fencing.token !== st.lastToken
        ) {
          return yield* Effect.fail(
            new FencingMismatchError({
              expectedEpoch: st.lastEpoch,
              receivedEpoch: fencing.epoch,
              message: `Conflicting fencing token at epoch ${fencing.epoch} for actor '${actorId}'.`,
            }),
          )
        }
        yield* Ref.update(statusRef, (prev) => ({
          ...prev,
          lastEpoch: fencing.epoch,
          lastToken: fencing.token,
        }))
      })

    const runSerialized = <A, E, R>(
      op: ReconcileOperation,
      fencing: ActorFencing | undefined,
      body: Effect.Effect<A, E, R>,
    ): Effect.Effect<A, E | FencingMismatchError, Exclude<R, EventSink>> =>
      mutex.withPermit(
        Effect.uninterruptibleMask((restore) =>
          Effect.gen(function* () {
            yield* verifyFencing(fencing)
            yield* Ref.update(statusRef, (prev) => ({
              ...prev,
              busy: true,
              currentOp: op,
            }))
            return yield* restore(body.pipe(Effect.provide(fanoutSinkLayer))).pipe(
              Effect.ensuring(
                Clock.currentTimeMillis.pipe(
                  Effect.flatMap((now) =>
                    Ref.update(statusRef, (prev) => ({
                      ...prev,
                      busy: false,
                      currentOp: undefined,
                      lastCompletedAtMillis: now,
                      totalRuns: prev.totalRuns + 1,
                    })),
                  ),
                ),
              ),
            )
          }),
        ),
      )

    return {
      actorId,
      status: Ref.get(statusRef),
      subscribe: (listener) =>
        Ref.update(listenersRef, (prev) => {
          const next = new Set(prev)
          next.add(listener)
          return next
        }).pipe(
          Effect.as(
            Ref.update(listenersRef, (prev) => {
              const next = new Set(prev)
              next.delete(listener)
              return next
            }),
          ),
        ),

      plan: (spec, options) =>
        makePlan(spec, options).pipe(
          Effect.provide(Layer.merge(fanoutSinkLayer, StateAccessLayer("read-only"))),
        ),

      apply: (spec, options) =>
        runSerialized(
          "apply",
          options?.fencing,
          Effect.gen(function* () {
            const plan = yield* makePlan(spec, options?.plan)
            const result = yield* applyPlan(plan, options?.apply)
            return { plan, result }
          }),
        ),

      destroy: (scope, options) =>
        runSerialized(
          "destroy",
          options?.fencing,
          Effect.gen(function* () {
            const plan = yield* makeDestroyPlan(scope)
            const result = yield* applyPlan(plan, options?.apply)
            return { plan, result }
          }),
        ),

      driftDetect: (options) =>
        detectDrift(options).pipe(Effect.provide(fanoutSinkLayer)),

      driftRepair: (options) =>
        runSerialized("drift-repair", options.fencing, repairDrift(options)),
    }
  })
}
