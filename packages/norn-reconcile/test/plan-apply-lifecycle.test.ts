import { describe, expect, test } from "bun:test"
import { Cause, Effect, Exit, Layer, Random } from "effect"
import {
  AdoptPolicyLayer,
  applyPlan,
  DefaultProviderModeLayer,
  defineProvider,
  DeleteInProgress,
  makeDestroyPlan,
  makeInMemoryStateStore,
  makePlan,
  prop,
  ProviderRegistryLayer,
  refOutput,
  renamedFrom,
  resourceOutput,
  StateAccessLayer,
  unownedUnlessPrevious,
  type AnyProviderService,
  type CreatedResourceState,
  type CreatingResourceState,
  type DeletingResourceState,
  type ReplacedResourceState,
  type ReplacingResourceState,
  type ResourceState,
  type StackSpec,
  type UpdatingResourceState,
} from "../src/index.ts"

interface FakeCloudRecord {
  readonly id: string
  readonly props: Record<string, unknown>
  readonly owner?: string | undefined
  readonly mode?: string | undefined
  readonly bindingsCount?: number | undefined
  readonly version: number
}

function makeFakeCloudProvider(options: {
  readonly type: string
  readonly aliases?: readonly string[]
  readonly stables?: readonly string[]
  readonly replaceOnKeys?: readonly string[]
  readonly deleteFirst?: boolean
  readonly supportsPrecreate?: boolean
  readonly supportsRead?: boolean
  readonly supportsObserve?: boolean
  readonly dualMode?: boolean
  readonly cloud: Map<string, FakeCloudRecord>
  readonly log: string[]
  readonly failDeleteFor?: Set<string>
  readonly deleteInProgressFor?: Set<string>
  readonly failReconcileFor?: Set<string>
}): AnyProviderService {
  const makeImpl = (modeLabel: string) =>
    defineProvider<Record<string, unknown>, Record<string, unknown>>({
      type: options.type,
      aliases: options.aliases,
      stables: options.stables,
      version: 1,
      diff: (input) =>
        Effect.sync(() => {
          for (const key of options.replaceOnKeys ?? []) {
            if (input.olds[key] !== input.news[key]) {
              return { action: "replace" as const, deleteFirst: options.deleteFirst ?? false }
            }
          }
          return undefined
        }),
      read:
        options.supportsRead === false
          ? undefined
          : (input) =>
              Effect.sync(() => {
                const name = String(input.olds?.name ?? input.output?.name ?? input.fqn)
                const rec = options.cloud.get(name)
                if (rec === undefined) return undefined
                const attr = {
                  id: rec.id,
                  name,
                  mode: rec.mode ?? modeLabel,
                  version: rec.version,
                  ...rec.props,
                }
                if (rec.owner !== undefined && rec.owner !== `${input.stack}/${input.stage}`) {
                  return unownedUnlessPrevious(attr, input.output, "id")
                }
                return attr
              }),
      observe:
        options.supportsObserve === true
          ? (input) =>
              Effect.sync(() => {
                const name = String(input.news.name ?? input.fqn)
                const rec = options.cloud.get(name)
                if (rec === undefined) return undefined
                const attr = { id: rec.id, name, ...rec.props }
                if (rec.owner !== undefined && rec.owner !== `${input.stack}/${input.stage}`) {
                  return unownedUnlessPrevious(attr, input.previous, "id")
                }
                return attr
              })
          : undefined,
      precreate:
        options.supportsPrecreate === true
          ? (input) =>
              Effect.sync(() => {
                const name = String(input.news.name ?? input.fqn)
                const id = `${options.type}:${name}:${input.instanceId.slice(0, 6)}`
                options.log.push(`precreate:${input.fqn}`)
                options.cloud.set(name, {
                  id,
                  props: { ...input.news },
                  owner: `${input.stack}/${input.stage}`,
                  mode: modeLabel,
                  version: 0,
                })
                return { id, name, mode: modeLabel, precreated: true }
              })
          : undefined,
      reconcile: (input) =>
        Effect.suspend(() => {
          if (options.failReconcileFor?.has(input.fqn)) {
            return Effect.fail(new Error(`reconcile-failed:${input.fqn}`))
          }
          const name = String(input.news.name ?? input.fqn)
          const prev = options.cloud.get(name)
          const id =
            typeof input.output?.id === "string"
              ? input.output.id
              : `${options.type}:${name}:${input.instanceId.slice(0, 6)}`
          const version = (prev?.version ?? 0) + 1
          options.log.push(
            `reconcile:${modeLabel}:${input.op}:${input.fqn}:${input.olds === undefined ? "no-olds" : "has-olds"}:b=${input.bindings.length}`,
          )
          options.cloud.set(name, {
            id,
            props: { ...input.news },
            owner: `${input.stack}/${input.stage}`,
            mode: modeLabel,
            bindingsCount: input.bindings.length,
            version,
          })
          return Effect.succeed({
            id,
            name,
            mode: modeLabel,
            version,
            bindings: input.bindings.map((b) => ({ sid: b.sid, data: b.data })),
            ...input.news,
          })
        }),
      delete: (input) =>
        Effect.suspend(() => {
          if (options.deleteInProgressFor?.has(input.instanceId)) {
            options.log.push(`delete-in-progress:${input.fqn}:${input.instanceId}`)
            return Effect.fail(
              new DeleteInProgress({ fqn: input.fqn, message: "still draining" }),
            )
          }
          if (options.failDeleteFor?.has(input.fqn)) {
            return Effect.fail(new Error(`delete-failed:${input.fqn}`))
          }
          const name = String(input.output.name ?? input.fqn)
          options.log.push(`delete:${modeLabel}:${input.fqn}:${input.instanceId}`)
          const existing = options.cloud.get(name)
          if (existing !== undefined && existing.id === input.output.id) {
            options.cloud.delete(name)
          }
          return Effect.void
        }),
    })

  const liveImpl = makeImpl("live")
  if (!options.dualMode) return liveImpl
  const localImpl = makeImpl("local")
  return {
    ...liveImpl,
    modes: {
      live: Effect.succeed(liveImpl),
      local: Effect.succeed(localImpl),
    },
  }
}

