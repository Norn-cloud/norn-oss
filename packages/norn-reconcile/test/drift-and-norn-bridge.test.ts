import { describe, expect, test } from "bun:test"
import { Cause, Duration, Effect, Exit, Fiber, Layer, Random } from "effect"
import {
  applyPlan,
  createReconcilePerformer,
  createReconcilerActor,
  defineProvider,
  makeInMemoryStateStore,
  makeNornCellStateStore,
  makePlan,
  mapOutput,
  planDrift,
  prop,
  ProviderRegistryLayer,
  repairDrift,
  resourceOutput,
  StateAccessLayer,
  Unowned,
  type CreatedResourceState,
  type CreatingResourceState,
  type NornCellEntityAdapter,
  type ReconcileEvent,
  type StackSpec,
} from "../src/index.ts"

function expectFailureError(exit: Exit.Exit<unknown, unknown>): Record<string, unknown> {
  expect(Exit.isFailure(exit)).toBe(true)
  if (!Exit.isFailure(exit)) {
    throw new Error("expected failure exit")
  }
  return Cause.squash(exit.cause) as Record<string, unknown>
}

describe("Drift detection, preview, and two-phase repair with reference patching", () => {
  test("detectDrift is strictly read-only, skips unstable/unreadable, strips Unowned tag drift, and repairDrift patches direct refs while refusing stale computed refs", async () => {
    const cloud = new Map<string, Record<string, unknown>>()
    let idSeq = 0
    const reconcileLog: string[] = []

    const makeProv = (type: string, readable = true) =>
      defineProvider<Record<string, unknown>, Record<string, unknown>>({
        type,
        version: 1,
        read: readable
          ? (input) =>
              Effect.sync(() => {
                const key = String(input.olds?.name ?? input.output?.name ?? input.fqn)
                const live = cloud.get(key)
                if (live === undefined) return undefined
                // Simulate drifted tags returning Unowned so Drift strips Unowned and repairs!
                if (live.tagDrifted === true) {
                  return Unowned(live)
                }
                return live
              })
          : undefined,
        reconcile: (input) =>
          Effect.sync(() => {
            const key = String(input.news.name ?? input.fqn)
            reconcileLog.push(
              `${input.fqn}:${input.op}:out=${input.output === undefined ? "none" : String(input.output.id)}:b=${input.bindings.length}`,
            )
            const id =
              input.output !== undefined && typeof input.output.id === "string"
                ? input.output.id
                : `${type}-${++idSeq}-${input.instanceId.slice(0, 6)}`
            const next: Record<string, unknown> = {
              id,
              ...input.news,
              bindings: input.bindings.map((b) => ({ sid: b.sid, data: b.data })),
            }
            cloud.set(key, next)
            return next
          }),
        delete: (input) =>
          Effect.sync(() => {
            cloud.delete(String(input.output.name ?? input.fqn))
          }),
      })

    const handle = await Effect.runPromise(makeInMemoryStateStore)
    const env = Layer.mergeAll(
      handle.layer,
      ProviderRegistryLayer([makeProv("db"), makeProv("app"), makeProv("blind", false)]),
    )

    // 1. Deploy initial stack: db -> app (direct ref in props + binding), plus blind (unreadable)
    const spec: StackSpec = {
      stack: "s",
      stage: "prod",
      resources: [
        { logicalId: "db", type: "db", props: { name: "db-1", tier: "gold" } },
        {
          logicalId: "app",
          type: "app",
          props: {
            name: "app-1",
            dbId: prop(resourceOutput("db"), "id"),
          },
          bindings: [
            { sid: "db-bind", tag: "db", data: { targetId: prop(resourceOutput("db"), "id") } },
          ],
        },
        { logicalId: "blind", type: "blind", props: { name: "blind-1" } },
      ],
    }

    await Effect.runPromise(
      makePlan(spec).pipe(
        Effect.flatMap((p) => applyPlan(p, { retry: false })),
        Effect.provide(env),
        Random.withSeed(11),
      ),
    )

    // Seed an unstable creating row to verify skip="unstable"
    const unstableRow: CreatingResourceState = {
      kind: "resource",
      status: "creating",
      fqn: "wip",
      logicalId: "wip",
      resourceType: "db",
      instanceId: "inst-wip",
      providerVersion: 1,
      downstream: [],
      props: { name: "wip" },
      bindings: [],
      attr: undefined,
    }
    await Effect.runPromise(handle.seed({ stack: "s", stage: "prod" }, [unstableRow]))

    const snapBefore = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "prod" }))
    const oldDbId = (snapBefore.get("db") as CreatedResourceState).attr.id
    const oldDbInstanceId = (snapBefore.get("db") as CreatedResourceState).instanceId

    // Mutate cloud out-of-band: delete db-1 (missing!) and tamper with app-1 tags (drifted + Unowned!)
    cloud.delete("db-1")
    const liveApp = cloud.get("app-1")!
    cloud.set("app-1", { ...liveApp, tagDrifted: true, tier: "tampered" })

    // 2. Read-only detectDrift + planDrift
    const preview = await Effect.runPromise(
      planDrift({ stack: "s", stage: "prod", retry: false }).pipe(Effect.provide(env)),
    )
    expect(preview.result.dryRun).toBe(true)
    expect(preview.result.missingCount).toBe(1)
    expect(preview.result.driftedCount).toBe(1)
    expect(preview.result.skippedCount).toBe(2)
    expect(preview.nodes.db?.action).toBe("create")
    expect(preview.nodes.app?.action).toBe("update")
    expect(preview.result.entries.wip?.skip).toBe("unstable")
    expect(preview.result.entries.blind?.skip).toBe("unreadable")

    // 3. repairDrift recreates db (reusing instanceId!) and patches app's direct props + binding ref!
    reconcileLog.length = 0
    const repaired = await Effect.runPromise(
      repairDrift({ stack: "s", stage: "prod", retry: false }).pipe(Effect.provide(env)),
    )
    expect(repaired.recreatedCount).toBe(1)
    expect(repaired.repairedCount).toBe(1)

    const snapAfter = await Effect.runPromise(handle.snapshot({ stack: "s", stage: "prod" }))
    const dbAfter = snapAfter.get("db") as CreatedResourceState
    const appAfter = snapAfter.get("app") as CreatedResourceState
    expect(dbAfter.instanceId).toBe(oldDbInstanceId)
    expect(dbAfter.attr.id).not.toBe(oldDbId)
    // Consumer direct prop AND binding ref were both patched to the fresh DB ID!
    expect((appAfter.props as Record<string, unknown>).dbId).toBe(dbAfter.attr.id)
    expect((appAfter.bindings[0]?.data as Record<string, unknown> | undefined)?.targetId).toBe(
      dbAfter.attr.id,
    )

    // 4. Undrifted downstream consumer MUST still be patched when upstream `db` is recreated!
    const specUndrifted: StackSpec = {
      stack: "s-undrifted",
      stage: "prod",
      resources: [
        { logicalId: "db", type: "db", props: { name: "db-u" } },
        {
          logicalId: "app",
          type: "app",
          props: { name: "app-u", dbId: prop(resourceOutput("db"), "id") },
        },
      ],
    }
    await Effect.runPromise(
      makePlan(specUndrifted).pipe(
        Effect.flatMap((p) => applyPlan(p, { retry: false })),
        Effect.provide(env),
        Random.withSeed(19),
      ),
    )
    // Delete ONLY db-u; leave app-u completely untouched/undrifted!
    cloud.delete("db-u")
    const repairedUndrifted = await Effect.runPromise(
      repairDrift({ stack: "s-undrifted", stage: "prod", retry: false }).pipe(Effect.provide(env)),
    )
    expect(repairedUndrifted.recreatedCount).toBe(1)
    expect(repairedUndrifted.repairedCount).toBe(1)
    const snapUndrifted = await Effect.runPromise(
      handle.snapshot({ stack: "s-undrifted", stage: "prod" }),
    )
    const dbU = snapUndrifted.get("db") as CreatedResourceState
    const appU = snapUndrifted.get("app") as CreatedResourceState
    expect((appU.props as Record<string, unknown>).dbId).toBe(dbU.attr.id)

    // 5. Computed reference (`mapOutput`) against a recreated resource raises DriftStaleReferenceError
    // even when the consumer itself was NOT tampered with!
    const specComputed: StackSpec = {
      stack: "s2",
      stage: "prod",
      resources: [
        { logicalId: "db", type: "db", props: { name: "db-2" } },
        {
          logicalId: "worker",
          type: "app",
          props: {
            name: "worker-2",
            url: mapOutput(prop<string>(resourceOutput("db"), "id"), (id) => `postgres://${id}`),
          },
        },
      ],
    }
    await Effect.runPromise(
      makePlan(specComputed).pipe(
        Effect.flatMap((p) => applyPlan(p, { retry: false })),
        Effect.provide(env),
        Random.withSeed(12),
      ),
    )
    cloud.delete("db-2")

    const staleExit = await Effect.runPromiseExit(
      repairDrift({ stack: "s2", stage: "prod", retry: false }).pipe(Effect.provide(env)),
    )
    expect(expectFailureError(staleExit)._tag).toBe("DriftStaleReferenceError")
  })
})

