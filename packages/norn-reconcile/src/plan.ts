/**
 * Declarative planner (`makePlan` and `makeDestroyPlan`):
 * resolves same-stack refs, FQN renames/shifts, dependency graphs, cycle settlement,
 * stable-attribute propagation, cold/interrupted adoption probes, provider-mode switches,
 * orphan detection, and pre-apply `RemovalPolicy.protect` enforcement — strictly read-only.
 */
import { Cause, Data, Deferred, Effect, Exit, Option } from "effect"
import {
  dedupeBindings,
  diffBindings,
  hashInput,
  havePropsChanged,
  stripEffects,
  stripUnresolved,
  type BindingDiff,
  type BindingEntry,
  type DeletedItem,
  type Diff,
  type ReplaceDiff,
} from "./diff.ts"
import { emitEvent } from "./events.ts"
import {
  findCycles,
  formatFqn,
  type FQN,
  type NamespaceNode,
} from "./fqn.ts"
import {
  ArtifactStore,
  collectReferences,
  collectRefs,
  collectUpstream,
  effectExprCacheKey,
  InvalidReferenceError,
  isExpr,
  isResolved,
  literalOutput,
  LookupNotFoundError,
  makeArtifactStore,
  matchesManagedResourceAttr,
  materializeStableRefs,
  rebindSameStackRefs,
  resourceOutput,
  unwrapOutputExpr,
  type ArtifactStoreShape,
  type EffectExpr,
  type LookupExpr,
  type OutputExpr,
  type PersistedRefs,
  type RecordedRef,
  type RefExpr,
  type StackRefExpr,
} from "./output.ts"
import {
  currentAdoptPolicy,
  isProtectedState,
  isUnowned,
  omitRenamePolicy,
  OwnedBySomeoneElse,
  ProtectedResource,
  RenameConflictError,
  RenameCycleError,
  RenameTypeMismatchError,
  resolveFormerFqns,
  stripUnowned,
  UnverifiableReplacement,
  type FormerFqn,
  type RemovalPolicy,
} from "./policies.ts"
import {
  currentDefaultProviderMode,
  LookupOfManagedResourceError,
  missingProviderError,
  MissingProviderError,
  ProviderRegistry,
  type AnyProviderService,
} from "./provider.ts"
import {
  collectDownstreamAcrossChain,
  collectResourceAttrsAcrossChain,
  generateInstanceId,
  hasModeSwitched,
  isActionState,
  isResourceState,
  stampedMode,
  StateAccessLayer,
  StateStore,
  type ActionState,
  type CreatedResourceState,
  type CreatingResourceState,
  type DeletingResourceState,
  type ProviderMode,
  type RanActionState,
  type ReplacedResourceState,
  type ReplacingResourceState,
  type ResourceState,
  type StageStateRow,
  type UpdatedResourceState,
  type UpdatingResourceState,
} from "./state.ts"

// ---------------------------------------------------------------------------
// Planner Error Types
// ---------------------------------------------------------------------------

export class DuplicateFqnError extends Data.TaggedError("DuplicateFqnError")<{
  readonly fqn: FQN
  readonly message: string
}> {}

export class DeclarationCycleError extends Data.TaggedError("DeclarationCycleError")<{
  readonly cycle: readonly FQN[]
  readonly message: string
}> {}

export class RefCycleError extends Data.TaggedError("RefCycleError")<{
  readonly cycle: readonly FQN[]
  readonly message: string
}> {}

export class UnsatisfiedResourceCycle extends Data.TaggedError("UnsatisfiedResourceCycle")<{
  readonly cycle: readonly FQN[]
  readonly message: string
}> {}

export class InvalidResourceSelection extends Data.TaggedError("InvalidResourceSelection")<{
  readonly message: string
}> {}

export class UnsafeSelectionBoundary extends Data.TaggedError("UnsafeSelectionBoundary")<{
  readonly fqn: FQN
  readonly message: string
}> {}

export class DeleteResourceHasDownstreamDependencies extends Data.TaggedError(
  "DeleteResourceHasDownstreamDependencies",
)<{
  readonly fqn: FQN
  readonly dependents: readonly FQN[]
  readonly message: string
}> {}

export type PlanError =
  | DuplicateFqnError
  | DeclarationCycleError
  | RefCycleError
  | UnsatisfiedResourceCycle
  | InvalidResourceSelection
  | UnsafeSelectionBoundary
  | DeleteResourceHasDownstreamDependencies
  | ProtectedResource
  | OwnedBySomeoneElse
  | UnverifiableReplacement
  | MissingProviderError
  | RenameConflictError
  | RenameCycleError
  | RenameTypeMismatchError
  | InvalidReferenceError
  | LookupOfManagedResourceError
  | LookupNotFoundError
  | unknown

// ---------------------------------------------------------------------------
// Input Stack Specification
// ---------------------------------------------------------------------------

export interface ResourceDeclaration {
  readonly logicalId: string
  readonly namespace?: NamespaceNode | undefined
  readonly fqn?: FQN | undefined
  readonly type: string
  readonly props: Record<string, unknown>
  readonly bindings?: readonly BindingEntry[] | undefined
  readonly adopt?: boolean | undefined
  readonly removalPolicy?: RemovalPolicy | undefined
  readonly renamedFrom?: readonly FormerFqn[] | undefined
  readonly mode?: ProviderMode | undefined
}

export interface ActionDeclaration {
  readonly logicalId: string
  readonly namespace?: NamespaceNode | undefined
  readonly fqn?: FQN | undefined
  readonly type: string
  readonly input: unknown
  readonly run: (input: unknown) => Effect.Effect<unknown, unknown>
}

export interface StackSpec {
  readonly stack: string
  readonly stage: string
  readonly resources: readonly ResourceDeclaration[]
  readonly actions?: readonly ActionDeclaration[] | undefined
  readonly output?: unknown | undefined
}

export interface PlanOptions {
  /** Force re-reconciliation of all resources & actions even when diff is noop. */
  readonly force?: boolean | undefined
  /** Filtered selection: include only these FQNs (plus transitive dependencies). */
  readonly include?: readonly FQN[] | undefined
  /** Filtered selection: exclude these FQNs (unless pulled in as a transitive dependency). */
  readonly exclude?: readonly FQN[] | undefined
  /** Optional credential pre-flight check invoked for live resources during local dev runs. */
  readonly demandRemoteCredentials?: ((fqns: readonly FQN[]) => Effect.Effect<void, unknown>) | undefined
}

// ---------------------------------------------------------------------------
// Plan Node Types
// ---------------------------------------------------------------------------

export interface DeferredAdoption {
  readonly adopt: boolean
}

export interface RenameMigration {
  readonly fqn: FQN
  readonly state: ResourceState
  readonly formerFqns: readonly FQN[]
}

export interface PlanResourceNodeBase {
  readonly fqn: FQN
  readonly logicalId: string
  readonly namespace?: NamespaceNode | undefined
  readonly resourceType: string
  readonly provider: AnyProviderService
  readonly providerMode?: ProviderMode | undefined
  readonly props: Record<string, unknown>
  readonly bindings: readonly BindingEntry[]
  readonly bindingDiffs: readonly BindingDiff[]
  readonly downstream: readonly FQN[]
  readonly removalPolicy?: RemovalPolicy | undefined
  readonly adoptionBlocked?: "migrated-fqn" | undefined
  readonly refs?: PersistedRefs | undefined
  readonly renamedFrom?: readonly FQN[] | undefined
  readonly deferredAdoption?: DeferredAdoption | undefined
}

export interface CreatePlanNode extends PlanResourceNodeBase {
  readonly action: "create"
  readonly state: CreatingResourceState | undefined
}

export interface UpdatePlanNode extends PlanResourceNodeBase {
  readonly action: "update" | "adopted"
  readonly adopting?: boolean | undefined
  readonly deletes?: readonly DeletedItem[] | undefined
  readonly state:
    | CreatedResourceState
    | UpdatedResourceState
    | UpdatingResourceState
    | ReplacedResourceState
}

export interface ReplacePlanNode extends PlanResourceNodeBase {
  readonly action: "replace"
  readonly deleteFirst: boolean
  readonly restart?: boolean | undefined
  readonly state:
    | CreatingResourceState
    | CreatedResourceState
    | UpdatingResourceState
    | UpdatedResourceState
    | DeletingResourceState
    | ReplacingResourceState
    | ReplacedResourceState
}

export interface NoopPlanNode extends PlanResourceNodeBase {
  readonly action: "noop"
  readonly state: CreatedResourceState | UpdatedResourceState
}

export type PlanResourceNode =
  | CreatePlanNode
  | UpdatePlanNode
  | ReplacePlanNode
  | NoopPlanNode

export interface PlanDeleteNode {
  readonly action: "delete" | "orphaned"
  readonly fqn: FQN
  readonly logicalId: string
  readonly namespace?: NamespaceNode | undefined
  readonly resourceType: string
  readonly provider: AnyProviderService
  readonly state: ResourceState
  readonly downstream: readonly FQN[]
}

export interface PlanActionRunNode {
  readonly action: "run"
  readonly fqn: FQN
  readonly logicalId: string
  readonly namespace?: NamespaceNode | undefined
  readonly actionType: string
  readonly input: unknown
  readonly run: (input: unknown) => Effect.Effect<unknown, unknown>
  readonly forced: boolean
  readonly downstream: readonly FQN[]
  readonly state: ActionState | undefined
}

export interface PlanActionNoopNode {
  readonly action: "noop"
  readonly fqn: FQN
  readonly logicalId: string
  readonly namespace?: NamespaceNode | undefined
  readonly actionType: string
  readonly input: unknown
  readonly downstream: readonly FQN[]
  readonly state: RanActionState
}

export type PlanActionNode = PlanActionRunNode | PlanActionNoopNode

export interface PlanActionDeleteNode {
  readonly action: "delete"
  readonly fqn: FQN
  readonly actionType: string
  readonly state: ActionState
}

