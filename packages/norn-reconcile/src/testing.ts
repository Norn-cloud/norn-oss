import { Cause, Data, Effect, Exit, Layer, Random, Ref, Semaphore } from "effect"
import { applyPlan, type ApplyOptions, type ApplyResult } from "./apply.ts"
import type { ProviderInput } from "./builders.ts"
import { deepEqual, hashInput } from "./diff.ts"
import { detectDrift, repairDrift, type DriftOptions, type DriftResult } from "./drift.ts"
import { withStateEncryption, type StateEncryptionShape } from "./encryption.ts"
import { makeCollectingEventSink, type EventSink, type ReconcileEvent } from "./events.ts"
import type { FQN } from "./fqn.ts"
import {
  makeDestroyPlan,
  makePlan,
  type ActionDeclaration,
  type Plan,
  type PlanError,
  type PlanOptions,
  type ResourceDeclaration,
  type StackSpec,
} from "./plan.ts"
import {
  ProviderRegistryLayer,
  type AnyProviderService,
  type ProviderRegistry,
} from "./provider.ts"
import {
  isActionState,
  isResourceState,
  makeInMemoryStateStore,
  StateStore,
  StateStoreError,
  type ResourceStatus,
  type StageStateRow,
  type StateScope,
  type StateStoreShape,
} from "./state.ts"

/** Optional fields: `prefix`, `worktree`, `testName`, `nonce`, `maxLength`. */
export interface WorktreeStageNameOptions {
  readonly prefix?: string | undefined
  readonly worktree?: string | undefined
  readonly testName?: string | undefined
  readonly nonce?: string | undefined
  readonly maxLength?: number | undefined
}

function sanitizeStageSegment(raw: string): string {
  const lower = raw.toLowerCase()
  let out = ""
  let prevDash = true
  for (let i = 0; i < lower.length; i += 1) {
    const ch = lower[i] ?? ""
    const isAlnum = (ch >= "a" && ch <= "z") || (ch >= "0" && ch <= "9")
    if (isAlnum) {
      out += ch
      prevDash = false
    } else if (!prevDash) {
      out += "-"
      prevDash = true
    }
  }
  return out.endsWith("-") ? out.slice(0, -1) : out
}

function shortHash(value: unknown, length: number): string {
  const digest = hashInput(value)
  const hex = digest.startsWith("sha256:") ? digest.slice("sha256:".length) : digest
  return hex.slice(0, length)
}

export function makeWorktreeStageName(
  options: WorktreeStageNameOptions = {},
): Effect.Effect<string> {
  return Effect.gen(function* () {
    const rawMaxLength =
      options.maxLength !== undefined && Number.isFinite(options.maxLength)
        ? options.maxLength
        : 48
    const maxLength = Math.max(16, Math.floor(rawMaxLength))
    const prefix = sanitizeStageSegment(options.prefix ?? "scratch") || "scratch"
    const wtHash = shortHash(options.worktree ?? "default-worktree", 6)
    const randInt = yield* Random.nextIntBetween(0, 0x100000000)
    const nonce =
      options.nonce !== undefined
        ? sanitizeStageSegment(options.nonce).slice(0, 8) || "00000000"
        : (randInt >>> 0).toString(16).padStart(8, "0")
    const testSlug =
      options.testName !== undefined ? sanitizeStageSegment(options.testName) : ""

    const fixedSuffix = `-${wtHash}-${nonce}`
    const remainingForHead = maxLength - fixedSuffix.length
    const headRaw = testSlug.length > 0 ? `${prefix}-${testSlug}` : prefix
    let head = headRaw.slice(0, Math.max(4, remainingForHead))
    if (head.endsWith("-")) head = head.slice(0, -1)
    return `${head}${fixedSuffix}`.slice(0, maxLength)
  })
}

/** Optional fields: `stack`, `stage`, `worktree`, `testName`, `autoDestroy`, `applyOptions`, `onTeardownError`. */
export interface ScratchStackOptions {
  readonly stack?: string | undefined
  readonly stage?: string | undefined
  readonly worktree?: string | undefined
  readonly testName?: string | undefined
  readonly autoDestroy?: boolean | undefined
  readonly applyOptions?: ApplyOptions | undefined
  readonly onTeardownError?: ((cause: Cause.Cause<unknown>) => Effect.Effect<void>) | undefined
}

