/**
 * Live drift detection (`detectDrift`), read-only drift preview (`planDrift`), and
 * two-phase dependency-ordered drift repair (`repairDrift`) with recreated-resource
 * reference re-resolution.
 */
import { Cause, Data, Deferred, Effect, Option } from "effect"
import { deepEqual, type BindingEntry } from "./diff.ts"
import { emitEvent, formatFailureMessage } from "./events.ts"
import { findCycleMembers, type FQN } from "./fqn.ts"
import { getIn, setIn, type RecordedRef } from "./output.ts"
import { stripUnowned } from "./policies.ts"
import { missingProviderError, ProviderRegistry, type AnyProviderService } from "./provider.ts"
import { withDeployRetry, type DeployRetryOptions } from "./retry.ts"
import {
  isResourceState,
  stampedMode,
  StateAccessLayer,
  StateStore,
  type CreatedResourceState,
  type ResourceState,
  type UpdatedResourceState,
  type UpdatingResourceState,
} from "./state.ts"

// ---------------------------------------------------------------------------
// Drift Errors & Result Shapes
// ---------------------------------------------------------------------------

export class DriftResourceError extends Data.TaggedError("DriftResourceError")<{
  readonly fqn: FQN
  readonly resourceType: string
  readonly cause: unknown
  readonly message: string
}> {}

export class DriftStaleReferenceError extends Data.TaggedError("DriftStaleReferenceError")<{
  readonly fqn: FQN
  readonly sources: readonly FQN[]
  readonly paths: readonly string[]
  readonly message: string
}> {}

export type DriftAction =
  | "unchanged"
  | "drifted"
  | "missing"
  | "repaired"
  | "recreated"
  | "skipped"

export type DriftSkipReason = "unstable" | "unreadable"

export interface DriftEntry {
  readonly fqn: FQN
  readonly resourceType: string
  readonly action: DriftAction
  readonly skip?: DriftSkipReason | undefined
  readonly expected?: Record<string, unknown> | undefined
  readonly actual?: Record<string, unknown> | undefined
  readonly attr?: Record<string, unknown> | undefined
}

export interface DriftResult {
  readonly stack: string
  readonly stage: string
  readonly dryRun: boolean
  readonly entries: Readonly<Record<FQN, DriftEntry>>
  readonly driftedCount: number
  readonly missingCount: number
  readonly repairedCount: number
  readonly recreatedCount: number
  readonly skippedCount: number
}

export interface DriftPreviewNode {
  readonly fqn: FQN
  readonly resourceType: string
  readonly action: "create" | "update" | "noop"
  readonly drift: {
    readonly expected: Record<string, unknown> | undefined
    readonly actual: Record<string, unknown> | undefined
    readonly missing: boolean
  }
}

export interface DriftPreviewPlan {
  readonly stack: string
  readonly stage: string
  readonly nodes: Readonly<Record<FQN, DriftPreviewNode>>
  readonly result: DriftResult
}

export interface DriftOptions {
  readonly stack: string
  readonly stage: string
  /** Optional subset of FQNs to inspect or repair. */
  readonly only?: readonly FQN[] | undefined
  /** Retry policy for transient provider calls. */
  readonly retry?: DeployRetryOptions | false | undefined
}

// ---------------------------------------------------------------------------
// Internal observation & reference re-resolution helpers
// ---------------------------------------------------------------------------

interface PendingRepair {
  readonly fqn: FQN
  readonly state: CreatedResourceState | UpdatedResourceState
  readonly provider: AnyProviderService
  /** `undefined` means missing in cloud (needs Phase 2a bare recreate). */
  readonly live: Record<string, unknown> | undefined
}

interface RepairDelta {
  readonly before: Record<string, unknown>
  readonly after: Record<string, unknown>
}

function runWithRetry<A, E>(
  effect: Effect.Effect<A, E>,
  retry: DeployRetryOptions | false | undefined,
): Effect.Effect<A, E> {
  if (retry === false) return effect
  return withDeployRetry(effect, retry)
}