export interface Plan {
  readonly stack: string
  readonly stage: string
  readonly selectedFqns?: ReadonlySet<FQN> | undefined
  readonly resources: Readonly<Record<FQN, PlanResourceNode>>
  readonly actions: Readonly<Record<FQN, PlanActionNode>>
  readonly deletions: Readonly<Record<FQN, PlanDeleteNode>>
  readonly actionDeletions: Readonly<Record<FQN, PlanActionDeleteNode>>
  readonly renameMigrations: readonly RenameMigration[]
  readonly output?: unknown | undefined
  readonly cycleMembers: ReadonlySet<FQN>
  readonly cycles: ReadonlyMap<FQN, ReadonlySet<FQN>>
  readonly defaultMode: ProviderMode
  readonly destroy?: boolean | undefined
  /** Per-deploy memo store shared between `makePlan` and `applyPlan` for `EffectExpr` and `LookupExpr`. */
  readonly artifactStore?: ArtifactStoreShape | undefined
}

// ---------------------------------------------------------------------------
// Internal normalized declarations
// ---------------------------------------------------------------------------

interface NormalizedResource {
  readonly fqn: FQN
  readonly logicalId: string
  readonly namespace?: NamespaceNode | undefined
  readonly type: string
  readonly rawProps: Record<string, unknown>
  readonly props: Record<string, unknown>
  readonly rawBindings: readonly BindingEntry[]
  readonly bindings: readonly BindingEntry[]
  readonly adopt?: boolean | undefined
  readonly removalPolicy?: RemovalPolicy | undefined
  readonly formerFqns: readonly FQN[]
  readonly mode?: ProviderMode | undefined
}

interface NormalizedAction {
  readonly fqn: FQN
  readonly logicalId: string
  readonly namespace?: NamespaceNode | undefined
  readonly type: string
  readonly rawInput: unknown
  readonly input: unknown
  readonly run: (input: unknown) => Effect.Effect<unknown, unknown>
}

interface Exposure {
  readonly value: unknown
  readonly extent: "nothing" | "settled" | `stables:${string}`
  readonly replace?: ReplaceDiff | undefined
  readonly oldBindings?: readonly BindingEntry[] | undefined
}

function extentRank(extent: Exposure["extent"]): number {
  if (extent === "settled") return 2
  if (extent.startsWith("stables:")) return 1
  return 0
}

function pickAttributes(
  attr: Record<string, unknown> | undefined,
  keys: readonly string[],
): Record<string, unknown> {
  const out: Record<string, unknown> = {}
  if (attr === undefined) return out
  for (const key of keys) {
    if (key in attr) {
      out[key] = attr[key]
    }
  }
  return out
}

function remapRowFqn(
  row: ResourceState,
  target: { readonly fqn: FQN; readonly logicalId: string; readonly namespace?: NamespaceNode | undefined },
): ResourceState {
  const base = {
    ...row,
    fqn: target.fqn,
    logicalId: target.logicalId,
    ...(target.namespace !== undefined ? { namespace: target.namespace } : { namespace: undefined }),
  }
  if (base.status === "replacing" || base.status === "replaced") {
    return { ...base, old: remapRowFqn(base.old, target) }
  }
  return base
}

function extractPersistedRefs(
  rawProps: Record<string, unknown>,
  rawBindings: readonly BindingEntry[],
): PersistedRefs | undefined {
  const propRefs = collectReferences(rawProps)
  const bindingRefs: Record<string, readonly RecordedRef[]> = {}
  let hasBindingRefs = false
  for (const entry of dedupeBindings(rawBindings)) {
    const refs = collectReferences(entry.data)
    if (refs.length > 0) {
      bindingRefs[entry.sid] = refs
      hasBindingRefs = true
    }
  }
  if (propRefs.length === 0 && !hasBindingRefs) return undefined
  return {
    ...(propRefs.length > 0 ? { props: propRefs } : {}),
    ...(hasBindingRefs ? { bindings: bindingRefs } : {}),
  }
}

// ---------------------------------------------------------------------------
// Input resolution with Exposure lookup
// ---------------------------------------------------------------------------

interface ExposureResolveContext {
  readonly resolveResource: (fqn: FQN, fromRef: boolean) => Effect.Effect<unknown, PlanError>
  readonly resolveUnboundRef: (ref: RefExpr<unknown>) => Effect.Effect<unknown, PlanError>
  readonly resolveStackRef: (ref: StackRefExpr<unknown>) => Effect.Effect<unknown, PlanError>
  readonly resolveEffect: (
    expr: EffectExpr<unknown, unknown>,
    resolvedBase: unknown,
  ) => Effect.Effect<unknown, PlanError>
  readonly resolveLookup: (
    expr: LookupExpr<unknown>,
    resolvedQuery: unknown,
  ) => Effect.Effect<unknown, PlanError>
  readonly rebindDynamic?: (<T>(value: T) => T) | undefined
}

function resolveValueWithExposures(
  value: unknown,
  ctx: ExposureResolveContext,
  ancestors: ReadonlySet<object> = new Set(),
): Effect.Effect<unknown, PlanError> {
  if (value === null || value === undefined || typeof value !== "object") {
    return Effect.succeed(value)
  }
  if (isExpr(value)) {
    return resolveExprWithExposures(value, ctx)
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
    return Effect.succeed(undefined)
  }
  const nextAncestors = new Set(ancestors)
  nextAncestors.add(value)

  if (Array.isArray(value)) {
    return Effect.forEach(value, (item) =>
      resolveValueWithExposures(item, ctx, nextAncestors),
    )
  }

  return Effect.gen(function* () {
    const out: Record<string, unknown> = {}
    for (const [k, item] of Object.entries(value)) {
      const resolvedItem = yield* resolveValueWithExposures(item, ctx, nextAncestors)
      Object.defineProperty(out, k, {
        value: resolvedItem,
        enumerable: true,
        writable: true,
        configurable: true,
      })
    }
    return out
  })
}

function resolveExprWithExposures(
  rawExpr: OutputExpr<unknown>,
  ctx: ExposureResolveContext,
): Effect.Effect<unknown, PlanError> {
  const expr = unwrapOutputExpr(rawExpr)
  switch (expr.kind) {
    case "literal":
      return resolveValueWithExposures(expr.value, ctx)
    case "resource":
      return ctx.resolveResource(expr.fqn, false)
    case "ref":
      if (expr.bound === true) {
        return ctx.resolveResource(expr.fqn, true)
      }
      return ctx.resolveUnboundRef(expr)
    case "stackRef":
      return ctx.resolveStackRef(expr)
    case "prop":
      return resolveExprWithExposures(expr.base, ctx).pipe(
        Effect.map((base) => {
          if (isExpr(base)) {
            const rawBase = unwrapOutputExpr(base)
            if (
              rawBase.kind === "resource" &&
              rawBase.stables !== undefined &&
              expr.key in rawBase.stables
            ) {
              return rawBase.stables[expr.key]
            }
            return { ...expr, base: rawBase }
          }
          if (base !== null && typeof base === "object") {
            return (base as Record<string, unknown>)[expr.key]
          }
          return undefined
        }),
      )
    case "apply":
      return resolveExprWithExposures(expr.base, ctx).pipe(
        Effect.map((base) =>
          isExpr(base) ? { ...expr, base: unwrapOutputExpr(base) } : expr.fn(base),
        ),
      )
    case "flatMap":
      return resolveExprWithExposures(expr.base, ctx).pipe(
        Effect.flatMap((base) => {
          if (isExpr(base)) {
            return Effect.succeed({ ...expr, base: unwrapOutputExpr(base) })
          }
          const produced = expr.fn(base)
          const rebound = ctx.rebindDynamic !== undefined ? ctx.rebindDynamic(produced) : produced
          return resolveValueWithExposures(rebound, ctx)
        }),
      )
    case "effect":
      if (expr.base === undefined) {
        return ctx.resolveEffect(expr, undefined)
      }
      return resolveExprWithExposures(expr.base, ctx).pipe(
        Effect.flatMap((base) => {
          if (isExpr(base)) {
            return Effect.succeed({ ...expr, base: unwrapOutputExpr(base) })
          }
          return ctx.resolveEffect(expr, base)
        }),
      )
    case "lookup":
      return resolveValueWithExposures(expr.query, ctx).pipe(
        Effect.flatMap((resolvedQuery) => {
          if (!isResolved(resolvedQuery)) {
            return Effect.succeed({ ...expr, query: resolvedQuery })
          }
          return ctx.resolveLookup(expr, resolvedQuery)
        }),
      )
    case "all":
      return Effect.forEach(expr.items, (item) =>
        resolveExprWithExposures(item, ctx),
      ).pipe(
        Effect.map((resolvedItems) => {
          if (resolvedItems.some((item) => isExpr(item))) {
            return {
              ...expr,
              items: resolvedItems.map((item) =>
                isExpr(item) ? unwrapOutputExpr(item) : literalOutput(item),
              ),
            }
          }
          return resolvedItems
        }),
      )
  }
}

// ---------------------------------------------------------------------------
// Main Planner Entry Point
// ---------------------------------------------------------------------------

/**
 * Compute an execution plan without mutating external infrastructure or persisted state.
 */