/** Required fields: `stack`, `stage`, `scope`, `plan`, `apply`, `applySpec`, `destroy`, `detectDrift`, `repairDrift`, `snapshot`, `destroyed`. */
export interface ScratchStackHandle {
  readonly stack: string
  readonly stage: string
  readonly scope: StateScope
  readonly plan: (
    resources: readonly ResourceDeclaration[],
    options?: PlanOptions & {
      readonly actions?: readonly ActionDeclaration[] | undefined
      readonly output?: unknown | undefined
    },
  ) => Effect.Effect<Plan, PlanError, StateStore | ProviderRegistry>
  readonly apply: (
    resources: readonly ResourceDeclaration[],
    options?: {
      readonly actions?: readonly ActionDeclaration[] | undefined
      readonly output?: unknown | undefined
      readonly plan?: PlanOptions | undefined
      readonly apply?: ApplyOptions | undefined
    },
  ) => Effect.Effect<
    { readonly plan: Plan; readonly result: ApplyResult },
    unknown,
    StateStore | ProviderRegistry
  >
  readonly applySpec: (
    spec: Omit<StackSpec, "stack" | "stage">,
    options?: {
      readonly plan?: PlanOptions | undefined
      readonly apply?: ApplyOptions | undefined
    },
  ) => Effect.Effect<
    { readonly plan: Plan; readonly result: ApplyResult },
    unknown,
    StateStore | ProviderRegistry
  >
  readonly destroy: (
    options?: ApplyOptions,
  ) => Effect.Effect<
    { readonly plan: Plan; readonly result: ApplyResult },
    unknown,
    StateStore | ProviderRegistry
  >
  readonly detectDrift: (
    options?: Omit<DriftOptions, "stack" | "stage">,
  ) => Effect.Effect<DriftResult, unknown, StateStore | ProviderRegistry>
  readonly repairDrift: (
    options?: Omit<DriftOptions, "stack" | "stage">,
  ) => Effect.Effect<DriftResult, unknown, StateStore | ProviderRegistry>
  readonly snapshot: Effect.Effect<ReadonlyMap<FQN, StageStateRow>, StateStoreError, StateStore>
  readonly destroyed: Effect.Effect<boolean>
}