function patchFromRefs<T>(
  target: T,
  refs: readonly RecordedRef[] | undefined,
  repairs: ReadonlyMap<FQN, RepairDelta>,
  staleSources: Set<FQN>,
  stalePaths: string[],
): T {
  if (refs === undefined || refs.length === 0) return target
  let current = target
  for (const ref of refs) {
    const delta = repairs.get(ref.fqn)
    if (delta === undefined) continue
    if (ref.computed) {
      const prevVal = ref.attr.length > 0 ? getIn(delta.before, ref.attr) : delta.before
      const nextVal = ref.attr.length > 0 ? getIn(delta.after, ref.attr) : delta.after
      if (!deepEqual(prevVal, nextVal)) {
        staleSources.add(ref.fqn)
        stalePaths.push(ref.path.map(String).join("."))
      }
      continue
    }
    const prevVal = getIn(delta.before, ref.attr)
    const nextVal = getIn(delta.after, ref.attr)
    if (!deepEqual(prevVal, nextVal)) {
      current = setIn(current, ref.path, nextVal)
    }
  }
  return current
}

function resolvePersistedReferences(
  state: CreatedResourceState | UpdatedResourceState,
  repairs: ReadonlyMap<FQN, RepairDelta>,
): Effect.Effect<
  { readonly props: unknown; readonly bindings: readonly BindingEntry[] },
  DriftStaleReferenceError
> {
  const staleSources = new Set<FQN>()
  const stalePaths: string[] = []

  const nextProps = patchFromRefs(
    state.props,
    state.refs?.props,
    repairs,
    staleSources,
    stalePaths,
  )

  const nextBindings = state.bindings.map((binding): BindingEntry => ({
    ...binding,
    data: patchFromRefs(
      binding.data,
      state.refs?.bindings?.[binding.sid],
      repairs,
      staleSources,
      stalePaths,
    ),
  }))

  if (staleSources.size > 0) {
    const sources = [...staleSources].sort()
    const paths = [...new Set(stalePaths)].sort()
    return Effect.fail(
      new DriftStaleReferenceError({
        fqn: state.fqn,
        sources,
        paths,
        message:
          `Cannot repair '${state.fqn}' because computed reference(s) at [${paths.join(", ")}] ` +
          `depend on recreated resource(s) [${sources.join(", ")}]. Run a full deploy to recompute.`,
      }),
    )
  }

  return Effect.succeed({ props: nextProps, bindings: nextBindings })
}

// ---------------------------------------------------------------------------
// Core Drift Runner
// ---------------------------------------------------------------------------