function expectFailureError(exit: Exit.Exit<unknown, unknown>): Record<string, unknown> {
  expect(Exit.isFailure(exit)).toBe(true)
  if (!Exit.isFailure(exit)) {
    throw new Error("expected failure exit")
  }
  return Cause.squash(exit.cause) as Record<string, unknown>
}

async function runWithEnv<A, E>(
  effect: Effect.Effect<A, E, unknown>,
  env: Layer.Layer<never, never, never>,
): Promise<A> {
  return Effect.runPromise(
    (effect as Effect.Effect<A, E, never>).pipe(Effect.provide(env), Random.withSeed(7)),
  )
}

describe("plan + apply core lifecycle, stables, and replacement", () => {
  test("create -> noop -> update with stables (no downstream false replace) -> create-first & delete-first replace -> destroy", async () => {
    const cloud = new Map<string, FakeCloudRecord>()
    const log: string[] = []
    const dbProv = makeFakeCloudProvider({
      type: "db",
      stables: ["id"],
      replaceOnKeys: ["engine"],
      deleteFirst: false,
      cloud,
      log,
    })
    const appProv = makeFakeCloudProvider({
      type: "app",
      replaceOnKeys: ["dbId"],
      deleteFirst: true,
      cloud,
      log,
    })

    const handle = await Effect.runPromise(makeInMemoryStateStore)
    const env = Layer.mergeAll(handle.layer, ProviderRegistryLayer([dbProv, appProv]))

    // 1. Initial create
    const spec1: StackSpec = {
      stack: "s",
      stage: "prod",
      resources: [
        { logicalId: "db", type: "db", props: { name: "main-db", engine: "pg16", size: "sm" } },
        {
          logicalId: "app",
          type: "app",
          props: { name: "api", dbId: prop(resourceOutput("db"), "id") },
        },
      ],
      output: { appId: prop(resourceOutput("app"), "id") },
    }
    const plan1 = await runWithEnv(makePlan(spec1), env)
    expect(plan1.resources.db?.action).toBe("create")
    expect(plan1.resources.app?.action).toBe("create")
    const res1 = await runWithEnv(applyPlan(plan1, { retry: false }), env)
    expect((res1.stackOutput as Record<string, unknown>).appId).toBeDefined()

    // 2. Noop deploy
    const plan2 = await runWithEnv(makePlan(spec1), env)
    expect(plan2.resources.db?.action).toBe("noop")
    expect(plan2.resources.app?.action).toBe("noop")

    // 3. Update `db.size` -> `db.id` is stable, so `app` MUST NOT replace or update!
    const spec3: StackSpec = {
      ...spec1,
      resources: [
        { logicalId: "db", type: "db", props: { name: "main-db", engine: "pg16", size: "lg" } },
        spec1.resources[1]!,
      ],
    }
    const plan3 = await runWithEnv(makePlan(spec3), env)
    expect(plan3.resources.db?.action).toBe("update")
    expect(plan3.resources.app?.action).toBe("noop")
    await runWithEnv(applyPlan(plan3, { retry: false }), env)

    // 4. `--force` preserves stables so `app` STILL does not falsely replace
    const planForce = await runWithEnv(makePlan(spec3, { force: true }), env)
    expect(planForce.resources.db?.action).toBe("update")
    expect(planForce.resources.app?.action).toBe("update") // forced itself, not replace!

    // 5. Immutable `db.engine` change -> create-first replace on `db`, delete-first replace on `app`
    const spec5: StackSpec = {
      ...spec3,
      resources: [
        { logicalId: "db", type: "db", props: { name: "main-db", engine: "pg17", size: "lg" } },
        spec3.resources[1]!,
      ],
    }
    const plan5 = await runWithEnv(makePlan(spec5), env)
    expect(plan5.resources.db?.action).toBe("replace")
    expect(plan5.resources.db?.action === "replace" && plan5.resources.db.deleteFirst).toBe(false)
    expect(plan5.resources.app?.action).toBe("replace")
    expect(plan5.resources.app?.action === "replace" && plan5.resources.app.deleteFirst).toBe(true)

    const snapBefore5 = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "prod" }))
    const oldDbInstance = (snapBefore5.get("db") as ResourceState).instanceId
    await runWithEnv(applyPlan(plan5, { retry: false }), env)
    const snapAfter5 = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "prod" }))
    const newDb = snapAfter5.get("db") as ResourceState
    expect(newDb.status).toBe("created") // Phase 2 GC drained old generation!
    expect(newDb.instanceId).not.toBe(oldDbInstance)

    // 6. Full destroy deletes `app` BEFORE `db` (reverse topological order) and empties state
    log.length = 0
    const destroyPlan = await runWithEnv(makeDestroyPlan({ stack: "s", stage: "prod" }), env)
    expect(destroyPlan.destroy).toBe(true)
    await runWithEnv(applyPlan(destroyPlan, { retry: false }), env)
    const appDelIdx = log.findIndex((entry) => entry.startsWith("delete:live:app:"))
    const dbDelIdx = log.findIndex((entry) => entry.startsWith("delete:live:db:"))
    expect(appDelIdx).toBeGreaterThanOrEqual(0)
    expect(dbDelIdx).toBeGreaterThan(appDelIdx)
    const finalSnap = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "prod" }))
    expect(finalSnap.size).toBe(0)
  })
})

