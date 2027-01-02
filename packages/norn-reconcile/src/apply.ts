import { Cause, Data, Deferred, Effect, Exit, Option } from "effect"
import {
  deepEqual,
  hashInput,
  havePropsChanged,
  stripEffects,
  stripUnresolved,
  type BindingEntry,
} from "./diff.ts"
import { emitEvent, formatFailureMessage, type ApplyResourceStatus } from "./events.ts"
import { findCycles, sameStringSet, type FQN } from "./fqn.ts"
import {
  ArtifactStore,
  collectUpstream,
  effectExprCacheKey,
  evaluateAvailable,
  InvalidReferenceError,
  isExpr,
  isResolved,
  LookupNotFoundError,
  makeArtifactStore,
  matchesManagedResourceAttr,
  unwrapOutputExpr,
  UnresolvedOutputError,
  type ArtifactStoreShape,
  type OutputExpr,
} from "./output.ts"
import {
  isUnowned,
  isUnresolved,
  OwnedBySomeoneElse,
  stripUnowned,
  UnresolvedObservation,
  UnverifiableReplacement,
} from "./policies.ts"
import {
  DeleteInProgress,
  LookupOfManagedResourceError,
  missingProviderError,
  ProviderRegistry,
  type AnyProviderService,
} from "./provider.ts"
import { withDeployRetry, type DeployRetryOptions } from "./retry.ts"
import {
  collectOldChain,
  collectResourceAttrsAcrossChain,
  generateDistinctInstanceId,
  generateInstanceId,
  isActionState,
  isResourceState,
  nextOldGeneration,
  stampedMode,
  StateStore,
  StateStoreError,
  withoutGeneration,
  type ActionState,
  type CreatedResourceState,
  type CreatingResourceState,
  type DeletingResourceState,
  type ProviderMode,
  type RanActionState,
  type ReplacedResourceState,
  type ReplacementOldResourceState,
  type ReplacingResourceState,
  type ResourceState,
  type RunningActionState,
  type StageStateRow,
  type UpdatedResourceState,
  type UpdatingResourceState,
} from "./state.ts"
import {
  DeclarationCycleError,
  RefCycleError,
  type CreatePlanNode,
  type NoopPlanNode,
  type Plan,
  type PlanActionNode,
  type PlanDeleteNode,
  type PlanResourceNode,
  type ReplacePlanNode,
  type UpdatePlanNode,
} from "./plan.ts"

/** Required fields: `fqn`, `blockedBy`. */
export interface BlockedDelete {
  readonly fqn: FQN
  readonly blockedBy: readonly FQN[]
}

export class DestroyError extends Data.TaggedError("DestroyError")<{
  readonly failures: readonly { readonly fqn: FQN; readonly message: string }[]
  readonly blocked: readonly BlockedDelete[]
  readonly message: string
}> {}

export class NonConvergentApplyError extends Data.TaggedError("NonConvergentApplyError")<{
  readonly rounds: number
  readonly fqns: readonly FQN[]
  readonly message: string
}> {}

/** Optional fields: `retry`, `maxConvergeRounds`. */
export interface ApplyOptions {
  readonly retry?: DeployRetryOptions | false | undefined
  readonly maxConvergeRounds?: number | undefined
}

/** Required fields: `stack`, `stage`, `outputs`, `stackOutput`, `statuses`, `convergedRounds`. */
export interface ApplyResult {
  readonly stack: string
  readonly stage: string
  readonly outputs: Readonly<Record<FQN, unknown>>
  readonly stackOutput: unknown
  readonly statuses: Readonly<Record<FQN, ApplyResourceStatus>>
  readonly convergedRounds: number
}

function ownGet<V>(record: Readonly<Record<string, V>>, key: string): V | undefined {
  return Object.hasOwn(record, key) ? record[key] : undefined
}

function sanitizeResourceState<S extends ResourceState>(state: S): S {
  const cleanProps = stripUnresolved(state.props)
  const cleanBindings = state.bindings.map((b) => ({
    ...b,
    data: stripUnresolved(b.data),
  }))
  const incomplete: true | undefined =
    state.attr === undefined &&
    (state.propsIncomplete === true || !isResolved(stripEffects(state.props)))
      ? true
      : undefined
  return {
    ...state,
    kind: "resource",
    props: cleanProps,
    bindings: cleanBindings,
    storedInOldForm: undefined,
    ...(incomplete === true ? { propsIncomplete: true as const } : { propsIncomplete: undefined }),
  }
}

function runProviderCall<A, E>(
  effect: Effect.Effect<A, E>,
  retry: DeployRetryOptions | false | undefined,
): Effect.Effect<A, E> {
  if (retry === false) return effect
  return withDeployRetry(effect, retry)
}

function observeResolved(
  provider: AnyProviderService,
  meta: {
    readonly id: string
    readonly fqn: FQN
    readonly instanceId: string
    readonly stack: string
    readonly stage: string
  },
  news: Record<string, unknown>,
  previous: Record<string, unknown> | undefined,
  retry: DeployRetryOptions | false | undefined,
): Effect.Effect<Record<string, unknown> | undefined, unknown> {
  if (provider.read !== undefined) {
    return runProviderCall(
      provider.read({ ...meta, olds: news, output: previous }),
      retry,
    )
  }
  if (provider.observe !== undefined) {
    return runProviderCall(
      provider.observe({ ...meta, news, previous }),
      retry,
    ).pipe(
      Effect.flatMap((result) => {
        if (isUnresolved(result)) {
          return Effect.fail(
            new UnresolvedObservation({
              fqn: meta.fqn,
              resourceType: provider.type,
              message: `Provider '${provider.type}' returned Unresolved from observe() for '${meta.fqn}' despite all props being resolved.`,
            }),
          )
        }
        return Effect.succeed(result)
      }),
    )
  }
  return Effect.succeed(undefined)
}