describe("Norn native bridges: NornCellStateStore, ReconcilePerformer, and ReconcilerActor", () => {
  function makeInMemoryCellAdapter(): {
    readonly adapter: NornCellEntityAdapter
    readonly table: Map<string, unknown>
  } {
    const table = new Map<string, unknown>()
    const adapter: NornCellEntityAdapter = {
      listKeys: (prefix) =>
        Effect.sync(() => [...table.keys()].filter((k) => k.startsWith(prefix)).sort()),
      getRecord: (key) => Effect.sync(() => table.get(key)),
      putRecord: (key, value) =>
        Effect.sync(() => {
          table.set(key, structuredClone(value))
        }),
      deleteRecord: (key) =>
        Effect.sync(() => {
          table.delete(key)
        }),
    }
    return { adapter, table }
  }

  test("NornCellStateStore persists canonical rows, enforces read-only, and integrates with ReconcilePerformer", async () => {
    const { adapter, table } = makeInMemoryCellAdapter()
    const cellStore = makeNornCellStateStore(adapter)
    const cloud = new Map<string, Record<string, unknown>>()

    let transientFail = false
    const prov = defineProvider<Record<string, unknown>, Record<string, unknown>>({
      type: "polar:product",
      read: (input) => Effect.sync(() => cloud.get(String(input.olds?.slug ?? input.output?.slug))),
      reconcile: (input) =>
        Effect.suspend(() => {
          if (transientFail) {
            return Effect.fail(new Error("upstream 503"))
          }
          const slug = String(input.news.slug)
          const attr = { id: `prod_${slug}`, slug, priceCents: input.news.priceCents }
          cloud.set(slug, attr)
          return Effect.succeed(attr)
        }),
      delete: (input) =>
        Effect.sync(() => {
          cloud.delete(String(input.output.slug))
        }),
    })

    const env = Layer.mergeAll(cellStore.layer, ProviderRegistryLayer([prov]))
    let currentSpec: StackSpec = {
      stack: "erp",
      stage: "prod",
      resources: [
        {
          logicalId: "pro-plan",
          type: "polar:product",
          props: { slug: "pro", priceCents: 4900 },
          removalPolicy: "protect",
        },
      ],
    }

    const performer = createReconcilePerformer({
      id: "norn.reconcile",
      version: "1.0.0",
      manifest: `sha256:${"a".repeat(64)}`,
      resolveSpec: () => Effect.succeed(currentSpec),
      applyOptions: { retry: false },
    })

    const ctx = {
      operationId: "op-1",
      tenant: "org_norn",
      world: "main",
      run: { runId: "run-1", generation: 1 },
      attempt: 1,
      deadlineMillis: 9999999999,
      fencing: { token: "fence-1", issuedAtMillis: 1 },
      signal: new AbortController().signal,
    }

    // 1. Read-only cell enforcement test
    const roExit = await Effect.runPromiseExit(
      cellStore.store
        .setOutput({ stack: "erp", stage: "prod", value: 1 })
        .pipe(Effect.provide(StateAccessLayer("read-only"))),
    )
    expect(expectFailureError(roExit)._tag).toBe("ReadOnlyStateError")

    // 2. Plan & Apply via performer
    const planSummary = await Effect.runPromise(
      performer.execute({ op: "plan", stack: "erp", stage: "prod" }, ctx).pipe(
        Effect.provide(env),
        Random.withSeed(1),
      ),
    )
    expect(planSummary.plannedResources).toBe(1)
    expect(table.size).toBe(0)

    const applySummary = await Effect.runPromise(
      performer.execute({ op: "apply", stack: "erp", stage: "prod" }, ctx).pipe(
        Effect.provide(env),
        Random.withSeed(1),
      ),
    )
    expect(applySummary.plannedResources).toBe(1)
    expect(applySummary.eventCount).toBeGreaterThan(0)
    expect(table.has("reconcile/erp/prod/row/pro-plan")).toBe(true)

    // 3. Domain refusal (`ProtectedResource`) maps cleanly to `ReconcilePerformerError`
    const destroyExit = await Effect.runPromiseExit(
      performer.execute({ op: "destroy", stack: "erp", stage: "prod" }, ctx).pipe(
        Effect.provide(env),
      ),
    )
    const domainErr = expectFailureError(destroyExit)
    expect(domainErr._tag).toBe("ReconcilePerformerError")
    expect(domainErr.code).toBe("reconcile.ProtectedResource")

    // 4. Transient provider crash propagates RAW (not wrapped as terminal domain refusal)
    transientFail = true
    currentSpec = {
      ...currentSpec,
      resources: [
        {
          logicalId: "pro-plan",
          type: "polar:product",
          props: { slug: "pro", priceCents: 5900 },
          removalPolicy: "protect",
        },
      ],
    }
    const crashExit = await Effect.runPromiseExit(
      performer.execute({ op: "apply", stack: "erp", stage: "prod" }, ctx).pipe(
        Effect.provide(env),
      ),
    )
    const rawCrash = expectFailureError(crashExit)
    expect(rawCrash._tag).not.toBe("ReconcilePerformerError")
    expect(String(rawCrash.message)).toContain("upstream 503")
  })

  test("ReconcilerActor serializes concurrent applies, enforces fencing epochs, and broadcasts live events", async () => {
    const handle = await Effect.runPromise(makeInMemoryStateStore)
    let activeCount = 0
    let maxConcurrent = 0

    const slowProv = defineProvider<Record<string, unknown>, Record<string, unknown>>({
      type: "slow",
      reconcile: (input) =>
        Effect.gen(function* () {
          activeCount += 1
          maxConcurrent = Math.max(maxConcurrent, activeCount)
          yield* Effect.sleep(Duration.millis(15))
          activeCount -= 1
          return { id: String(input.news.v) }
        }),
      delete: () => Effect.void,
    })

    const env = Layer.mergeAll(handle.layer, ProviderRegistryLayer([slowProv]))
    const actor = await Effect.runPromise(createReconcilerActor("reconcile/erp/prod"))

    const seenEvents: ReconcileEvent[] = []
    const unsub = await Effect.runPromise(
      actor.subscribe((ev) => {
        seenEvents.push(ev)
      }),
    )

    // Launch two concurrent applies — single-writer semaphore guarantees maxConcurrent === 1
    const [r1, r2] = await Effect.runPromise(
      Effect.gen(function* () {
        const f1 = yield* Effect.forkChild(
          actor.apply(
            {
              stack: "erp",
              stage: "prod",
              resources: [{ logicalId: "x", type: "slow", props: { v: 1 } }],
            },
            { fencing: { epoch: 1, token: "t1" }, apply: { retry: false } },
          ),
        )
        const f2 = yield* Effect.forkChild(
          actor.apply(
            {
              stack: "erp",
              stage: "prod",
              resources: [{ logicalId: "x", type: "slow", props: { v: 2 } }],
            },
            { fencing: { epoch: 2, token: "t2" }, apply: { retry: false } },
          ),
        )
        return [yield* Fiber.join(f1), yield* Fiber.join(f2)] as const
      }).pipe(Effect.provide(env), Random.withSeed(3)),
    )

    expect(r1.result.statuses.x).toBeDefined()
    expect(r2.result.statuses.x).toBeDefined()
    expect(maxConcurrent).toBe(1)
    expect(seenEvents.length).toBeGreaterThan(0)

    // Stale fencing epoch rejected with FencingMismatchError
    const staleExit = await Effect.runPromiseExit(
      actor
        .apply(
          {
            stack: "erp",
            stage: "prod",
            resources: [{ logicalId: "x", type: "slow", props: { v: 3 } }],
          },
          { fencing: { epoch: 1, token: "stale" }, apply: { retry: false } },
        )
        .pipe(Effect.provide(env)),
    )
    expect(expectFailureError(staleExit)._tag).toBe("FencingMismatchError")

    const st = await Effect.runPromise(actor.status)
    expect(st.busy).toBe(false)
    expect(st.lastEpoch).toBe(2)
    expect(st.totalRuns).toBe(2)

    // Unsubscribe is an Effect (zero Effect.runSync inside actor!)
    const countBeforeUnsub = seenEvents.length
    await Effect.runPromise(unsub)
    await Effect.runPromise(
      actor
        .driftDetect({ stack: "erp", stage: "prod", retry: false })
        .pipe(Effect.provide(env)),
    )
    expect(seenEvents.length).toBe(countBeforeUnsub)

    // Throwing subscriber must be isolated and counted without aborting apply; conflicting token rejected
    const badUnsub = await Effect.runPromise(
      actor.subscribe(() => {
        throw new Error("subscriber boom")
      }),
    )
    const tokenMismatch = await Effect.runPromiseExit(
      actor
        .apply(
          {
            stack: "erp",
            stage: "prod",
            resources: [{ logicalId: "x", type: "slow", props: { v: 4 } }],
          },
          { fencing: { epoch: 2, token: "wrong-token" }, apply: { retry: false } },
        )
        .pipe(Effect.provide(env)),
    )
    expect(expectFailureError(tokenMismatch)._tag).toBe("FencingMismatchError")

    await Effect.runPromise(
      actor
        .apply(
          {
            stack: "erp",
            stage: "prod",
            resources: [{ logicalId: "x", type: "slow", props: { v: 4 } }],
          },
          { fencing: { epoch: 3, token: "t3" }, apply: { retry: false } },
        )
        .pipe(Effect.provide(env), Random.withSeed(4)),
    )
    const stAfterCrashListener = await Effect.runPromise(actor.status)
    expect(stAfterCrashListener.listenerErrors).toBeGreaterThan(0)
    await Effect.runPromise(badUnsub)
  })
})