export function withScratchStack<A, E, R>(
  options: ScratchStackOptions,
  body: (scratch: ScratchStackHandle) => Effect.Effect<A, E, R>,
): Effect.Effect<A, E | unknown, R | StateStore | ProviderRegistry> {
  return Effect.gen(function* () {
    const stack = options.stack ?? "scratch-stack"
    const stage =
      options.stage ??
      (yield* makeWorktreeStageName({
        worktree: options.worktree,
        testName: options.testName,
      }))
    const scope: StateScope = { stack, stage }
    const semaphore = yield* Semaphore.make(1)
    const destroyedRef = yield* Ref.make(false)
    const defaultApplyOpts = options.applyOptions ?? { retry: false }

    const runDestroyLocked = (
      applyOpts?: ApplyOptions,
    ): Effect.Effect<
      { readonly plan: Plan; readonly result: ApplyResult },
      unknown,
      StateStore | ProviderRegistry
    > =>
      semaphore.withPermit(
        Effect.gen(function* () {
          const plan = yield* makeDestroyPlan(scope)
          const result = yield* applyPlan(plan, applyOpts ?? defaultApplyOpts)
          yield* Ref.set(destroyedRef, true)
          return { plan, result }
        }),
      )

    const handle: ScratchStackHandle = {
      stack,
      stage,
      scope,
      plan: (resources, opts) =>
        makePlan(
          {
            stack,
            stage,
            resources,
            ...(opts?.actions !== undefined ? { actions: opts.actions } : {}),
            ...(opts?.output !== undefined ? { output: opts.output } : {}),
          },
          opts,
        ),

      apply: (resources, opts) =>
        semaphore.withPermit(
          Effect.gen(function* () {
            const plan = yield* makePlan(
              {
                stack,
                stage,
                resources,
                ...(opts?.actions !== undefined ? { actions: opts.actions } : {}),
                ...(opts?.output !== undefined ? { output: opts.output } : {}),
              },
              opts?.plan,
            )
            const result = yield* applyPlan(plan, opts?.apply ?? defaultApplyOpts)
            return { plan, result }
          }),
        ),

      applySpec: (spec, opts) =>
        semaphore.withPermit(
          Effect.gen(function* () {
            const plan = yield* makePlan(
              {
                ...spec,
                stack,
                stage,
              },
              opts?.plan,
            )
            const result = yield* applyPlan(plan, opts?.apply ?? defaultApplyOpts)
            return { plan, result }
          }),
        ),

      destroy: (opts) => runDestroyLocked(opts),

      detectDrift: (opts) => detectDrift({ ...opts, stack, stage }),

      repairDrift: (opts) =>
        semaphore.withPermit(repairDrift({ ...opts, stack, stage })),

      snapshot: Effect.gen(function* () {
        const stateStore = yield* StateStore
        const fqns = yield* stateStore.list(scope)
        const rows = yield* Effect.forEach(
          fqns,
          (fqn) => stateStore.get({ ...scope, fqn }).pipe(Effect.map((r) => [fqn, r] as const)),
          { concurrency: "unbounded" },
        )
        const out = new Map<FQN, StageStateRow>()
        for (const [fqn, row] of rows) {
          if (row !== undefined) out.set(fqn, row)
        }
        return out
      }),

      destroyed: Ref.get(destroyedRef),
    }

    const teardown = Effect.gen(function* () {
      if (options.autoDestroy === false) return
      yield* semaphore.withPermit(
        Effect.gen(function* () {
          const stateStore = yield* StateStore
          const remaining = yield* stateStore.list(scope)
          if (remaining.length === 0) {
            yield* Ref.set(destroyedRef, true)
            return
          }
          const destroyPlan = yield* makeDestroyPlan(scope)
          yield* applyPlan(destroyPlan, defaultApplyOpts)
          yield* Ref.set(destroyedRef, true)
        }),
      )
    })

    const teardownCauseRef = yield* Ref.make<Cause.Cause<unknown> | undefined>(undefined)

    const bodyExit = yield* Effect.uninterruptibleMask((restore) =>
      Effect.exit(restore(Effect.suspend(() => body(handle)))).pipe(
        Effect.ensuring(
          Effect.exit(teardown).pipe(
            Effect.flatMap((tdExit) => {
              if (Exit.isFailure(tdExit)) {
                return Ref.set(teardownCauseRef, tdExit.cause).pipe(
                  Effect.andThen(
                    options.onTeardownError !== undefined
                      ? options.onTeardownError(tdExit.cause)
                      : Effect.void,
                  ),
                )
              }
              return Effect.void
            }),
          ),
        ),
      ),
    )

    if (Exit.isFailure(bodyExit)) {
      return yield* Effect.failCause(bodyExit.cause)
    }

    const tdCause = yield* Ref.get(teardownCauseRef)
    if (tdCause !== undefined) {
      return yield* Effect.failCause(tdCause)
    }

    return bodyExit.value
  })
}

export type CrashPhase = "before-write" | "after-write"

export class SimulatedCrashError extends Data.TaggedError("SimulatedCrashError")<{
  readonly seq: number
  readonly phase: CrashPhase
  readonly fqn: FQN
  readonly status: string
  readonly message: string
}> {}

export type CheckpointTraceOp = "set" | "delete" | "setOutput" | "deleteStack"

export type CheckpointTraceStatus =
  | ResourceStatus
  | "running"
  | "ran"
  | "deleted"
  | "output"
  | "stack-deleted"

/** Required fields: `seq`, `op`, `fqn`, `status`. Optional fields: `row`. */
export interface CheckpointTraceEntry {
  readonly seq: number
  readonly op: CheckpointTraceOp
  readonly fqn: FQN
  readonly status: CheckpointTraceStatus
  readonly row?: StageStateRow | undefined
}