export function applyPlan(
  plan: Plan,
  options: ApplyOptions = {},
): Effect.Effect<ApplyResult, unknown, StateStore | ProviderRegistry> {
  return Effect.gen(function* () {
    const stateStore = yield* StateStore
    const registry = yield* ProviderRegistry
    const artifactStoreOpt = yield* Effect.serviceOption(ArtifactStore)
    const artifactStore: ArtifactStoreShape =
      artifactStoreOpt._tag === "Some"
        ? artifactStoreOpt.value
        : (plan.artifactStore ?? (yield* makeArtifactStore).store)
    const scope = { stack: plan.stack, stage: plan.stage }
    const retry = options.retry

    const managedRows = new Map<FQN, StageStateRow>()
    const mutatedManagedRows = new Map<FQN, StageStateRow | undefined>()
    let managedRowsLoaded = false
    let managedRowsLoadGate: Deferred.Deferred<void, StateStoreError> | undefined = undefined

    const ensureManagedRowsLoaded: Effect.Effect<void, StateStoreError> = Effect.uninterruptibleMask(
      (restore) =>
        Effect.suspend(() => {
          if (managedRowsLoaded) {
            return Effect.void
          }
          if (managedRowsLoadGate !== undefined) {
            return restore(Deferred.await(managedRowsLoadGate))
          }
          const gate = Deferred.makeUnsafe<void, StateStoreError>()
          managedRowsLoadGate = gate
          const load = Effect.gen(function* () {
            const fqns = yield* stateStore.list(scope)
            const rows = yield* Effect.forEach(
              fqns,
              (f) => stateStore.get({ ...scope, fqn: f }),
              { concurrency: "unbounded" },
            )
            for (const row of rows) {
              if (row !== undefined && !mutatedManagedRows.has(row.fqn)) {
                managedRows.set(row.fqn, row)
              }
            }
            for (const [fqn, latest] of mutatedManagedRows) {
              if (latest === undefined) {
                managedRows.delete(fqn)
              } else {
                managedRows.set(fqn, latest)
              }
            }
            managedRowsLoaded = true
          })
          return restore(load).pipe(
            Effect.onExit((exit) => {
              if (managedRowsLoadGate === gate) {
                managedRowsLoadGate = undefined
              }
              if (Exit.isSuccess(exit)) {
                return Deferred.succeed(gate, undefined).pipe(Effect.asVoid)
              }
              return Deferred.failCause(gate, exit.cause).pipe(Effect.asVoid)
            }),
          )
        }),
    )

    const commitResource = (state: ResourceState) => {
      const sanitized = sanitizeResourceState(state)
      return stateStore
        .set({
          ...scope,
          fqn: state.fqn,
          value: sanitized,
        })
        .pipe(
          Effect.tap(() =>
            Effect.sync(() => {
              managedRows.set(state.fqn, sanitized)
              mutatedManagedRows.set(state.fqn, sanitized)
            }),
          ),
        )
    }

    const commitAction = (state: ActionState) => {
      const clean: ActionState = { ...state, storedInOldForm: undefined }
      return stateStore
        .set({
          ...scope,
          fqn: state.fqn,
          value: clean,
        })
        .pipe(
          Effect.tap(() =>
            Effect.sync(() => {
              managedRows.set(state.fqn, clean)
              mutatedManagedRows.set(state.fqn, clean)
            }),
          ),
        )
    }

    const deleteRow = (fqn: FQN) =>
      stateStore.delete({ ...scope, fqn }).pipe(
        Effect.tap(() =>
          Effect.sync(() => {
            managedRows.delete(fqn)
            mutatedManagedRows.set(fqn, undefined)
          }),
        ),
      )

    if (plan.renameMigrations.length > 0) {
      const migrationTargets = new Set<FQN>(plan.renameMigrations.map((m) => m.fqn))
      yield* Effect.forEach(
        plan.renameMigrations,
        (migration) => commitResource(migration.state),
        { concurrency: 1 },
      )
      const toDeleteFormers = new Set<FQN>()
      for (const migration of plan.renameMigrations) {
        for (const former of migration.formerFqns) {
          if (!migrationTargets.has(former)) {
            toDeleteFormers.add(former)
          }
        }
      }
      yield* Effect.forEach(
        [...toDeleteFormers],
        (formerFqn) => deleteRow(formerFqn),
        { concurrency: "unbounded" },
      )
    }

    const allNodeFqns: readonly FQN[] = [
      ...Object.keys(plan.resources),
      ...Object.keys(plan.actions),
    ].sort()

    const readyMap = new Map<FQN, Deferred.Deferred<unknown, unknown>>()
    const readyStableMap = new Map<FQN, Deferred.Deferred<unknown, unknown>>()
    for (const fqn of allNodeFqns) {
      readyMap.set(fqn, yield* Deferred.make<unknown, unknown>())
      readyStableMap.set(fqn, yield* Deferred.make<unknown, unknown>())
    }

    const outputsMap = new Map<FQN, unknown>()
    const stableReadyFqns = new Set<FQN>()
    const waitingOn = new Map<FQN, Map<FQN, number>>()
    const staticPendingEdges = new Map<FQN, Set<FQN>>()

    for (const fqn of allNodeFqns) {
      const deps = new Set<FQN>()
      const resNode = ownGet(plan.resources, fqn)
      if (resNode !== undefined) {
        const scc = plan.cycles.get(fqn)
        for (const up of collectUpstream(resNode.props)) {
          if (up !== fqn && readyMap.has(up) && !(scc?.has(up) ?? false)) {
            deps.add(up)
          }
        }
        for (const b of resNode.bindings) {
          for (const up of collectUpstream(b.data)) {
            if (up !== fqn && readyMap.has(up) && !(scc?.has(up) ?? false)) {
              deps.add(up)
            }
          }
        }
      }
      const actNode = ownGet(plan.actions, fqn)
      if (actNode !== undefined) {
        for (const up of collectUpstream(actNode.input)) {
          if (up !== fqn && readyMap.has(up)) {
            deps.add(up)
          }
        }
      }
      if (deps.size > 0) {
        staticPendingEdges.set(fqn, deps)
      }
    }

    const addWaitEdge = (from: FQN, to: FQN): void => {
      let edges = waitingOn.get(from)
      if (edges === undefined) {
        edges = new Map<FQN, number>()
        waitingOn.set(from, edges)
      }
      edges.set(to, (edges.get(to) ?? 0) + 1)
    }

    const removeWaitEdge = (from: FQN, to: FQN): void => {
      const edges = waitingOn.get(from)
      if (edges === undefined) return
      const next = (edges.get(to) ?? 0) - 1
      if (next <= 0) {
        edges.delete(to)
        if (edges.size === 0) {
          waitingOn.delete(from)
        }
      } else {
        edges.set(to, next)
      }
    }

    const findWaitCycle = (from: FQN, to: FQN): readonly FQN[] | undefined => {
      if (from === to) return [from]
      const visited = new Set<FQN>([to])
      const dfs = (cur: FQN, path: readonly FQN[]): readonly FQN[] | undefined => {
        const active = waitingOn.get(cur)
        if (active !== undefined) {
          for (const [next, count] of active) {
            if (count <= 0) continue
            if (next === from) return path
            if (!visited.has(next)) {
              visited.add(next)
              const found = dfs(next, [...path, next])
              if (found !== undefined) return found
            }
          }
        }
        const pending = staticPendingEdges.get(cur)
        if (pending !== undefined) {
          for (const next of pending) {
            if (stableReadyFqns.has(next)) continue
            if (next === from) return path
            if (!visited.has(next)) {
              visited.add(next)
              const found = dfs(next, [...path, next])
              if (found !== undefined) return found
            }
          }
        }
        return undefined
      }
      return dfs(to, [from, to])
    }

    const makeDynamicCycleError = (cycle: readonly FQN[], fromRef: boolean) =>
      fromRef
        ? new RefCycleError({
            cycle,
            message: `Dynamic reference cycle detected during apply: ${cycle.join(" -> ")}.`,
          })
        : new DeclarationCycleError({
            cycle,
            message: `Dynamic dependency cycle detected during apply: ${cycle.join(" -> ")}.`,
          })

    const tracker = new Map<
      FQN,
      {
        readonly props: unknown
        readonly bindings: readonly BindingEntry[]
        readonly output: Record<string, unknown>
        readonly instanceId: string
      }
    >()
    const actionTracker = new Map<
      FQN,
      { readonly inputHash: string; readonly output: unknown }
    >()
    const terminalStatuses = new Map<FQN, ApplyResourceStatus>()
    const heldStatuses = new Map<
      FQN,
      { readonly resourceType: string; readonly status: ApplyResourceStatus }
    >()
    const phase1Failures: { readonly fqn: FQN; readonly cause: Cause.Cause<unknown> }[] = []

    const storeAndSignalReady = (fqn: FQN, value: unknown): Effect.Effect<void> =>
      Effect.gen(function* () {
        outputsMap.set(fqn, value)
        const d = readyMap.get(fqn)
        if (d !== undefined) {
          yield* Deferred.succeed(d, value)
        }
      })

    const signalBoth = (fqn: FQN, value: unknown): Effect.Effect<void> =>
      Effect.gen(function* () {
        outputsMap.set(fqn, value)
        stableReadyFqns.add(fqn)
        staticPendingEdges.delete(fqn)
        waitingOn.delete(fqn)
        const d1 = readyMap.get(fqn)
        const d2 = readyStableMap.get(fqn)
        if (d1 !== undefined) yield* Deferred.succeed(d1, value)
        if (d2 !== undefined) yield* Deferred.succeed(d2, value)
      })

    const failBoth = (fqn: FQN, cause: Cause.Cause<unknown>): Effect.Effect<void> =>
      Effect.gen(function* () {
        staticPendingEdges.delete(fqn)
        waitingOn.delete(fqn)
        const d1 = readyMap.get(fqn)
        const d2 = readyStableMap.get(fqn)
        if (d1 !== undefined) yield* Deferred.failCause(d1, cause)
        if (d2 !== undefined) yield* Deferred.failCause(d2, cause)
      })

    const markTerminal = (
      fqn: FQN,
      resourceType: string,
      status: ApplyResourceStatus,
      deferInCycle: boolean,
    ): Effect.Effect<void> =>
      Effect.gen(function* () {
        terminalStatuses.set(fqn, status)
        if (deferInCycle && plan.cycleMembers.has(fqn)) {
          heldStatuses.set(fqn, { resourceType, status })
        } else {
          yield* emitEvent({
            kind: "apply.resource.status",
            fqn,
            resourceType,
            status,
          })
        }
      })

    const awaitStableWithCycleCheck = (
      ownerFqn: FQN | undefined,
      targetFqn: FQN,
      fromRef: boolean,
    ): Effect.Effect<unknown, unknown> =>
      Effect.uninterruptibleMask((restore) =>
        Effect.suspend(() => {
          if (ownerFqn !== undefined && targetFqn === ownerFqn) {
            return Effect.fail(makeDynamicCycleError([ownerFqn], fromRef))
          }
          if (stableReadyFqns.has(targetFqn)) {
            return Effect.succeed(outputsMap.get(targetFqn))
          }
          const target = readyStableMap.get(targetFqn)
          if (target === undefined) {
            if (outputsMap.has(targetFqn)) {
              return Effect.succeed(outputsMap.get(targetFqn))
            }
            return Effect.fail(
              new UnresolvedOutputError({
                fqn: targetFqn,
                message: `Cannot evaluate output: dependency '${targetFqn}' has not produced attributes.`,
              }),
            )
          }
          if (ownerFqn !== undefined) {
            const cycle = findWaitCycle(ownerFqn, targetFqn)
            if (cycle !== undefined) {
              return Effect.fail(makeDynamicCycleError(cycle, fromRef))
            }
            addWaitEdge(ownerFqn, targetFqn)
            return restore(Deferred.await(target)).pipe(
              Effect.map(() => outputsMap.get(targetFqn)),
              Effect.ensuring(
                Effect.sync(() => {
                  removeWaitEdge(ownerFqn, targetFqn)
                }),
              ),
            )
          }
          return restore(Deferred.await(target)).pipe(Effect.map(() => outputsMap.get(targetFqn)))
        }),
      )

    const waitForDeps = (
      downstreamFqn: FQN,
      deps: ReadonlySet<FQN>,
      forceStable = false,
    ): Effect.Effect<void, unknown> => {
      const scc = plan.cycles.get(downstreamFqn)
      const list = [...deps].filter((u) => u !== downstreamFqn && readyMap.has(u)).sort()
      return Effect.forEach(
        list,
        (up) => {
          const sameCycle = !forceStable && scc !== undefined && scc.has(up)
          if (sameCycle) {
            const target = readyMap.get(up)
            return target === undefined ? Effect.void : Deferred.await(target).pipe(Effect.asVoid)
          }
          return awaitStableWithCycleCheck(downstreamFqn, up, false).pipe(Effect.asVoid)
        },
        { concurrency: "unbounded" },
      ).pipe(Effect.asVoid)
    }

    const resolveApplyResourceFqn = (
      ownerFqn: FQN | undefined,
      targetFqn: FQN,
      fromRef: boolean,
    ): Effect.Effect<unknown, unknown> => {
      if (ownerFqn !== undefined && targetFqn === ownerFqn) {
        return Effect.fail(makeDynamicCycleError([ownerFqn], fromRef))
      }
      if (readyMap.has(targetFqn)) {
        const scc = ownerFqn !== undefined ? plan.cycles.get(ownerFqn) : undefined
        const sameCycle = scc !== undefined && scc.has(targetFqn)
        if (!sameCycle) {
          return awaitStableWithCycleCheck(ownerFqn, targetFqn, fromRef)
        }
        if (outputsMap.has(targetFqn)) {
          return Effect.succeed(outputsMap.get(targetFqn))
        }
        const target = readyMap.get(targetFqn)
        if (target !== undefined) {
          return Deferred.await(target).pipe(Effect.map(() => outputsMap.get(targetFqn)))
        }
      }
      if (outputsMap.has(targetFqn)) {
        return Effect.succeed(outputsMap.get(targetFqn))
      }
      return Effect.fail(
        new UnresolvedOutputError({
          fqn: targetFqn,
          message: `Cannot evaluate output: dependency '${targetFqn}' has not produced attributes.`,
        }),
      )
    }

    const evalApplyExpr = (
      ownerFqn: FQN | undefined,
      rawExpr: OutputExpr<unknown>,
    ): Effect.Effect<unknown, unknown> => {
      const expr = unwrapOutputExpr(rawExpr)
      switch (expr.kind) {
        case "literal":
          return evaluateForApply(ownerFqn, expr.value)
        case "resource":
          return resolveApplyResourceFqn(ownerFqn, expr.fqn, false)
        case "ref": {
          if (expr.bound === true) {
            return resolveApplyResourceFqn(ownerFqn, expr.fqn, true)
          }
          const targetStack = expr.stack ?? plan.stack
          const targetStage = expr.stage ?? plan.stage
          if (
            targetStack === plan.stack &&
            targetStage === plan.stage &&
            (outputsMap.has(expr.fqn) || readyMap.has(expr.fqn))
          ) {
            return resolveApplyResourceFqn(ownerFqn, expr.fqn, true)
          }
          return stateStore
            .get({ stack: targetStack, stage: targetStage, fqn: expr.fqn })
            .pipe(
              Effect.flatMap((row) => {
                if (row === undefined) {
                  return Effect.fail(
                    new InvalidReferenceError({
                      fqn: expr.fqn,
                      stack: targetStack,
                      stage: targetStage,
                      message: `Reference to '${expr.fqn}' in ${targetStack}/${targetStage} was not found in state.`,
                    }),
                  )
                }
                if (isActionState(row)) {
                  return Effect.succeed(row.status === "ran" ? row.output : undefined)
                }
                return Effect.succeed(row.attr)
              }),
            )
        }
        case "stackRef": {
          const targetStage = expr.stage ?? plan.stage
          return stateStore.getOutput({ stack: expr.stack, stage: targetStage }).pipe(
            Effect.flatMap((out) =>
              out === undefined
                ? Effect.fail(
                    new InvalidReferenceError({
                      fqn: `stack:${expr.stack}`,
                      stack: expr.stack,
                      stage: targetStage,
                      message: `Stack output for '${expr.stack}/${targetStage}' was not found in state.`,
                    }),
                  )
                : Effect.succeed(out),
            ),
          )
        }
        case "prop":
          return evalApplyExpr(ownerFqn, expr.base).pipe(
            Effect.map((base) =>
              base !== null && typeof base === "object" && Object.hasOwn(base, expr.key)
                ? (base as Record<string, unknown>)[expr.key]
                : undefined,
            ),
          )
        case "apply":
          return evalApplyExpr(ownerFqn, expr.base).pipe(Effect.map((base) => expr.fn(base)))
        case "flatMap":
          return evalApplyExpr(ownerFqn, expr.base).pipe(
            Effect.flatMap((base) => evaluateForApply(ownerFqn, expr.fn(base))),
          )
        case "effect":
          return (
            expr.base === undefined
              ? Effect.succeed(undefined)
              : evalApplyExpr(ownerFqn, expr.base)
          ).pipe(
            Effect.flatMap((baseVal) =>
              artifactStore.getOrCompute(effectExprCacheKey(expr, baseVal), () =>
                expr.effect(baseVal),
              ),
            ),
          )
        case "lookup":
          return Effect.gen(function* () {
            const resolvedQuery = yield* evaluateForApply(ownerFqn, expr.query)
            const regOpt = registry.findRegistration(expr.resourceType)
            if (Option.isNone(regOpt)) {
              return yield* Effect.fail(
                missingProviderError(expr.resourceType, `lookup:${expr.resourceType}`),
              )
            }
            const effectiveMode: ProviderMode | undefined =
              regOpt.value.modes !== undefined ? (expr.mode ?? plan.defaultMode) : undefined
            const concreteOpt = yield* registry.find(expr.resourceType, effectiveMode)
            if (Option.isNone(concreteOpt)) {
              return yield* Effect.fail(
                missingProviderError(expr.resourceType, `lookup:${expr.resourceType}`),
              )
            }
            const provider = concreteOpt.value
            if (provider.lookup === undefined) {
              return yield* Effect.fail(
                new LookupNotFoundError({
                  resourceType: expr.resourceType,
                  query: resolvedQuery,
                  message: `Provider '${provider.type}' does not implement read-only lookup().`,
                }),
              )
            }
            const lookupFn = provider.lookup
            const cacheKey = `lookup:${provider.type}:${effectiveMode ?? "any"}:${hashInput(resolvedQuery)}`
            const found = yield* artifactStore.getOrCompute(cacheKey, () =>
              lookupFn(resolvedQuery),
            )
            if (found === undefined) {
              return yield* Effect.fail(
                new LookupNotFoundError({
                  resourceType: expr.resourceType,
                  query: resolvedQuery,
                  message: `Lookup for '${expr.resourceType}' returned no matching external resource.`,
                }),
              )
            }
            const matchingTypes = new Set<string>([
              expr.resourceType,
              provider.type,
              ...(regOpt.value.aliases ?? []),
            ])
            yield* ensureManagedRowsLoaded
            for (const row of managedRows.values()) {
              if (!isResourceState(row)) continue
              for (const candidate of collectResourceAttrsAcrossChain(row)) {
                if (!matchingTypes.has(candidate.resourceType)) continue
                if (matchesManagedResourceAttr(candidate.attr, found, expr.identityKeys)) {
                  return yield* Effect.fail(
                    new LookupOfManagedResourceError({
                      fqn: row.fqn,
                      resourceType: candidate.resourceType,
                      message: `Read-only lookup for '${expr.resourceType}' matched resource '${row.fqn}' already managed by stack '${plan.stack}/${plan.stage}'. Use refOutput('${row.fqn}') instead.`,
                    }),
                  )
                }
              }
            }
            return found
          })
        case "all":
          return Effect.forEach(expr.items, (item) => evalApplyExpr(ownerFqn, item))
      }
    }

    const evaluateForApplyWalk = (
      ownerFqn: FQN | undefined,
      value: unknown,
      ancestors: Set<object>,
      cleanMemo: Map<object, unknown>,
      state: { hasExprOrCycle: boolean },
    ): Effect.Effect<unknown, unknown> => {
      if (value === null || value === undefined || typeof value !== "object") {
        return Effect.succeed(value)
      }
      if (isExpr(value)) {
        state.hasExprOrCycle = true
        return evalApplyExpr(ownerFqn, value)
      }
      if (
        value instanceof Date ||
        value instanceof Uint8Array ||
        (Object.getPrototypeOf(value) !== Object.prototype &&
          Object.getPrototypeOf(value) !== null &&
          !Array.isArray(value))
      ) {
        return Effect.succeed(value)
      }
      if (ancestors.has(value)) {
        state.hasExprOrCycle = true
        return Effect.succeed(undefined)
      }
      if (cleanMemo.has(value)) {
        return Effect.succeed(cleanMemo.get(value))
      }
      if (Array.isArray(value)) {
        return Effect.suspend(() => {
          const prevFlag = state.hasExprOrCycle
          state.hasExprOrCycle = false
          ancestors.add(value)
          return Effect.gen(function* () {
            const out: unknown[] = []
            for (let i = 0; i < value.length; i += 1) {
              out.push(yield* evaluateForApplyWalk(ownerFqn, value[i], ancestors, cleanMemo, state))
            }
            const subFlag = state.hasExprOrCycle
            state.hasExprOrCycle = prevFlag || subFlag
            if (!subFlag) {
              cleanMemo.set(value, out)
            }
            return out
          }).pipe(
            Effect.ensuring(
              Effect.sync(() => {
                ancestors.delete(value)
              }),
            ),
          )
        })
      }
      return Effect.suspend(() => {
        const prevFlag = state.hasExprOrCycle
        state.hasExprOrCycle = false
        ancestors.add(value)
        return Effect.gen(function* () {
          const out: Record<string, unknown> = {}
          const keys = Object.keys(value)
          const rec = value as Record<string, unknown>
          for (let i = 0; i < keys.length; i += 1) {
            const k = keys[i]!
            const resolved = yield* evaluateForApplyWalk(
              ownerFqn,
              rec[k],
              ancestors,
              cleanMemo,
              state,
            )
            Object.defineProperty(out, k, {
              value: resolved,
              enumerable: true,
              writable: true,
              configurable: true,
            })
          }
          const subFlag = state.hasExprOrCycle
          state.hasExprOrCycle = prevFlag || subFlag
          if (!subFlag) {
            cleanMemo.set(value, out)
          }
          return out
        }).pipe(
          Effect.ensuring(
            Effect.sync(() => {
              ancestors.delete(value)
            }),
          ),
        )
      })
    }

    const isAcyclicResolvedWalk = (
      value: unknown,
      ancestors: Set<object>,
      clean: Set<object>,
    ): boolean => {
      if (value === null || value === undefined || typeof value !== "object") return true
      if (isExpr(value)) return false
      if (
        value instanceof Date ||
        value instanceof Uint8Array ||
        (Object.getPrototypeOf(value) !== Object.prototype &&
          Object.getPrototypeOf(value) !== null &&
          !Array.isArray(value))
      ) {
        return true
      }
      if (ancestors.has(value)) return false
      if (clean.has(value)) return true
      ancestors.add(value)
      let ok = true
      if (Array.isArray(value)) {
        for (let i = 0; i < value.length; i += 1) {
          if (!isAcyclicResolvedWalk(value[i], ancestors, clean)) {
            ok = false
            break
          }
        }
      } else {
        const keys = Object.keys(value)
        const rec = value as Record<string, unknown>
        for (let i = 0; i < keys.length; i += 1) {
          if (!isAcyclicResolvedWalk(rec[keys[i]!], ancestors, clean)) {
            ok = false
            break
          }
        }
      }
      ancestors.delete(value)
      if (ok) clean.add(value)
      return ok
    }

    const evaluateForApply = <T>(
      ownerFqn: FQN | undefined,
      value: T,
    ): Effect.Effect<T, unknown> =>
      Effect.suspend(() => {
        if (isAcyclicResolvedWalk(value, new Set(), new Set())) {
          return Effect.succeed(value)
        }
        return evaluateForApplyWalk(ownerFqn, value, new Set(), new Map(), {
          hasExprOrCycle: false,
        })
      }) as Effect.Effect<T, unknown>

    const evalBindingsForApply = (
      ownerFqn: FQN | undefined,
      bindings: readonly BindingEntry[],
    ): Effect.Effect<readonly BindingEntry[], unknown> =>
      Effect.forEach(bindings, (b) =>
        evaluateForApply(ownerFqn, b.data).pipe(Effect.map((data): BindingEntry => ({ ...b, data }))),
      )

    const deleteOldGenerationsInline = (
      owner: ReplacingResourceState,
    ): Effect.Effect<ResourceState, unknown> =>
      Effect.gen(function* () {
        let currentOwner: ResourceState = owner
        const chain = collectOldChain(owner.old)
        for (const gen of chain) {
          if (gen.removalPolicy !== "retain" && gen.attr !== undefined) {
            const provOpt = yield* registry.find(gen.resourceType, stampedMode(gen))
            if (Option.isNone(provOpt)) {
              return yield* Effect.fail(missingProviderError(gen.resourceType, gen.fqn))
            }
            yield* runProviderCall(
              provOpt.value.delete({
                id: gen.logicalId,
                fqn: gen.fqn,
                instanceId: gen.instanceId,
                stack: plan.stack,
                stage: plan.stage,
                olds: gen.props,
                output: gen.attr,
                bindings: gen.bindings,
              }),
              retry,
            )
          }
          if (currentOwner.status === "replacing" || currentOwner.status === "replaced") {
            currentOwner = withoutGeneration(currentOwner, gen.instanceId)
            yield* commitResource(currentOwner)
          }
        }
        return currentOwner
      })

    const executeNoop = (node: NoopPlanNode): Effect.Effect<void, unknown> =>
      Effect.gen(function* () {
        const s = node.state
        const metadataChanged =
          s.resourceType !== node.resourceType ||
          s.removalPolicy !== node.removalPolicy ||
          !sameStringSet(s.downstream, node.downstream) ||
          !deepEqual(s.refs, node.refs) ||
          s.storedInOldForm === true

        if (metadataChanged) {
          if (s.removalPolicy !== node.removalPolicy) {
            yield* emitEvent({
              kind: "apply.resource.note",
              fqn: node.fqn,
              resourceType: node.resourceType,
              note: `RemovalPolicy updated: ${s.removalPolicy ?? "destroy"} -> ${node.removalPolicy ?? "destroy"}`,
            })
          }
          yield* commitResource({
            ...s,
            resourceType: node.resourceType,
            removalPolicy: node.removalPolicy,
            downstream: node.downstream,
            refs: node.refs,
            providerVersion: node.provider.version ?? s.providerVersion,
          })
        }

        tracker.set(node.fqn, {
          props: s.props,
          bindings: s.bindings,
          output: s.attr,
          instanceId: s.instanceId,
        })
        yield* signalBoth(node.fqn, s.attr)
        terminalStatuses.set(node.fqn, "skipped")
      })

    const executeCreate = (node: CreatePlanNode): Effect.Effect<void, unknown> =>
      Effect.gen(function* () {
        const fqn = node.fqn
        const inCycle = plan.cycleMembers.has(fqn)
        const scc = plan.cycles.get(fqn)
        const instanceId = node.state?.instanceId ?? (yield* generateInstanceId)
        const meta = {
          id: node.logicalId,
          fqn,
          instanceId,
          stack: plan.stack,
          stage: plan.stage,
        }

        let attr: Record<string, unknown> | undefined = node.state?.attr
        let admitted = attr !== undefined || node.deferredAdoption === undefined

        if (node.state === undefined) {
          const initial: CreatingResourceState = {
            kind: "resource",
            status: "creating",
            fqn,
            logicalId: node.logicalId,
            namespace: node.namespace,
            resourceType: node.resourceType,
            instanceId,
            providerVersion: node.provider.version ?? 0,
            downstream: node.downstream,
            props: node.props,
            bindings: node.bindings,
            attr: undefined,
            removalPolicy: node.removalPolicy,
            adoptionBlocked: node.adoptionBlocked,
            providerMode: node.providerMode,
            refs: node.refs,
          }
          yield* commitResource(initial)
        }

        if (attr !== undefined) {
          yield* storeAndSignalReady(fqn, attr)
        }

        if (inCycle && node.provider.precreate !== undefined && attr === undefined) {
          const propDeps = collectUpstream(node.props)
          const nonPeerDeps = new Set([...propDeps].filter((d) => !(scc?.has(d) ?? false)))
          yield* waitForDeps(fqn, nonPeerDeps, true)
          const precreateProps = evaluateAvailable(node.props, outputsMap) as Record<string, unknown>

          if (node.provider.observe !== undefined && node.deferredAdoption !== undefined && !admitted) {
            const obs = yield* runProviderCall(
              node.provider.observe({ ...meta, news: precreateProps }),
              retry,
            )
            if (!isUnresolved(obs)) {
              if (obs !== undefined && isUnowned(obs) && !node.deferredAdoption.adopt) {
                return yield* Effect.fail(
                  new OwnedBySomeoneElse({
                    fqn,
                    resourceType: node.resourceType,
                    message: `Physical resource '${fqn}' (${node.resourceType}) already exists and is not owned by this stack/stage.`,
                  }),
                )
              }
              admitted = true
              if (obs !== undefined) {
                attr = stripUnowned(obs)
              }
            }
          }

          if (attr === undefined) {
            yield* emitEvent({
              kind: "apply.resource.status",
              fqn,
              resourceType: node.resourceType,
              status: "pre-creating",
            })
            attr = yield* runProviderCall(
              node.provider.precreate({
                ...meta,
                news: precreateProps,
                bindings: [],
              }),
              retry,
            )
            yield* commitResource({
              kind: "resource",
              status: "creating",
              fqn,
              logicalId: node.logicalId,
              namespace: node.namespace,
              resourceType: node.resourceType,
              instanceId,
              providerVersion: node.provider.version ?? 0,
              downstream: node.downstream,
              props: precreateProps,
              bindings: [],
              attr,
              removalPolicy: node.removalPolicy,
              adoptionBlocked: node.adoptionBlocked,
              providerMode: node.providerMode,
              refs: node.refs,
            })
          }
          yield* storeAndSignalReady(fqn, attr)
        }

        const allDeps = new Set<FQN>([
          ...collectUpstream(node.props),
          ...node.bindings.flatMap((b) => [...collectUpstream(b.data)]),
        ])
        yield* emitEvent({
          kind: "apply.resource.status",
          fqn,
          resourceType: node.resourceType,
          status: "pending",
        })
        yield* waitForDeps(fqn, allDeps)

        yield* emitEvent({
          kind: "apply.resource.status",
          fqn,
          resourceType: node.resourceType,
          status: "creating",
        })

        const news = yield* evaluateForApply(fqn, node.props)
        const bindingOutputs = yield* evalBindingsForApply(fqn, node.bindings)

        if (!admitted && node.deferredAdoption !== undefined) {
          yield* commitResource({
            kind: "resource",
            status: "creating",
            fqn,
            logicalId: node.logicalId,
            namespace: node.namespace,
            resourceType: node.resourceType,
            instanceId,
            providerVersion: node.provider.version ?? 0,
            downstream: node.downstream,
            props: news,
            bindings: bindingOutputs,
            attr,
            removalPolicy: node.removalPolicy,
            adoptionBlocked: node.adoptionBlocked,
            providerMode: node.providerMode,
            refs: node.refs,
          })

          const observed = yield* observeResolved(node.provider, meta, news, undefined, retry)
          if (observed !== undefined) {
            if (isUnowned(observed) && !node.deferredAdoption.adopt) {
              return yield* Effect.fail(
                new OwnedBySomeoneElse({
                  fqn,
                  resourceType: node.resourceType,
                  message: `Physical resource '${fqn}' (${node.resourceType}) already exists and is not owned by this stack/stage.`,
                }),
              )
            }
            if (attr === undefined) {
              attr = stripUnowned(observed)
            }
            yield* commitResource({
              kind: "resource",
              status: "creating",
              fqn,
              logicalId: node.logicalId,
              namespace: node.namespace,
              resourceType: node.resourceType,
              instanceId,
              providerVersion: node.provider.version ?? 0,
              downstream: node.downstream,
              props: news,
              bindings: bindingOutputs,
              attr,
              removalPolicy: node.removalPolicy,
              adoptionBlocked: node.adoptionBlocked,
              providerMode: node.providerMode,
              refs: node.refs,
            })
          }
          admitted = true
        }

        const reconciled = yield* runProviderCall(
          node.provider.reconcile({
            ...meta,
            news,
            olds: undefined,
            output: attr,
            bindings: bindingOutputs,
            protected: node.removalPolicy === "protect",
            op: "create",
          }),
          retry,
        )

        const finalState: CreatedResourceState = {
          kind: "resource",
          status: "created",
          fqn,
          logicalId: node.logicalId,
          namespace: node.namespace,
          resourceType: node.resourceType,
          instanceId,
          providerVersion: node.provider.version ?? 0,
          downstream: node.downstream,
          props: news,
          bindings: bindingOutputs,
          attr: reconciled,
          removalPolicy: node.removalPolicy,
          adoptionBlocked: node.adoptionBlocked,
          providerMode: node.providerMode,
          refs: node.refs,
        }
        yield* commitResource(finalState)

        tracker.set(fqn, {
          props: news,
          bindings: bindingOutputs,
          output: reconciled,
          instanceId,
        })
        yield* signalBoth(fqn, reconciled)
        yield* markTerminal(fqn, node.resourceType, "created", true)
      })

    const executeUpdate = (node: UpdatePlanNode): Effect.Effect<void, unknown> =>
      Effect.gen(function* () {
        const fqn = node.fqn
        const inCycle = plan.cycleMembers.has(fqn)
        const state = node.state
        const instanceId = state.instanceId
        const meta = {
          id: node.logicalId,
          fqn,
          instanceId,
          stack: plan.stack,
          stage: plan.stage,
        }

        if (inCycle && state.attr !== undefined) {
          yield* storeAndSignalReady(fqn, state.attr)
        }

        const allDeps = new Set<FQN>([
          ...collectUpstream(node.props),
          ...node.bindings.flatMap((b) => [...collectUpstream(b.data)]),
        ])
        yield* emitEvent({
          kind: "apply.resource.status",
          fqn,
          resourceType: node.resourceType,
          status: "pending",
        })
        yield* waitForDeps(fqn, allDeps)

        const news = yield* evaluateForApply(fqn, node.props)
        const bindingOutputs = yield* evalBindingsForApply(fqn, node.bindings)
        const adopting =
          node.adopting === true ||
          (state.status === "updating" && state.adopting === true)

        if (state.status !== "replaced") {
          const baseline =
            state.status === "updating"
              ? state.old
              : {
                  props: state.props,
                  bindings: state.bindings,
                  attr: state.attr,
                  removalPolicy: state.removalPolicy,
                }
          const checkpoint: UpdatingResourceState = {
            kind: "resource",
            status: "updating",
            fqn,
            logicalId: node.logicalId,
            namespace: node.namespace,
            resourceType: node.resourceType,
            instanceId,
            providerVersion: node.provider.version ?? state.providerVersion,
            downstream: node.downstream,
            props: news,
            bindings: bindingOutputs,
            attr: state.attr,
            old: baseline,
            ...(adopting ? { adopting: true as const } : {}),
            removalPolicy: node.removalPolicy,
            adoptionBlocked: node.adoptionBlocked,
            providerMode: node.providerMode,
            refs: node.refs,
          }
          yield* commitResource(checkpoint)
        }

        yield* emitEvent({
          kind: "apply.resource.status",
          fqn,
          resourceType: node.resourceType,
          status: adopting ? "adopting" : "updating",
        })

        const previousProps = adopting
          ? undefined
          : state.status === "updating"
            ? state.old.props
            : state.props

        const reconciled = yield* runProviderCall(
          node.provider.reconcile({
            ...meta,
            news,
            olds: previousProps,
            output: state.attr,
            bindings: bindingOutputs,
            protected: node.removalPolicy === "protect",
            op: "update",
          }),
          retry,
        )

        if (state.status === "replaced") {
          const updatedReplaced: ReplacedResourceState = {
            ...state,
            resourceType: node.resourceType,
            providerVersion: node.provider.version ?? state.providerVersion,
            downstream: node.downstream,
            props: news,
            bindings: bindingOutputs,
            attr: reconciled,
            removalPolicy: node.removalPolicy,
            adoptionBlocked: node.adoptionBlocked,
            providerMode: node.providerMode,
            refs: node.refs,
          }
          yield* commitResource(updatedReplaced)
        } else {
          const updatedState: UpdatedResourceState = {
            kind: "resource",
            status: "updated",
            fqn,
            logicalId: node.logicalId,
            namespace: node.namespace,
            resourceType: node.resourceType,
            instanceId,
            providerVersion: node.provider.version ?? state.providerVersion,
            downstream: node.downstream,
            props: news,
            bindings: bindingOutputs,
            attr: reconciled,
            removalPolicy: node.removalPolicy,
            adoptionBlocked: node.adoptionBlocked,
            providerMode: node.providerMode,
            refs: node.refs,
          }
          yield* commitResource(updatedState)
        }

        tracker.set(fqn, {
          props: news,
          bindings: bindingOutputs,
          output: reconciled,
          instanceId,
        })
        yield* signalBoth(fqn, reconciled)
        yield* markTerminal(fqn, node.resourceType, adopting ? "adopted" : "updated", true)
      })

    const executeReplace = (node: ReplacePlanNode): Effect.Effect<void, unknown> =>
      Effect.gen(function* () {
        const fqn = node.fqn
        const inCycle = plan.cycleMembers.has(fqn)
        const scc = plan.cycles.get(fqn)

        if (node.state.status === "replaced" && node.restart !== true) {
          const metadataChanged =
            node.state.removalPolicy !== node.removalPolicy ||
            node.state.resourceType !== node.resourceType ||
            !sameStringSet(node.state.downstream, node.downstream) ||
            !deepEqual(node.state.refs, node.refs) ||
            node.state.storedInOldForm === true
          if (metadataChanged) {
            yield* commitResource({
              ...node.state,
              resourceType: node.resourceType,
              removalPolicy: node.removalPolicy,
              downstream: node.downstream,
              refs: node.refs,
              providerVersion: node.provider.version ?? node.state.providerVersion,
            })
          }
          tracker.set(fqn, {
            props: node.state.props,
            bindings: node.state.bindings,
            output: node.state.attr,
            instanceId: node.state.instanceId,
          })
          yield* signalBoth(fqn, node.state.attr)
          yield* markTerminal(fqn, node.resourceType, "created", true)
          return
        }

        const resuming = node.state.status === "replacing" && node.restart !== true
        const oldGeneration: ReplacementOldResourceState = resuming
          ? node.state.old
          : node.state
        const avoidIds = new Set(collectOldChain(oldGeneration).map((gen) => gen.instanceId))
        const instanceId = resuming
          ? node.state.instanceId
          : yield* generateDistinctInstanceId(avoidIds)

        let replState: ReplacingResourceState
        if (resuming && node.state.status === "replacing") {
          replState = node.state
        } else {
          replState = {
            kind: "resource",
            status: "replacing",
            fqn,
            logicalId: node.logicalId,
            namespace: node.namespace,
            resourceType: node.resourceType,
            instanceId,
            providerVersion: node.provider.version ?? 0,
            downstream: node.downstream,
            props: node.props,
            bindings: node.bindings,
            attr: undefined,
            old: oldGeneration,
            deleteFirst: node.deleteFirst,
            removalPolicy: node.removalPolicy,
            adoptionBlocked: node.adoptionBlocked,
            providerMode: node.providerMode,
            refs: node.refs,
          }
          yield* commitResource(replState)
        }

        const meta = {
          id: node.logicalId,
          fqn,
          instanceId,
          stack: plan.stack,
          stage: plan.stage,
        }

        let attr: Record<string, unknown> | undefined = replState.attr
        let admitted = attr !== undefined || node.deferredAdoption === undefined
        let deletedFirst = false

        const admit = (
          resolvedProps: Record<string, unknown>,
        ): Effect.Effect<void, unknown> =>
          Effect.gen(function* () {
            if (admitted || node.deferredAdoption === undefined) return
            const observed = yield* observeResolved(
              node.provider,
              meta,
              resolvedProps,
              replState.old.attr,
              retry,
            )
            if (observed !== undefined) {
              if (isUnowned(observed) && !node.deferredAdoption.adopt) {
                return yield* Effect.fail(
                  new OwnedBySomeoneElse({
                    fqn,
                    resourceType: node.resourceType,
                    message: `Replacement target for '${fqn}' (${node.resourceType}) is already owned externally.`,
                  }),
                )
              }
              if (!node.deleteFirst && attr === undefined) {
                attr = stripUnowned(observed)
              }
            }
            admitted = true
          })

        let precreateProps: Record<string, unknown> = node.props
        if (inCycle) {
          const propDeps = collectUpstream(node.props)
          const nonPeerDeps = new Set([...propDeps].filter((d) => !(scc?.has(d) ?? false)))
          yield* waitForDeps(fqn, nonPeerDeps, true)
          precreateProps = evaluateAvailable(node.props, outputsMap) as Record<string, unknown>
        }

        if (!admitted && isResolved(stripEffects(precreateProps))) {
          yield* admit(precreateProps)
        } else if (!admitted && inCycle && node.deferredAdoption !== undefined) {
          if (node.provider.observe !== undefined) {
            const obs = yield* runProviderCall(
              node.provider.observe({
                ...meta,
                news: precreateProps,
                previous: replState.old.attr,
              }),
              retry,
            )
            if (isUnresolved(obs)) {
              if (node.deleteFirst && !node.deferredAdoption.adopt) {
                return yield* Effect.fail(
                  new UnverifiableReplacement({
                    fqn,
                    resourceType: node.resourceType,
                    message: `Refused delete-first replacement of '${fqn}' in cycle because target identity is unresolved and adoption is disabled.`,
                  }),
                )
              }
            } else {
              if (obs !== undefined && isUnowned(obs) && !node.deferredAdoption.adopt) {
                return yield* Effect.fail(
                  new OwnedBySomeoneElse({
                    fqn,
                    resourceType: node.resourceType,
                    message: `Replacement target for '${fqn}' (${node.resourceType}) is already owned externally.`,
                  }),
                )
              }
              admitted = true
              if (!node.deleteFirst && obs !== undefined && attr === undefined) {
                attr = stripUnowned(obs)
              }
            }
          } else if (node.deleteFirst && !node.deferredAdoption.adopt) {
            return yield* Effect.fail(
              new UnverifiableReplacement({
                fqn,
                resourceType: node.resourceType,
                message: `Refused delete-first replacement of '${fqn}' in cycle without provider.observe.`,
              }),
            )
          }
        }

        let postDeleteState: ResourceState = replState
        if (node.deleteFirst && inCycle) {
          postDeleteState = yield* deleteOldGenerationsInline(replState)
          deletedFirst = true
        }

        if (attr !== undefined) {
          yield* storeAndSignalReady(fqn, attr)
        }

        if (inCycle && node.provider.precreate !== undefined && attr === undefined) {
          yield* emitEvent({
            kind: "apply.resource.status",
            fqn,
            resourceType: node.resourceType,
            status: "pre-creating",
          })
          attr = yield* runProviderCall(
            node.provider.precreate({
              ...meta,
              news: precreateProps,
              bindings: [],
            }),
            retry,
          )
          yield* commitResource({
            ...postDeleteState,
            props: precreateProps,
            attr,
          } as ResourceState)
          yield* storeAndSignalReady(fqn, attr)
        }

        const allDeps = new Set<FQN>([
          ...collectUpstream(node.props),
          ...node.bindings.flatMap((b) => [...collectUpstream(b.data)]),
        ])
        yield* emitEvent({
          kind: "apply.resource.status",
          fqn,
          resourceType: node.resourceType,
          status: "pending",
        })
        yield* waitForDeps(fqn, allDeps)

        yield* emitEvent({
          kind: "apply.resource.status",
          fqn,
          resourceType: node.resourceType,
          status: "creating replacement",
        })

        const news = yield* evaluateForApply(fqn, node.props)
        const bindingOutputs = yield* evalBindingsForApply(fqn, node.bindings)

        if (!admitted) {
          yield* admit(news)
        }

        if (node.deleteFirst && !deletedFirst) {
          postDeleteState = yield* deleteOldGenerationsInline(replState)
          deletedFirst = true
        }

        const reconciled = yield* runProviderCall(
          node.provider.reconcile({
            ...meta,
            news,
            olds: undefined,
            output: attr,
            bindings: bindingOutputs,
            protected: node.removalPolicy === "protect",
            op: "create",
          }),
          retry,
        )

        if (node.deleteFirst) {
          const createdState: CreatedResourceState = {
            kind: "resource",
            status: "created",
            fqn,
            logicalId: node.logicalId,
            namespace: node.namespace,
            resourceType: node.resourceType,
            instanceId,
            providerVersion: node.provider.version ?? 0,
            downstream: node.downstream,
            props: news,
            bindings: bindingOutputs,
            attr: reconciled,
            removalPolicy: node.removalPolicy,
            adoptionBlocked: node.adoptionBlocked,
            providerMode: node.providerMode,
            refs: node.refs,
          }
          yield* commitResource(createdState)
        } else {
          const replacedState: ReplacedResourceState = {
            kind: "resource",
            status: "replaced",
            fqn,
            logicalId: node.logicalId,
            namespace: node.namespace,
            resourceType: node.resourceType,
            instanceId,
            providerVersion: node.provider.version ?? 0,
            downstream: node.downstream,
            props: news,
            bindings: bindingOutputs,
            attr: reconciled,
            old: replState.old,
            deleteFirst: false,
            removalPolicy: node.removalPolicy,
            adoptionBlocked: node.adoptionBlocked,
            providerMode: node.providerMode,
            refs: node.refs,
          }
          yield* commitResource(replacedState)
        }

        tracker.set(fqn, {
          props: news,
          bindings: bindingOutputs,
          output: reconciled,
          instanceId,
        })
        yield* signalBoth(fqn, reconciled)
        yield* markTerminal(fqn, node.resourceType, "created", true)
      })

    const executeAction = (node: PlanActionNode): Effect.Effect<void, unknown> =>
      Effect.gen(function* () {
        const fqn = node.fqn
        if (node.action === "noop") {
          if (!sameStringSet(node.state.downstream, node.downstream) || node.state.storedInOldForm === true) {
            yield* commitAction({ ...node.state, downstream: node.downstream })
          }
          actionTracker.set(fqn, {
            inputHash: node.state.inputHash,
            output: node.state.output,
          })
          yield* signalBoth(fqn, node.state.output)
          terminalStatuses.set(fqn, "skipped")
          yield* emitEvent({
            kind: "apply.resource.status",
            fqn,
            resourceType: node.actionType,
            status: "skipped",
          })
          return
        }

        yield* emitEvent({
          kind: "apply.resource.status",
          fqn,
          resourceType: node.actionType,
          status: "pending",
        })
        yield* waitForDeps(fqn, collectUpstream(node.input), true)
        const resolvedInput = yield* evaluateForApply(fqn, node.input)
        const digest = hashInput(resolvedInput)

        if (
          !node.forced &&
          node.state?.status === "ran" &&
          node.state.inputHash === digest
        ) {
          if (
            !sameStringSet(node.state.downstream, node.downstream) ||
            node.state.storedInOldForm === true
          ) {
            yield* commitAction({ ...node.state, downstream: node.downstream })
          }
          actionTracker.set(fqn, {
            inputHash: digest,
            output: node.state.output,
          })
          yield* signalBoth(fqn, node.state.output)
          terminalStatuses.set(fqn, "skipped")
          yield* emitEvent({
            kind: "apply.resource.status",
            fqn,
            resourceType: node.actionType,
            status: "skipped",
          })
          return
        }

        const running: RunningActionState = {
          kind: "action",
          status: "running",
          fqn,
          logicalId: node.logicalId,
          namespace: node.namespace,
          actionType: node.actionType,
          downstream: node.downstream,
          inputHash: digest,
          input: stripUnresolved(resolvedInput),
        }
        yield* commitAction(running)

        yield* emitEvent({
          kind: "apply.resource.status",
          fqn,
          resourceType: node.actionType,
          status: "running",
        })

        const result = yield* node.run(resolvedInput)
        const ran: RanActionState = {
          kind: "action",
          status: "ran",
          fqn,
          logicalId: node.logicalId,
          namespace: node.namespace,
          actionType: node.actionType,
          downstream: node.downstream,
          inputHash: digest,
          input: stripUnresolved(resolvedInput),
          output: result,
        }
        yield* commitAction(ran)
        actionTracker.set(fqn, { inputHash: digest, output: result })
        yield* signalBoth(fqn, result)
        yield* markTerminal(fqn, node.actionType, "ran", true)
      })

    const executeResourceNode = (node: PlanResourceNode): Effect.Effect<void, unknown> => {
      switch (node.action) {
        case "noop":
          return executeNoop(node)
        case "create":
          return executeCreate(node)
        case "update":
        case "adopted":
          return executeUpdate(node)
        case "replace":
          return executeReplace(node)
      }
    }

    yield* Effect.forEach(
      allNodeFqns,
      (fqn) => {
        const resNode = ownGet(plan.resources, fqn)
        const actNode = ownGet(plan.actions, fqn)
        const resourceType = resNode?.resourceType ?? actNode?.actionType ?? "unknown"
        const effect =
          resNode !== undefined
            ? executeResourceNode(resNode)
            : actNode !== undefined
              ? executeAction(actNode)
              : Effect.void

        return effect.pipe(
          Effect.catchCause((cause) => {
            if (Cause.hasInterruptsOnly(cause)) {
              return Effect.interrupt
            }
            return Effect.gen(function* () {
              phase1Failures.push({ fqn, cause })
              yield* failBoth(fqn, cause)
              terminalStatuses.set(fqn, "fail")
              yield* emitEvent({
                kind: "apply.resource.status",
                fqn,
                resourceType,
                status: "fail",
                message: formatFailureMessage(cause),
              })
            })
          }),
        )
      },
      { concurrency: "unbounded" },
    )

    if (phase1Failures.length > 0) {
      const combined = phase1Failures
        .map((f) => f.cause)
        .reduce((acc, cur) => Cause.combine(acc, cur))
      return yield* Effect.failCause(combined)
    }

    const actionDeletionList = Object.values(plan.actionDeletions)
    if (actionDeletionList.length > 0) {
      yield* Effect.forEach(
        actionDeletionList,
        (del) => deleteRow(del.fqn),
        { concurrency: "unbounded" },
      )
    }

    const pendingDeletes = new Map<FQN, PlanDeleteNode>(Object.entries(plan.deletions))
    const inProgressOld = new Set<string>()
    const inProgressFqns = new Set<FQN>()
    const failedFqns = new Set<FQN>()
    const destroyFailures: { readonly fqn: FQN; readonly message: string }[] = []
    const blockedDeletes = new Map<FQN, Set<FQN>>()

    type DeleteOutcome = "deleted" | "pending" | "deferred" | "failed" | "blocked"

    interface PassItem {
      readonly fqn: FQN
      readonly isDeleteNode: boolean
      readonly deleteNode?: PlanDeleteNode | undefined
      readonly replacedOwner?: ReplacingResourceState | ReplacedResourceState | undefined
      readonly generation?: ResourceState | undefined
      readonly downstream: readonly FQN[]
    }

    const recordBlocked = (fqn: FQN, blocker: FQN): void => {
      let set = blockedDeletes.get(fqn)
      if (set === undefined) {
        set = new Set<FQN>()
        blockedDeletes.set(fqn, set)
      }
      set.add(blocker)
    }

    while (true) {
      const replacedRows = yield* stateStore.getReplacedResources(scope)
      const passItems = new Map<FQN, PassItem>()

      for (const row of replacedRows) {
        if (failedFqns.has(row.fqn)) continue
        if (plan.selectedFqns !== undefined && !plan.selectedFqns.has(row.fqn)) continue
        const gen = nextOldGeneration(row, inProgressOld)
        if (gen === undefined) {
          inProgressFqns.add(row.fqn)
          continue
        }
        passItems.set(row.fqn, {
          fqn: row.fqn,
          isDeleteNode: false,
          replacedOwner: row,
          generation: gen,
          downstream: gen.downstream,
        })
      }

      for (const [fqn, delNode] of pendingDeletes) {
        if (failedFqns.has(fqn)) continue
        const currentRow = yield* stateStore.get({ ...scope, fqn })
        if (currentRow === undefined || !isResourceState(currentRow)) {
          pendingDeletes.delete(fqn)
          continue
        }
        if (currentRow.status === "replacing" || currentRow.status === "replaced") {
          const gen = nextOldGeneration(currentRow, inProgressOld)
          if (gen !== undefined) {
            passItems.set(fqn, {
              fqn,
              isDeleteNode: false,
              replacedOwner: currentRow,
              generation: gen,
              downstream: gen.downstream,
            })
            continue
          }
          if (inProgressFqns.has(fqn)) {
            continue
          }
        }
        passItems.set(fqn, {
          fqn,
          isDeleteNode: true,
          deleteNode: { ...delNode, state: currentRow },
          downstream: delNode.downstream,
        })
      }

      if (passItems.size === 0) break

      const passGraph = new Map<FQN, Set<FQN>>()
      for (const [fqn, item] of passItems) {
        passGraph.set(
          fqn,
          new Set(item.downstream.filter((d) => d !== fqn && passItems.has(d))),
        )
      }
      const passCycles = findCycles(passGraph)
      for (const [fqn, deps] of passGraph) {
        const scc = passCycles.get(fqn)
        if (scc === undefined) continue
        for (const dep of deps) {
          if (scc.has(dep)) {
            deps.delete(dep)
          }
        }
      }

      const passDeferreds = new Map<FQN, Deferred.Deferred<DeleteOutcome>>()
      for (const fqn of passItems.keys()) {
        passDeferreds.set(fqn, yield* Deferred.make<DeleteOutcome>())
      }
      const passStarted = new Set<FQN>()

      const runPassItem = (fqn: FQN): Effect.Effect<DeleteOutcome> => {
        const item = passItems.get(fqn)
        if (item === undefined) {
          if (failedFqns.has(fqn)) return Effect.succeed("blocked")
          if (inProgressFqns.has(fqn)) return Effect.succeed("pending")
          return Effect.succeed("deleted")
        }
        const def = passDeferreds.get(fqn)
        if (def === undefined) {
          return Effect.succeed("deleted")
        }
        if (passStarted.has(fqn)) {
          return Deferred.await(def)
        }
        passStarted.add(fqn)

        return Effect.gen(function* () {
          const activeDeps = passGraph.get(fqn) ?? new Set<FQN>()
          const externalDeps = item.downstream.filter((d) => d !== fqn && !passItems.has(d))
          const depOutcomes = yield* Effect.forEach(
            [...activeDeps, ...externalDeps],
            (dep) => {
              if (passItems.has(dep)) {
                return runPassItem(dep).pipe(Effect.map((o) => [dep, o] as const))
              }
              if (failedFqns.has(dep)) return Effect.succeed([dep, "blocked" as const] as const)
              if (inProgressFqns.has(dep)) return Effect.succeed([dep, "pending" as const] as const)
              return Effect.succeed([dep, "deleted" as const] as const)
            },
            { concurrency: "unbounded" },
          )

          const blockers = depOutcomes
            .filter(([, o]) => o === "failed" || o === "blocked")
            .map(([dep]) => dep)
          let outcome: DeleteOutcome
          if (blockers.length > 0) {
            failedFqns.add(fqn)
            for (const b of blockers) recordBlocked(fqn, b)
            const resourceType =
              item.deleteNode?.resourceType ?? item.generation?.resourceType ?? "unknown"
            terminalStatuses.set(fqn, "skipped")
            yield* emitEvent({
              kind: "apply.resource.status",
              fqn,
              resourceType,
              status: "skipped",
              message: `Blocked by failed downstream deletion: ${blockers.join(", ")}`,
            })
            outcome = "blocked"
          } else if (
            depOutcomes.some(
              ([dep, o]) =>
                o === "deferred" ||
                (item.isDeleteNode && (o === "pending" || inProgressFqns.has(dep))),
            )
          ) {
            outcome = "deferred"
          } else {
            outcome = yield* executeSingleDelete(item).pipe(
              Effect.catchCause((cause) => {
                if (Cause.hasInterruptsOnly(cause)) {
                  return Effect.interrupt
                }
                return Effect.gen(function* () {
                  const msg = formatFailureMessage(cause)
                  const resourceType =
                    item.deleteNode?.resourceType ?? item.generation?.resourceType ?? "unknown"
                  failedFqns.add(fqn)
                  destroyFailures.push({ fqn, message: msg })
                  terminalStatuses.set(fqn, "fail")
                  yield* emitEvent({
                    kind: "apply.resource.status",
                    fqn,
                    resourceType,
                    status: "fail",
                    message: msg,
                  })
                  return "failed" as const
                })
              }),
            )
          }

          yield* Deferred.succeed(def, outcome)
          return outcome
        })
      }

      const executeSingleDelete = (item: PassItem): Effect.Effect<DeleteOutcome, unknown> =>
        Effect.gen(function* () {
          if (item.isDeleteNode && item.deleteNode !== undefined) {
            const del = item.deleteNode
            if (del.action === "orphaned") {
              yield* emitEvent({
                kind: "apply.resource.status",
                fqn: del.fqn,
                resourceType: del.resourceType,
                status: "orphaning",
              })
              yield* deleteRow(del.fqn)
              pendingDeletes.delete(del.fqn)
              terminalStatuses.set(del.fqn, "orphaned")
              yield* emitEvent({
                kind: "apply.resource.status",
                fqn: del.fqn,
                resourceType: del.resourceType,
                status: "orphaned",
              })
              return "deleted" as const
            }

            let attr = del.state.attr
            if (attr === undefined) {
              if (
                del.state.adoptionBlocked === "migrated-fqn" ||
                del.state.propsIncomplete === true ||
                del.provider.read === undefined
              ) {
                yield* emitEvent({
                  kind: "apply.resource.note",
                  fqn: del.fqn,
                  resourceType: del.resourceType,
                  note: "Skipping remote delete for attr-less row (manual cleanup may be required).",
                })
              } else {
                const observed = yield* runProviderCall(
                  del.provider.read({
                    id: del.logicalId,
                    fqn: del.fqn,
                    instanceId: del.state.instanceId,
                    stack: plan.stack,
                    stage: plan.stage,
                    olds: del.state.props,
                    output: undefined,
                  }),
                  retry,
                ).pipe(Effect.catchDefect(() => Effect.succeed(undefined)))

                if (observed !== undefined && !isUnowned(observed)) {
                  attr = stripUnowned(observed)
                }
              }
            }

            const deletingCheckpoint: DeletingResourceState = {
              kind: "resource",
              status: "deleting",
              fqn: del.fqn,
              logicalId: del.logicalId,
              namespace: del.namespace,
              resourceType: del.resourceType,
              instanceId: del.state.instanceId,
              providerVersion: del.state.providerVersion,
              downstream: del.downstream,
              props: del.state.props,
              bindings: del.state.bindings,
              attr,
              removalPolicy: del.state.removalPolicy,
              adoptionBlocked: del.state.adoptionBlocked,
              propsIncomplete: del.state.propsIncomplete,
              providerMode: del.state.providerMode,
              refs: del.state.refs,
            }
            yield* commitResource(deletingCheckpoint)
            yield* emitEvent({
              kind: "apply.resource.status",
              fqn: del.fqn,
              resourceType: del.resourceType,
              status: "deleting",
            })

            if (attr !== undefined) {
              yield* runProviderCall(
                del.provider.delete({
                  id: del.logicalId,
                  fqn: del.fqn,
                  instanceId: del.state.instanceId,
                  stack: plan.stack,
                  stage: plan.stage,
                  olds: del.state.props,
                  output: attr,
                  bindings: del.state.bindings,
                }),
                retry,
              )
            }

            yield* deleteRow(del.fqn)
            pendingDeletes.delete(del.fqn)
            terminalStatuses.set(del.fqn, "deleted")
            yield* emitEvent({
              kind: "apply.resource.status",
              fqn: del.fqn,
              resourceType: del.resourceType,
              status: "deleted",
            })
            return "deleted" as const
          }

          const owner = item.replacedOwner
          const gen = item.generation
          if (owner === undefined || gen === undefined) {
            return "deleted" as const
          }

          const canFinishLater = !pendingDeletes.has(owner.fqn)
          const retainOld = gen.removalPolicy === "retain"

          if (!retainOld && gen.attr !== undefined) {
            const provOpt = yield* registry.find(gen.resourceType, stampedMode(gen))
            if (Option.isNone(provOpt)) {
              return yield* Effect.fail(missingProviderError(gen.resourceType, gen.fqn))
            }
            const deleteResult = yield* runProviderCall(
              provOpt.value.delete({
                id: gen.logicalId,
                fqn: gen.fqn,
                instanceId: gen.instanceId,
                stack: plan.stack,
                stage: plan.stage,
                olds: gen.props,
                output: gen.attr,
                bindings: gen.bindings,
              }),
              retry,
            ).pipe(
              Effect.map(() => "ok" as const),
              Effect.catch((err) => {
                if (canFinishLater && err instanceof DeleteInProgress) {
                  return Effect.succeed("in-progress" as const)
                }
                return Effect.fail(err)
              }),
            )

            if (deleteResult === "in-progress") {
              inProgressOld.add(gen.instanceId)
              inProgressFqns.add(owner.fqn)
              yield* emitEvent({
                kind: "apply.resource.note",
                fqn: owner.fqn,
                resourceType: owner.resourceType,
                note: `Previous generation ${gen.instanceId} delete is still in progress; will retry on next apply.`,
              })
              return "pending" as const
            }
          }

          const freshOwner = yield* stateStore.get({ ...scope, fqn: owner.fqn })
          if (
            freshOwner !== undefined &&
            isResourceState(freshOwner) &&
            (freshOwner.status === "replacing" || freshOwner.status === "replaced")
          ) {
            const collapsed = withoutGeneration(freshOwner, gen.instanceId)
            yield* commitResource(collapsed)
          }
          return "deleted" as const
        })

      const passOutcomes = yield* Effect.forEach(
        [...passItems.keys()].sort(),
        (fqn) => runPassItem(fqn),
        { concurrency: "unbounded" },
      )

      const madeProgress = passOutcomes.some((o) => o === "deleted")
      if (!madeProgress) {
        break
      }
    }

    if (destroyFailures.length > 0) {
      const blockedList: BlockedDelete[] = [...blockedDeletes.entries()]
        .map(([fqn, blockers]) => ({ fqn, blockedBy: [...blockers].sort() }))
        .sort((a, b) => (a.fqn < b.fqn ? -1 : 1))
      return yield* Effect.fail(
        new DestroyError({
          failures: destroyFailures,
          blocked: blockedList,
          message: `Failed to delete ${destroyFailures.length} resource(s): ${destroyFailures.map((f) => `${f.fqn} (${f.message})`).join("; ")}`,
        }),
      )
    }

    const maxRounds = options.maxConvergeRounds ?? 16
    let convergedRounds = 0
    let lastUpdatedFqns: FQN[] = []

    for (let round = 0; round <= maxRounds; round += 1) {
      const roundUpdatedFqns: FQN[] = []

      for (const fqn of Object.keys(plan.resources).sort()) {
        const node = ownGet(plan.resources, fqn)
        if (node === undefined || node.action === "noop") continue
        const tracked = tracker.get(fqn)
        if (tracked === undefined) continue

        const nextProps = yield* evaluateForApply(fqn, node.props)
        const nextBindings = yield* evalBindingsForApply(fqn, node.bindings)
        const propsChanged = havePropsChanged(tracked.props, nextProps)
        const bindingsChanged = !deepEqual(
          stripUnresolved(tracked.bindings),
          stripUnresolved(nextBindings),
          { stripNullish: true },
        )

        if (!propsChanged && !bindingsChanged) continue
        roundUpdatedFqns.push(fqn)
        if (round === maxRounds) continue

        const meta = {
          id: node.logicalId,
          fqn,
          instanceId: tracked.instanceId,
          stack: plan.stack,
          stage: plan.stage,
        }

        if (propsChanged && node.deferredAdoption !== undefined) {
          const observed = yield* observeResolved(
            node.provider,
            meta,
            nextProps,
            tracked.output,
            retry,
          )
          if (observed !== undefined && isUnowned(observed) && !node.deferredAdoption.adopt) {
            return yield* Effect.fail(
              new OwnedBySomeoneElse({
                fqn,
                resourceType: node.resourceType,
                message: `Converged target for '${fqn}' (${node.resourceType}) is already owned externally.`,
              }),
            )
          }
        }

        const currentRow = yield* stateStore.get({ ...scope, fqn })
        const isReplacedRow =
          currentRow !== undefined &&
          isResourceState(currentRow) &&
          currentRow.status === "replaced"
        if (!isReplacedRow) {
          const preConvergeCheckpoint: UpdatingResourceState = {
            kind: "resource",
            status: "updating",
            fqn,
            logicalId: node.logicalId,
            namespace: node.namespace,
            resourceType: node.resourceType,
            instanceId: tracked.instanceId,
            providerVersion: node.provider.version ?? 0,
            downstream: node.downstream,
            props: nextProps,
            bindings: nextBindings,
            attr: tracked.output,
            old: {
              props: tracked.props,
              bindings: tracked.bindings,
              attr: tracked.output,
              removalPolicy: node.removalPolicy,
            },
            removalPolicy: node.removalPolicy,
            adoptionBlocked: node.adoptionBlocked,
            providerMode: node.providerMode,
            refs: node.refs,
          }
          yield* commitResource(preConvergeCheckpoint)
        }

        const reconciled = yield* runProviderCall(
          node.provider.reconcile({
            ...meta,
            news: nextProps,
            olds: tracked.props,
            output: tracked.output,
            bindings: nextBindings,
            protected: node.removalPolicy === "protect",
            op: "update",
          }),
          retry,
        )

        if (isReplacedRow) {
          yield* commitResource({
            ...currentRow,
            resourceType: node.resourceType,
            providerVersion: node.provider.version ?? currentRow.providerVersion,
            downstream: node.downstream,
            props: nextProps,
            bindings: nextBindings,
            attr: reconciled,
            removalPolicy: node.removalPolicy,
            adoptionBlocked: node.adoptionBlocked,
            providerMode: node.providerMode,
            refs: node.refs,
          })
        } else {
          const convergedState: UpdatedResourceState = {
            kind: "resource",
            status: "updated",
            fqn,
            logicalId: node.logicalId,
            namespace: node.namespace,
            resourceType: node.resourceType,
            instanceId: tracked.instanceId,
            providerVersion: node.provider.version ?? 0,
            downstream: node.downstream,
            props: nextProps,
            bindings: nextBindings,
            attr: reconciled,
            removalPolicy: node.removalPolicy,
            adoptionBlocked: node.adoptionBlocked,
            providerMode: node.providerMode,
            refs: node.refs,
          }
          yield* commitResource(convergedState)
        }

        tracker.set(fqn, {
          props: nextProps,
          bindings: nextBindings,
          output: reconciled,
          instanceId: tracked.instanceId,
        })
        outputsMap.set(fqn, reconciled)
        terminalStatuses.set(fqn, "updated")
        if (heldStatuses.has(fqn)) {
          heldStatuses.set(fqn, { resourceType: node.resourceType, status: "updated" })
        }
      }

      for (const fqn of Object.keys(plan.actions).sort()) {
        const act = ownGet(plan.actions, fqn)
        if (act === undefined || act.action !== "run") continue
        const tracked = actionTracker.get(fqn)
        if (tracked === undefined) continue
        const nextInput = yield* evaluateForApply(fqn, act.input)
        const nextHash = hashInput(nextInput)
        if (nextHash === tracked.inputHash) continue
        roundUpdatedFqns.push(fqn)
        if (round === maxRounds) continue

        yield* commitAction({
          kind: "action",
          status: "running",
          fqn,
          logicalId: act.logicalId,
          namespace: act.namespace,
          actionType: act.actionType,
          downstream: act.downstream,
          inputHash: nextHash,
          input: stripUnresolved(nextInput),
        })
        const result = yield* act.run(nextInput)
        yield* commitAction({
          kind: "action",
          status: "ran",
          fqn,
          logicalId: act.logicalId,
          namespace: act.namespace,
          actionType: act.actionType,
          downstream: act.downstream,
          inputHash: nextHash,
          input: stripUnresolved(nextInput),
          output: result,
        })
        actionTracker.set(fqn, { inputHash: nextHash, output: result })
        outputsMap.set(fqn, result)
        terminalStatuses.set(fqn, "ran")
      }

      if (roundUpdatedFqns.length === 0) break
      lastUpdatedFqns = roundUpdatedFqns
      if (round === maxRounds) {
        return yield* Effect.fail(
          new NonConvergentApplyError({
            rounds: maxRounds,
            fqns: lastUpdatedFqns,
            message: `Apply failed to converge after ${maxRounds} round(s); oscillating nodes: ${lastUpdatedFqns.join(", ")}.`,
          }),
        )
      }
      convergedRounds += 1
    }

    for (const [fqn, held] of heldStatuses) {
      yield* emitEvent({
        kind: "apply.resource.status",
        fqn,
        resourceType: held.resourceType,
        status: held.status,
      })
    }

    let stackOutput: unknown = undefined
    if (plan.destroy === true) {
      yield* stateStore.deleteStack(scope)
      const remaining = yield* stateStore.list(scope)
      if (remaining.length > 0) {
        return yield* Effect.fail(
          new StateStoreError({
            operation: "deleteStack",
            message: `Destroy completed with ${remaining.length} leftover row(s) in state: ${remaining.join(", ")}.`,
          }),
        )
      }
    } else if (plan.selectedFqns === undefined && plan.output !== undefined) {
      stackOutput = yield* evaluateForApply(undefined, plan.output)
      yield* stateStore.setOutput({ ...scope, value: stackOutput })
    }

    const outputsRecord: Record<FQN, unknown> = Object.create(null)
    for (const [k, v] of outputsMap) {
      outputsRecord[k] = v
    }
    const statusesRecord: Record<FQN, ApplyResourceStatus> = Object.create(null)
    for (const [k, v] of terminalStatuses) {
      statusesRecord[k] = v
    }

    return {
      stack: plan.stack,
      stage: plan.stage,
      outputs: outputsRecord,
      stackOutput,
      statuses: statusesRecord,
      convergedRounds,
    }
  })
}