function runDrift(
  options: DriftOptions,
  dryRun: boolean,
): Effect.Effect<DriftResult, unknown, StateStore | ProviderRegistry> {
  return Effect.gen(function* () {
    const stateStore = yield* StateStore
    const registry = yield* ProviderRegistry
    const scope = { stack: options.stack, stage: options.stage }
    const onlySet = options.only !== undefined ? new Set(options.only) : undefined

    yield* emitEvent({ kind: "plan.phase", phase: "loading-state" })
    const allFqns = yield* stateStore.list(scope)
    const targetFqns = allFqns.filter((fqn) => onlySet === undefined || onlySet.has(fqn))

    const loaded = yield* Effect.forEach(
      targetFqns,
      (fqn) => stateStore.get({ ...scope, fqn }).pipe(Effect.map((row) => [fqn, row] as const)),
      { concurrency: "unbounded" },
    )

    yield* emitEvent({ kind: "plan.phase", phase: "computing-plan" })

    const allLoadedResources = new Map<FQN, CreatedResourceState | UpdatedResourceState>()
    const allLoadedProviders = new Map<FQN, AnyProviderService>()
    const entries: Record<FQN, DriftEntry> = {}
    const pending = new Map<FQN, PendingRepair>()
    const failures: Cause.Cause<unknown>[] = []

    // -----------------------------------------------------------------------
    // Phase 1: Concurrent Live Observation
    // -----------------------------------------------------------------------
    yield* Effect.forEach(
      loaded,
      ([fqn, row]) => {
        if (row === undefined || !isResourceState(row)) {
          return Effect.void
        }
        return observeSingle(row).pipe(
          Effect.catchCause((cause) => {
            if (Cause.hasInterruptsOnly(cause)) {
              return Effect.interrupt
            }
            return Effect.gen(function* () {
              failures.push(cause)
              yield* emitEvent({
                kind: "apply.resource.status",
                fqn,
                resourceType: row.resourceType,
                status: "fail",
                message: formatFailureMessage(cause),
              })
            })
          }),
        )
      },
      { concurrency: "unbounded" },
    )

    function observeSingle(old: ResourceState): Effect.Effect<void, unknown> {
      return Effect.gen(function* () {
        // Gate 1: unstable status -> skipped
        if (old.status !== "created" && old.status !== "updated") {
          entries[old.fqn] = {
            fqn: old.fqn,
            resourceType: old.resourceType,
            action: "skipped",
            skip: "unstable",
            expected: old.attr,
          }
          return
        }

        const providerOpt = yield* registry.find(old.resourceType, stampedMode(old))
        if (Option.isNone(providerOpt)) {
          return yield* Effect.fail(missingProviderError(old.resourceType, old.fqn))
        }
        const provider = providerOpt.value
        allLoadedResources.set(old.fqn, old)
        allLoadedProviders.set(old.fqn, provider)

        // Gate 2: missing provider.read -> skipped
        if (provider.read === undefined) {
          entries[old.fqn] = {
            fqn: old.fqn,
            resourceType: old.resourceType,
            action: "skipped",
            skip: "unreadable",
            expected: old.attr,
          }
          return
        }

        yield* emitEvent({
          kind: "plan.resource.started",
          fqn: old.fqn,
          resourceType: old.resourceType,
        })

        const observed = yield* runWithRetry(
          provider.read({
            id: old.logicalId,
            fqn: old.fqn,
            instanceId: old.instanceId,
            stack: options.stack,
            stage: options.stage,
            olds: old.props,
            output: old.attr,
          }),
          options.retry,
        ).pipe(
          Effect.mapError(
            (err) =>
              new DriftResourceError({
                fqn: old.fqn,
                resourceType: old.resourceType,
                cause: err,
                message: `Failed reading '${old.fqn}' (${old.resourceType}): ${formatFailureMessage(err)}`,
              }),
          ),
        )

        if (observed === undefined) {
          if (dryRun) {
            entries[old.fqn] = {
              fqn: old.fqn,
              resourceType: old.resourceType,
              action: "missing",
              expected: old.attr,
              actual: undefined,
            }
          } else {
            pending.set(old.fqn, {
              fqn: old.fqn,
              state: old,
              provider,
              live: undefined,
            })
          }
          yield* emitEvent({
            kind: "plan.resource.finished",
            fqn: old.fqn,
            resourceType: old.resourceType,
            action: "create",
          })
          return
        }

        // Strip `Unowned` brand so tag/metadata drift surfaces via deepEqual and repairs normally
        const live = stripUnowned(observed)
        if (deepEqual(live, old.attr)) {
          entries[old.fqn] = {
            fqn: old.fqn,
            resourceType: old.resourceType,
            action: "unchanged",
            expected: old.attr,
            actual: live,
            attr: live,
          }
          yield* emitEvent({
            kind: "plan.resource.finished",
            fqn: old.fqn,
            resourceType: old.resourceType,
            action: "noop",
          })
          return
        }

        if (dryRun) {
          entries[old.fqn] = {
            fqn: old.fqn,
            resourceType: old.resourceType,
            action: "drifted",
            expected: old.attr,
            actual: live,
            attr: live,
          }
        } else {
          pending.set(old.fqn, {
            fqn: old.fqn,
            state: old,
            provider,
            live,
          })
        }
        yield* emitEvent({
          kind: "plan.resource.finished",
          fqn: old.fqn,
          resourceType: old.resourceType,
          action: "update",
        })
      })
    }

    // -----------------------------------------------------------------------
    // Phase 2: Two-Phase Dependency-Ordered Repair (only when !dryRun)
    // -----------------------------------------------------------------------
    if (!dryRun && pending.size > 0) {
      // Build upstream DAG among pending repairs from persisted `downstream`
      const upstream = new Map<FQN, Set<FQN>>()
      for (const fqn of pending.keys()) {
        upstream.set(fqn, new Set())
      }
      for (const [fqn, item] of pending) {
        for (const dep of item.state.downstream) {
          if (pending.has(dep) && dep !== fqn) {
            upstream.get(dep)?.add(fqn)
          }
        }
      }

      // Break historical cycles within pending repairs
      const cycleMembers = findCycleMembers(upstream)
      for (const [node, deps] of upstream) {
        if (!cycleMembers.has(node)) continue
        for (const dep of deps) {
          if (cycleMembers.has(dep)) {
            deps.delete(dep)
          }
        }
      }

      const repairs = new Map<FQN, RepairDelta>()
      const failedNodes = new Set<FQN>()

      const inDependencyOrder = (
        fqns: readonly FQN[],
        runNode: (fqn: FQN) => Effect.Effect<void, unknown>,
      ): Effect.Effect<void> =>
        Effect.gen(function* () {
          const subset = new Set(fqns)
          const done = new Map<FQN, Deferred.Deferred<boolean>>()
          for (const fqn of fqns) {
            done.set(fqn, yield* Deferred.make<boolean>())
          }

          yield* Effect.forEach(
            [...fqns].sort(),
            (fqn) =>
              Effect.gen(function* () {
                const deps = [...(upstream.get(fqn) ?? [])].filter((d) => subset.has(d))
                const depOk = yield* Effect.forEach(
                  deps,
                  (d) => {
                    const def = done.get(d)
                    return def === undefined ? Effect.succeed(!failedNodes.has(d)) : Deferred.await(def)
                  },
                  { concurrency: "unbounded" },
                )

                const upstreamFailed =
                  depOk.some((ok) => !ok) ||
                  [...(upstream.get(fqn) ?? [])].some((d) => failedNodes.has(d))

                if (upstreamFailed) {
                  failedNodes.add(fqn)
                  const item = pending.get(fqn)
                  if (item !== undefined) {
                    entries[fqn] = {
                      fqn,
                      resourceType: item.state.resourceType,
                      action: "skipped",
                      expected: item.state.attr,
                      actual: item.live,
                    }
                    yield* emitEvent({
                      kind: "apply.resource.status",
                      fqn,
                      resourceType: item.state.resourceType,
                      status: "skipped",
                      message: "Skipped repair because an upstream dependency failed repair.",
                    })
                  }
                  const def = done.get(fqn)
                  if (def !== undefined) yield* Deferred.succeed(def, false)
                  return
                }

                const ok = yield* runNode(fqn).pipe(
                  Effect.as(true),
                  Effect.catchCause((cause) => {
                    if (Cause.hasInterruptsOnly(cause)) {
                      return Effect.interrupt
                    }
                    return Effect.gen(function* () {
                      failedNodes.add(fqn)
                      failures.push(cause)
                      const item = pending.get(fqn)
                      yield* emitEvent({
                        kind: "apply.resource.status",
                        fqn,
                        resourceType: item?.state.resourceType ?? "unknown",
                        status: "fail",
                        message: formatFailureMessage(cause),
                      })
                      return false
                    })
                  }),
                )

                const def = done.get(fqn)
                if (def !== undefined) yield* Deferred.succeed(def, ok)
              }),
            { concurrency: "unbounded" },
          )
        })

      const recreateFqns = [...pending.values()]
        .filter((item) => item.live === undefined)
        .map((item) => item.fqn)
      const rebindMap = new Map<FQN, { readonly attr: Record<string, unknown>; readonly props: unknown }>()

      // Phase 2a: Bare recreate missing resources (bindings: [], reusing persisted instanceId)
      if (recreateFqns.length > 0) {
        yield* inDependencyOrder(recreateFqns, (fqn) =>
          Effect.gen(function* () {
            const item = pending.get(fqn)
            if (item === undefined) return
            const old = item.state
            const resolved = yield* resolvePersistedReferences(old, repairs)

            yield* emitEvent({
              kind: "apply.resource.status",
              fqn,
              resourceType: old.resourceType,
              status: "creating",
            })

            const freshAttr = yield* runWithRetry(
              item.provider.reconcile({
                id: old.logicalId,
                fqn,
                instanceId: old.instanceId,
                stack: options.stack,
                stage: options.stage,
                news: resolved.props,
                olds: undefined,
                output: undefined,
                bindings: [],
                protected: old.removalPolicy === "protect",
                op: "create",
              }),
              options.retry,
            )

            if (old.bindings.length === 0) {
              const recreatedState: CreatedResourceState = {
                ...old,
                status: "created",
                providerVersion: item.provider.version ?? old.providerVersion,
                props: resolved.props,
                bindings: [],
                attr: freshAttr,
              }
              yield* stateStore.set({ ...scope, fqn, value: recreatedState })
              repairs.set(fqn, { before: old.attr, after: freshAttr })
              entries[fqn] = {
                fqn,
                resourceType: old.resourceType,
                action: "recreated",
                expected: old.attr,
                actual: undefined,
                attr: freshAttr,
              }
              yield* emitEvent({
                kind: "apply.resource.status",
                fqn,
                resourceType: old.resourceType,
                status: "created",
              })
            } else {
              // Persist an intermediate `updating` checkpoint retaining `old.bindings`
              // so a crash or Phase 2b failure never permanently erases bindings.
              const pendingRebindCheckpoint: UpdatingResourceState = {
                kind: "resource",
                status: "updating",
                fqn,
                logicalId: old.logicalId,
                namespace: old.namespace,
                resourceType: old.resourceType,
                instanceId: old.instanceId,
                providerVersion: item.provider.version ?? old.providerVersion,
                downstream: old.downstream,
                props: resolved.props,
                bindings: old.bindings,
                attr: freshAttr,
                old: {
                  props: old.props,
                  bindings: old.bindings,
                  attr: old.attr,
                  removalPolicy: old.removalPolicy,
                },
                removalPolicy: old.removalPolicy,
                adoptionBlocked: old.adoptionBlocked,
                providerMode: old.providerMode,
                refs: old.refs,
              }
              yield* stateStore.set({ ...scope, fqn, value: pendingRebindCheckpoint })
              repairs.set(fqn, { before: old.attr, after: freshAttr })
              rebindMap.set(fqn, { attr: freshAttr, props: resolved.props })
            }
          }),
        )
      }

      // Enqueue any undrifted downstream consumers whose referenced upstream changed in Phase 2a
      // so direct refs are patched and stale computed refs raise `DriftStaleReferenceError`.
      const enqueueImpactedConsumers = (): readonly FQN[] => {
        const added: FQN[] = []
        const referencesChanged = (row: CreatedResourceState | UpdatedResourceState): boolean => {
          const allRefs: RecordedRef[] = [
            ...(row.refs?.props ?? []),
            ...Object.values(row.refs?.bindings ?? {}).flat(),
          ]
          for (const ref of allRefs) {
            const delta = repairs.get(ref.fqn)
            if (delta === undefined) continue
            if (ref.computed) {
              const prevVal = ref.attr.length > 0 ? getIn(delta.before, ref.attr) : delta.before
              const nextVal = ref.attr.length > 0 ? getIn(delta.after, ref.attr) : delta.after
              if (!deepEqual(prevVal, nextVal)) return true
            } else if (!deepEqual(getIn(delta.before, ref.attr), getIn(delta.after, ref.attr))) {
              return true
            }
          }
          return false
        }

        for (const [consumerFqn, row] of allLoadedResources) {
          if (pending.has(consumerFqn)) continue
          if (!referencesChanged(row)) continue
          const prov = allLoadedProviders.get(consumerFqn)
          if (prov === undefined) continue
          const existingEntry = entries[consumerFqn]
          pending.set(consumerFqn, {
            fqn: consumerFqn,
            state: row,
            provider: prov,
            live: existingEntry?.actual ?? row.attr,
          })
          // Wire upstream edges for newly enqueued consumers
          const deps = upstream.get(consumerFqn) ?? new Set<FQN>()
          for (const [upFqn, upItem] of pending) {
            if (upFqn !== consumerFqn && upItem.state.downstream.includes(consumerFqn)) {
              deps.add(upFqn)
            }
          }
          upstream.set(consumerFqn, deps)
          added.push(consumerFqn)
        }
        return added
      }

      enqueueImpactedConsumers()

      // Phase 2b: Reconcile drifted resources + rebind recreated resources + impacted consumers
      const processedPhase2b = new Set<FQN>()
      while (true) {
        const phase2bFqns = [
          ...[...pending.values()]
            .filter((item) => item.live !== undefined && !processedPhase2b.has(item.fqn))
            .map((item) => item.fqn),
          ...[...rebindMap.keys()].filter((fqn) => !processedPhase2b.has(fqn)),
        ]
        if (phase2bFqns.length === 0) break

        for (const fqn of phase2bFqns) processedPhase2b.add(fqn)

        yield* inDependencyOrder(phase2bFqns, (fqn) =>
          Effect.gen(function* () {
            const item = pending.get(fqn)
            if (item === undefined) return
            const old = item.state
            const rebind = rebindMap.get(fqn)
            const resolved = yield* resolvePersistedReferences(old, repairs)
            const currentLive = rebind !== undefined ? rebind.attr : item.live

            yield* emitEvent({
              kind: "apply.resource.status",
              fqn,
              resourceType: old.resourceType,
              status: "updating",
            })

            const freshAttr = yield* runWithRetry(
              item.provider.reconcile({
                id: old.logicalId,
                fqn,
                instanceId: old.instanceId,
                stack: options.stack,
                stage: options.stage,
                news: resolved.props,
                olds: rebind !== undefined ? rebind.props : old.props,
                output: currentLive,
                bindings: resolved.bindings,
                protected: old.removalPolicy === "protect",
                op: rebind !== undefined ? "create" : "update",
              }),
              options.retry,
            )

            const nextRow: CreatedResourceState | UpdatedResourceState =
              rebind !== undefined
                ? {
                    ...old,
                    status: "created",
                    providerVersion: item.provider.version ?? old.providerVersion,
                    props: resolved.props,
                    bindings: resolved.bindings,
                    attr: freshAttr,
                  }
                : {
                    ...old,
                    status: "updated",
                    providerVersion: item.provider.version ?? old.providerVersion,
                    props: resolved.props,
                    bindings: resolved.bindings,
                    attr: freshAttr,
                  }

            yield* stateStore.set({ ...scope, fqn, value: nextRow })
            repairs.set(fqn, { before: old.attr, after: freshAttr })

            entries[fqn] = {
              fqn,
              resourceType: old.resourceType,
              action: rebind !== undefined ? "recreated" : "repaired",
              expected: old.attr,
              actual: item.live,
              attr: freshAttr,
            }
            yield* emitEvent({
              kind: "apply.resource.status",
              fqn,
              resourceType: old.resourceType,
              status: rebind !== undefined ? "created" : "updated",
            })
          }),
        )

        // Check if Phase 2b attr updates transitively impacted further undrifted consumers
        const newlyAdded = enqueueImpactedConsumers()
        if (newlyAdded.length === 0) break
      }
    }

    if (failures.length > 0) {
      const combined = failures.reduce((acc, cur) => Cause.combine(acc, cur))
      return yield* Effect.failCause(combined)
    }

    let driftedCount = 0
    let missingCount = 0
    let repairedCount = 0
    let recreatedCount = 0
    let skippedCount = 0
    for (const entry of Object.values(entries)) {
      if (entry.action === "drifted") driftedCount += 1
      else if (entry.action === "missing") missingCount += 1
      else if (entry.action === "repaired") repairedCount += 1
      else if (entry.action === "recreated") recreatedCount += 1
      else if (entry.action === "skipped") skippedCount += 1
    }

    return {
      stack: options.stack,
      stage: options.stage,
      dryRun,
      entries,
      driftedCount,
      missingCount,
      repairedCount,
      recreatedCount,
      skippedCount,
    }
  })
}