export function makePlan(
  spec: StackSpec,
  options: PlanOptions = {},
): Effect.Effect<Plan, PlanError, StateStore | ProviderRegistry> {
  return Effect.gen(function* () {
    const stateStore = yield* StateStore
    const registry = yield* ProviderRegistry
    const globalAdopt = yield* currentAdoptPolicy
    const runDefaultMode = yield* currentDefaultProviderMode
    const artifactStoreOpt = yield* Effect.serviceOption(ArtifactStore)
    const artifactStore: ArtifactStoreShape =
      artifactStoreOpt._tag === "Some"
        ? artifactStoreOpt.value
        : (yield* makeArtifactStore).store
    const force = options.force === true

    // -----------------------------------------------------------------------
    // 0. Normalize declarations & reject duplicate FQNs
    // -----------------------------------------------------------------------
    const allResourceDecls = new Map<FQN, NormalizedResource>()
    const allActionDecls = new Map<FQN, NormalizedAction>()
    const allDeclaredFqns = new Set<FQN>()

    for (const decl of spec.resources) {
      const fqn = decl.fqn ?? formatFqn(decl.namespace, decl.logicalId)
      if (allDeclaredFqns.has(fqn)) {
        return yield* Effect.fail(
          new DuplicateFqnError({
            fqn,
            message: `Duplicate resource or action FQN '${fqn}' in stack '${spec.stack}'.`,
          }),
        )
      }
      allDeclaredFqns.add(fqn)

      const propsFromPolicy = decl.props.renamedFrom
      const combinedFormer: FormerFqn[] = [
        ...(decl.renamedFrom ?? []),
        ...(Array.isArray(propsFromPolicy) ? (propsFromPolicy as FormerFqn[]) : []),
      ]
      const cleanedProps = omitRenamePolicy(decl.props) as Record<string, unknown>
      const rawBindings = dedupeBindings(decl.bindings)

      allResourceDecls.set(fqn, {
        fqn,
        logicalId: decl.logicalId,
        namespace: decl.namespace,
        type: decl.type,
        rawProps: cleanedProps,
        props: cleanedProps,
        rawBindings,
        bindings: rawBindings,
        adopt: decl.adopt,
        removalPolicy: decl.removalPolicy,
        formerFqns: resolveFormerFqns(combinedFormer, decl.namespace, fqn),
        mode: decl.mode,
      })
    }

    for (const act of spec.actions ?? []) {
      const fqn = act.fqn ?? formatFqn(act.namespace, act.logicalId)
      if (allDeclaredFqns.has(fqn)) {
        return yield* Effect.fail(
          new DuplicateFqnError({
            fqn,
            message: `Duplicate resource or action FQN '${fqn}' in stack '${spec.stack}'.`,
          }),
        )
      }
      allDeclaredFqns.add(fqn)

      allActionDecls.set(fqn, {
        fqn,
        logicalId: act.logicalId,
        namespace: act.namespace,
        type: act.type,
        rawInput: act.input,
        input: act.input,
        run: act.run,
      })
    }

    // -----------------------------------------------------------------------
    // 1. Same-stack Ref binding (self-refs stay unbound)
    // -----------------------------------------------------------------------
    const refPropEdges = new Map<FQN, Set<FQN>>()
    const bindForOwner = <T>(owner: FQN, value: T, recordPropEdges: boolean): T => {
      const shouldBind = (ref: RefExpr<unknown>): boolean =>
        (ref.stack ?? spec.stack) === spec.stack &&
        (ref.stage ?? spec.stage) === spec.stage &&
        ref.fqn !== owner &&
        allDeclaredFqns.has(ref.fqn)

      if (recordPropEdges) {
        for (const ref of collectRefs(value)) {
          if (shouldBind(ref)) {
            let set = refPropEdges.get(owner)
            if (set === undefined) {
              set = new Set<FQN>()
              refPropEdges.set(owner, set)
            }
            set.add(ref.fqn)
          }
        }
      }
      return rebindSameStackRefs(value, shouldBind)
    }

    for (const [fqn, res] of allResourceDecls) {
      allResourceDecls.set(fqn, {
        ...res,
        props: bindForOwner(fqn, res.rawProps, true),
        bindings: res.rawBindings.map((b) => ({
          ...b,
          data: bindForOwner(fqn, b.data, false),
        })),
      })
    }
    for (const [fqn, act] of allActionDecls) {
      allActionDecls.set(fqn, {
        ...act,
        input: bindForOwner(fqn, act.rawInput, false),
      })
    }

    // -----------------------------------------------------------------------
    // 2. Filtered selection (include / exclude + transitive closure)
    // -----------------------------------------------------------------------
    const isFiltered = options.include !== undefined || options.exclude !== undefined
    let selectedFqns: ReadonlySet<FQN> | undefined = undefined

    if (isFiltered) {
      const excluded = new Set(options.exclude ?? [])
      const seeds =
        options.include !== undefined
          ? options.include.filter((f) => allDeclaredFqns.has(f) && !excluded.has(f))
          : [...allDeclaredFqns].filter((f) => !excluded.has(f))

      const closed = new Set<FQN>()
      const queue = [...seeds]
      while (queue.length > 0) {
        const cur = queue.pop()
        if (cur === undefined || closed.has(cur)) continue
        closed.add(cur)
        const res = allResourceDecls.get(cur)
        if (res !== undefined) {
          for (const up of collectUpstream(res.props)) {
            if (allDeclaredFqns.has(up) && !closed.has(up)) queue.push(up)
          }
          for (const b of res.bindings) {
            for (const up of collectUpstream(b.data)) {
              if (allDeclaredFqns.has(up) && !closed.has(up)) queue.push(up)
            }
          }
        }
        const act = allActionDecls.get(cur)
        if (act !== undefined) {
          for (const up of collectUpstream(act.input)) {
            if (allDeclaredFqns.has(up) && !closed.has(up)) queue.push(up)
          }
        }
      }
      selectedFqns = closed
    }

    const resourceDecls = new Map<FQN, NormalizedResource>()
    for (const [fqn, res] of allResourceDecls) {
      if (selectedFqns === undefined || selectedFqns.has(fqn)) {
        resourceDecls.set(fqn, res)
      }
    }
    const actionDecls = new Map<FQN, NormalizedAction>()
    for (const [fqn, act] of allActionDecls) {
      if (selectedFqns === undefined || selectedFqns.has(fqn)) {
        actionDecls.set(fqn, act)
      }
    }

    // -----------------------------------------------------------------------
    // 3. State Snapshot & Pre-Flight Gates
    // -----------------------------------------------------------------------
    yield* emitEvent({ kind: "plan.phase", phase: "loading-state" })
    const scope = { stack: spec.stack, stage: spec.stage }
    const persistedFqns = yield* stateStore.list(scope)
    const persistedEntries = yield* Effect.forEach(
      persistedFqns,
      (fqn) => stateStore.get({ ...scope, fqn }).pipe(Effect.map((row) => [fqn, row] as const)),
      { concurrency: "unbounded" },
    )
    const persistedRows = new Map<FQN, StageStateRow>()
    for (const [fqn, row] of persistedEntries) {
      if (row !== undefined) {
        persistedRows.set(fqn, row)
      }
    }

    // Pre-plan filtered boundary checks
    if (selectedFqns !== undefined) {
      for (const fqn of actionDecls.keys()) {
        const existing = persistedRows.get(fqn)
        if (existing !== undefined && isResourceState(existing)) {
          return yield* Effect.fail(
            new UnsafeSelectionBoundary({
              fqn,
              message: `Action '${fqn}' cannot overwrite persisted resource row during filtered deploy.`,
            }),
          )
        }
      }
      for (const res of allResourceDecls.values()) {
        if (res.formerFqns.length === 0) continue
        const touchesPersisted = res.formerFqns.some((f) => persistedRows.has(f))
        const crossesBoundary =
          selectedFqns.has(res.fqn) !== res.formerFqns.some((f) => selectedFqns.has(f))
        if (touchesPersisted || crossesBoundary) {
          return yield* Effect.fail(
            new UnsafeSelectionBoundary({
              fqn: res.fqn,
              message: `Resource rename on '${res.fqn}' requires a full deploy (filtered selection not allowed).`,
            }),
          )
        }
      }
    }

    // Resolve concrete provider registrations + effective modes for declared resources
    const resolvedProviders = new Map<FQN, AnyProviderService>()
    const resolvedModes = new Map<FQN, ProviderMode | undefined>()
    const liveRemoteFqns: FQN[] = []

    for (const [fqn, res] of resourceDecls) {
      const regOpt = registry.findRegistration(res.type)
      if (Option.isNone(regOpt)) {
        return yield* Effect.fail(missingProviderError(res.type, fqn))
      }
      const baseProvider = regOpt.value
      const effectiveMode: ProviderMode | undefined =
        baseProvider.modes !== undefined ? (res.mode ?? runDefaultMode) : undefined
      const concreteOpt = yield* registry.find(res.type, effectiveMode)
      if (Option.isNone(concreteOpt)) {
        return yield* Effect.fail(missingProviderError(res.type, fqn))
      }
      resolvedProviders.set(fqn, concreteOpt.value)
      resolvedModes.set(fqn, effectiveMode)
      if (runDefaultMode === "local" && effectiveMode === "live") {
        liveRemoteFqns.push(fqn)
      }
    }

    // Credential-free dev pre-flight: demand credentials for explicit live resources BEFORE adoption probes
    if (liveRemoteFqns.length > 0 && options.demandRemoteCredentials !== undefined) {
      yield* options.demandRemoteCredentials(liveRemoteFqns)
    }

    yield* emitEvent({ kind: "plan.phase", phase: "computing-plan" })

    // -----------------------------------------------------------------------
    // 4. FQN Rename Resolution (`renamedFrom` / shifts / cycles / leftovers)
    // -----------------------------------------------------------------------
    const formerClaimants = new Map<FQN, FQN[]>()
    for (const res of resourceDecls.values()) {
      for (const former of res.formerFqns) {
        const list = formerClaimants.get(former) ?? []
        list.push(res.fqn)
        formerClaimants.set(former, list)
      }
    }
    for (const [formerFqn, claimants] of formerClaimants) {
      if (claimants.length > 1) {
        return yield* Effect.fail(
          new RenameConflictError({
            formerFqn,
            claimants,
            message: `Multiple resources (${claimants.join(", ")}) claim former FQN '${formerFqn}'.`,
          }),
        )
      }
    }

    const renamers = [...resourceDecls.values()].filter((r) => r.formerFqns.length > 0)
    const remainingRenamers = new Map<FQN, NormalizedResource>(renamers.map((r) => [r.fqn, r]))
    const migratedRowFqns = new Set<FQN>()
    const migratedStateByFqn = new Map<FQN, { readonly state: ResourceState; readonly moved: boolean; readonly formerFqns: readonly FQN[] }>()
    const renameMigrations: RenameMigration[] = []

    while (remainingRenamers.size > 0) {
      // A renamer R is ready when no OTHER unresolved renamer claims R's own FQN.
      const ready: NormalizedResource[] = []
      for (const candidate of remainingRenamers.values()) {
        const claimedByUnresolved = [...remainingRenamers.values()].some(
          (other) => other.fqn !== candidate.fqn && other.formerFqns.includes(candidate.fqn),
        )
        if (!claimedByUnresolved) {
          ready.push(candidate)
        }
      }
      if (ready.length === 0) {
        const cycleFqns = [...remainingRenamers.keys()].sort()
        return yield* Effect.fail(
          new RenameCycleError({
            fqns: cycleFqns,
            message: `Rename cycle detected among resources: ${cycleFqns.join(" <-> ")}. Swaps require an intermediate deploy.`,
          }),
        )
      }

      for (const res of ready.sort((a, b) => (a.fqn < b.fqn ? -1 : 1))) {
        remainingRenamers.delete(res.fqn)
        const provider = resolvedProviders.get(res.fqn)
        const allowedTypes = new Set<string>([
          res.type,
          ...(provider?.aliases ?? []),
        ])
        const rowTaken = migratedRowFqns.has(res.fqn)
        const rawOwnRow = persistedRows.get(res.fqn)
        const ownRow =
          !rowTaken && rawOwnRow !== undefined && isResourceState(rawOwnRow) && allowedTypes.has(rawOwnRow.resourceType)
            ? rawOwnRow
            : undefined

        if (!rowTaken && rawOwnRow !== undefined && isResourceState(rawOwnRow) && ownRow === undefined) {
          return yield* Effect.fail(
            new RenameTypeMismatchError({
              fqn: res.fqn,
              expectedTypes: [...allowedTypes],
              actualType: rawOwnRow.resourceType,
              message: `Cannot migrate resource '${res.fqn}' of type '${res.type}' over existing '${rawOwnRow.resourceType}' row.`,
            }),
          )
        }

        let source: ResourceState | undefined = ownRow
        let moved = false
        const claimedFormers: FQN[] = []

        for (const former of res.formerFqns) {
          const formerRow = persistedRows.get(former)
          if (formerRow === undefined || !isResourceState(formerRow)) continue
          if (!allowedTypes.has(formerRow.resourceType)) {
            if (source === undefined) {
              return yield* Effect.fail(
                new RenameTypeMismatchError({
                  fqn: res.fqn,
                  expectedTypes: [...allowedTypes],
                  actualType: formerRow.resourceType,
                  message: `Cannot migrate resource '${res.fqn}' (${res.type}) from former FQN '${former}' of incompatible type '${formerRow.resourceType}'.`,
                }),
              )
            }
            continue
          }

          if (source === undefined) {
            source = remapRowFqn(formerRow, {
              fqn: res.fqn,
              logicalId: res.logicalId,
              namespace: res.namespace,
            })
            moved = true
            claimedFormers.push(former)
          } else if (source.instanceId === formerRow.instanceId) {
            // Leftover row from an interrupted prior migration -> state-only cleanup
            claimedFormers.push(former)
          }
          // Different instanceId when source already resolved -> leave for orphan pass
        }

        if (source !== undefined && claimedFormers.length > 0) {
          migratedStateByFqn.set(res.fqn, {
            state: source,
            moved,
            formerFqns: claimedFormers,
          })
          renameMigrations.push({
            fqn: res.fqn,
            state: source,
            formerFqns: claimedFormers,
          })
          for (const former of claimedFormers) {
            migratedRowFqns.add(former)
          }
        }
      }
    }

    const getPersistedResourceRow = (fqn: FQN): ResourceState | undefined => {
      const migrated = migratedStateByFqn.get(fqn)
      if (migrated !== undefined) return migrated.state
      if (migratedRowFqns.has(fqn)) return undefined // Old FQN reused by a new resource starts fresh
      const row = persistedRows.get(fqn)
      return isResourceState(row) ? row : undefined
    }

    // -----------------------------------------------------------------------
    // 5. Static Dependency Graph, Fail-Fast Prop-Cycle Rejection & Downstream
    // -----------------------------------------------------------------------
    const newNodeFqns = new Set<FQN>([...resourceDecls.keys(), ...actionDecls.keys()])
    const propEdges = new Map<FQN, Set<FQN>>()
    const bindingEdges = new Map<FQN, Set<FQN>>()
    const rawUpstream = new Map<FQN, Set<FQN>>()
    const allUpstream = new Map<FQN, Set<FQN>>()
    const inputOnlyEdges = new Map<FQN, Set<FQN>>()

    for (const [fqn, res] of resourceDecls) {
      const pUp = new Set<FQN>(collectUpstream(res.props))
      propEdges.set(fqn, new Set([...pUp].filter((u) => resourceDecls.has(u))))

      const bUp = new Set<FQN>()
      for (const b of res.bindings) {
        for (const u of collectUpstream(b.data)) bUp.add(u)
      }
      bindingEdges.set(fqn, bUp)

      const raw = new Set<FQN>([...pUp, ...bUp])
      rawUpstream.set(fqn, raw)
      allUpstream.set(fqn, new Set([...raw].filter((u) => newNodeFqns.has(u))))
      inputOnlyEdges.set(fqn, new Set([...pUp].filter((u) => newNodeFqns.has(u))))
    }

    for (const [fqn, act] of actionDecls) {
      const iUp = new Set<FQN>(collectUpstream(act.input))
      rawUpstream.set(fqn, iUp)
      allUpstream.set(fqn, new Set([...iUp].filter((u) => newNodeFqns.has(u))))
      inputOnlyEdges.set(fqn, new Set([...iUp].filter((u) => newNodeFqns.has(u))))
    }

    // Fail-fast on resource-only prop cycles
    const propCycles = findCycles(propEdges)
    if (propCycles.size > 0) {
      const firstCycleSet = propCycles.values().next().value
      const members = firstCycleSet !== undefined ? [...firstCycleSet].sort() : []
      let hasRefEdgeInScc = false
      for (const m of members) {
        const refs = refPropEdges.get(m)
        if (refs !== undefined) {
          for (const target of refs) {
            if (firstCycleSet?.has(target)) {
              hasRefEdgeInScc = true
              break
            }
          }
        }
      }
      if (hasRefEdgeInScc) {
        return yield* Effect.fail(
          new RefCycleError({
            cycle: members,
            message: `Reference prop cycle detected: ${members.join(" -> ")}.`,
          }),
        )
      }
      return yield* Effect.fail(
        new DeclarationCycleError({
          cycle: members,
          message: `Direct prop dependency cycle detected: ${members.join(" -> ")}.`,
        }),
      )
    }

    const combinedCycles = findCycles(allUpstream)
    const inputCycleMembers = new Set(findCycles(inputOnlyEdges).keys())

    // Build downstream adjacency (prop edges always; binding-only edges except same-SCC)
    const downstreamSets = new Map<FQN, Set<FQN>>()
    const ensureDownstream = (fqn: FQN): Set<FQN> => {
      let set = downstreamSets.get(fqn)
      if (set === undefined) {
        set = new Set<FQN>()
        downstreamSets.set(fqn, set)
      }
      return set
    }

    for (const [fqn, res] of resourceDecls) {
      const pUp = collectUpstream(res.props)
      for (const up of pUp) {
        if (newNodeFqns.has(up)) {
          ensureDownstream(up).add(fqn)
        }
      }
      const bUp = bindingEdges.get(fqn) ?? new Set<FQN>()
      for (const up of bUp) {
        if (!newNodeFqns.has(up) || pUp.has(up)) continue
        const scc = combinedCycles.get(fqn)
        if (scc !== undefined && scc.has(up)) {
          // Omit mutual same-SCC binding-only edges from downstream to prevent delete deadlocks
          continue
        }
        ensureDownstream(up).add(fqn)
      }
    }
    for (const [fqn, act] of actionDecls) {
      for (const up of collectUpstream(act.input)) {
        if (newNodeFqns.has(up)) {
          ensureDownstream(up).add(fqn)
        }
      }
    }

    // Filtered mode preserves historical unselected downstream edges across `.old` chain
    if (selectedFqns !== undefined) {
      for (const fqn of newNodeFqns) {
        const persisted = persistedRows.get(fqn)
        if (persisted !== undefined && isResourceState(persisted)) {
          for (const dep of collectDownstreamAcrossChain(persisted)) {
            if (!selectedFqns.has(dep) && persistedRows.has(dep)) {
              ensureDownstream(fqn).add(dep)
            }
          }
        }
      }
    }

    const getDownstream = (fqn: FQN): readonly FQN[] =>
      [...(downstreamSets.get(fqn) ?? [])].sort()

    // -----------------------------------------------------------------------
    // 6. Transitive Exposure, `stables` Propagation & Cycle Settlement
    // -----------------------------------------------------------------------
    const resolveUnboundRef = (ref: RefExpr<unknown>): Effect.Effect<unknown, PlanError> =>
      Effect.gen(function* () {
        const targetStack = ref.stack ?? spec.stack
        const targetStage = ref.stage ?? spec.stage
        const row = yield* stateStore.get({
          stack: targetStack,
          stage: targetStage,
          fqn: ref.fqn,
        })
        if (row === undefined) {
          return yield* Effect.fail(
            new InvalidReferenceError({
              fqn: ref.fqn,
              stack: targetStack,
              stage: targetStage,
              message: `Reference to '${ref.fqn}' in ${targetStack}/${targetStage} was not found in state.`,
            }),
          )
        }
        if (isActionState(row)) {
          return row.status === "ran" ? row.output : undefined
        }
        return row.attr
      })

    const resolveStackRef = (ref: StackRefExpr<unknown>): Effect.Effect<unknown, PlanError> =>
      Effect.gen(function* () {
        const targetStage = ref.stage ?? spec.stage
        const output = yield* stateStore.getOutput({
          stack: ref.stack,
          stage: targetStage,
        })
        if (output === undefined) {
          return yield* Effect.fail(
            new InvalidReferenceError({
              fqn: `stack:${ref.stack}`,
              stack: ref.stack,
              stage: targetStage,
              message: `Stack output for '${ref.stack}/${targetStage}' was not found in state.`,
            }),
          )
        }
        return output
      })

    const resolveEffectExpr = (
      expr: EffectExpr<unknown, unknown>,
      resolvedBase: unknown,
    ): Effect.Effect<unknown, PlanError> =>
      artifactStore.getOrCompute(effectExprCacheKey(expr, resolvedBase), () =>
        expr.effect(resolvedBase),
      )

    const resolveLookupExpr = (
      expr: LookupExpr<unknown>,
      resolvedQuery: unknown,
    ): Effect.Effect<unknown, PlanError> =>
      Effect.gen(function* () {
        const regOpt = registry.findRegistration(expr.resourceType)
        if (Option.isNone(regOpt)) {
          return yield* Effect.fail(
            missingProviderError(expr.resourceType, `lookup:${expr.resourceType}`),
          )
        }
        const effectiveMode: ProviderMode | undefined =
          regOpt.value.modes !== undefined ? (expr.mode ?? runDefaultMode) : undefined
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
        const found = yield* artifactStore.getOrCompute(cacheKey, () => lookupFn(resolvedQuery))
        if (found === undefined) {
          return yield* Effect.fail(
            new LookupNotFoundError({
              resourceType: expr.resourceType,
              query: resolvedQuery,
              message: `Lookup for '${expr.resourceType}' returned no matching external resource.`,
            }),
          )
        }

        // Reject lookup of a physical resource already managed by this stack/stage
        // (including in-flight `updating.old` and `replacing`/`replaced` `.old` chains).
        const matchingTypes = new Set<string>([
          expr.resourceType,
          provider.type,
          ...(regOpt.value.aliases ?? []),
        ])
        for (const row of persistedRows.values()) {
          if (!isResourceState(row)) continue
          for (const candidate of collectResourceAttrsAcrossChain(row)) {
            if (!matchingTypes.has(candidate.resourceType)) continue
            if (matchesManagedResourceAttr(candidate.attr, found, expr.identityKeys)) {
              return yield* Effect.fail(
                new LookupOfManagedResourceError({
                  fqn: row.fqn,
                  resourceType: candidate.resourceType,
                  message: `Read-only lookup for '${expr.resourceType}' matched resource '${row.fqn}' already managed by stack '${spec.stack}/${spec.stage}'. Use refOutput('${row.fqn}') instead.`,
                }),
              )
            }
          }
        }
        return found
      })

    const exposureCache = new Map<FQN, Exposure>()
    const firstPassReplaces = new Map<FQN, ReplaceDiff>()
    const settledActionReruns = new Set<FQN>()
    const planWaitingOn = new Map<FQN, Map<FQN, number>>()

    const addPlanWaitEdge = (from: FQN, to: FQN): void => {
      let edges = planWaitingOn.get(from)
      if (edges === undefined) {
        edges = new Map<FQN, number>()
        planWaitingOn.set(from, edges)
      }
      edges.set(to, (edges.get(to) ?? 0) + 1)
    }

    const removePlanWaitEdge = (from: FQN, to: FQN): void => {
      const edges = planWaitingOn.get(from)
      if (edges === undefined) return
      const next = (edges.get(to) ?? 0) - 1
      if (next <= 0) {
        edges.delete(to)
        if (edges.size === 0) {
          planWaitingOn.delete(from)
        }
      } else {
        edges.set(to, next)
      }
    }

    const findPlanWaitCycle = (from: FQN, to: FQN): readonly FQN[] | undefined => {
      if (from === to) return [from]
      const visited = new Set<FQN>([to])
      const dfs = (cur: FQN, path: readonly FQN[]): readonly FQN[] | undefined => {
        const edges = planWaitingOn.get(cur)
        if (edges === undefined) return undefined
        for (const [next, count] of edges) {
          if (count <= 0) continue
          if (next === from) {
            return path
          }
          if (!visited.has(next)) {
            visited.add(next)
            const found = dfs(next, [...path, next])
            if (found !== undefined) return found
          }
        }
        return undefined
      }
      return dfs(to, [from, to])
    }

    const makeDynamicCycleError = (cycle: readonly FQN[], fromRef: boolean): PlanError =>
      fromRef
        ? new RefCycleError({
            cycle,
            message: `Dynamic reference cycle detected: ${cycle.join(" -> ")}.`,
          })
        : new DeclarationCycleError({
            cycle,
            message: `Dynamic dependency cycle detected: ${cycle.join(" -> ")}.`,
          })

    const computeExposureForNode = (
      fqn: FQN,
      peerExposures: ReadonlyMap<FQN, Exposure> | undefined,
      blind: boolean,
      resolving: readonly FQN[],
    ): Effect.Effect<Exposure, PlanError> =>
      Effect.gen(function* () {
        const nextResolving = resolving.includes(fqn) ? resolving : [...resolving, fqn]
        const res = resourceDecls.get(fqn)
        if (res === undefined) {
          // Action exposure
          const act = actionDecls.get(fqn)
          if (act === undefined) {
            return { value: resourceOutput(fqn), extent: "nothing" as const }
          }
          const persisted = persistedRows.get(fqn)
          if (
            persisted === undefined ||
            !isActionState(persisted) ||
            persisted.status !== "ran" ||
            force ||
            inputCycleMembers.has(fqn)
          ) {
            return { value: resourceOutput(fqn), extent: "nothing" as const }
          }
          const resolvedInput = yield* resolveInputForFqn(
            fqn,
            act.input,
            peerExposures,
            blind,
            nextResolving,
            fqn,
          )
          if (!isResolved(resolvedInput) || hashInput(resolvedInput) !== persisted.inputHash) {
            return { value: resourceOutput(fqn), extent: "nothing" as const }
          }
          return { value: persisted.output, extent: "settled" as const }
        }

        const oldState = getPersistedResourceRow(fqn)
        const provider = resolvedProviders.get(fqn)
        const mode = resolvedModes.get(fqn)
        const nothing: Exposure = { value: resourceOutput(fqn), extent: "nothing" }

        if (
          oldState === undefined ||
          oldState.status === "creating" ||
          hasModeSwitched(mode, oldState) ||
          provider === undefined
        ) {
          return nothing
        }

        const oldProps = oldState.status === "updating" ? oldState.old.props : oldState.props
        const oldBindings = dedupeBindings(
          oldState.status === "updating" ? oldState.old.bindings : oldState.bindings,
        )
        const resolvedProps = yield* resolveInputForFqn(
          fqn,
          res.props,
          peerExposures,
          blind,
          nextResolving,
          fqn,
        )
        const resolvedBindings = blind
          ? res.bindings
          : yield* Effect.forEach(res.bindings, (b) =>
              resolveInputForFqn(fqn, b.data, peerExposures, false, nextResolving, fqn).pipe(
                Effect.map((data): BindingEntry => ({ ...b, data })),
              ),
            )

        const diffProps = materializeStableRefs(resolvedProps)
        const diffBindingsInput = materializeStableRefs(resolvedBindings)

        let diff: Diff | undefined = undefined
        if (provider.diff !== undefined && oldState.attr !== undefined) {
          diff = yield* provider.diff({
            id: res.logicalId,
            fqn,
            instanceId: oldState.instanceId,
            stack: spec.stack,
            stage: spec.stage,
            olds: oldProps,
            news: diffProps,
            output: oldState.attr,
            oldBindings,
            newBindings: dedupeBindings(diffBindingsInput),
            force,
          })
        }

        const stables =
          diff !== undefined && diff.action !== "replace" && diff.stables !== undefined
            ? diff.stables
            : (provider.stables ?? [])

        const surviving: Exposure =
          stables.length > 0 && oldState.attr !== undefined
            ? {
                value: resourceOutput(fqn, pickAttributes(oldState.attr, stables)),
                extent: `stables:${[...stables].sort().join(",")}`,
                oldBindings,
              }
            : nothing

        if (diff?.action === "replace") {
          return { ...nothing, replace: diff }
        }
        if (diff?.action === "update") {
          return surviving
        }
        if (diff === undefined) {
          const propsChanged = havePropsChanged(oldProps, diffProps)
          const bindingsChanged =
            !blind &&
            diffBindings(oldBindings, diffBindingsInput).some((d) => d.action !== "noop")
          if (propsChanged || bindingsChanged) {
            return surviving
          }
        }
        if (force || migratedStateByFqn.get(fqn)?.moved === true) {
          return surviving
        }
        if (
          oldState.status === "created" ||
          oldState.status === "updated" ||
          oldState.status === "replaced"
        ) {
          return { value: oldState.attr, extent: "settled", oldBindings }
        }
        return nothing
      })

    const resolveInputForFqn = (
      ownerFqn: FQN | undefined,
      value: unknown,
      peerExposures: ReadonlyMap<FQN, Exposure> | undefined,
      blind: boolean,
      resolving: readonly FQN[],
      recordWaitFrom?: FQN | undefined,
    ): Effect.Effect<unknown, PlanError> =>
      resolveValueWithExposures(value, {
        resolveResource: (targetFqn, fromRef) => {
          if (fromRef && ownerFqn !== undefined) {
            let set = refPropEdges.get(ownerFqn)
            if (set === undefined) {
              set = new Set<FQN>()
              refPropEdges.set(ownerFqn, set)
            }
            set.add(targetFqn)
          }
          if (selectedFqns !== undefined && !selectedFqns.has(targetFqn)) {
            return Effect.fail(
              new UnsafeSelectionBoundary({
                fqn: targetFqn,
                message: `Selected resource references unselected dependency '${targetFqn}'.`,
              }),
            )
          }
          if (ownerFqn !== undefined && targetFqn === ownerFqn) {
            return Effect.fail(makeDynamicCycleError([ownerFqn], fromRef))
          }
          if (peerExposures !== undefined && peerExposures.has(targetFqn)) {
            return Effect.succeed(peerExposures.get(targetFqn)?.value ?? resourceOutput(targetFqn))
          }
          if (blind && combinedCycles.has(targetFqn)) {
            return Effect.succeed(resourceOutput(targetFqn))
          }
          const stackIdx = resolving.indexOf(targetFqn)
          if (stackIdx !== -1) {
            return Effect.fail(makeDynamicCycleError(resolving.slice(stackIdx), fromRef))
          }
          if (recordWaitFrom !== undefined) {
            return Effect.uninterruptibleMask((restore) =>
              Effect.suspend(() => {
                const waitCycle = findPlanWaitCycle(recordWaitFrom, targetFqn)
                if (waitCycle !== undefined) {
                  return Effect.fail(makeDynamicCycleError(waitCycle, fromRef))
                }
                addPlanWaitEdge(recordWaitFrom, targetFqn)
                return restore(
                  getExposure(targetFqn, resolving).pipe(Effect.map((exp) => exp.value)),
                ).pipe(
                  Effect.ensuring(
                    Effect.sync(() => {
                      removePlanWaitEdge(recordWaitFrom, targetFqn)
                    }),
                  ),
                )
              }),
            )
          }
          return getExposure(targetFqn, resolving).pipe(Effect.map((exp) => exp.value))
        },
        resolveUnboundRef,
        resolveStackRef,
        resolveEffect: resolveEffectExpr,
        resolveLookup: resolveLookupExpr,
        rebindDynamic: <T>(v: T): T =>
          rebindSameStackRefs(
            v,
            (ref) =>
              (ref.stack ?? spec.stack) === spec.stack &&
              (ref.stage ?? spec.stage) === spec.stage &&
              allDeclaredFqns.has(ref.fqn),
          ),
      })

    const sccInFlight = new Map<ReadonlySet<FQN>, Deferred.Deferred<void, PlanError>>()
    const exposureInFlight = new Map<FQN, Deferred.Deferred<Exposure, PlanError>>()

    const settleScc = (
      scc: ReadonlySet<FQN>,
      resolving: readonly FQN[],
    ): Effect.Effect<void, PlanError> =>
      Effect.uninterruptibleMask((restore) =>
        Effect.suspend(() => {
          const existing = sccInFlight.get(scc)
          if (existing !== undefined) {
            return restore(Deferred.await(existing))
          }
          const gate = Deferred.makeUnsafe<void, PlanError>()
          sccInFlight.set(scc, gate)

          const run = Effect.gen(function* () {
            const members = [...scc].sort()
            const peerMap = new Map<FQN, Exposure>()

            // Pass 1 (blind within SCC)
            const pass1 = yield* Effect.forEach(
              members,
              (m) =>
                computeExposureForNode(m, undefined, true, [m]).pipe(
                  Effect.map((exp) => [m, exp] as const),
                ),
              { concurrency: "unbounded" },
            )
            for (const [m, exp] of pass1) {
              peerMap.set(m, exp)
              if (exp.replace !== undefined) {
                firstPassReplaces.set(m, exp.replace)
              }
            }

            // Pass 2: iterative fixpoint over bindings & extent shrinkage (up to 2 * members.length)
            const maxRounds = Math.max(1, 2 * members.length)
            for (let round = 0; round < maxRounds; round += 1) {
              let changed = false
              for (const m of members) {
                const prev = peerMap.get(m)
                const memberResolving = resolving.filter((f) => !scc.has(f))
                const next = yield* computeExposureForNode(m, peerMap, false, [
                  ...memberResolving,
                  m,
                ])
                if (next.replace !== undefined && !firstPassReplaces.has(m)) {
                  firstPassReplaces.set(m, next.replace)
                }
                if (
                  prev === undefined ||
                  extentRank(next.extent) < extentRank(prev.extent) ||
                  prev.extent !== next.extent
                ) {
                  peerMap.set(m, next)
                  changed = true
                  if (actionDecls.has(m) && next.extent === "nothing") {
                    settledActionReruns.add(m)
                  }
                }
              }
              if (!changed) break
            }

            for (const [m, exp] of peerMap) {
              exposureCache.set(m, exp)
            }
          })

          return restore(run).pipe(
            Effect.onExit((exit) => {
              if (sccInFlight.get(scc) === gate) {
                sccInFlight.delete(scc)
              }
              if (Exit.isSuccess(exit)) {
                return Deferred.succeed(gate, undefined).pipe(Effect.asVoid)
              }
              return Deferred.failCause(gate, exit.cause).pipe(Effect.asVoid)
            }),
          )
        }),
      )

    const getExposure = (
      fqn: FQN,
      resolving: readonly FQN[],
    ): Effect.Effect<Exposure, PlanError> =>
      Effect.uninterruptibleMask((restore) =>
        Effect.suspend(() => {
          const cached = exposureCache.get(fqn)
          if (cached !== undefined) return Effect.succeed(cached)

          const scc = combinedCycles.get(fqn)
          if (scc !== undefined) {
            return restore(
              settleScc(scc, resolving).pipe(
                Effect.map(
                  () => exposureCache.get(fqn) ?? { value: resourceOutput(fqn), extent: "nothing" },
                ),
              ),
            )
          }

          const existing = exposureInFlight.get(fqn)
          if (existing !== undefined) {
            return restore(Deferred.await(existing))
          }
          const gate = Deferred.makeUnsafe<Exposure, PlanError>()
          exposureInFlight.set(fqn, gate)

          return restore(computeExposureForNode(fqn, undefined, false, resolving)).pipe(
            Effect.onExit((exit) => {
              if (exposureInFlight.get(fqn) === gate) {
                exposureInFlight.delete(fqn)
              }
              if (Exit.isSuccess(exit)) {
                exposureCache.set(fqn, exit.value)
                return Deferred.succeed(gate, exit.value).pipe(Effect.asVoid)
              }
              return Deferred.failCause(gate, exit.cause).pipe(Effect.asVoid)
            }),
          )
        }),
      )

    // -----------------------------------------------------------------------
    // 7. Per-Resource Diff & Recovery (`diffResource`)
    // -----------------------------------------------------------------------
    const diffResource = (res: NormalizedResource): Effect.Effect<PlanResourceNode, PlanError> =>
      Effect.gen(function* () {
        const fqn = res.fqn
        yield* emitEvent({
          kind: "plan.resource.started",
          fqn,
          resourceType: res.type,
        })

        const provider = resolvedProviders.get(fqn)
        if (provider === undefined) {
          return yield* Effect.fail(missingProviderError(res.type, fqn))
        }
        const mode = resolvedModes.get(fqn)
        const adoptThis = res.adopt ?? globalAdopt
        const migrated = migratedStateByFqn.get(fqn)
        const renameMoved = migrated?.moved === true
        const renamedFromList = migrated?.formerFqns
        let oldState = getPersistedResourceRow(fqn)

        const claimantExists =
          oldState === undefined &&
          [...resourceDecls.values()].some(
            (other) => other.fqn !== fqn && other.formerFqns.includes(fqn),
          )
        const reusesMigratedFqn =
          migratedRowFqns.has(fqn) ||
          oldState?.adoptionBlocked === "migrated-fqn" ||
          claimantExists

        // Resolve applyProps & applyBindings via two-view exposure lookup
        const applyProps = (yield* resolveInputForFqn(
          fqn,
          res.props,
          undefined,
          false,
          [fqn],
        )) as Record<string, unknown>
        const applyBindings = yield* Effect.forEach(res.bindings, (b) =>
          resolveInputForFqn(fqn, b.data, undefined, false, [fqn]).pipe(
            Effect.map((data): BindingEntry => ({ ...b, data })),
          ),
        )
        const diffProps = materializeStableRefs(applyProps)
        const diffBindingsInput = dedupeBindings(materializeStableRefs(applyBindings))

        const modeSwitched = hasModeSwitched(mode, oldState)
        if (
          selectedFqns !== undefined &&
          oldState?.status === "deleting" &&
          modeSwitched
        ) {
          return yield* Effect.fail(
            new UnsafeSelectionBoundary({
              fqn,
              message: `Cannot recover deleting resource '${fqn}' across a provider mode switch during filtered deploy.`,
            }),
          )
        }

        // Cold-start adoption probe (in-memory only — NEVER writes state during plan!)
        let forceUpdateAfterAdoption = false
        if (
          oldState === undefined &&
          provider.read !== undefined &&
          isResolved(diffProps) &&
          !reusesMigratedFqn
        ) {
          const adoptInstanceId = yield* generateInstanceId
          const observed = yield* provider.read({
            id: res.logicalId,
            fqn,
            instanceId: adoptInstanceId,
            stack: spec.stack,
            stage: spec.stage,
            olds: diffProps,
            output: undefined,
          })
          if (observed !== undefined) {
            if (isUnowned(observed) && !adoptThis) {
              return yield* Effect.fail(
                new OwnedBySomeoneElse({
                  fqn,
                  resourceType: res.type,
                  message: `Physical resource '${fqn}' (${res.type}) already exists and is not owned by this stack/stage. Enable adopt policy to take ownership.`,
                }),
              )
            }
            const cleanAttr = stripUnowned(observed)
            oldState = {
              kind: "resource",
              status: "created",
              fqn,
              logicalId: res.logicalId,
              namespace: res.namespace,
              resourceType: res.type,
              instanceId: adoptInstanceId,
              providerVersion: provider.version ?? 0,
              downstream: getDownstream(fqn),
              props: stripUnresolved(diffProps),
              bindings: [],
              attr: cleanAttr,
              removalPolicy: res.removalPolicy,
              providerMode: mode,
            }
            forceUpdateAfterAdoption = true
          }
        }

        // Interrupted `creating` recovery probe (attr === undefined)
        if (
          !modeSwitched &&
          oldState !== undefined &&
          oldState.status === "creating" &&
          oldState.attr === undefined &&
          provider.read !== undefined &&
          !reusesMigratedFqn &&
          oldState.propsIncomplete !== true &&
          isResolved(oldState.props)
        ) {
          const readAttempt = yield* provider
            .read({
              id: res.logicalId,
              fqn,
              instanceId: oldState.instanceId,
              stack: spec.stack,
              stage: spec.stage,
              olds: oldState.props,
              output: undefined,
            })
            .pipe(Effect.catchDefect(() => Effect.succeed(undefined)))

          if (readAttempt !== undefined) {
            if (isUnowned(readAttempt) && !adoptThis) {
              return yield* Effect.fail(
                new OwnedBySomeoneElse({
                  fqn,
                  resourceType: res.type,
                  message: `Physical resource '${fqn}' (${res.type}) found while recovering interrupted create is not owned by this stack/stage.`,
                }),
              )
            }
            oldState = { ...oldState, attr: stripUnowned(readAttempt) }
          }
        }

        // Compute Diff against persisted (or in-memory adopted) state
        const oldBindings = dedupeBindings(
          oldState === undefined
            ? []
            : oldState.status === "updating"
              ? oldState.old.bindings
              : oldState.bindings,
        )
        const bindingDiffs = diffBindings(oldBindings, diffBindingsInput)

        let diff: Diff | undefined = undefined
        if (oldState !== undefined) {
          if (modeSwitched) {
            diff = { action: "replace", deleteFirst: false }
          } else {
            const oldProps = oldState.status === "updating" ? oldState.old.props : oldState.props
            if (provider.diff !== undefined && oldState.attr !== undefined) {
              diff = yield* provider.diff({
                id: res.logicalId,
                fqn,
                instanceId: oldState.instanceId,
                stack: spec.stack,
                stage: spec.stage,
                olds: oldProps,
                news: diffProps,
                output: oldState.attr,
                oldBindings,
                newBindings: diffBindingsInput,
                force,
              })
            }
            if (diff === undefined) {
              const changed =
                havePropsChanged(oldProps, diffProps) ||
                bindingDiffs.some((b) => b.action !== "noop")
              diff = changed ? { action: "update" } : { action: "noop" }
            }
            // Upgrade noop -> update on --force, adoption, or rename move
            if (
              diff.action === "noop" &&
              (force || forceUpdateAfterAdoption || renameMoved)
            ) {
              diff = {
                action: "update",
                ...(diff.stables !== undefined ? { stables: diff.stables } : {}),
              }
            }
            // Restore cycle firstPass replace if settlement masked it
            const cycleReplace = firstPassReplaces.get(fqn)
            if (cycleReplace !== undefined && diff.action !== "replace") {
              diff = cycleReplace
            }
          }
        }

        const refs = extractPersistedRefs(res.props, res.bindings)
        const adoptionBlocked: "migrated-fqn" | undefined = reusesMigratedFqn
          ? "migrated-fqn"
          : undefined
        const baseNode: PlanResourceNodeBase = {
          fqn,
          logicalId: res.logicalId,
          namespace: res.namespace,
          resourceType: res.type,
          provider,
          providerMode: mode,
          props: applyProps,
          bindings: applyBindings,
          bindingDiffs,
          downstream: getDownstream(fqn),
          removalPolicy: res.removalPolicy,
          adoptionBlocked,
          refs,
          renamedFrom: renamedFromList,
        }

        const canProbe = provider.read !== undefined || provider.observe !== undefined
        const makeDeferredAdoption = (
          action: "create" | "replace" | "update" | "adopted" | "noop",
          state: ResourceState | undefined,
        ): DeferredAdoption | undefined => {
          if (!canProbe || reusesMigratedFqn) return undefined
          if (action === "replace") return { adopt: adoptThis }
          if (action === "create") {
            const needsCreateProbe =
              (state === undefined && (!isResolved(diffProps) || provider.read === undefined)) ||
              (state?.status === "creating" && state.attr === undefined)
            if (needsCreateProbe) return { adopt: adoptThis }
          }
          return undefined
        }

        // Complete 7-state recovery table
        let node: PlanResourceNode
        if (oldState === undefined) {
          node = {
            ...baseNode,
            action: "create",
            state: undefined,
            deferredAdoption: makeDeferredAdoption("create", undefined),
          }
        } else if (oldState.status === "creating") {
          if (diff?.action === "replace") {
            node = {
              ...baseNode,
              action: "replace",
              deleteFirst: diff.deleteFirst ?? false,
              state: oldState,
              deferredAdoption: makeDeferredAdoption("replace", oldState),
            }
          } else {
            node = {
              ...baseNode,
              action: "create",
              state: oldState,
              deferredAdoption: makeDeferredAdoption("create", oldState),
            }
          }
        } else if (oldState.status === "updating") {
          if (diff?.action === "replace") {
            node = {
              ...baseNode,
              action: "replace",
              deleteFirst: diff.deleteFirst ?? false,
              state: oldState,
              deferredAdoption: makeDeferredAdoption("replace", oldState),
            }
          } else {
            node = {
              ...baseNode,
              action: oldState.adopting === true ? "adopted" : "update",
              adopting: oldState.adopting === true,
              deletes: diff?.action === "update" ? diff.deletes : undefined,
              state: oldState,
            }
          }
        } else if (oldState.status === "replacing") {
          if (diff?.action === "replace") {
            node = {
              ...baseNode,
              action: "replace",
              deleteFirst: diff.deleteFirst ?? oldState.deleteFirst,
              restart: true,
              state: oldState,
              deferredAdoption: makeDeferredAdoption("replace", oldState),
            }
          } else {
            node = {
              ...baseNode,
              action: "replace",
              deleteFirst: oldState.deleteFirst,
              state: oldState,
              deferredAdoption: makeDeferredAdoption("replace", oldState),
            }
          }
        } else if (oldState.status === "replaced") {
          if (diff?.action === "replace") {
            node = {
              ...baseNode,
              action: "replace",
              deleteFirst: diff.deleteFirst ?? oldState.deleteFirst,
              restart: true,
              state: oldState,
              deferredAdoption: makeDeferredAdoption("replace", oldState),
            }
          } else if (diff?.action === "update") {
            node = {
              ...baseNode,
              action: "update",
              deletes: diff.deletes,
              state: oldState,
            }
          } else {
            // Drain old generation via Phase 2 GC
            node = {
              ...baseNode,
              action: "replace",
              deleteFirst: oldState.deleteFirst,
              state: oldState,
            }
          }
        } else if (oldState.status === "deleting") {
          if (modeSwitched || diff?.action === "replace") {
            node = {
              ...baseNode,
              action: "replace",
              deleteFirst: diff?.action === "replace" ? (diff.deleteFirst ?? false) : false,
              state: oldState,
              deferredAdoption: makeDeferredAdoption("replace", oldState),
            }
          } else {
            const syntheticCreating: CreatingResourceState = {
              ...oldState,
              status: "creating",
              props: stripUnresolved(applyProps),
              attr: oldState.attr,
            }
            node = {
              ...baseNode,
              action: "create",
              state: syntheticCreating,
              deferredAdoption: makeDeferredAdoption("create", syntheticCreating),
            }
          }
        } else {
          // `created` or `updated`
          if (diff?.action === "replace") {
            node = {
              ...baseNode,
              action: "replace",
              deleteFirst: diff.deleteFirst ?? false,
              state: oldState,
              deferredAdoption: makeDeferredAdoption("replace", oldState),
            }
          } else if (diff?.action === "update") {
            node = {
              ...baseNode,
              action: forceUpdateAfterAdoption ? "adopted" : "update",
              adopting: forceUpdateAfterAdoption,
              deletes: diff.deletes,
              state: oldState,
            }
          } else {
            node = {
              ...baseNode,
              action: "noop",
              state: oldState,
            }
          }
        }

        yield* emitEvent({
          kind: "plan.resource.finished",
          fqn,
          resourceType: res.type,
          action: node.action,
        })
        return node
      })

    // Run all resource diffs concurrently and aggregate failures cleanly
    const diffExits = yield* Effect.forEach(
      [...resourceDecls.values()],
      (res) => Effect.exit(diffResource(res)).pipe(Effect.map((exit) => [res.fqn, exit] as const)),
      { concurrency: "unbounded" },
    )

    const diffFailureCauses: Cause.Cause<PlanError>[] = []
    const resourceNodes: Record<FQN, PlanResourceNode> = {}
    for (const [fqn, exit] of diffExits) {
      if (Exit.isSuccess(exit)) {
        resourceNodes[fqn] = exit.value
      } else {
        diffFailureCauses.push(exit.cause)
      }
    }
    if (diffFailureCauses.length > 0) {
      const nonInterrupt = diffFailureCauses.filter((c) => !Cause.hasInterruptsOnly(c))
      const toRaise = nonInterrupt.length > 0 ? nonInterrupt : diffFailureCauses
      const combined = toRaise.reduce((acc, cur) => Cause.combine(acc, cur))
      return yield* Effect.failCause(combined)
    }

    // -----------------------------------------------------------------------
    // 8. Post-Diff Filtered Selection Safety
    // -----------------------------------------------------------------------
    if (selectedFqns !== undefined) {
      const hasUnselectedPersisted = [...persistedRows.keys()].some(
        (fqn) => !selectedFqns.has(fqn),
      )
      if (hasUnselectedPersisted) {
        for (const node of Object.values(resourceNodes)) {
          if (node.action === "replace") {
            const unselectedDependent = node.downstream.find((d) => !selectedFqns.has(d))
            if (unselectedDependent !== undefined) {
              return yield* Effect.fail(
                new UnsafeSelectionBoundary({
                  fqn: node.fqn,
                  message: `Cannot replace '${node.fqn}' while downstream consumer '${unselectedDependent}' is unselected.`,
                }),
              )
            }
          }
        }
      }
    }

    // -----------------------------------------------------------------------
    // 9. Action Planning
    // -----------------------------------------------------------------------
    const actionNodes: Record<FQN, PlanActionNode> = {}
    for (const [fqn, act] of actionDecls) {
      const priorRow = persistedRows.get(fqn)
      const priorAction = isActionState(priorRow) ? priorRow : undefined
      const resolvedInput = yield* resolveInputForFqn(fqn, act.input, undefined, false, [fqn])
      const canNoop =
        priorAction !== undefined &&
        priorAction.status === "ran" &&
        !force &&
        !inputCycleMembers.has(fqn) &&
        !settledActionReruns.has(fqn) &&
        isResolved(resolvedInput) &&
        priorAction.inputHash === hashInput(resolvedInput)

      if (canNoop) {
        actionNodes[fqn] = {
          action: "noop",
          fqn,
          logicalId: act.logicalId,
          namespace: act.namespace,
          actionType: act.type,
          input: resolvedInput,
          downstream: getDownstream(fqn),
          state: priorAction,
        }
      } else {
        actionNodes[fqn] = {
          action: "run",
          fqn,
          logicalId: act.logicalId,
          namespace: act.namespace,
          actionType: act.type,
          input: resolvedInput,
          run: act.run,
          forced: force,
          downstream: getDownstream(fqn),
          state: priorAction,
        }
      }
    }

    // -----------------------------------------------------------------------
    // 10. Apply-Graph Cycle & Precreate Validation
    // -----------------------------------------------------------------------
    const applyPropEdges = new Map<FQN, Set<FQN>>()
    const applyPropRefEdges = new Map<FQN, Set<FQN>>()
    const applyEdges = new Map<FQN, Set<FQN>>()
    for (const [fqn, node] of Object.entries(resourceNodes)) {
      const pDeps = new Set<FQN>()
      const deps = new Set<FQN>()
      for (const up of collectUpstream(node.props)) {
        if (up in resourceNodes) pDeps.add(up)
        if (up in resourceNodes || up in actionNodes) deps.add(up)
      }
      for (const ref of collectRefs(node.props)) {
        if (ref.bound === true && ref.fqn in resourceNodes) {
          let set = applyPropRefEdges.get(fqn)
          if (set === undefined) {
            set = new Set<FQN>()
            applyPropRefEdges.set(fqn, set)
          }
          set.add(ref.fqn)
        }
      }
      for (const b of node.bindings) {
        for (const up of collectUpstream(b.data)) {
          if (up in resourceNodes || up in actionNodes) deps.add(up)
        }
      }
      applyPropEdges.set(fqn, pDeps)
      applyEdges.set(fqn, deps)
    }
    const applyPropCycles = findCycles(applyPropEdges)
    if (applyPropCycles.size > 0) {
      const firstCycleSet = applyPropCycles.values().next().value
      const members = firstCycleSet !== undefined ? [...firstCycleSet].sort() : []
      let hasRefEdge = false
      for (const m of members) {
        const refs = applyPropRefEdges.get(m)
        const staticOrDynamicRefs = refPropEdges.get(m)
        if (refs !== undefined) {
          for (const target of refs) {
            if (firstCycleSet?.has(target)) {
              hasRefEdge = true
              break
            }
          }
        }
        if (!hasRefEdge && staticOrDynamicRefs !== undefined) {
          for (const target of staticOrDynamicRefs) {
            if (firstCycleSet?.has(target)) {
              hasRefEdge = true
              break
            }
          }
        }
      }
      if (hasRefEdge) {
        return yield* Effect.fail(
          new RefCycleError({
            cycle: members,
            message: `Dynamic reference prop cycle detected: ${members.join(" -> ")}.`,
          }),
        )
      }
      return yield* Effect.fail(
        new DeclarationCycleError({
          cycle: members,
          message: `Dynamic prop dependency cycle detected: ${members.join(" -> ")}.`,
        }),
      )
    }
    for (const [fqn, act] of Object.entries(actionNodes)) {
      const deps = new Set<FQN>()
      for (const up of collectUpstream(act.input)) {
        if (up in resourceNodes || up in actionNodes) deps.add(up)
      }
      applyEdges.set(fqn, deps)
    }

    const applyCycles = findCycles(applyEdges)
    const applyCycleMembers = new Set<FQN>(applyCycles.keys())

    // Simulate precreate satisfiability across create/replace cycle members
    const cycleCreateOrReplace = [...applyCycleMembers].filter((fqn) => {
      const node = resourceNodes[fqn]
      return node !== undefined && (node.action === "create" || node.action === "replace")
    })
    if (cycleCreateOrReplace.length > 0) {
      const satisfied = new Set<FQN>()
      for (const fqn of cycleCreateOrReplace) {
        const node = resourceNodes[fqn]
        if (
          node !== undefined &&
          (node.provider.precreate !== undefined ||
            (node.state !== undefined &&
              node.state.attr !== undefined &&
              !(node.action === "replace" && node.restart === true)))
        ) {
          satisfied.add(fqn)
        }
      }
      let progress = true
      while (progress) {
        progress = false
        for (const fqn of cycleCreateOrReplace) {
          if (satisfied.has(fqn)) continue
          const deps = applyEdges.get(fqn) ?? new Set<FQN>()
          const blocking = [...deps].filter(
            (d) => cycleCreateOrReplace.includes(d) && !satisfied.has(d),
          )
          if (blocking.length === 0) {
            satisfied.add(fqn)
            progress = true
          }
        }
      }
      const unsatisfied = cycleCreateOrReplace.filter((fqn) => !satisfied.has(fqn)).sort()
      if (unsatisfied.length > 0) {
        return yield* Effect.fail(
          new UnsatisfiedResourceCycle({
            cycle: unsatisfied,
            message: `Unsatisfiable resource cycle (${unsatisfied.join(" -> ")}): at least one cycle member must implement 'precreate'.`,
          }),
        )
      }
    }

    // Reject unverifiable delete-first replacement inside a cycle BEFORE touching cloud
    for (const node of Object.values(resourceNodes)) {
      if (
        node.action === "replace" &&
        node.deleteFirst &&
        applyCycleMembers.has(node.fqn) &&
        node.provider.observe === undefined &&
        node.deferredAdoption?.adopt === false &&
        !isResolved(stripEffects(node.props))
      ) {
        const alreadyPrecreated =
          node.state.status === "replacing" &&
          node.restart !== true &&
          node.state.attr !== undefined
        if (!alreadyPrecreated) {
          const scc = applyCycles.get(node.fqn)
          const propDeps = collectUpstream(node.props)
          const dependsOnCyclePeer = [...propDeps].some((d) => scc?.has(d) === true)
          if (dependsOnCyclePeer) {
            return yield* Effect.fail(
              new UnverifiableReplacement({
                fqn: node.fqn,
                resourceType: node.resourceType,
                message: `Cannot run delete-first replacement for '${node.fqn}' in a cycle without 'provider.observe' or adopt enabled while identity props depend on a cycle peer.`,
              }),
            )
          }
        }
      }
    }

    // -----------------------------------------------------------------------
    // 11. Orphan Detection (`deletions` & `actionDeletions`)
    // -----------------------------------------------------------------------
    const deletions: Record<FQN, PlanDeleteNode> = {}
    const actionDeletions: Record<FQN, PlanActionDeleteNode> = {}

    if (selectedFqns === undefined) {
      for (const [fqn, row] of persistedRows) {
        if (fqn in resourceNodes || fqn in actionNodes || migratedRowFqns.has(fqn)) {
          continue
        }
        if (isActionState(row)) {
          actionDeletions[fqn] = {
            action: "delete",
            fqn,
            actionType: row.actionType,
            state: row,
          }
          continue
        }

        const providerOpt = yield* registry.find(row.resourceType, stampedMode(row))
        if (Option.isNone(providerOpt)) {
          return yield* Effect.fail(missingProviderError(row.resourceType, fqn))
        }
        deletions[fqn] = {
          action: row.removalPolicy === "retain" ? "orphaned" : "delete",
          fqn,
          logicalId: row.logicalId,
          namespace: row.namespace,
          resourceType: row.resourceType,
          provider: providerOpt.value,
          state: row,
          downstream: collectDownstreamAcrossChain(row),
        }
      }

      // Reject if any surviving resource still references an orphan
      for (const orphanFqn of Object.keys(deletions)) {
        const referencing: FQN[] = []
        for (const [consumerFqn, ups] of rawUpstream) {
          if (ups.has(orphanFqn)) {
            referencing.push(consumerFqn)
          }
        }
        if (referencing.length > 0) {
          return yield* Effect.fail(
            new DeleteResourceHasDownstreamDependencies({
              fqn: orphanFqn,
              dependents: referencing.sort(),
              message: `Cannot delete orphaned resource '${orphanFqn}' because it is still referenced by: ${referencing.sort().join(", ")}.`,
            }),
          )
        }
      }
    }

    // -----------------------------------------------------------------------
    // 12. `RemovalPolicy.protect` Pre-Apply Guard
    // -----------------------------------------------------------------------
    for (const node of Object.values(resourceNodes)) {
      if (node.action === "replace") {
        // Non-restart drain of an already-replaced row only cleans up the old generation
        const isAlreadyReplacedDrain =
          node.state.status === "replaced" && node.restart !== true
        if (
          !isAlreadyReplacedDrain &&
          (node.removalPolicy === "protect" || isProtectedState(node.state))
        ) {
          return yield* Effect.fail(
            new ProtectedResource({
              fqn: node.fqn,
              resourceType: node.resourceType,
              operation: "replace",
              message: `Resource '${node.fqn}' (${node.resourceType}) has RemovalPolicy 'protect' and cannot be replaced.`,
            }),
          )
        }
      }
    }

    for (const del of Object.values(deletions)) {
      if (isProtectedState(del.state)) {
        return yield* Effect.fail(
          new ProtectedResource({
            fqn: del.fqn,
            resourceType: del.resourceType,
            operation: "delete",
            message: `Resource '${del.fqn}' (${del.resourceType}) has RemovalPolicy 'protect' and cannot be deleted.`,
          }),
        )
      }
    }

    for (const act of Object.values(actionNodes)) {
      const prior = persistedRows.get(act.fqn)
      if (prior !== undefined && isResourceState(prior) && isProtectedState(prior)) {
        return yield* Effect.fail(
          new ProtectedResource({
            fqn: act.fqn,
            resourceType: prior.resourceType,
            operation: "overwrite",
            message: `Action '${act.fqn}' cannot overwrite protected resource '${act.fqn}' (${prior.resourceType}).`,
          }),
        )
      }
    }

    return {
      stack: spec.stack,
      stage: spec.stage,
      selectedFqns,
      resources: resourceNodes,
      actions: actionNodes,
      deletions,
      actionDeletions,
      renameMigrations,
      output: spec.output,
      cycleMembers: applyCycleMembers,
      cycles: applyCycles,
      defaultMode: runDefaultMode,
      artifactStore,
    }
  }).pipe(Effect.provide(StateAccessLayer("read-only")))
}

/**
 * Compute a full-stack destroy plan. Filtered destroy (`include`/`exclude`) is always rejected.
 */
export function makeDestroyPlan(
  spec: { readonly stack: string; readonly stage: string },
  options?: { readonly include?: readonly FQN[] | undefined; readonly exclude?: readonly FQN[] | undefined },
): Effect.Effect<Plan, PlanError, StateStore | ProviderRegistry> {
  if (options?.include !== undefined || options?.exclude !== undefined) {
    return Effect.fail(
      new InvalidResourceSelection({
        message: "Filtered destroy is not supported; destroy always operates on the full stack.",
      }),
    )
  }
  return makePlan({
    stack: spec.stack,
    stage: spec.stage,
    resources: [],
    actions: [],
  }).pipe(Effect.map((plan) => ({ ...plan, destroy: true })))
}