/** Optional fields: `atSeq`, `onStatus`, `fqn`, `occurrence`, `phase`. */
export interface FaultInjectionPolicy {
  readonly atSeq?: number | undefined
  readonly onStatus?: CheckpointTraceStatus | undefined
  readonly fqn?: FQN | undefined
  readonly occurrence?: number | undefined
  readonly phase?: CrashPhase | undefined
}

/** Required fields: `store`, `layer`, `trace`, `didTrip`, `setPolicy`, `resetTrace`. */
export interface FaultInjectingStateHandle {
  readonly store: StateStoreShape
  readonly layer: Layer.Layer<StateStore>
  readonly trace: Effect.Effect<readonly CheckpointTraceEntry[]>
  readonly didTrip: Effect.Effect<boolean>
  readonly setPolicy: (policy: FaultInjectionPolicy | undefined) => Effect.Effect<void>
  readonly resetTrace: Effect.Effect<void>
}

function rowStatusLabel(row: StageStateRow): ResourceStatus | "running" | "ran" {
  return isActionState(row) ? row.status : row.status
}

export function makeFaultInjectingStateStore(
  inner: StateStoreShape,
  initialPolicy?: FaultInjectionPolicy,
): Effect.Effect<FaultInjectingStateHandle> {
  return Effect.gen(function* () {
    const policyRef = yield* Ref.make<FaultInjectionPolicy | undefined>(initialPolicy)
    const traceRef = yield* Ref.make<readonly CheckpointTraceEntry[]>([])
    const seqRef = yield* Ref.make(0)
    const matchCountRef = yield* Ref.make(0)
    const firedRef = yield* Ref.make(false)

    const shouldTrip = (
      seq: number,
      fqn: FQN,
      status: CheckpointTraceStatus,
    ): Effect.Effect<{ readonly trip: boolean; readonly phase: CrashPhase }> =>
      Effect.gen(function* () {
        const alreadyFired = yield* Ref.get(firedRef)
        if (alreadyFired) return { trip: false, phase: "after-write" as const }
        const policy = yield* Ref.get(policyRef)
        if (policy === undefined) return { trip: false, phase: "after-write" as const }
        const phase: CrashPhase = policy.phase ?? "after-write"

        if (policy.atSeq !== undefined) {
          if (seq === policy.atSeq) {
            yield* Ref.set(firedRef, true)
            return { trip: true, phase }
          }
          return { trip: false, phase }
        }

        const fqnMatches = policy.fqn === undefined || policy.fqn === fqn
        const statusMatches = policy.onStatus === undefined || policy.onStatus === status
        if (fqnMatches && statusMatches) {
          const hit = yield* Ref.updateAndGet(matchCountRef, (n) => n + 1)
          const targetOccurrence = policy.occurrence ?? 1
          if (hit === targetOccurrence) {
            yield* Ref.set(firedRef, true)
            return { trip: true, phase }
          }
        }
        return { trip: false, phase }
      })

    const makeCrashError = (
      seq: number,
      phase: CrashPhase,
      fqn: FQN,
      status: string,
    ): StateStoreError =>
      new StateStoreError({
        operation: `simulated-crash(${phase}@${seq}:${fqn}:${status})`,
        cause: new SimulatedCrashError({
          seq,
          phase,
          fqn,
          status,
          message: `Simulated crash ${phase} at checkpoint #${seq} (${fqn} -> ${status}).`,
        }),
        message: `Simulated crash ${phase} at checkpoint #${seq} (${fqn} -> ${status}).`,
      })

    const store: StateStoreShape = {
      list: inner.list,
      get: inner.get,
      getReplacedResources: inner.getReplacedResources,
      getOutput: inner.getOutput,

      set: (args) =>
        Effect.gen(function* () {
          const seq = yield* Ref.updateAndGet(seqRef, (n) => n + 1)
          const status = rowStatusLabel(args.value)
          yield* Ref.update(traceRef, (prev) => [
            ...prev,
            { seq, op: "set" as const, fqn: args.fqn, status, row: args.value },
          ])
          const decision = yield* shouldTrip(seq, args.fqn, status)
          if (decision.trip && decision.phase === "before-write") {
            return yield* Effect.fail(makeCrashError(seq, "before-write", args.fqn, status))
          }
          yield* inner.set(args)
          if (decision.trip && decision.phase === "after-write") {
            return yield* Effect.fail(makeCrashError(seq, "after-write", args.fqn, status))
          }
        }),

      delete: (args) =>
        Effect.gen(function* () {
          const seq = yield* Ref.updateAndGet(seqRef, (n) => n + 1)
          yield* Ref.update(traceRef, (prev) => [
            ...prev,
            { seq, op: "delete" as const, fqn: args.fqn, status: "deleted" as const },
          ])
          const decision = yield* shouldTrip(seq, args.fqn, "deleted")
          if (decision.trip && decision.phase === "before-write") {
            return yield* Effect.fail(makeCrashError(seq, "before-write", args.fqn, "deleted"))
          }
          yield* inner.delete(args)
          if (decision.trip && decision.phase === "after-write") {
            return yield* Effect.fail(makeCrashError(seq, "after-write", args.fqn, "deleted"))
          }
        }),

      setOutput: (args) =>
        Effect.gen(function* () {
          const seq = yield* Ref.updateAndGet(seqRef, (n) => n + 1)
          const fqn = "$output"
          yield* Ref.update(traceRef, (prev) => [
            ...prev,
            { seq, op: "setOutput" as const, fqn, status: "output" as const },
          ])
          const decision = yield* shouldTrip(seq, fqn, "output")
          if (decision.trip && decision.phase === "before-write") {
            return yield* Effect.fail(makeCrashError(seq, "before-write", fqn, "output"))
          }
          yield* inner.setOutput(args)
          if (decision.trip && decision.phase === "after-write") {
            return yield* Effect.fail(makeCrashError(seq, "after-write", fqn, "output"))
          }
        }),

      deleteStack: (scope) =>
        Effect.gen(function* () {
          const seq = yield* Ref.updateAndGet(seqRef, (n) => n + 1)
          const fqn = "$stack"
          yield* Ref.update(traceRef, (prev) => [
            ...prev,
            { seq, op: "deleteStack" as const, fqn, status: "stack-deleted" as const },
          ])
          const decision = yield* shouldTrip(seq, fqn, "stack-deleted")
          if (decision.trip && decision.phase === "before-write") {
            return yield* Effect.fail(makeCrashError(seq, "before-write", fqn, "stack-deleted"))
          }
          yield* inner.deleteStack(scope)
          if (decision.trip && decision.phase === "after-write") {
            return yield* Effect.fail(makeCrashError(seq, "after-write", fqn, "stack-deleted"))
          }
        }),
    }

    return {
      store,
      layer: Layer.succeed(StateStore, store),
      trace: Ref.get(traceRef),
      didTrip: Ref.get(firedRef),
      setPolicy: (policy) =>
        Effect.gen(function* () {
          yield* Ref.set(policyRef, policy)
          yield* Ref.set(firedRef, false)
          yield* Ref.set(matchCountRef, 0)
        }),
      resetTrace: Effect.gen(function* () {
        yield* Ref.set(traceRef, [])
        yield* Ref.set(seqRef, 0)
        yield* Ref.set(matchCountRef, 0)
        yield* Ref.set(firedRef, false)
      }),
    }
  })
}