/** Strictly read-only drift detection; never mutates cloud resources or persisted state. */
export function detectDrift(
  options: DriftOptions,
): Effect.Effect<DriftResult, unknown, StateStore | ProviderRegistry> {
  return runDrift(options, true).pipe(Effect.provide(StateAccessLayer("read-only")))
}

/** Observe live cloud state and project drift onto a preview plan (strictly read-only). */
export function planDrift(
  options: DriftOptions,
): Effect.Effect<DriftPreviewPlan, unknown, StateStore | ProviderRegistry> {
  return detectDrift(options).pipe(
    Effect.map((result) => {
      const nodes: Record<FQN, DriftPreviewNode> = {}
      for (const [fqn, entry] of Object.entries(result.entries)) {
        const action: "create" | "update" | "noop" =
          entry.action === "missing"
            ? "create"
            : entry.action === "drifted"
              ? "update"
              : "noop"
        nodes[fqn] = {
          fqn,
          resourceType: entry.resourceType,
          action,
          drift: {
            expected: entry.expected,
            actual: entry.actual,
            missing: entry.action === "missing",
          },
        }
      }
      return {
        stack: options.stack,
        stage: options.stage,
        nodes,
        result,
      }
    }),
  )
}

/**
 * Observe live cloud state and reconcile drifted or missing resources back to their
 * last-deployed desired state using two-phase recreate/rebind and reference patching.
 */
export function repairDrift(
  options: DriftOptions,
): Effect.Effect<DriftResult, unknown, StateStore | ProviderRegistry> {
  return runDrift(options, false)
}