describe("AdoptPolicy, RemovalPolicy, and RenamePolicy edge cases", () => {
  test("AdoptPolicy matrix: unowned refuses with adopt=false, takes over with adopt=true, plan stays read-only", async () => {
    const cloud = new Map<string, FakeCloudRecord>([
      ["ext-bucket", { id: "bkt:existing", props: { tier: "std" }, owner: "other/prod", version: 1 }],
    ])
    const log: string[] = []
    const prov = makeFakeCloudProvider({ type: "bucket", cloud, log })
    const handle = await Effect.runPromise(makeInMemoryStateStore)
    const env = Layer.mergeAll(handle.layer, ProviderRegistryLayer([prov]))

    const spec: StackSpec = {
      stack: "s",
      stage: "prod",
      resources: [{ logicalId: "b", type: "bucket", props: { name: "ext-bucket", tier: "std" } }],
    }

    // adopt=false -> OwnedBySomeoneElse
    const failExit = await Effect.runPromiseExit(
      makePlan(spec).pipe(Effect.provide(env), Effect.provide(StateAccessLayer("read-only")), Random.withSeed(1)),
    )
    expect(expectFailureError(failExit)._tag).toBe("OwnedBySomeoneElse")

    // adopt=true -> plan succeeds strictly read-only (does NOT write state!)
    const adoptPlan = await runWithEnv(
      makePlan(spec).pipe(
        Effect.provide(AdoptPolicyLayer(true)),
        Effect.provide(StateAccessLayer("read-only")),
      ),
      env,
    )
    expect(adoptPlan.resources.b?.action).toBe("adopted")
    const snapAfterPlan = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "prod" }))
    expect(snapAfterPlan.size).toBe(0) // plan NEVER writes!

    // apply reconciles with olds=undefined and strips Unowned before persisting
    await runWithEnv(applyPlan(adoptPlan, { retry: false }), env)
    expect(log.some((l) => l.includes("reconcile:live:update:b:no-olds"))).toBe(true)
    const snapAfterApply = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "prod" }))
    const row = snapAfterApply.get("b") as ResourceState
    expect(row.attr?.id).toBe("bkt:existing")
    expect(row.status).toBe("updated")
  })

  test("RemovalPolicy: protect refuses replace & delete, retain orphans without physical delete, policy flip is noop", async () => {
    const cloud = new Map<string, FakeCloudRecord>()
    const log: string[] = []
    const prov = makeFakeCloudProvider({
      type: "vault",
      replaceOnKeys: ["kmsKey"],
      cloud,
      log,
    })
    const handle = await Effect.runPromise(makeInMemoryStateStore)
    const env = Layer.mergeAll(handle.layer, ProviderRegistryLayer([prov]))

    // Create protected resource
    const spec1: StackSpec = {
      stack: "s",
      stage: "prod",
      resources: [
        {
          logicalId: "v",
          type: "vault",
          props: { name: "v1", kmsKey: "k1" },
          removalPolicy: "protect",
        },
      ],
    }
    await runWithEnv(makePlan(spec1).pipe(Effect.flatMap((p) => applyPlan(p, { retry: false }))), env)

    // Attempt replace -> ProtectedResource
    const replaceExit = await Effect.runPromiseExit(
      makePlan({
        ...spec1,
        resources: [{ ...spec1.resources[0]!, props: { name: "v1", kmsKey: "k2" } }],
      }).pipe(Effect.provide(env)),
    )
    expect(expectFailureError(replaceExit)._tag).toBe("ProtectedResource")

    // Attempt delete (remove from spec) -> ProtectedResource
    const delExit = await Effect.runPromiseExit(
      makePlan({ ...spec1, resources: [] }).pipe(Effect.provide(env)),
    )
    expect(expectFailureError(delExit)._tag).toBe("ProtectedResource")

    // Flip policy protect -> retain is a noop that commits metadata in place
    const flipSpec: StackSpec = {
      ...spec1,
      resources: [{ ...spec1.resources[0]!, removalPolicy: "retain" }],
    }
    const flipPlan = await runWithEnv(makePlan(flipSpec), env)
    expect(flipPlan.resources.v?.action).toBe("noop")
    await runWithEnv(applyPlan(flipPlan, { retry: false }), env)

    // Now removing from spec orphans state row WITHOUT deleting physical cloud resource
    log.length = 0
    const orphanPlan = await runWithEnv(makePlan({ ...spec1, resources: [] }), env)
    expect(orphanPlan.deletions.v?.action).toBe("orphaned")
    await runWithEnv(applyPlan(orphanPlan, { retry: false }), env)
    expect(log.filter((l) => l.startsWith("delete:"))).toEqual([])
    expect(cloud.has("v1")).toBe(true)
    expect((await Effect.runPromise(handle.snapshot({ stack: "s", stage: "prod" }))).size).toBe(0)
  })

  test("RenamePolicy: shift A->B, B->C, reuse old FQN with adoptionBlocked, swap cycle & conflict errors", async () => {
    const cloud = new Map<string, FakeCloudRecord>()
    const log: string[] = []
    const prov = makeFakeCloudProvider({ type: "svc", cloud, log })
    const handle = await Effect.runPromise(makeInMemoryStateStore)
    const env = Layer.mergeAll(handle.layer, ProviderRegistryLayer([prov]))

    // Initial A and B
    const spec1: StackSpec = {
      stack: "s",
      stage: "prod",
      resources: [
        { logicalId: "A", type: "svc", props: { name: "svc-a" } },
        { logicalId: "B", type: "svc", props: { name: "svc-b" } },
      ],
    }
    await runWithEnv(makePlan(spec1).pipe(Effect.flatMap((p) => applyPlan(p, { retry: false }))), env)
    const snap1 = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "prod" }))
    const idA = (snap1.get("A") as ResourceState).instanceId
    const idB = (snap1.get("B") as ResourceState).instanceId

    // Shift: B -> C, A -> B, AND brand new resource reuses FQN A
    const specShift: StackSpec = {
      stack: "s",
      stage: "prod",
      resources: [
        { logicalId: "C", type: "svc", props: { name: "svc-b" }, renamedFrom: renamedFrom("B") },
        { logicalId: "B", type: "svc", props: { name: "svc-a" }, renamedFrom: renamedFrom("A") },
        { logicalId: "A", type: "svc", props: { name: "svc-fresh" } },
      ],
    }
    const shiftPlan = await runWithEnv(makePlan(specShift), env)
    expect(shiftPlan.resources.C?.action).toBe("update")
    expect(shiftPlan.resources.B?.action).toBe("update")
    expect(shiftPlan.resources.A?.action).toBe("create")
    expect(shiftPlan.resources.A?.adoptionBlocked).toBe("migrated-fqn")

    await runWithEnv(applyPlan(shiftPlan, { retry: false }), env)
    const snap2 = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "prod" }))
    expect((snap2.get("C") as ResourceState).instanceId).toBe(idB)
    expect((snap2.get("B") as ResourceState).instanceId).toBe(idA)
    expect((snap2.get("A") as ResourceState).instanceId).not.toBe(idA)
    expect((snap2.get("A") as ResourceState).adoptionBlocked).toBe("migrated-fqn")

    // Swap cycle A <-> B -> RenameCycleError
    const swapExit = await Effect.runPromiseExit(
      makePlan({
        stack: "s",
        stage: "prod",
        resources: [
          { logicalId: "A", type: "svc", props: { name: "x" }, renamedFrom: ["B"] },
          { logicalId: "B", type: "svc", props: { name: "y" }, renamedFrom: ["A"] },
        ],
      }).pipe(Effect.provide(env)),
    )
    expect(expectFailureError(swapExit)._tag).toBe("RenameCycleError")

    // Duplicate former claim -> RenameConflictError
    const conflictExit = await Effect.runPromiseExit(
      makePlan({
        stack: "s",
        stage: "prod",
        resources: [
          { logicalId: "X", type: "svc", props: { name: "x" }, renamedFrom: ["C"] },
          { logicalId: "Y", type: "svc", props: { name: "y" }, renamedFrom: ["C"] },
        ],
      }).pipe(Effect.provide(env)),
    )
    expect(expectFailureError(conflictExit)._tag).toBe("RenameConflictError")
  })
})