/** Required fields: `seq`, `phase`, `fqn`, `status`, `crashedAsExpected`, `recovered`, `persistedStatusAtCrash`. */
export interface CrashSimulationCaseResult {
  readonly seq: number
  readonly phase: CrashPhase
  readonly fqn: FQN
  readonly status: string
  readonly crashedAsExpected: boolean
  readonly recovered: boolean
  readonly persistedStatusAtCrash: string | undefined
}

/** Required fields: `totalCheckpoints`, `observedStatuses`, `cases`, `allRecovered`. */
export interface CrashSimulationReport {
  readonly totalCheckpoints: number
  readonly observedStatuses: readonly string[]
  readonly cases: readonly CrashSimulationCaseResult[]
  readonly allRecovered: boolean
}

/** Required fields: `providerLayer`. Optional fields: `encryption`. */
export interface CrashSimulationEnvironment {
  readonly providerLayer: Layer.Layer<ProviderRegistry>
  readonly encryption?: StateEncryptionShape | undefined
}

/** Required fields: `stack`, `stage`, `createEnv`, `operation`. Optional fields: `setup`, `phases`, `verify`. */
export interface SimulateCheckpointCrashesOptions {
  readonly stack: string
  readonly stage: string
  readonly createEnv: () => Effect.Effect<CrashSimulationEnvironment>
  readonly setup?: Effect.Effect<void, unknown, StateStore | ProviderRegistry> | undefined
  readonly operation: Effect.Effect<ApplyResult, unknown, StateStore | ProviderRegistry>
  readonly phases?: readonly CrashPhase[] | undefined
  readonly verify?: (input: {
    readonly seq: number
    readonly phase: CrashPhase
    readonly status: string
    readonly result: ApplyResult
    readonly snapshot: ReadonlyMap<FQN, StageStateRow>
    readonly baselineOutputs: Readonly<Record<FQN, unknown>>
  }) => Effect.Effect<void, unknown> | undefined
}

function isSimulatedCrashCause(cause: Cause.Cause<unknown>): boolean {
  const err = Cause.squash(cause)
  if (err instanceof SimulatedCrashError) return true
  if (err instanceof StateStoreError && err.cause instanceof SimulatedCrashError) return true
  if (typeof err === "object" && err !== null) {
    const rec = err as Record<string, unknown>
    if (rec._tag === "SimulatedCrashError") return true
    if (typeof rec.cause === "object" && rec.cause !== null) {
      const inner = rec.cause as Record<string, unknown>
      if (inner._tag === "SimulatedCrashError") return true
    }
  }
  return false
}

function readDecodedSnapshot(
  store: StateStoreShape,
  scope: StateScope,
): Effect.Effect<ReadonlyMap<FQN, StageStateRow>, StateStoreError> {
  return Effect.gen(function* () {
    const fqns = yield* store.list(scope)
    const entries = yield* Effect.forEach(
      fqns,
      (fqn) => store.get({ ...scope, fqn }).pipe(Effect.map((row) => [fqn, row] as const)),
      { concurrency: "unbounded" },
    )
    const out = new Map<FQN, StageStateRow>()
    for (const [fqn, row] of entries) {
      if (row !== undefined) {
        out.set(fqn, row)
      }
    }
    return out
  })
}

function isSettledRow(row: StageStateRow): boolean {
  if (isActionState(row)) {
    return row.status === "ran"
  }
  return (row.status === "created" || row.status === "updated") && row.attr !== undefined
}

function recoveredStateMatchesBaseline(
  baselineSnapshot: ReadonlyMap<FQN, StageStateRow>,
  recoveredSnapshot: ReadonlyMap<FQN, StageStateRow>,
  baselineResult: ApplyResult,
  recoveryResult: ApplyResult,
  recoveredStackOutput: unknown,
): boolean {
  const baseKeys = [...baselineSnapshot.keys()].sort()
  const recKeys = [...recoveredSnapshot.keys()].sort()
  if (!deepEqual(baseKeys, recKeys)) {
    return false
  }
  const baseOutputKeys = Object.keys(baselineResult.outputs).sort()
  const recOutputKeys = Object.keys(recoveryResult.outputs).sort()
  if (!deepEqual(baseOutputKeys, recOutputKeys)) {
    return false
  }
  if (
    recoveryResult.stackOutput !== undefined &&
    !deepEqual(recoveredStackOutput, recoveryResult.stackOutput)
  ) {
    return false
  }
  if (baselineSnapshot.size === 0 && recoveredStackOutput !== undefined) {
    return false
  }

  for (const fqn of baseKeys) {
    const baseRow = baselineSnapshot.get(fqn)
    const recRow = recoveredSnapshot.get(fqn)
    if (baseRow === undefined || recRow === undefined) return false
    if (!isSettledRow(recRow)) return false

    if (isActionState(baseRow) && isActionState(recRow)) {
      if (
        baseRow.actionType !== recRow.actionType ||
        !deepEqual(baseRow.input, recRow.input) ||
        !deepEqual(baseRow.output, recRow.output)
      ) {
        return false
      }
      if (Object.hasOwn(recoveryResult.outputs, fqn) && !deepEqual(recoveryResult.outputs[fqn], recRow.output)) {
        return false
      }
    } else if (isResourceState(baseRow) && isResourceState(recRow)) {
      if (
        baseRow.resourceType !== recRow.resourceType ||
        !deepEqual(baseRow.props, recRow.props) ||
        !deepEqual(baseRow.bindings, recRow.bindings)
      ) {
        return false
      }
      if (recRow.attr === undefined) return false
      if (
        baseRow.attr !== undefined &&
        !deepEqual(Object.keys(baseRow.attr).sort(), Object.keys(recRow.attr).sort())
      ) {
        return false
      }
      if (Object.hasOwn(recoveryResult.outputs, fqn) && !deepEqual(recoveryResult.outputs[fqn], recRow.attr)) {
        return false
      }
    } else {
      return false
    }
  }
  return true
}