describe("crash recovery, cycles, precreate, DeleteInProgress, and provider modes", () => {
  test("recovers interrupted creating, updating, replacing, replaced (+ DeleteInProgress), and deleting rows", async () => {
    const cloud = new Map<string, FakeCloudRecord>([
      ["r-creating", { id: "svc:r-creating:111111", props: { name: "r-creating", v: 1 }, owner: "s/prod", version: 1 }],
      ["r-old-gen", { id: "svc:r-old-gen:old1", props: { name: "r-old-gen" }, owner: "s/prod", version: 1 }],
      ["r-new-gen", { id: "svc:r-new-gen:new1", props: { name: "r-new-gen" }, owner: "s/prod", version: 1 }],
    ])
    const log: string[] = []
    const deleteInProgressFor = new Set<string>(["inst-old-gen"])
    const prov = makeFakeCloudProvider({
      type: "svc",
      replaceOnKeys: ["immutable"],
      cloud,
      log,
      deleteInProgressFor,
    })

    const handle = await Effect.runPromise(makeInMemoryStateStore)
    const scope = { stack: "s", stage: "prod" }

    const creatingRow: CreatingResourceState = {
      kind: "resource",
      status: "creating",
      fqn: "c",
      logicalId: "c",
      resourceType: "svc",
      instanceId: "inst-c",
      providerVersion: 1,
      downstream: [],
      props: { name: "r-creating", v: 1, immutable: "a" },
      bindings: [],
      attr: undefined,
    }
    const updatingRow: UpdatingResourceState = {
      kind: "resource",
      status: "updating",
      fqn: "u",
      logicalId: "u",
      resourceType: "svc",
      instanceId: "inst-u",
      providerVersion: 1,
      downstream: [],
      props: { name: "r-u", v: 2 },
      bindings: [],
      attr: { id: "svc:r-u:1", name: "r-u" },
      adopting: true,
      old: { props: { name: "r-u", v: 1 }, bindings: [], attr: { id: "svc:r-u:1", name: "r-u" } },
    }
    const oldGen: CreatedResourceState = {
      kind: "resource",
      status: "created",
      fqn: "rep",
      logicalId: "rep",
      resourceType: "svc",
      instanceId: "inst-old-gen",
      providerVersion: 1,
      downstream: [],
      props: { name: "r-old-gen" },
      bindings: [],
      attr: { id: "svc:r-old-gen:old1", name: "r-old-gen" },
    }
    const replacedRow: ReplacedResourceState = {
      kind: "resource",
      status: "replaced",
      fqn: "rep",
      logicalId: "rep",
      resourceType: "svc",
      instanceId: "inst-new-gen",
      providerVersion: 1,
      downstream: [],
      props: { name: "r-new-gen" },
      bindings: [],
      attr: { id: "svc:r-new-gen:new1", name: "r-new-gen" },
      old: oldGen,
      deleteFirst: false,
    }
    const deletingRow: DeletingResourceState = {
      kind: "resource",
      status: "deleting",
      fqn: "d",
      logicalId: "d",
      resourceType: "svc",
      instanceId: "inst-d",
      providerVersion: 1,
      downstream: [],
      props: { name: "r-d" },
      bindings: [],
      attr: { id: "svc:r-d:1", name: "r-d" },
    }
    const replacingRow: ReplacingResourceState = {
      kind: "resource",
      status: "replacing",
      fqn: "rpl",
      logicalId: "rpl",
      resourceType: "svc",
      instanceId: "inst-rpl-2",
      providerVersion: 1,
      downstream: [],
      props: { name: "r-rpl-2" },
      bindings: [],
      attr: undefined,
      old: {
        ...oldGen,
        fqn: "rpl",
        logicalId: "rpl",
        instanceId: "inst-rpl-1",
        attr: { id: "svc:r-rpl-1:1", name: "r-rpl-1" },
      },
      deleteFirst: false,
    }

    await Effect.runPromise(
      handle.seed(scope, [creatingRow, updatingRow, replacedRow, deletingRow, replacingRow]),
    )

    const env = Layer.mergeAll(handle.layer, ProviderRegistryLayer([prov]))
    const spec: StackSpec = {
      stack: "s",
      stage: "prod",
      resources: [
        // immutable changed on interrupted creating -> hydrated via read and planned as replace!
        { logicalId: "c", type: "svc", props: { name: "r-creating", v: 1, immutable: "b" } },
        // updating with adopting=true resumes as adopted (olds=undefined)
        { logicalId: "u", type: "svc", props: { name: "r-u", v: 2 } },
        // replaced row drains old gen; DeleteInProgress leaves it as replaced for next apply
        { logicalId: "rep", type: "svc", props: { name: "r-new-gen" } },
        // deleting row re-declared -> recovers as create reusing inst-d
        { logicalId: "d", type: "svc", props: { name: "r-d" } },
        // replacing row resumes with same inst-rpl-2
        { logicalId: "rpl", type: "svc", props: { name: "r-rpl-2" } },
      ],
    }

    const plan = await runWithEnv(makePlan(spec), env)
    expect(plan.resources.c?.action).toBe("replace")
    expect(plan.resources.u?.action).toBe("adopted")
    expect(plan.resources.rep?.action).toBe("replace")
    expect(plan.resources.d?.action).toBe("create")
    expect(plan.resources.rpl?.action).toBe("replace")

    await runWithEnv(applyPlan(plan, { retry: false }), env)
    const snapAfter1 = await Effect.runPromise(handle.snapshot(scope))
    expect((snapAfter1.get("u") as ResourceState).status).toBe("updated")
    expect((snapAfter1.get("d") as ResourceState).instanceId).toBe("inst-d")
    expect((snapAfter1.get("rpl") as ResourceState).instanceId).toBe("inst-rpl-2")
    expect((snapAfter1.get("rpl") as ResourceState).status).toBe("created")
    // DeleteInProgress left `rep` in `replaced` state with `inst-old-gen` intact
    expect((snapAfter1.get("rep") as ResourceState).status).toBe("replaced")

    // Next apply after DeleteInProgress clears collapses `rep` -> `created`
    deleteInProgressFor.clear()
    const plan2 = await runWithEnv(makePlan(spec), env)
    await runWithEnv(applyPlan(plan2, { retry: false }), env)
    const snapAfter2 = await Effect.runPromise(handle.snapshot(scope))
    expect((snapAfter2.get("rep") as ResourceState).status).toBe("created")
  })

  test("rejects prop cycles & unsatisfiable binding cycles; resolves precreate binding cycle + Phase 3 convergence", async () => {
    const cloud = new Map<string, FakeCloudRecord>()
    const log: string[] = []
    const noPrecreate = makeFakeCloudProvider({ type: "plain", cloud, log })
    const withPrecreate = makeFakeCloudProvider({
      type: "worker",
      supportsPrecreate: true,
      cloud,
      log,
    })
    const handle = await Effect.runPromise(makeInMemoryStateStore)
    const env = Layer.mergeAll(handle.layer, ProviderRegistryLayer([noPrecreate, withPrecreate]))

    // 1. Direct prop cycle -> DeclarationCycleError
    const propCycleExit = await Effect.runPromiseExit(
      makePlan({
        stack: "s",
        stage: "prod",
        resources: [
          { logicalId: "a", type: "plain", props: { ref: prop(resourceOutput("b"), "id") } },
          { logicalId: "b", type: "plain", props: { ref: prop(resourceOutput("a"), "id") } },
        ],
      }).pipe(Effect.provide(env)),
    )
    expect(expectFailureError(propCycleExit)._tag).toBe("DeclarationCycleError")

    // 2. RefExpr prop cycle -> RefCycleError
    const refCycleExit = await Effect.runPromiseExit(
      makePlan({
        stack: "s",
        stage: "prod",
        resources: [
          { logicalId: "a", type: "plain", props: { ref: prop(refOutput("b"), "id") } },
          { logicalId: "b", type: "plain", props: { ref: prop(refOutput("a"), "id") } },
        ],
      }).pipe(Effect.provide(env)),
    )
    expect(expectFailureError(refCycleExit)._tag).toBe("RefCycleError")

    // 3. Binding cycle without precreate -> UnsatisfiedResourceCycle
    const unsatExit = await Effect.runPromiseExit(
      makePlan({
        stack: "s",
        stage: "prod",
        resources: [
          {
            logicalId: "a",
            type: "plain",
            props: { name: "a" },
            bindings: [{ sid: "to-b", tag: "link", data: prop(resourceOutput("b"), "id") }],
          },
          {
            logicalId: "b",
            type: "plain",
            props: { name: "b" },
            bindings: [{ sid: "to-a", tag: "link", data: prop(resourceOutput("a"), "id") }],
          },
        ],
      }).pipe(Effect.provide(env)),
    )
    expect(expectFailureError(unsatExit)._tag).toBe("UnsatisfiedResourceCycle")

    // 4. Binding cycle WITH precreate succeeds, runs precreate, converges, and preserves refs
    const cycleSpec: StackSpec = {
      stack: "s",
      stage: "prod",
      resources: [
        {
          logicalId: "w1",
          type: "worker",
          props: { name: "w1" },
          bindings: [{ sid: "peer", tag: "rpc", data: prop(resourceOutput("w2"), "id") }],
        },
        {
          logicalId: "w2",
          type: "worker",
          props: { name: "w2" },
          bindings: [{ sid: "peer", tag: "rpc", data: prop(resourceOutput("w1"), "id") }],
        },
      ],
    }
    const cyclePlan = await runWithEnv(makePlan(cycleSpec), env)
    expect(cyclePlan.cycleMembers.has("w1")).toBe(true)
    expect(cyclePlan.cycleMembers.has("w2")).toBe(true)

    await runWithEnv(applyPlan(cyclePlan, { retry: false }), env)
    expect(log.some((l) => l === "precreate:w1" || l === "precreate:w2")).toBe(true)
    const snap = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "prod" }))
    const w1 = snap.get("w1") as ResourceState
    const w2 = snap.get("w2") as ResourceState
    expect(w1.bindings[0]?.data).toBe(w2.attr?.id)
    expect(w2.bindings[0]?.data).toBe(w1.attr?.id)
    expect(w1.refs?.bindings?.peer?.[0]?.fqn).toBe("w2")
  })

  test("dual providerMode local <-> live forces replace; aliases migrate type without replace; filtered destroy rejected", async () => {
    const cloud = new Map<string, FakeCloudRecord>()
    const log: string[] = []
    const dual = makeFakeCloudProvider({
      type: "queue-v2",
      aliases: ["queue-v1"],
      dualMode: true,
      cloud,
      log,
    })
    const handle = await Effect.runPromise(makeInMemoryStateStore)
    const baseEnv = Layer.mergeAll(handle.layer, ProviderRegistryLayer([dual]))

    // Seed legacy queue-v1 row in live mode
    const specLocal: StackSpec = {
      stack: "s",
      stage: "dev",
      resources: [{ logicalId: "q", type: "queue-v2", props: { name: "jobs" } }],
    }
    await runWithEnv(
      makePlan(specLocal).pipe(
        Effect.flatMap((p) => applyPlan(p, { retry: false })),
        Effect.provide(DefaultProviderModeLayer("local")),
      ),
      baseEnv,
    )
    const snapLocal = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "dev" }))
    expect((snapLocal.get("q") as ResourceState).providerMode).toBe("local")

    // Switch default mode local -> live forces replace (deleteFirst: false)
    const switchPlan = await runWithEnv(
      makePlan(specLocal).pipe(Effect.provide(DefaultProviderModeLayer("live"))),
      baseEnv,
    )
    expect(switchPlan.resources.q?.action).toBe("replace")
    expect(switchPlan.resources.q?.action === "replace" && switchPlan.resources.q.deleteFirst).toBe(
      false,
    )

    // Filtered destroy rejected with InvalidResourceSelection
    const badDestroy = await Effect.runPromiseExit(
      makeDestroyPlan({ stack: "s", stage: "dev" }, { include: ["q"] }).pipe(Effect.provide(baseEnv)),
    )
    expect(expectFailureError(badDestroy)._tag).toBe("InvalidResourceSelection")

    // Legacy alias migration: seed `queue-v1` row and deploy `queue-v2` -> noop metadata update (no replace!)
    const legacyRow: CreatedResourceState = {
      kind: "resource",
      status: "created",
      fqn: "legacy-q",
      logicalId: "legacy-q",
      resourceType: "queue-v1",
      instanceId: "inst-legacy",
      providerVersion: 0,
      downstream: [],
      props: { name: "legacy-jobs" },
      bindings: [],
      attr: { id: "queue-v1:legacy-jobs:1", name: "legacy-jobs" },
      providerMode: "live",
    }
    await Effect.runPromise(handle.seed({ stack: "s", stage: "alias" }, [legacyRow]))
    const aliasPlan = await runWithEnv(
      makePlan({
        stack: "s",
        stage: "alias",
        resources: [{ logicalId: "legacy-q", type: "queue-v2", props: { name: "legacy-jobs" } }],
      }).pipe(Effect.provide(DefaultProviderModeLayer("live"))),
      baseEnv,
    )
    expect(aliasPlan.resources["legacy-q"]?.action).toBe("noop")
    await runWithEnv(applyPlan(aliasPlan, { retry: false }), baseEnv)
    const snapAlias = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "alias" }))
    expect((snapAlias.get("legacy-q") as ResourceState).resourceType).toBe("queue-v2")
    expect((snapAlias.get("legacy-q") as ResourceState).instanceId).toBe("inst-legacy")

    // Zombie row with unregistered provider -> MissingProviderError
    await Effect.runPromise(
      handle.seed(
        { stack: "s", stage: "zombie" },
        [{ ...legacyRow, fqn: "ghost", logicalId: "ghost", resourceType: "unregistered:thing" }],
      ),
    )
    const zombieExit = await Effect.runPromiseExit(
      makePlan({ stack: "s", stage: "zombie", resources: [] }).pipe(Effect.provide(baseEnv)),
    )
    expect(expectFailureError(zombieExit)._tag).toBe("MissingProviderError")
  })

  test("failure isolation, DestroyError blocked downstream, and cached Actions", async () => {
    const cloud = new Map<string, FakeCloudRecord>()
    const log: string[] = []
    const failDeleteFor = new Set<string>(["child"])
    const prov = makeFakeCloudProvider({ type: "node", cloud, log, failDeleteFor })
    const handle = await Effect.runPromise(makeInMemoryStateStore)
    const env = Layer.mergeAll(handle.layer, ProviderRegistryLayer([prov]))

    let actionRuns = 0
    const spec: StackSpec = {
      stack: "s",
      stage: "prod",
      resources: [
        { logicalId: "parent", type: "node", props: { name: "p" } },
        {
          logicalId: "child",
          type: "node",
          props: { name: "c", parentId: prop(resourceOutput("parent"), "id") },
        },
      ],
      actions: [
        {
          logicalId: "seed",
          type: "task:seed",
          input: { target: prop(resourceOutput("child"), "id") },
          run: (input) =>
            Effect.sync(() => {
              actionRuns += 1
              return { seeded: input }
            }),
        },
      ],
    }

    // Apply #1 runs action once
    await runWithEnv(makePlan(spec).pipe(Effect.flatMap((p) => applyPlan(p, { retry: false }))), env)
    expect(actionRuns).toBe(1)

    // Apply #2 caches action via inputHash -> noop
    const plan2 = await runWithEnv(makePlan(spec), env)
    expect(plan2.actions.seed?.action).toBe("noop")
    await runWithEnv(applyPlan(plan2, { retry: false }), env)
    expect(actionRuns).toBe(1)

    // Destroy fails on `child`, blocks `parent` from deleting, and raises DestroyError
    const dPlan = await runWithEnv(makeDestroyPlan({ stack: "s", stage: "prod" }), env)
    const dExit = await Effect.runPromiseExit(
      applyPlan(dPlan, { retry: false }).pipe(Effect.provide(env)),
    )
    const err = expectFailureError(dExit) as {
      _tag?: string
      failures?: readonly { fqn: string }[]
      blocked?: readonly { fqn: string; blockedBy: readonly string[] }[]
    }
    expect(err._tag).toBe("DestroyError")
    expect(err.failures?.map((f) => f.fqn)).toEqual(["child"])
    expect(err.blocked).toEqual([{ fqn: "parent", blockedBy: ["child"] }])
    // `parent` is still safely alive in cloud!
    expect(cloud.has("p")).toBe(true)
  })

  test("rejects orphan still referenced, RenameTypeMismatchError, interrupted-migration leftovers, and filtered boundary hazards", async () => {
    const cloud = new Map<string, FakeCloudRecord>()
    const log: string[] = []
    const provA = makeFakeCloudProvider({ type: "svcA", replaceOnKeys: ["gen"], cloud, log })
    const provB = makeFakeCloudProvider({ type: "svcB", cloud, log })
    const handle = await Effect.runPromise(makeInMemoryStateStore)
    const env = Layer.mergeAll(handle.layer, ProviderRegistryLayer([provA, provB]))

    // 1. Seed parent + child; removing parent while child still references it -> DeleteResourceHasDownstreamDependencies
    await runWithEnv(
      makePlan({
        stack: "s",
        stage: "g",
        resources: [
          { logicalId: "parent", type: "svcA", props: { name: "p", gen: 1 } },
          {
            logicalId: "child",
            type: "svcB",
            props: { name: "c", pid: prop(resourceOutput("parent"), "id") },
          },
        ],
      }).pipe(Effect.flatMap((p) => applyPlan(p, { retry: false }))),
      env,
    )

    const orphanRefExit = await Effect.runPromiseExit(
      makePlan({
        stack: "s",
        stage: "g",
        resources: [
          {
            logicalId: "child",
            type: "svcB",
            props: { name: "c", pid: prop(resourceOutput("parent"), "id") },
          },
        ],
      }).pipe(Effect.provide(env)),
    )
    expect(expectFailureError(orphanRefExit)._tag).toBe("DeleteResourceHasDownstreamDependencies")

    // 2. Filtered deploy replacing `parent` while `child` is unselected -> UnsafeSelectionBoundary
    const boundaryExit = await Effect.runPromiseExit(
      makePlan(
        {
          stack: "s",
          stage: "g",
          resources: [
            { logicalId: "parent", type: "svcA", props: { name: "p", gen: 2 } },
            {
              logicalId: "child",
              type: "svcB",
              props: { name: "c", pid: prop(resourceOutput("parent"), "id") },
            },
          ],
        },
        { include: ["parent"] },
      ).pipe(Effect.provide(env)),
    )
    expect(expectFailureError(boundaryExit)._tag).toBe("UnsafeSelectionBoundary")

    // 3. RenameTypeMismatchError: renaming svcB onto an existing svcA FQN
    const mismatchExit = await Effect.runPromiseExit(
      makePlan({
        stack: "s",
        stage: "g",
        resources: [
          { logicalId: "parent", type: "svcB", props: { name: "c" }, renamedFrom: ["child"] },
        ],
      }).pipe(Effect.provide(env)),
    )
    expect(expectFailureError(mismatchExit)._tag).toBe("RenameTypeMismatchError")

    // 4. Interrupted migration leftover cleanup (two rows with same instanceId -> old dropped state-only)
    const snap = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "g" }))
    const parentRow = snap.get("parent") as CreatedResourceState
    await Effect.runPromise(
      handle.seed({ stack: "s", stage: "g" }, [
        { ...parentRow, fqn: "old-parent", logicalId: "old-parent" },
      ]),
    )
    log.length = 0
    const cleanupPlan = await runWithEnv(
      makePlan({
        stack: "s",
        stage: "g",
        resources: [
          { logicalId: "parent", type: "svcA", props: { name: "p", gen: 1 }, renamedFrom: ["old-parent"] },
          {
            logicalId: "child",
            type: "svcB",
            props: { name: "c", pid: prop(resourceOutput("parent"), "id") },
          },
        ],
      }),
      env,
    )
    expect(cleanupPlan.deletions["old-parent"]).toBeUndefined()
    await runWithEnv(applyPlan(cleanupPlan, { retry: false }), env)
    const snapClean = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "g" }))
    expect(snapClean.has("old-parent")).toBe(false)
    expect(log.filter((l) => l.startsWith("delete:"))).toEqual([])
  })

  test("handles historical downstream cycles during Phase 2 deletion without deadlocking and defers upstream deletes while downstream .old is DeleteInProgress", async () => {
    const cloud = new Map<string, FakeCloudRecord>([
      ["a", { id: "svc:a:1", props: { name: "a" }, owner: "s/cyc", version: 1 }],
      ["b", { id: "svc:b:1", props: { name: "b" }, owner: "s/cyc", version: 1 }],
      ["up", { id: "svc:up:1", props: { name: "up" }, owner: "s/dip", version: 1 }],
      ["dn-old1", { id: "svc:dn:old1", props: { name: "dn-old1" }, owner: "s/dip", version: 1 }],
      ["dn-old2", { id: "svc:dn:old2", props: { name: "dn-old2" }, owner: "s/dip", version: 1 }],
      ["dn-cur", { id: "svc:dn:cur", props: { name: "dn-cur" }, owner: "s/dip", version: 1 }],
    ])
    const log: string[] = []
    const dip = new Set<string>(["inst-dn-old1"])
    const prov = makeFakeCloudProvider({ type: "svc", cloud, log, deleteInProgressFor: dip })
    const handle = await Effect.runPromise(makeInMemoryStateStore)
    const env = Layer.mergeAll(handle.layer, ProviderRegistryLayer([prov]))

    // 1. Historical mutual downstream cycle A <-> B deletes cleanly without deadlocking
    await Effect.runPromise(
      handle.seed({ stack: "s", stage: "cyc" }, [
        {
          kind: "resource",
          status: "created",
          fqn: "a",
          logicalId: "a",
          resourceType: "svc",
          instanceId: "inst-a",
          providerVersion: 1,
          downstream: ["b"],
          props: { name: "a" },
          bindings: [],
          attr: { id: "svc:a:1", name: "a" },
        },
        {
          kind: "resource",
          status: "created",
          fqn: "b",
          logicalId: "b",
          resourceType: "svc",
          instanceId: "inst-b",
          providerVersion: 1,
          downstream: ["a"],
          props: { name: "b" },
          bindings: [],
          attr: { id: "svc:b:1", name: "b" },
        },
      ]),
    )
    const cycDestroy = await runWithEnv(makeDestroyPlan({ stack: "s", stage: "cyc" }), env)
    await runWithEnv(applyPlan(cycDestroy, { retry: false }), env)
    expect((await Effect.runPromise(handle.snapshot({ stack: "s", stage: "cyc" }))).size).toBe(0)

    // 2. Upstream `up` stays deferred (NOT prematurely deleted and NOT failed/blocked!) while `dn`'s old1 is DeleteInProgress
    const dnOld2: CreatedResourceState = {
      kind: "resource",
      status: "created",
      fqn: "dn",
      logicalId: "dn",
      resourceType: "svc",
      instanceId: "inst-dn-old2",
      providerVersion: 1,
      downstream: [],
      props: { name: "dn-old2" },
      bindings: [],
      attr: { id: "svc:dn:old2", name: "dn-old2" },
    }
    const dnOld1: ReplacedResourceState = {
      kind: "resource",
      status: "replaced",
      fqn: "dn",
      logicalId: "dn",
      resourceType: "svc",
      instanceId: "inst-dn-old1",
      providerVersion: 1,
      downstream: [],
      props: { name: "dn-old1" },
      bindings: [],
      attr: { id: "svc:dn:old1", name: "dn-old1" },
      old: dnOld2,
      deleteFirst: false,
    }
    const dnCur: ReplacedResourceState = {
      kind: "resource",
      status: "replaced",
      fqn: "dn",
      logicalId: "dn",
      resourceType: "svc",
      instanceId: "inst-dn-cur",
      providerVersion: 1,
      downstream: [],
      props: { name: "dn-cur" },
      bindings: [],
      attr: { id: "svc:dn:cur", name: "dn-cur" },
      old: dnOld1,
      deleteFirst: false,
    }
    await Effect.runPromise(
      handle.seed({ stack: "s", stage: "dip" }, [
        {
          kind: "resource",
          status: "created",
          fqn: "up",
          logicalId: "up",
          resourceType: "svc",
          instanceId: "inst-up",
          providerVersion: 1,
          downstream: ["dn"],
          props: { name: "up" },
          bindings: [],
          attr: { id: "svc:up:1", name: "up" },
        },
        dnCur,
      ]),
    )

    // Removing `up` while `dn` stays declared and drains its .old chain:
    // `dn-old1` returns DeleteInProgress -> `up` must remain deferred (NOT deleted, NOT hard-failed!)
    const dipPlan = await runWithEnv(
      makePlan({
        stack: "s",
        stage: "dip",
        resources: [{ logicalId: "dn", type: "svc", props: { name: "dn-cur" } }],
      }),
      env,
    )
    const dipRes = await runWithEnv(applyPlan(dipPlan, { retry: false }), env)
    expect(dipRes.statuses.up).not.toBe("fail")
    expect(cloud.has("up")).toBe(true) // NOT prematurely deleted!
  })
})