export function simulateCheckpointCrashes(
  options: SimulateCheckpointCrashesOptions,
): Effect.Effect<CrashSimulationReport, unknown> {
  return Effect.gen(function* () {
    const scope: StateScope = { stack: options.stack, stage: options.stage }
    const phases: readonly CrashPhase[] = options.phases ?? ["after-write"]

    const baseEnv = yield* options.createEnv()
    const baseMem = yield* makeInMemoryStateStore
    const baseStore =
      baseEnv.encryption !== undefined
        ? withStateEncryption(baseMem.store, baseEnv.encryption)
        : baseMem.store
    const baseFault = yield* makeFaultInjectingStateStore(baseStore)
    const baseLayer = Layer.merge(baseFault.layer, baseEnv.providerLayer)

    if (options.setup !== undefined) {
      yield* options.setup.pipe(Effect.provide(baseLayer))
      yield* baseFault.resetTrace
    }
    const baselineResult = yield* options.operation.pipe(Effect.provide(baseLayer))
    const baselineTrace = yield* baseFault.trace
    const baselineSnapshot = yield* readDecodedSnapshot(baseStore, scope)

    const observedStatuses = [...new Set(baselineTrace.map((entry) => entry.status))].sort()
    const cases: CrashSimulationCaseResult[] = []

    for (const entry of baselineTrace) {
      for (const phase of phases) {
        const env = yield* options.createEnv()
        const mem = yield* makeInMemoryStateStore
        const wrappedStore =
          env.encryption !== undefined
            ? withStateEncryption(mem.store, env.encryption)
            : mem.store
        const fault = yield* makeFaultInjectingStateStore(wrappedStore)
        const layer = Layer.merge(fault.layer, env.providerLayer)

        if (options.setup !== undefined) {
          yield* options.setup.pipe(Effect.provide(layer))
          yield* fault.resetTrace
        }

        yield* fault.setPolicy({ atSeq: entry.seq, phase })
        const crashExit = yield* Effect.exit(options.operation.pipe(Effect.provide(layer)))
        const tripped = yield* fault.didTrip
        const crashedAsExpected =
          tripped &&
          Exit.isFailure(crashExit) &&
          (isSimulatedCrashCause(crashExit.cause) ||
            Cause.pretty(crashExit.cause).includes("Simulated crash"))

        const crashedRow = yield* mem.snapshot(scope).pipe(Effect.map((m) => m.get(entry.fqn)))
        const persistedStatusAtCrash =
          crashedRow === undefined
            ? undefined
            : isResourceState(crashedRow) || isActionState(crashedRow)
              ? crashedRow.status
              : undefined

        yield* fault.setPolicy(undefined)
        const recoveryExit = yield* Effect.exit(options.operation.pipe(Effect.provide(layer)))
        let recovered = false

        if (Exit.isSuccess(recoveryExit)) {
          const recoveredSnapshot = yield* readDecodedSnapshot(wrappedStore, scope)
          const recoveredStackOutput = yield* wrappedStore.getOutput(scope)
          const convergedCleanly = recoveredStateMatchesBaseline(
            baselineSnapshot,
            recoveredSnapshot,
            baselineResult,
            recoveryExit.value,
            recoveredStackOutput,
          )
          if (convergedCleanly) {
            if (options.verify !== undefined) {
              const maybeVerify = options.verify({
                seq: entry.seq,
                phase,
                status: entry.status,
                result: recoveryExit.value,
                snapshot: recoveredSnapshot,
                baselineOutputs: baselineResult.outputs,
              })
              if (maybeVerify !== undefined) {
                yield* maybeVerify
              }
            }
            recovered = true
          }
        } else {
          return yield* Effect.failCause(recoveryExit.cause)
        }

        cases.push({
          seq: entry.seq,
          phase,
          fqn: entry.fqn,
          status: entry.status,
          crashedAsExpected,
          recovered,
          persistedStatusAtCrash,
        })
      }
    }

    return {
      totalCheckpoints: baselineTrace.length,
      observedStatuses,
      cases,
      allRecovered: cases.every((c) => c.crashedAsExpected && c.recovered),
    }
  })
}

/** Required fields: `providers`. Optional fields: `encryption`, `worktree`, `defaultStack`, `applyOptions`. */
export interface TestHarnessOptions {
  readonly providers: readonly ProviderInput[]
  readonly encryption?: StateEncryptionShape | undefined
  readonly worktree?: string | undefined
  readonly defaultStack?: string | undefined
  readonly applyOptions?: ApplyOptions | undefined
}

/** Required fields: `stateStore`, `layer`, `events`, `snapshot`, `rawSnapshot`, `withScratchStack`. */
export interface TestHarness {
  readonly stateStore: StateStoreShape
  readonly layer: Layer.Layer<StateStore | ProviderRegistry>
  readonly events: Effect.Effect<readonly ReconcileEvent[]>
  readonly snapshot: (scope: StateScope) => Effect.Effect<ReadonlyMap<FQN, StageStateRow>>
  readonly rawSnapshot: (scope: StateScope) => Effect.Effect<ReadonlyMap<FQN, StageStateRow>>
  readonly withScratchStack: <A, E, R>(
    body: (scratch: ScratchStackHandle) => Effect.Effect<A, E, R>,
    options?: ScratchStackOptions,
  ) => Effect.Effect<A, E | unknown, Exclude<R, StateStore | ProviderRegistry | EventSink>>
}

function unwrapProvider(input: ProviderInput): AnyProviderService {
  return "provider" in input ? input.provider : input
}

export function createTestHarness(options: TestHarnessOptions): Effect.Effect<TestHarness> {
  return Effect.gen(function* () {
    const mem = yield* makeInMemoryStateStore
    const collector = yield* makeCollectingEventSink
    const stateStore =
      options.encryption !== undefined
        ? withStateEncryption(mem.store, options.encryption)
        : mem.store
    const providerLayer = ProviderRegistryLayer(options.providers.map(unwrapProvider))
    const baseLayer = Layer.mergeAll(
      Layer.succeed(StateStore, stateStore),
      providerLayer,
      collector.layer,
    )

    return {
      stateStore,
      layer: Layer.merge(Layer.succeed(StateStore, stateStore), providerLayer),
      events: collector.events,
      rawSnapshot: mem.snapshot,
      snapshot: (scope) =>
        Effect.gen(function* () {
          const fqns = yield* stateStore.list(scope).pipe(Effect.orDie)
          const rows = yield* Effect.forEach(
            fqns,
            (fqn) => stateStore.get({ ...scope, fqn }).pipe(Effect.orDie, Effect.map((r) => [fqn, r] as const)),
            { concurrency: "unbounded" },
          )
          const out = new Map<FQN, StageStateRow>()
          for (const [fqn, row] of rows) {
            if (row !== undefined) out.set(fqn, row)
          }
          return out
        }),
      withScratchStack: (body, scratchOpts) => {
        const definedScratchOpts: Record<string, unknown> = {}
        if (scratchOpts !== undefined) {
          for (const [k, v] of Object.entries(scratchOpts)) {
            if (v !== undefined) {
              definedScratchOpts[k] = v
            }
          }
        }
        return withScratchStack(
          {
            ...(definedScratchOpts as ScratchStackOptions),
            stack: scratchOpts?.stack ?? options.defaultStack ?? "harness-stack",
            worktree: scratchOpts?.worktree ?? options.worktree,
            applyOptions: scratchOpts?.applyOptions ?? options.applyOptions,
          },
          body,
        ).pipe(Effect.provide(baseLayer))
      },
    }
  })
}
