import { describe, expect, test } from "bun:test"
import { Cause, Config, ConfigProvider, Deferred, Duration, Effect, Exit, Fiber, Layer, Random, Redacted } from "effect"
import {
  applyPlan,
  canonicalize,
  canonicalString,
  captures,
  createReconcilePerformer,
  createReconcilerActor,
  createTestHarness,
  declareAction,
  declareResource,
  deepEqual,
  DefaultProviderModeLayer,
  defineBinding,
  defineProvider,
  defineStack,
  effectOutput,
  flatMapOutput,
  interpolate,
  isEncryptedEnvelope,
  isPlaintextRedactedEnvelope,
  isResourceState,
  lookupOutput,
  makeArtifactStore,
  makeBindingServiceLayer,
  makeDestroyPlan,
  makeFaultInjectingStateStore,
  makeInMemoryStateStore,
  makePassphraseEncryption,
  makePlan,
  makeWorktreeStageName,
  mapEffectOutput,
  matchesManagedResourceAttr,
  MAX_PBKDF2_ITERATIONS,
  outputEncryptionContext,
  outputProxy,
  PassphraseEncryptionLayer,
  physicalName,
  prop,
  ProviderLayer,
  ProviderRegistryLayer,
  ReconcilePerformerError,
  refOutput,
  repairDrift,
  resourceOutput,
  rowEncryptionContext,
  secretEncryptionContext,
  Secrets,
  simulateCheckpointCrashes,
  stackOutputRef,
  StateEncryptionError,
  StateStore,
  stripEffects,
  stripUnresolved,
  withEncryptedStateStoreLayer,
  withNamespace,
  withScratchStack,
  withStateEncryption,
  type AnyProviderService,
  type EncryptedEnvelope,
  type ReconcileOperation,
  type ResourceState,
  type StackSpec,
} from "../src/index.ts"

// ---------------------------------------------------------------------------
// Test helper: Stateful in-memory cloud provider supporting CRUD, diff, read, lookup
// ---------------------------------------------------------------------------

interface KvProps {
  readonly name: string
  readonly tier?: string | undefined
  readonly refId?: string | undefined
  readonly secret?: Redacted.Redacted<string> | undefined
  readonly url?: string | undefined
  readonly extra?: unknown | undefined
}

interface KvAttr extends Record<string, unknown> {
  readonly id: string
  readonly name: string
  readonly tier: string
  readonly endpoint: { readonly host: string; readonly port: number }
  readonly refId?: string | undefined
  readonly secret?: Redacted.Redacted<string> | undefined
  readonly url?: string | undefined
}

function makeKvCloudProvider(options?: {
  readonly type?: string
  readonly replaceOnNameChange?: boolean
  readonly deleteFirstOnReplace?: boolean
  readonly externalRecords?: Record<string, KvAttr>
  readonly onReconcile?: (input: { readonly fqn: string; readonly op: "create" | "update" }) => Effect.Effect<void>
  readonly onDelete?: (id: string) => Effect.Effect<void>
}) {
  const cloud = new Map<string, KvAttr>(Object.entries(options?.externalRecords ?? {}))
  let seq = 0
  let reconcileCount = 0
  let lookupCount = 0
  const type = options?.type ?? "kv:store"

  const provider: AnyProviderService = defineProvider<KvProps, KvAttr, never>({
    type,
    version: 1,
    stables: ["id"],
    diff: ({ olds, news }) => {
      if (options?.replaceOnNameChange && olds.name !== news.name) {
        return Effect.succeed({
          action: "replace",
          deleteFirst: options.deleteFirstOnReplace ?? false,
        })
      }
      if (!deepEqual(olds, news)) {
        return Effect.succeed({ action: "update", stables: ["id"] })
      }
      return Effect.succeed({ action: "noop", stables: ["id"] })
    },
    read: ({ output }) =>
      Effect.sync(() => {
        if (output === undefined) return undefined
        return cloud.get(output.id)
      }),
    reconcile: ({ fqn, news, output, op }) =>
      Effect.gen(function* () {
        if (options?.onReconcile !== undefined) {
          yield* options.onReconcile({ fqn, op })
        }
        reconcileCount += 1
        const id = output?.id ?? `kv-${++seq}`
        const attr: KvAttr = {
          id,
          name: news.name,
          tier: news.tier ?? "standard",
          endpoint: { host: `${news.name}.internal`, port: 5432 },
          ...(news.refId !== undefined ? { refId: news.refId } : {}),
          ...(news.secret !== undefined ? { secret: news.secret } : {}),
          ...(news.url !== undefined ? { url: news.url } : {}),
        }
        cloud.set(id, attr)
        return attr
      }),
    delete: ({ output }) =>
      Effect.gen(function* () {
        if (options?.onDelete !== undefined) {
          yield* options.onDelete(output.id)
        }
        cloud.delete(output.id)
      }),
    lookup: (query) =>
      Effect.sync(() => {
        lookupCount += 1
        for (const rec of cloud.values()) {
          if (rec.name === query.name) {
            return rec
          }
        }
        return undefined
      }),
  })

  return {
    provider,
    cloud,
    getReconcileCount: () => reconcileCount,
    getLookupCount: () => lookupCount,
  }
}

// ---------------------------------------------------------------------------
// 1. Core Hardening Fixes (Bound Ref Tracking, Actor Interrupt Safety, __proto__)
// ---------------------------------------------------------------------------

describe("core hardening fixes", () => {
  test("plan.ts records bound same-stack refOutput refs so repairDrift patches recreated upstream IDs", async () => {
    const kv = makeKvCloudProvider()
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const layer = Layer.merge(mem.layer, ProviderRegistryLayer([kv.provider]))

    const spec = {
      stack: "app",
      stage: "prod",
      resources: [
        { logicalId: "db", type: "kv:store", props: { name: "primary" } },
        {
          logicalId: "api",
          type: "kv:store",
          props: {
            name: "api-svc",
            refId: prop(refOutput("db"), "id"),
          },
          bindings: [
            {
              sid: "bind-db",
              tag: "kv:read",
              data: { dbId: prop(refOutput("db"), "id") },
            },
          ],
        },
      ],
    }

    const res = await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(spec)
        return yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(layer)),
    )

    const originalDbId = (res.outputs.db as KvAttr).id
    expect((res.outputs.api as KvAttr).refId).toBe(originalDbId)

    // Verify refs were recorded from bound props & bindings
    const snapBefore = await Effect.runPromise(mem.snapshot({ stack: "app", stage: "prod" }))
    const apiRow = snapBefore.get("api") as ResourceState
    expect(apiRow.refs?.props?.length).toBe(1)
    expect(apiRow.refs?.props?.[0]).toEqual({
      fqn: "db",
      attr: ["id"],
      path: ["refId"],
      computed: false,
    })
    expect(apiRow.refs?.bindings?.["bind-db"]?.[0]).toEqual({
      fqn: "db",
      attr: ["id"],
      path: ["dbId"],
      computed: false,
    })

    // Simulate out-of-band deletion of `db` in cloud and repairDrift
    kv.cloud.delete(originalDbId)
    const drift = await Effect.runPromise(
      repairDrift({ stack: "app", stage: "prod", retry: false }).pipe(Effect.provide(layer)),
    )

    const recreatedDbId = (drift.entries.db?.attr as KvAttr | undefined)?.id
    expect(recreatedDbId).toBeDefined()
    expect(recreatedDbId).not.toBe(originalDbId)
    expect((drift.entries.api?.attr as KvAttr | undefined)?.refId).toBe(recreatedDbId)
  })

  test("actor.ts runSerialized uninterruptibleMask resets busy on interruption and performer fails closed on unknown op", async () => {
    const started = await Effect.runPromise(Deferred.make<void>())
    const kv = makeKvCloudProvider({
      onReconcile: () =>
        Deferred.succeed(started, undefined).pipe(Effect.andThen(Effect.never)),
    })
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const layer = Layer.merge(mem.layer, ProviderRegistryLayer([kv.provider]))

    const actor = await Effect.runPromise(createReconcilerActor("actor-interrupt"))

    const slowSpec = {
      stack: "app",
      stage: "dev",
      resources: [{ logicalId: "r1", type: "kv:store", props: { name: "slow" } }],
    }

    const fiber = Effect.runFork(
      actor.apply(slowSpec, { apply: { retry: false } }).pipe(Effect.provide(layer)),
    )
    await Effect.runPromise(Deferred.await(started))
    const midStatus = await Effect.runPromise(actor.status)
    expect(midStatus.busy).toBe(true)
    expect(midStatus.currentOp).toBe("apply")

    await Effect.runPromise(Fiber.interrupt(fiber))

    const afterInterrupt = await Effect.runPromise(actor.status)
    expect(afterInterrupt.busy).toBe(false)
    expect(afterInterrupt.currentOp).toBeUndefined()
    expect(afterInterrupt.totalRuns).toBe(1)

    // Subsequent apply works cleanly on a fast provider
    const fastKv = makeKvCloudProvider()
    const fastLayer = Layer.merge(mem.layer, ProviderRegistryLayer([fastKv.provider]))
    const nextRes = await Effect.runPromise(
      actor.apply(slowSpec, { apply: { retry: false } }).pipe(Effect.provide(fastLayer)),
    )
    expect(nextRes.result.outputs.r1).toBeDefined()

    // Performer fail-closed default branch
    const performer = createReconcilePerformer({
      id: "perf-test",
      version: "1.0.0",
      manifest: "sha256:0000000000000000000000000000000000000000000000000000000000000000",
      resolveSpec: () => Effect.succeed(slowSpec),
    })
    const invalidExit = await Effect.runPromise(
      Effect.exit(
        performer
          .execute(
            {
              op: "bogus-op" as unknown as ReconcileOperation,
              stack: "app",
              stage: "dev",
            },
            {
              operationId: "op-1",
              tenant: "t1",
              world: "w1",
              run: { runId: "r1", generation: 1 },
              attempt: 1,
              deadlineMillis: 999999999999,
              fencing: { token: "tok", issuedAtMillis: 1 },
              signal: new AbortController().signal,
            },
          )
          .pipe(Effect.provide(fastLayer)),
      ),
    )
    expect(Exit.isFailure(invalidExit)).toBe(true)
    if (Exit.isFailure(invalidExit)) {
      const err = Cause.squash(invalidExit.cause)
      expect(err).toBeInstanceOf(ReconcilePerformerError)
      expect((err as ReconcilePerformerError).code).toBe("reconcile.InvalidOperation")
    }
  })

  test("diff.ts safely preserves own __proto__ keys without prototype pollution", () => {
    const parsedA = JSON.parse('{"__proto__":{"role":"admin"},"a":1}') as Record<string, unknown>
    const parsedB = JSON.parse('{"__proto__":{"role":"guest"},"a":1}') as Record<string, unknown>
    const parsedSame = JSON.parse('{"a":1,"__proto__":{"role":"admin"}}') as Record<string, unknown>

    const stripped = stripUnresolved(parsedA)
    const effectsStripped = stripEffects(parsedA)
    const canonical = canonicalize(parsedA) as Record<string, unknown>

    expect(Object.prototype.hasOwnProperty.call(stripped, "__proto__")).toBe(true)
    expect(Object.prototype.hasOwnProperty.call(effectsStripped, "__proto__")).toBe(true)
    expect(Object.prototype.hasOwnProperty.call(canonical, "__proto__")).toBe(true)
    expect(({} as Record<string, unknown>).role).toBeUndefined()
    expect(Object.getPrototypeOf(stripped)).toBe(Object.prototype)
    expect(Object.getPrototypeOf(canonical)).toBe(Object.prototype)

    expect(deepEqual(parsedA, parsedSame)).toBe(true)
    expect(deepEqual(parsedA, parsedB)).toBe(false)
    expect(canonicalString(parsedA)).toContain('"__proto__":{"role":"admin"}')
  })
})

// ---------------------------------------------------------------------------
// 2. Wave 2a: Rich Output<A> Algebra
// ---------------------------------------------------------------------------

describe("Wave 2a: Rich Output<A> algebra (Proxy, interpolate, flatMap, effectOutput, stackOutputRef, lookupOutput)", () => {
  test("outputProxy chaining, interpolate tagged template, flatMapOutput dynamic dep, effectOutput/mapEffectOutput + ArtifactStore memo", async () => {
    const kv = makeKvCloudProvider()
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const artifacts = await Effect.runPromise(makeArtifactStore)
    const layer = Layer.mergeAll(mem.layer, ProviderRegistryLayer([kv.provider]), artifacts.layer)

    let buildRuns = 0
    let mapEffectRuns = 0

    const dbProxy = outputProxy<KvAttr>(resourceOutput<KvAttr>("db"))
    const primaryProxy = outputProxy<KvAttr>(resourceOutput<KvAttr>("target-a"))
    const secondaryProxy = outputProxy<KvAttr>(resourceOutput<KvAttr>("target-b"))

    // Proxy must not look like a Promise when resolved
    const resolvedProxy = await Promise.resolve(dbProxy.endpoint.host)
    expect(resolvedProxy.kind).toBe("prop")
    expect(resolvedProxy.key).toBe("host")

    const bundleHash = effectOutput(
      Effect.sync(() => {
        buildRuns += 1
        return { hash: `sha256:bundle-${buildRuns}`, size: 1024 }
      }),
      { cacheKey: "web-bundle" },
    )

    const derivedUrl = mapEffectOutput(
      dbProxy.endpoint.host,
      (host) =>
        Effect.sync(() => {
          mapEffectRuns += 1
          return `wss://${host}/stream`
        }),
      { cacheKey: "stream-url" },
    )

    const apiUrl = interpolate`https://${dbProxy.endpoint.host}:${dbProxy.endpoint.port}/api?h=${bundleHash.hash}`

    // Dynamic flatMap selects target-a vs target-b based on db's created tier
    const dynamicTargetId = flatMapOutput(dbProxy.tier, (tier) =>
      tier === "pro" ? primaryProxy.id : secondaryProxy.id,
    )

    const spec = {
      stack: "app",
      stage: "prod",
      resources: [
        { logicalId: "db", type: "kv:store", props: { name: "mydb", tier: "pro" } },
        { logicalId: "target-a", type: "kv:store", props: { name: "alpha" } },
        { logicalId: "target-b", type: "kv:store", props: { name: "beta" } },
        {
          logicalId: "svc1",
          type: "kv:store",
          props: {
            name: "svc1",
            url: apiUrl,
            refId: dynamicTargetId,
            extra: { stream: derivedUrl, size: bundleHash.size },
          },
        },
        {
          logicalId: "svc2",
          type: "kv:store",
          props: {
            name: "svc2",
            url: interpolate`https://cdn.example.com/${bundleHash.hash}`,
          },
        },
      ],
      output: {
        apiUrl,
        bundleHash: bundleHash.hash,
        dynamicTargetId,
      },
    }

    const applied = await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(spec)
        return yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(layer)),
    )

    // ArtifactStore memo guarantees bundleHash ran ONCE across svc1, svc2, plan & apply!
    expect(buildRuns).toBe(1)
    expect(mapEffectRuns).toBe(1)
    expect((applied.outputs.svc1 as KvAttr).url).toBe("https://mydb.internal:5432/api?h=sha256:bundle-1")
    expect((applied.outputs.svc1 as KvAttr).refId).toBe((applied.outputs["target-a"] as KvAttr).id)
    expect((applied.outputs.svc2 as KvAttr).url).toBe("https://cdn.example.com/sha256:bundle-1")
    expect(applied.stackOutput).toEqual({
      apiUrl: "https://mydb.internal:5432/api?h=sha256:bundle-1",
      bundleHash: "sha256:bundle-1",
      dynamicTargetId: (applied.outputs["target-a"] as KvAttr).id,
    })

    // Second deploy (same ArtifactStore cleared) with tier changed -> mapEffectOutput re-runs and flatMap picks target-b
    await Effect.runPromise(artifacts.store.clear)
    const spec2 = {
      ...spec,
      resources: spec.resources.map((r) =>
        r.logicalId === "db" ? { ...r, props: { name: "mydb-v2", tier: "free" } } : r,
      ),
    }
    const applied2 = await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(spec2)
        return yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(layer)),
    )
    expect((applied2.outputs.svc1 as KvAttr).refId).toBe((applied2.outputs["target-b"] as KvAttr).id)
    expect(mapEffectRuns).toBe(2)
  })

  test("stackOutputRef reads cross-stack outputs and fails with InvalidReferenceError when missing", async () => {
    const kv = makeKvCloudProvider()
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const layer = Layer.merge(mem.layer, ProviderRegistryLayer([kv.provider]))

    // 1. Deploy upstream `network` stack with stack output
    const netSpec = {
      stack: "network",
      stage: "prod",
      resources: [{ logicalId: "vpc", type: "kv:store", props: { name: "core-vpc" } }],
      output: {
        vpcId: outputProxy<KvAttr>(resourceOutput<KvAttr>("vpc")).id,
        host: outputProxy<KvAttr>(resourceOutput<KvAttr>("vpc")).endpoint.host,
      },
    }
    const netResult = await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(netSpec)
        return yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(layer)),
    )
    const vpcId = (netResult.outputs.vpc as KvAttr).id

    // 2. Deploy downstream `compute` stack reading `stackOutputRef("network")`
    const netOut = stackOutputRef<{ readonly vpcId: string; readonly host: string }>("network")
    const computeSpec = {
      stack: "compute",
      stage: "prod",
      resources: [
        {
          logicalId: "worker",
          type: "kv:store",
          props: {
            name: "worker-1",
            refId: netOut.vpcId,
            url: interpolate`https://${netOut.host}/worker`,
          },
        },
      ],
    }
    const computeResult = await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(computeSpec)
        return yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(layer)),
    )
    expect((computeResult.outputs.worker as KvAttr).refId).toBe(vpcId)
    expect((computeResult.outputs.worker as KvAttr).url).toBe("https://core-vpc.internal/worker")

    // 3. Missing stack output fails cleanly with InvalidReferenceError
    const missingExit = await Effect.runPromise(
      Effect.exit(
        makePlan({
          stack: "compute",
          stage: "prod",
          resources: [
            {
              logicalId: "broken",
              type: "kv:store",
              props: {
                name: "broken",
                refId: stackOutputRef<{ readonly vpcId: string }>("nonexistent").vpcId,
              },
            },
          ],
        }).pipe(Effect.provide(layer)),
      ),
    )
    expect(Exit.isFailure(missingExit)).toBe(true)
    if (Exit.isFailure(missingExit)) {
      const err = Cause.squash(missingExit.cause) as { readonly _tag?: string }
      expect(err._tag).toBe("InvalidReferenceError")
    }
  })

  test("lookupOutput resolves external resource, memoizes lookup, rejects missing, and rejects managed resources with LookupOfManagedResourceError", async () => {
    const externalRecord: KvAttr = {
      id: "ext-99",
      name: "shared-legacy",
      tier: "enterprise",
      endpoint: { host: "shared-legacy.internal", port: 5432 },
    }
    const kv = makeKvCloudProvider({
      externalRecords: { "ext-99": externalRecord },
    })
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const layer = Layer.merge(mem.layer, ProviderRegistryLayer([kv.provider]))

    // 1. External unmanaged resource lookup succeeds and is memoized across consumers
    const ext = lookupOutput<KvAttr>("kv:store", { name: "shared-legacy" })
    const spec = {
      stack: "app",
      stage: "prod",
      resources: [
        { logicalId: "managed", type: "kv:store", props: { name: "owned-by-stack" } },
        { logicalId: "c1", type: "kv:store", props: { name: "c1", refId: ext.id } },
        { logicalId: "c2", type: "kv:store", props: { name: "c2", refId: ext.id } },
      ],
    }
    const res = await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(spec)
        return yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(layer)),
    )
    expect((res.outputs.c1 as KvAttr).refId).toBe("ext-99")
    expect((res.outputs.c2 as KvAttr).refId).toBe("ext-99")
    expect(kv.getLookupCount()).toBe(1)

    // 2. Lookup targeting a resource already managed by this stack fails with LookupOfManagedResourceError
    const managedLookupExit = await Effect.runPromise(
      Effect.exit(
        makePlan({
          stack: "app",
          stage: "prod",
          resources: [
            { logicalId: "managed", type: "kv:store", props: { name: "owned-by-stack" } },
            {
              logicalId: "illegal",
              type: "kv:store",
              props: {
                name: "illegal",
                refId: lookupOutput<KvAttr>("kv:store", { name: "owned-by-stack" }).id,
              },
            },
          ],
        }).pipe(Effect.provide(layer)),
      ),
    )
    expect(Exit.isFailure(managedLookupExit)).toBe(true)
    if (Exit.isFailure(managedLookupExit)) {
      const err = Cause.squash(managedLookupExit.cause) as { readonly _tag?: string; readonly fqn?: string }
      expect(err._tag).toBe("LookupOfManagedResourceError")
      expect(err.fqn).toBe("managed")
    }

    // 3. Lookup targeting nonexistent resource fails with LookupNotFoundError
    const notFoundExit = await Effect.runPromise(
      Effect.exit(
        makePlan({
          stack: "app",
          stage: "prod",
          resources: [
            {
              logicalId: "missing",
              type: "kv:store",
              props: {
                name: "missing",
                refId: lookupOutput<KvAttr>("kv:store", { name: "does-not-exist" }).id,
              },
            },
          ],
        }).pipe(Effect.provide(layer)),
      ),
    )
    expect(Exit.isFailure(notFoundExit)).toBe(true)
    if (Exit.isFailure(notFoundExit)) {
      const err = Cause.squash(notFoundExit.cause) as { readonly _tag?: string }
      expect(err._tag).toBe("LookupNotFoundError")
    }
  })
})

// ---------------------------------------------------------------------------
// 3. Wave 2b: Client-Side StateEncryption & Stage-Aware Secrets ConfigProvider
// ---------------------------------------------------------------------------

describe("Wave 2b: Client-side WebCrypto StateEncryption & stage-aware Secrets ConfigProvider", () => {
  test("encrypts Redacted values with AES-256-GCM and performs lazy noop migration on toggle ON -> rotate -> toggle OFF", async () => {
    const kv = makeKvCloudProvider()
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const providerLayer = ProviderRegistryLayer([kv.provider])
    const scope = { stack: "sec", stage: "prod" }
    const secretVal = Redacted.make("sk_live_super_secret_token")

    const spec = {
      ...scope,
      resources: [
        {
          logicalId: "db",
          type: "kv:store",
          props: { name: "vault-db", secret: secretVal },
        },
      ],
    }

    // Phase 1: Deploy WITHOUT encryption (persists PlaintextRedactedEnvelope)
    const plainStore = withStateEncryption(mem.store, undefined)
    await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(spec)
        return yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(Layer.merge(Layer.succeed(StateStore, plainStore), providerLayer))),
    )
    expect(kv.getReconcileCount()).toBe(1)

    const rawAfterPlain = (await Effect.runPromise(mem.snapshot(scope))).get("db") as ResourceState
    expect(isPlaintextRedactedEnvelope((rawAfterPlain.props as Record<string, unknown>).secret)).toBe(true)

    // Phase 2: Toggle encryption ON -> plan is NOOP, apply lazily encrypts row WITHOUT calling provider.reconcile!
    const encLayerV1 = PassphraseEncryptionLayer("passphrase-v1", { keyId: "k1", iterations: 1000 })
    const encryptedStoreLayerV1 = withEncryptedStateStoreLayer(mem.layer).pipe(Layer.provide(encLayerV1))

    const planV1 = await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(spec)
        expect(plan.resources.db?.action).toBe("noop")
        yield* applyPlan(plan, { retry: false })
        return plan
      }).pipe(Effect.provide(Layer.merge(encryptedStoreLayerV1, providerLayer))),
    )
    expect(planV1.resources.db?.action).toBe("noop")
    expect(kv.getReconcileCount()).toBe(1) // ZERO cloud reconcile calls!

    const rawAfterEncV1 = (await Effect.runPromise(mem.snapshot(scope))).get("db") as ResourceState
    const envV1 = (rawAfterEncV1.props as Record<string, unknown>).secret
    expect(isEncryptedEnvelope(envV1)).toBe(true)
    if (isEncryptedEnvelope(envV1)) {
      expect(envV1.keyId).toBe("k1")
      expect(envV1.alg).toBe("AES-256-GCM")
      expect(JSON.stringify(rawAfterEncV1)).not.toContain("sk_live_super_secret_token")
    }

    // Verify wrong passphrase fails cleanly
    const wrongEnc = await Effect.runPromise(makePassphraseEncryption("wrong-pass", { iterations: 1000 }))
    const wrongStore = withStateEncryption(mem.store, wrongEnc)
    const wrongExit = await Effect.runPromise(Effect.exit(wrongStore.get({ ...scope, fqn: "db" })))
    expect(Exit.isFailure(wrongExit)).toBe(true)

    // Phase 3: Rotate key to k2 with fallbackPassphrases -> noop apply re-encrypts under k2 without reconcile!
    const encV2 = await Effect.runPromise(
      makePassphraseEncryption("passphrase-v2", {
        keyId: "k2",
        iterations: 1000,
        fallbackPassphrases: ["passphrase-v1"],
      }),
    )
    const storeV2 = withStateEncryption(mem.store, encV2)
    await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(spec)
        expect(plan.resources.db?.action).toBe("noop")
        yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(Layer.merge(Layer.succeed(StateStore, storeV2), providerLayer))),
    )
    expect(kv.getReconcileCount()).toBe(1)

    const rawAfterEncV2 = (await Effect.runPromise(mem.snapshot(scope))).get("db") as ResourceState
    const envV2 = (rawAfterEncV2.props as Record<string, unknown>).secret
    expect(isEncryptedEnvelope(envV2)).toBe(true)
    if (isEncryptedEnvelope(envV2)) {
      expect(envV2.keyId).toBe("k2")
    }

    // Phase 4: Toggle encryption OFF (`mode: "decrypt-only"`) -> noop apply lazily migrates back to plaintext!
    const decryptOnly = await Effect.runPromise(
      makePassphraseEncryption("passphrase-v2", { mode: "decrypt-only", iterations: 1000 }),
    )
    const storeOff = withStateEncryption(mem.store, decryptOnly)
    await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(spec)
        expect(plan.resources.db?.action).toBe("noop")
        yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(Layer.merge(Layer.succeed(StateStore, storeOff), providerLayer))),
    )
    expect(kv.getReconcileCount()).toBe(1)

    const rawAfterOff = (await Effect.runPromise(mem.snapshot(scope))).get("db") as ResourceState
    expect(isPlaintextRedactedEnvelope((rawAfterOff.props as Record<string, unknown>).secret)).toBe(true)
  })

  test("Secrets stage-aware ConfigProvider resolves stage overrides, encrypted entries, defaults, and fallback provider", async () => {
    const enc = await Effect.runPromise(makePassphraseEncryption("stage-key", { iterations: 1000 }))
    const encryptedProdStripe = await Effect.runPromise(
      Secrets.encrypt(enc, { stage: "prod", key: "STRIPE_KEY", value: "sk_live_999" }),
    )

    const fallback = ConfigProvider.fromEnvRecord({
      EXTERNAL_TOKEN: "from-env-fallback",
    })

    const prodLayer = Secrets.layer({
      stage: "prod",
      encryption: enc,
      fallback,
      secrets: {
        defaults: {
          STRIPE_KEY: Redacted.make("sk_test_default"),
          SHARED_KEY: "shared-default",
        },
        stages: {
          prod: {
            STRIPE_KEY: encryptedProdStripe,
          },
          dev: {
            STRIPE_KEY: "sk_dev_local",
          },
        },
      },
    })

    const prodValues = await Effect.runPromise(
      Effect.gen(function* () {
        const stripe = yield* Secrets.redacted("STRIPE_KEY")
        const shared = yield* Secrets.string("SHARED_KEY")
        const ext = yield* Config.Redacted("EXTERNAL_TOKEN")
        return {
          stripe: Redacted.value(stripe),
          shared,
          ext: Redacted.value(ext),
        }
      }).pipe(Effect.provide(prodLayer)),
    )

    expect(prodValues).toEqual({
      stripe: "sk_live_999",
      shared: "shared-default",
      ext: "from-env-fallback",
    })

    // Stage `staging` falls back to defaults for STRIPE_KEY
    const stagingLayer = Secrets.layer({
      stage: "staging",
      secrets: {
        defaults: { STRIPE_KEY: Redacted.make("sk_test_default") },
        stages: { prod: { STRIPE_KEY: encryptedProdStripe } },
      },
    })
    const stagingStripe = await Effect.runPromise(
      Effect.gen(function* () {
        return Redacted.value(yield* Secrets.redacted("STRIPE_KEY"))
      }).pipe(Effect.provide(stagingLayer)),
    )
    expect(stagingStripe).toBe("sk_test_default")
  })
})

// ---------------------------------------------------------------------------
// 4. Wave 2c: Ergonomic Effect Builders & ProviderLayer.dual
// ---------------------------------------------------------------------------

describe("Wave 2c: Namespace, defineStack/declareResource/declareAction(Captures), ProviderLayer.dual, physicalName, defineBinding", () => {
  test("Namespace auto-prefixes nested resources/actions, Captures hashes reactive action inputs, and defineBinding wires deploy + runtime + CapabilityGraph", async () => {
    const kv = makeKvCloudProvider()
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const layer = Layer.merge(mem.layer, ProviderRegistryLayer([kv.provider]))

    let migrateCalls = 0

    const kvReadBinding = defineBinding<
      { readonly fqn: string; readonly attr: { readonly id: unknown } },
      { readonly storeId: unknown },
      { readonly key: string },
      string,
      never
    >({
      tag: "kv:read",
      permissions: ["kv:GetItem"],
      wire: (target) => ({
        targetFqn: target.fqn,
        data: { storeId: target.attr.id },
      }),
      runtime: ({ target, request }) =>
        Effect.succeed(`default-runtime:${target.fqn}:${request.key}`),
    })

    const buildStack = (tier: string) =>
      defineStack(
        { stack: "commerce", stage: "prod" },
        Effect.gen(function* () {
          const ledger = yield* withNamespace(
            "org",
            withNamespace(
              "billing",
              declareResource<KvAttr>("ledger", "kv:store", { name: "ledger-db", tier }),
            ),
          )

          const readBinding = yield* withNamespace(
            "api",
            kvReadBinding.attach("worker", ledger),
          )

          const worker = yield* withNamespace(
            "api",
            declareResource<KvAttr>(
              "worker",
              "kv:store",
              { name: "api-worker", refId: ledger.attr.id },
              { bindings: [readBinding] },
            ),
          )

          const migrate = yield* withNamespace(
            "org/billing",
            declareAction("migrate", {
              type: "db:migrate",
              input: { schema: "v1" },
              captures: captures({
                ledgerId: ledger.attr.id,
                ledgerTier: ledger.attr.tier,
              }),
              run: (input, cap) =>
                Effect.sync(() => {
                  migrateCalls += 1
                  return {
                    migrated: true,
                    schema: input.schema,
                    target: cap.ledgerId,
                    tier: cap.ledgerTier,
                  }
                }),
            }),
          )

          return {
            ledgerId: ledger.attr.id,
            workerId: worker.attr.id,
            migration: migrate.output,
          }
        }),
      )

    const defined1 = await Effect.runPromise(buildStack("standard"))
    expect(defined1.spec.resources.map((r) => r.fqn)).toEqual([
      "org/billing/ledger",
      "api/worker",
    ])
    expect(defined1.spec.actions?.map((a) => a.fqn)).toEqual(["org/billing/migrate"])
    expect(defined1.capabilityGraph.hasCapability("api/worker", "org/billing/ledger", "kv:read")).toBe(true)
    expect(defined1.capabilityGraph.outgoing("api/worker")[0]?.permissions).toEqual(["kv:GetItem"])

    const res1 = await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(defined1.spec)
        return yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(layer)),
    )
    expect(migrateCalls).toBe(1)
    expect(res1.outputs["org/billing/migrate"]).toEqual({
      migrated: true,
      schema: "v1",
      target: (res1.outputs["org/billing/ledger"] as KvAttr).id,
      tier: "standard",
    })

    // Re-applying with identical captures skips action (cached!)
    await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(defined1.spec)
        expect(plan.actions["org/billing/migrate"]?.action).toBe("noop")
        return yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(layer)),
    )
    expect(migrateCalls).toBe(1)

    // Updating captured upstream tier triggers action re-run!
    const defined2 = await Effect.runPromise(buildStack("enterprise"))
    await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(defined2.spec)
        return yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(layer)),
    )
    expect(migrateCalls).toBe(2)

    // Runtime BindingService invocation: default runtime vs overridden BindingService layer
    const targetRef = { fqn: "org/billing/ledger", attr: { id: "kv-1" } }
    const defaultCall = await Effect.runPromise(kvReadBinding.call(targetRef, { key: "k1" }))
    expect(defaultCall).toBe("default-runtime:org/billing/ledger:k1")

    const customBinding = defineBinding<
      { readonly fqn: string; readonly attr: { readonly id: unknown } },
      { readonly storeId: unknown },
      { readonly key: string },
      string,
      never
    >({
      tag: "kv:read",
      wire: (t) => ({ data: { storeId: t.attr.id } }),
      runtime: ({ request }) => Effect.succeed(`mocked-service:${request.key}`),
    })
    const overriddenCall = await Effect.runPromise(
      kvReadBinding
        .call(targetRef, { key: "k1" })
        .pipe(Effect.provide(makeBindingServiceLayer([customBinding]))),
    )
    expect(overriddenCall).toBe("mocked-service:k1")
  })

  test("ProviderLayer.dual lazily memoizes local/live variants and exposes dataPlane descriptors; physicalName is deterministic and bounded", async () => {
    let localInits = 0
    let liveInits = 0

    const dualKv = ProviderLayer.dual<{ readonly name: string }, { readonly id: string; readonly mode: string }, never>({
      type: "dual:kv",
      version: 1,
      localDataPlane: { mode: "local", kind: "sqlite-emulator", endpoint: "http://127.0.0.1:4100" },
      liveDataPlane: { mode: "live", kind: "cloud-kv", endpoint: "https://kv.example.com" },
      local: Effect.sync(() => {
        localInits += 1
        return {
          reconcile: ({ fqn, news }) => Effect.succeed({ id: `dev:${fqn}:${news.name}`, mode: "local" }),
          delete: () => Effect.void,
        }
      }),
      live: Effect.sync(() => {
        liveInits += 1
        return {
          reconcile: ({ fqn, news }) => Effect.succeed({ id: `live:${fqn}:${news.name}`, mode: "live" }),
          delete: () => Effect.void,
        }
      }),
    })

    expect(dualKv.dataPlaneFor("local")?.endpoint).toBe("http://127.0.0.1:4100")
    expect(dualKv.dataPlaneFor("live")?.endpoint).toBe("https://kv.example.com")
    expect(localInits).toBe(0)
    expect(liveInits).toBe(0)

    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const localLayer = Layer.mergeAll(
      mem.layer,
      ProviderLayer.merge(dualKv),
      DefaultProviderModeLayer("local"),
    )

    const applied = await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan({
          stack: "app",
          stage: "dev",
          resources: [
            { logicalId: "a", type: "dual:kv", props: { name: "a" } },
            { logicalId: "b", type: "dual:kv", props: { name: "b" } },
          ],
        })
        return yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(localLayer)),
    )

    // Local factory ran ONCE across both resources; live factory NEVER initialized!
    expect(localInits).toBe(1)
    expect(liveInits).toBe(0)
    expect((applied.outputs.a as { readonly mode: string }).mode).toBe("local")

    // physicalName determinism, rotation on instanceId, truncation bound, namespace isolation
    const n1 = physicalName({ stack: "my-app", stage: "prod", fqn: "billing/ledger", instanceId: "inst-1" })
    const n1Repeat = physicalName({ stack: "my-app", stage: "prod", fqn: "billing/ledger", instanceId: "inst-1" })
    const n2 = physicalName({ stack: "my-app", stage: "prod", fqn: "billing/ledger", instanceId: "inst-2" })
    const longA = physicalName({
      stack: "very-long-application-name",
      stage: "production-eu-central-1",
      fqn: "billing/invoices/primary-storage-bucket-a",
      maxLength: 32,
    })
    const longB = physicalName({
      stack: "very-long-application-name",
      stage: "production-eu-central-1",
      fqn: "billing/invoices/primary-storage-bucket-b",
      maxLength: 32,
    })

    expect(n1).toBe(n1Repeat)
    expect(n1).not.toBe(n2)
    expect(longA.length).toBeLessThanOrEqual(32)
    expect(longB.length).toBeLessThanOrEqual(32)
    expect(longA).not.toBe(longB)
    expect(longA).toMatch(/^[a-z0-9-]+$/)
  })
})

// ---------------------------------------------------------------------------
// 5. Wave 2d: Provider Integration Test Harness & Crash Simulator
// ---------------------------------------------------------------------------

describe("Wave 2d: withScratchStack, createTestHarness, worktree stage naming, and deterministic checkpoint crash simulator", () => {
  test("makeWorktreeStageName is deterministic under Random.withSeed and isolated across worktrees", async () => {
    const a1 = await Effect.runPromise(
      makeWorktreeStageName({ worktree: "/wt/branch-a", testName: "KV CRUD Test" }).pipe(
        Random.withSeed(42),
      ),
    )
    const a2 = await Effect.runPromise(
      makeWorktreeStageName({ worktree: "/wt/branch-a", testName: "KV CRUD Test" }).pipe(
        Random.withSeed(42),
      ),
    )
    const b1 = await Effect.runPromise(
      makeWorktreeStageName({ worktree: "/wt/branch-b", testName: "KV CRUD Test" }).pipe(
        Random.withSeed(42),
      ),
    )

    expect(a1).toBe(a2)
    expect(a1).not.toBe(b1)
    expect(a1.length).toBeLessThanOrEqual(48)
    expect(a1).toMatch(/^[a-z0-9-]+$/)
  })

  test("createTestHarness & withScratchStack guarantee destroy via Effect.ensuring on both success and failure and prevent timeout/teardown races via per-scratch Semaphore", async () => {
    const kv = makeKvCloudProvider()
    const harness = await Effect.runPromise(
      createTestHarness({
        providers: [kv.provider],
        worktree: "/wt/integration",
      }),
    )

    let capturedScope: { readonly stack: string; readonly stage: string } | undefined = undefined

    // 1. Success path auto-destroys remaining resources on exit
    await Effect.runPromise(
      harness.withScratchStack(
        (scratch) =>
          Effect.gen(function* () {
            capturedScope = scratch.scope
            const { result } = yield* scratch.apply([
              { logicalId: "db", type: "kv:store", props: { name: "ephemeral" } },
            ])
            expect(kv.cloud.has((result.outputs.db as KvAttr).id)).toBe(true)
          }),
        { testName: "auto-destroy-success" },
      ),
    )
    expect(kv.cloud.size).toBe(0)
    expect(capturedScope).toBeDefined()
    if (capturedScope !== undefined) {
      const remaining = await Effect.runPromise(harness.snapshot(capturedScope))
      expect(remaining.size).toBe(0)
    }

    // 2. Failure path ALSO auto-destroys without masking the primary error
    const failExit = await Effect.runPromise(
      Effect.exit(
        harness.withScratchStack(
          (scratch) =>
            Effect.gen(function* () {
              yield* scratch.apply([
                { logicalId: "temp", type: "kv:store", props: { name: "leaked-if-no-ensuring" } },
              ])
              expect(kv.cloud.size).toBe(1)
              return yield* Effect.fail("boom-test-assertion")
            }),
          { testName: "auto-destroy-failure" },
        ),
      ),
    )
    expect(Exit.isFailure(failExit)).toBe(true)
    if (Exit.isFailure(failExit)) {
      expect(Cause.squash(failExit.cause)).toBe("boom-test-assertion")
    }
    expect(kv.cloud.size).toBe(0)

    // 3. Per-scratch Semaphore prevents overlapping apply & teardown destroy during interruption/timeout
    const overlapLog: string[] = []
    let activeMutations = 0
    let maxConcurrentMutations = 0
    const applyEntered = await Effect.runPromise(Deferred.make<void>())
    const releaseApply = await Effect.runPromise(Deferred.make<void>())
    const raceKv = makeKvCloudProvider({
      onReconcile: () =>
        Effect.uninterruptible(
          Effect.gen(function* () {
            activeMutations += 1
            maxConcurrentMutations = Math.max(maxConcurrentMutations, activeMutations)
            overlapLog.push("reconcile:start")
            yield* Deferred.succeed(applyEntered, undefined)
            yield* Deferred.await(releaseApply)
            overlapLog.push("reconcile:end")
            activeMutations -= 1
          }),
        ),
      onDelete: () =>
        Effect.sync(() => {
          activeMutations += 1
          maxConcurrentMutations = Math.max(maxConcurrentMutations, activeMutations)
          overlapLog.push("delete")
          activeMutations -= 1
        }),
    })
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const raceLayer = Layer.merge(mem.layer, ProviderRegistryLayer([raceKv.provider]))

    const racingFiber = Effect.runFork(
      withScratchStack({ testName: "semaphore-race" }, (scratch) =>
        scratch.apply([{ logicalId: "slow", type: "kv:store", props: { name: "slow-res" } }]),
      ).pipe(Effect.provide(raceLayer)),
    )
    await Effect.runPromise(Deferred.await(applyEntered))

    // Interrupt while reconcile is inside uninterruptible section, then release apply
    const interruptFiber = Effect.runFork(Fiber.interrupt(racingFiber))
    await Effect.runPromise(Effect.sleep(Duration.millis(15)))
    await Effect.runPromise(Deferred.succeed(releaseApply, undefined))
    await Effect.runPromise(Fiber.join(interruptFiber))

    // Semaphore ensured teardown delete NEVER overlapped with reconcile!
    expect(maxConcurrentMutations).toBe(1)
    expect(overlapLog[0]).toBe("reconcile:start")
    expect(overlapLog[1]).toBe("reconcile:end")
    expect(raceKv.cloud.size).toBe(0)
  })

  test("simulateCheckpointCrashes deterministically crashes and recovers across creating, created, updating, updated, replacing, replaced, deleting, and deleted", async () => {
    const scope = { stack: "sim", stage: "test" }

    // A. Create transitions: creating -> created
    const createReport = await Effect.runPromise(
      simulateCheckpointCrashes({
        ...scope,
        phases: ["before-write", "after-write"],
        createEnv: () =>
          Effect.sync(() => ({
            providerLayer: ProviderRegistryLayer([makeKvCloudProvider().provider]),
          })),
        operation: Effect.gen(function* () {
          const plan = yield* makePlan({
            ...scope,
            resources: [{ logicalId: "db", type: "kv:store", props: { name: "alpha", tier: "v1" } }],
          })
          return yield* applyPlan(plan, { retry: false })
        }),
      }),
    )
    expect(createReport.allRecovered).toBe(true)
    expect(createReport.observedStatuses).toContain("creating")
    expect(createReport.observedStatuses).toContain("created")

    // B. Update transitions: updating -> updated
    const updateReport = await Effect.runPromise(
      simulateCheckpointCrashes({
        ...scope,
        phases: ["after-write"],
        createEnv: () =>
          Effect.sync(() => ({
            providerLayer: ProviderRegistryLayer([makeKvCloudProvider().provider]),
          })),
        setup: Effect.gen(function* () {
          const plan = yield* makePlan({
            ...scope,
            resources: [{ logicalId: "db", type: "kv:store", props: { name: "alpha", tier: "v1" } }],
          })
          yield* applyPlan(plan, { retry: false })
        }),
        operation: Effect.gen(function* () {
          const plan = yield* makePlan({
            ...scope,
            resources: [{ logicalId: "db", type: "kv:store", props: { name: "alpha", tier: "v2" } }],
          })
          return yield* applyPlan(plan, { retry: false })
        }),
        verify: ({ result }) =>
          Effect.sync(() => {
            expect((result.outputs.db as KvAttr).tier).toBe("v2")
          }),
      }),
    )
    expect(updateReport.allRecovered).toBe(true)
    expect(updateReport.observedStatuses).toContain("updating")
    expect(updateReport.observedStatuses).toContain("updated")

    // C. Create-first Replace transitions: replacing -> replaced -> created (after GC)
    const replaceReport = await Effect.runPromise(
      simulateCheckpointCrashes({
        ...scope,
        phases: ["after-write"],
        createEnv: () =>
          Effect.sync(() => ({
            providerLayer: ProviderRegistryLayer([
              makeKvCloudProvider({ replaceOnNameChange: true, deleteFirstOnReplace: false }).provider,
            ]),
          })),
        setup: Effect.gen(function* () {
          const plan = yield* makePlan({
            ...scope,
            resources: [{ logicalId: "db", type: "kv:store", props: { name: "old-name" } }],
          })
          yield* applyPlan(plan, { retry: false })
        }),
        operation: Effect.gen(function* () {
          const plan = yield* makePlan({
            ...scope,
            resources: [{ logicalId: "db", type: "kv:store", props: { name: "new-name" } }],
          })
          return yield* applyPlan(plan, { retry: false })
        }),
        verify: ({ snapshot }) =>
          Effect.sync(() => {
            const row = snapshot.get("db")
            expect(row !== undefined && isResourceState(row)).toBe(true)
            if (row !== undefined && isResourceState(row)) {
              expect(row.status).toBe("created")
              expect((row.attr as KvAttr).name).toBe("new-name")
            }
          }),
      }),
    )
    expect(replaceReport.allRecovered).toBe(true)
    expect(replaceReport.observedStatuses).toContain("replacing")
    expect(replaceReport.observedStatuses).toContain("replaced")
    expect(replaceReport.observedStatuses).toContain("created")

    // D. Destroy transitions: deleting -> deleted
    const destroyReport = await Effect.runPromise(
      simulateCheckpointCrashes({
        ...scope,
        phases: ["after-write"],
        createEnv: () =>
          Effect.sync(() => ({
            providerLayer: ProviderRegistryLayer([makeKvCloudProvider().provider]),
          })),
        setup: Effect.gen(function* () {
          const plan = yield* makePlan({
            ...scope,
            resources: [{ logicalId: "db", type: "kv:store", props: { name: "to-delete" } }],
          })
          yield* applyPlan(plan, { retry: false })
        }),
        operation: Effect.gen(function* () {
          const plan = yield* makeDestroyPlan(scope)
          return yield* applyPlan(plan, { retry: false })
        }),
        verify: ({ snapshot }) =>
          Effect.sync(() => {
            expect(snapshot.size).toBe(0)
          }),
      }),
    )
    expect(destroyReport.allRecovered).toBe(true)
    expect(destroyReport.observedStatuses).toContain("deleting")
    expect(destroyReport.observedStatuses).toContain("deleted")

    // Confirm every single ResourceStatus across all 7 states was exercised!
    const allObserved = new Set([
      ...createReport.observedStatuses,
      ...updateReport.observedStatuses,
      ...replaceReport.observedStatuses,
      ...destroyReport.observedStatuses,
    ])
    for (const status of [
      "creating",
      "created",
      "updating",
      "updated",
      "replacing",
      "replaced",
      "deleting",
      "deleted",
    ]) {
      expect(allObserved.has(status)).toBe(true)
    }
  })
})

// ---------------------------------------------------------------------------
// 6. Security, Concurrency, Cycle, Lookup, Proxy & Polish Regression Suite
// ---------------------------------------------------------------------------

describe("Wave 2 review hardening: AAD binding, rotation, bounds, concurrency, cycles, lookup, proxy & polish", () => {
  test("Blocking #1: GCM AAD binds header metadata and scope — cross-row, cross-stage, cross-stack, cross-output, cross-secret-key, and tampered-keyId swaps fail with StateEncryptionError", async () => {
    const enc = await Effect.runPromise(
      makePassphraseEncryption("aad-master-pass", { keyId: "k-aad", iterations: 1000 }),
    )
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const store = withStateEncryption(mem.store, enc)

    const prodScope = { stack: "app", stage: "prod" }
    const devScope = { stack: "app", stage: "dev" }
    const otherStackScope = { stack: "other", stage: "prod" }

    const makeRow = (fqn: string, secret: string): ResourceState => ({
      kind: "resource",
      status: "created",
      fqn,
      logicalId: fqn,
      resourceType: "kv:store",
      instanceId: `inst-${fqn}`,
      providerVersion: 1,
      downstream: [],
      props: { name: fqn, secret: Redacted.make(secret) },
      bindings: [],
      attr: { id: `id-${fqn}`, secret: Redacted.make(secret) },
    })

    await Effect.runPromise(store.set({ ...prodScope, fqn: "dbA", value: makeRow("dbA", "secret-A") }))
    await Effect.runPromise(store.set({ ...prodScope, fqn: "dbB", value: makeRow("dbB", "secret-B") }))

    const rawProdSnap = await Effect.runPromise(mem.snapshot(prodScope))
    const rawRowA = rawProdSnap.get("dbA") as ResourceState
    const rawRowB = rawProdSnap.get("dbB") as ResourceState
    const envA = (rawRowA.props as Record<string, unknown>).secret as EncryptedEnvelope
    expect(isEncryptedEnvelope(envA)).toBe(true)

    const expectEncryptionFailure = (exit: Exit.Exit<unknown, unknown>) => {
      expect(Exit.isFailure(exit)).toBe(true)
      if (Exit.isFailure(exit)) {
        const err = Cause.squash(exit.cause) as { readonly _tag?: string; readonly cause?: { readonly _tag?: string; readonly cause?: { readonly _tag?: string } } }
        const tags = [err._tag, err.cause?._tag, err.cause?.cause?._tag]
        expect(tags).toContain("StateEncryptionError")
      }
    }

    // 1. Cross-row swap within same stack/stage
    await Effect.runPromise(
      mem.seed(prodScope, [
        {
          ...rawRowB,
          props: { ...(rawRowB.props as Record<string, unknown>), secret: envA },
        },
      ]),
    )
    expectEncryptionFailure(
      await Effect.runPromise(Effect.exit(store.get({ ...prodScope, fqn: "dbB" }))),
    )

    // 2. Cross-stage swap (prod -> dev)
    await Effect.runPromise(mem.seed(devScope, [rawRowA]))
    expectEncryptionFailure(
      await Effect.runPromise(Effect.exit(store.get({ ...devScope, fqn: "dbA" }))),
    )

    // 3. Cross-stack swap (app -> other)
    await Effect.runPromise(mem.seed(otherStackScope, [rawRowA]))
    expectEncryptionFailure(
      await Effect.runPromise(Effect.exit(store.get({ ...otherStackScope, fqn: "dbA" }))),
    )

    // 4. Tampered keyId fails GCM authentication
    const tamperedKeyId: EncryptedEnvelope = { ...envA, keyId: "k-tampered" }
    const removedKeyId: EncryptedEnvelope = {
      __nornEncrypted: envA.__nornEncrypted,
      v: envA.v,
      alg: envA.alg,
      iv: envA.iv,
      ct: envA.ct,
      salt: envA.salt,
      iterations: envA.iterations,
    }
    const rowCtxA = rowEncryptionContext({ ...prodScope, fqn: "dbA" })
    expectEncryptionFailure(await Effect.runPromise(Effect.exit(enc.decrypt(tamperedKeyId, rowCtxA))))
    expectEncryptionFailure(await Effect.runPromise(Effect.exit(enc.decrypt(removedKeyId, rowCtxA))))
    // Genuine context + untouched header succeeds
    expect(await Effect.runPromise(enc.decrypt(envA, rowCtxA))).toBe("secret-A")

    // 5. Output key & stage swap fails
    await Effect.runPromise(
      store.setOutput({
        ...prodScope,
        value: { apiKey: Redacted.make("api-secret"), dbPass: Redacted.make("db-secret") },
      }),
    )
    const rawOut = (await Effect.runPromise(mem.store.getOutput(prodScope))) as Record<string, EncryptedEnvelope>
    const apiEnv = rawOut.apiKey!
    expect(isEncryptedEnvelope(apiEnv)).toBe(true)
    // Transplant output.apiKey into output.dbPass
    await Effect.runPromise(
      mem.store.setOutput({ ...prodScope, value: { apiKey: apiEnv, dbPass: apiEnv } }),
    )
    expectEncryptionFailure(await Effect.runPromise(Effect.exit(store.getOutput(prodScope))))
    // Direct output context mismatch
    expectEncryptionFailure(
      await Effect.runPromise(
        Effect.exit(enc.decrypt(apiEnv, outputEncryptionContext({ ...devScope, key: "apiKey" }))),
      ),
    )

    // 6. Secrets cross-stage and cross-key ciphertext swaps fail with StateEncryptionError
    const prodApiEnv = await Effect.runPromise(
      Secrets.encrypt(enc, { stage: "prod", key: "API_TOKEN", value: "prod-only-token" }),
    )
    // Swap prod -> dev
    const devSwapLayer = Secrets.layer({
      stage: "dev",
      encryption: enc,
      secrets: { stages: { dev: { API_TOKEN: prodApiEnv } } },
    })
    expectEncryptionFailure(
      await Effect.runPromise(Effect.exit(Secrets.string("API_TOKEN").pipe(Effect.provide(devSwapLayer)))),
    )
    // Swap API_TOKEN -> OTHER_TOKEN within prod
    const keySwapLayer = Secrets.layer({
      stage: "prod",
      encryption: enc,
      secrets: { stages: { prod: { OTHER_TOKEN: prodApiEnv } } },
    })
    expectEncryptionFailure(
      await Effect.runPromise(
        Effect.exit(Secrets.string("OTHER_TOKEN").pipe(Effect.provide(keySwapLayer))),
      ),
    )
    // Direct secretEncryptionContext check
    expectEncryptionFailure(
      await Effect.runPromise(
        Effect.exit(
          enc.decrypt(prodApiEnv, secretEncryptionContext({ stage: "dev", key: "API_TOKEN" })),
        ),
      ),
    )
  })

  test("Blocking #2: fallbackPassphrases rotation without keyId change, keyId removal, and iterations change trigger storedInOldForm lazy re-encryption", async () => {
    const kv = makeKvCloudProvider()
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const providerLayer = ProviderRegistryLayer([kv.provider])
    const scope = { stack: "rot", stage: "prod" }
    const spec: StackSpec = {
      ...scope,
      resources: [
        {
          logicalId: "vault",
          type: "kv:store",
          props: { name: "vault", secret: Redacted.make("top-secret-rotation") },
        },
      ],
    }

    // 1. Encrypt under pass-1 with NO keyId
    const enc1 = await Effect.runPromise(makePassphraseEncryption("pass-1", { iterations: 1000 }))
    const store1 = withStateEncryption(mem.store, enc1)
    await Effect.runPromise(
      makePlan(spec).pipe(
        Effect.flatMap((p) => applyPlan(p, { retry: false })),
        Effect.provide(Layer.merge(Layer.succeed(StateStore, store1), providerLayer)),
      ),
    )
    expect(kv.getReconcileCount()).toBe(1)

    // 2. Rotate to pass-2 with fallbackPassphrases: ["pass-1"] WITHOUT changing keyId (both undefined!)
    const enc2 = await Effect.runPromise(
      makePassphraseEncryption("pass-2", { iterations: 1000, fallbackPassphrases: ["pass-1"] }),
    )
    const store2 = withStateEncryption(mem.store, enc2)
    const readViaFallback = await Effect.runPromise(store2.get({ ...scope, fqn: "vault" }))
    expect(readViaFallback?.storedInOldForm).toBe(true)

    // Noop apply lazily re-encrypts under pass-2 without touching cloud provider
    await Effect.runPromise(
      Effect.gen(function* () {
        const plan = yield* makePlan(spec)
        expect(plan.resources.vault?.action).toBe("noop")
        yield* applyPlan(plan, { retry: false })
      }).pipe(Effect.provide(Layer.merge(Layer.succeed(StateStore, store2), providerLayer))),
    )
    expect(kv.getReconcileCount()).toBe(1)

    // 3. Removing old passphrase ("pass-1") completely still decrypts cleanly!
    const enc2Only = await Effect.runPromise(makePassphraseEncryption("pass-2", { iterations: 1000 }))
    const store2Only = withStateEncryption(mem.store, enc2Only)
    const afterCutover = (await Effect.runPromise(store2Only.get({ ...scope, fqn: "vault" }))) as ResourceState
    expect(afterCutover.storedInOldForm).toBeUndefined()
    expect(Redacted.value((afterCutover.props as Record<string, unknown>).secret as Redacted.Redacted<string>)).toBe(
      "top-secret-rotation",
    )

    // 4. Changing iterations (1000 -> 1200) triggers storedInOldForm and re-encrypts on noop apply
    const encIter = await Effect.runPromise(
      makePassphraseEncryption("pass-2", { keyId: "k-iter", iterations: 1200 }),
    )
    const storeIter = withStateEncryption(mem.store, encIter)
    expect((await Effect.runPromise(storeIter.get({ ...scope, fqn: "vault" })))?.storedInOldForm).toBe(true)
    await Effect.runPromise(
      makePlan(spec).pipe(
        Effect.flatMap((p) => applyPlan(p, { retry: false })),
        Effect.provide(Layer.merge(Layer.succeed(StateStore, storeIter), providerLayer)),
      ),
    )
    expect(kv.getReconcileCount()).toBe(1)
    const rawAfterIter = (await Effect.runPromise(mem.snapshot(scope))).get("vault") as ResourceState
    expect(((rawAfterIter.props as Record<string, unknown>).secret as EncryptedEnvelope).iterations).toBe(1200)
    expect(((rawAfterIter.props as Record<string, unknown>).secret as EncryptedEnvelope).keyId).toBe("k-iter")

    // 5. Removing keyId ("k-iter" -> undefined) triggers storedInOldForm symmetrically!
    const encNoKeyId = await Effect.runPromise(makePassphraseEncryption("pass-2", { iterations: 1200 }))
    const storeNoKeyId = withStateEncryption(mem.store, encNoKeyId)
    expect((await Effect.runPromise(storeNoKeyId.get({ ...scope, fqn: "vault" })))?.storedInOldForm).toBe(true)
    await Effect.runPromise(
      makePlan(spec).pipe(
        Effect.flatMap((p) => applyPlan(p, { retry: false })),
        Effect.provide(Layer.merge(Layer.succeed(StateStore, storeNoKeyId), providerLayer)),
      ),
    )
    const rawAfterRemoveKeyId = (await Effect.runPromise(mem.snapshot(scope))).get("vault") as ResourceState
    expect(((rawAfterRemoveKeyId.props as Record<string, unknown>).secret as EncryptedEnvelope).keyId).toBeUndefined()
    expect(kv.getReconcileCount()).toBe(1)
  })

  test("Blocking #3: corrupted base64, invalid IV/salt length, excessive iterations DoS, and circular/non-serializable plaintext return typed StateEncryptionError (never untyped defect)", async () => {
    const enc = await Effect.runPromise(makePassphraseEncryption("bounds-pass", { iterations: 1000 }))
    const validEnv = await Effect.runPromise(enc.encrypt("hello"))

    const expectTypedFail = (exit: Exit.Exit<unknown, StateEncryptionError>) => {
      expect(Exit.isFailure(exit)).toBe(true)
      if (Exit.isFailure(exit)) {
        // Must be a typed failure in the Error channel, NOT a Die/Defect!
        expect(Cause.hasDies(exit.cause)).toBe(false)
        const err = Cause.squash(exit.cause)
        expect(err).toBeInstanceOf(StateEncryptionError)
      }
    }

    // Corrupted base64
    expectTypedFail(await Effect.runPromise(Effect.exit(enc.decrypt({ ...validEnv, iv: "!!!not-base64!!!" }))))
    expectTypedFail(await Effect.runPromise(Effect.exit(enc.decrypt({ ...validEnv, salt: "@@@bad@@@" }))))
    expectTypedFail(await Effect.runPromise(Effect.exit(enc.decrypt({ ...validEnv, ct: "***bad***" }))))

    // Invalid IV length (4 bytes != 12) and short salt (4 bytes < 16)
    const shortB64 = btoa("1234")
    expectTypedFail(await Effect.runPromise(Effect.exit(enc.decrypt({ ...validEnv, iv: shortB64 }))))
    expectTypedFail(await Effect.runPromise(Effect.exit(enc.decrypt({ ...validEnv, salt: shortB64 }))))

    // Excessive PBKDF2 iterations DoS envelope rejected immediately before deriveKey
    expectTypedFail(
      await Effect.runPromise(
        Effect.exit(enc.decrypt({ ...validEnv, iterations: MAX_PBKDF2_ITERATIONS + 1 })),
      ),
    )
    expectTypedFail(await Effect.runPromise(Effect.exit(enc.decrypt({ ...validEnv, iterations: 0 }))))
    expectTypedFail(await Effect.runPromise(Effect.exit(enc.decrypt({ ...validEnv, iterations: 1.5 }))))
    expectTypedFail(
      await Effect.runPromise(
        Effect.exit(makePassphraseEncryption("bounds-pass", { iterations: MAX_PBKDF2_ITERATIONS + 1 })),
      ),
    )

    // Circular and non-serializable plaintext rejected cleanly as typed StateEncryptionError
    const circular: Record<string, unknown> = { name: "loop" }
    circular.self = circular
    expectTypedFail(await Effect.runPromise(Effect.exit(enc.encrypt(circular))))
    expectTypedFail(await Effect.runPromise(Effect.exit(enc.encrypt(123n))))
    expectTypedFail(await Effect.runPromise(Effect.exit(enc.encrypt(() => "fn"))))

    // Nested Redacted values round-trip safely inside encrypted envelopes
    const nestedEnv = await Effect.runPromise(
      enc.encrypt({ outer: "ok", inner: Redacted.make("nested-secret-value") }),
    )
    const decodedNested = (await Effect.runPromise(enc.decrypt(nestedEnv))) as {
      readonly outer: string
      readonly inner: Redacted.Redacted<string>
    }
    expect(decodedNested.outer).toBe("ok")
    expect(Redacted.isRedacted(decodedNested.inner)).toBe(true)
    expect(Redacted.value(decodedNested.inner)).toBe("nested-secret-value")
  })

  test("Blocking #4: ArtifactStore.getOrCompute deduplicates concurrent callers and never deadlocks or poisons retries when leader fiber is interrupted", async () => {
    const artifactHandle = await Effect.runPromise(makeArtifactStore)
    const store = artifactHandle.store

    // 1. Concurrent callers run compute() exactly once
    let dedupRuns = 0
    const releaseDedup = await Effect.runPromise(Deferred.make<void>())
    const dedupStarted = await Effect.runPromise(Deferred.make<void>())
    const f1 = Effect.runFork(
      store.getOrCompute("dedup-key", () =>
        Effect.gen(function* () {
          dedupRuns += 1
          yield* Deferred.succeed(dedupStarted, undefined)
          yield* Deferred.await(releaseDedup)
          return "shared-value"
        }),
      ),
    )
    await Effect.runPromise(Deferred.await(dedupStarted))
    const f2 = Effect.runFork(
      store.getOrCompute("dedup-key", () =>
        Effect.sync(() => {
          dedupRuns += 1
          return "should-not-run"
        }),
      ),
    )
    await Effect.runPromise(Deferred.succeed(releaseDedup, undefined))
    const [r1, r2] = await Effect.runPromise(Effect.all([Fiber.join(f1), Fiber.join(f2)]))
    expect(r1).toBe("shared-value")
    expect(r2).toBe("shared-value")
    expect(dedupRuns).toBe(1)

    // 2. Interrupting leader fiber wakes waiters without deadlock and allows clean retry
    let attempts = 0
    const leaderEntered = await Effect.runPromise(Deferred.make<void>())
    const leaderFiber = Effect.runFork(
      store.getOrCompute("interrupt-key", () =>
        Effect.gen(function* () {
          attempts += 1
          yield* Deferred.succeed(leaderEntered, undefined)
          return yield* Effect.never
        }),
      ),
    )
    await Effect.runPromise(Deferred.await(leaderEntered))

    const waiterFiber = Effect.runFork(
      store.getOrCompute("interrupt-key", () =>
        Effect.sync(() => {
          attempts += 1
          return "waiter-compute"
        }),
      ),
    )
    await Effect.runPromise(Effect.sleep(Duration.millis(10)))
    await Effect.runPromise(Fiber.interrupt(leaderFiber))

    // Waiter completes promptly (no deadlock!)
    const waiterExit = await Effect.runPromise(Fiber.await(waiterFiber))
    expect(Exit.isFailure(waiterExit)).toBe(true)

    // Subsequent call retries compute() cleanly and succeeds!
    const recovered = await Effect.runPromise(
      store.getOrCompute("interrupt-key", () =>
        Effect.sync(() => {
          attempts += 1
          return "recovered-value"
        }),
      ),
    )
    expect(recovered).toBe("recovered-value")
    expect(attempts).toBe(2)
  })

  test("Blocking #5: ProviderLayer.dual memoizeLazyProvider does not deadlock after factory interruption", async () => {
    let factoryCalls = 0
    const factoryEntered = await Effect.runPromise(Deferred.make<void>())

    const dual = ProviderLayer.dual({
      type: "dual:interrupt-test",
      local: Effect.gen(function* () {
        factoryCalls += 1
        if (factoryCalls === 1) {
          yield* Deferred.succeed(factoryEntered, undefined)
          return yield* Effect.never
        }
        return {
          reconcile: ({ news }) => Effect.succeed({ id: "local-ok", ...news }),
          delete: () => Effect.void,
        }
      }),
      live: Effect.succeed({
        reconcile: ({ news }) => Effect.succeed({ id: "live-ok", ...news }),
        delete: () => Effect.void,
      }),
    })

    const localFactory = dual.typedProvider.modes!.local
    const leader = Effect.runFork(localFactory)
    await Effect.runPromise(Deferred.await(factoryEntered))
    const waiter = Effect.runFork(localFactory)
    await Effect.runPromise(Effect.sleep(Duration.millis(10)))
    await Effect.runPromise(Fiber.interrupt(leader))

    const waiterExit = await Effect.runPromise(Fiber.await(waiter))
    expect(Exit.isFailure(waiterExit)).toBe(true)

    // Next lookup retries cleanly and caches the resolved provider
    const resolved1 = await Effect.runPromise(localFactory)
    const resolved2 = await Effect.runPromise(localFactory)
    expect(resolved1.type).toBe("dual:interrupt-test")
    expect(resolved2).toBe(resolved1)
    expect(factoryCalls).toBe(2)
  })

  test("Blocking #6: dynamic flatMapOutput cycles fail cleanly in makePlan & applyPlan, and non-cycle consumers await readyStableMap", async () => {
    const kv = makeKvCloudProvider()
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const layer = Layer.merge(mem.layer, ProviderRegistryLayer([kv.provider]))

    // 1. Seed a settled trigger resource `seed` so `flatMapOutput` executes during `makePlan`
    await Effect.runPromise(
      makePlan({
        stack: "cyc",
        stage: "prod",
        resources: [{ logicalId: "seed", type: "kv:store", props: { name: "seed", tier: "go" } }],
      }).pipe(
        Effect.flatMap((p) => applyPlan(p, { retry: false })),
        Effect.provide(layer),
      ),
    )

    const seedProxy = outputProxy<KvAttr>(resourceOutput<KvAttr>("seed"))
    const aProxy = outputProxy<KvAttr>(resourceOutput<KvAttr>("a"))
    const cProxy = outputProxy<KvAttr>(resourceOutput<KvAttr>("c"))

    // 1a. makePlan self-cycle via flatMapOutput -> DeclarationCycleError
    const planSelfExit = await Effect.runPromise(
      Effect.exit(
        makePlan({
          stack: "cyc",
          stage: "prod",
          resources: [
            { logicalId: "seed", type: "kv:store", props: { name: "seed", tier: "go" } },
            {
              logicalId: "a",
              type: "kv:store",
              props: {
                name: "a",
                refId: flatMapOutput(seedProxy.tier, () => aProxy.id),
              },
            },
          ],
        }).pipe(Effect.provide(layer)),
      ),
    )
    expect(Exit.isFailure(planSelfExit)).toBe(true)
    if (Exit.isFailure(planSelfExit)) {
      const err = Cause.squash(planSelfExit.cause) as { readonly _tag?: string }
      expect(err._tag).toBe("DeclarationCycleError")
    }

    // 1b. makePlan 2-node dynamic cycle (a -> c -> a) when a & c are NEW
    const planTwoCycleExit = await Effect.runPromise(
      Effect.exit(
        makePlan({
          stack: "cyc",
          stage: "prod",
          resources: [
            { logicalId: "seed", type: "kv:store", props: { name: "seed", tier: "go" } },
            {
              logicalId: "a",
              type: "kv:store",
              props: {
                name: "a",
                refId: flatMapOutput(seedProxy.tier, () => cProxy.id),
              },
            },
            {
              logicalId: "c",
              type: "kv:store",
              props: {
                name: "c",
                refId: flatMapOutput(seedProxy.tier, () => prop(refOutput<KvAttr>("a"), "id")),
              },
            },
          ],
        }).pipe(Effect.provide(layer)),
      ),
    )
    expect(Exit.isFailure(planTwoCycleExit)).toBe(true)
    if (Exit.isFailure(planTwoCycleExit)) {
      const err = Cause.squash(planTwoCycleExit.cause) as { readonly _tag?: string }
      expect(err._tag).toBe("RefCycleError")
    }

    // 1c. makePlan 2-node dynamic cycle (a -> c -> a) when a & c are ALREADY PERSISTED
    //     (exercises exposureInFlight / resolving stack cycle detection!)
    await Effect.runPromise(
      makePlan({
        stack: "cyc-persisted",
        stage: "prod",
        resources: [
          { logicalId: "seed", type: "kv:store", props: { name: "seed", tier: "go" } },
          { logicalId: "a", type: "kv:store", props: { name: "a" } },
          { logicalId: "c", type: "kv:store", props: { name: "c" } },
        ],
      }).pipe(
        Effect.flatMap((p) => applyPlan(p, { retry: false })),
        Effect.provide(layer),
      ),
    )
    const planPersistedCycleExit = await Effect.runPromise(
      Effect.exit(
        makePlan({
          stack: "cyc-persisted",
          stage: "prod",
          resources: [
            { logicalId: "seed", type: "kv:store", props: { name: "seed", tier: "go" } },
            {
              logicalId: "a",
              type: "kv:store",
              props: { name: "a", refId: flatMapOutput(seedProxy.tier, () => cProxy.id) },
            },
            {
              logicalId: "c",
              type: "kv:store",
              props: { name: "c", refId: flatMapOutput(seedProxy.tier, () => aProxy.id) },
            },
          ],
        }).pipe(Effect.provide(layer)),
      ),
    )
    expect(Exit.isFailure(planPersistedCycleExit)).toBe(true)
    if (Exit.isFailure(planPersistedCycleExit)) {
      const err = Cause.squash(planPersistedCycleExit.cause) as { readonly _tag?: string }
      expect(err._tag).toBe("DeclarationCycleError")
    }

    // 2. applyPlan dynamic cycles on a FRESH stage (flatMapOutput stays unresolved during makePlan)
    const freshScope = { stack: "cyc-apply", stage: "fresh" }
    const freshSeed = outputProxy<KvAttr>(resourceOutput<KvAttr>("seed"))
    const freshA = outputProxy<KvAttr>(resourceOutput<KvAttr>("a"))
    const freshC = outputProxy<KvAttr>(resourceOutput<KvAttr>("c"))

    // 2a. applyPlan mutual dynamic cycle (a -> c & c -> a)
    const applyMutualExit = await Effect.runPromise(
      Effect.exit(
        makePlan({
          ...freshScope,
          resources: [
            { logicalId: "seed", type: "kv:store", props: { name: "seed", tier: "go" } },
            {
              logicalId: "a",
              type: "kv:store",
              props: { name: "a", refId: flatMapOutput(freshSeed.tier, () => freshC.id) },
            },
            {
              logicalId: "c",
              type: "kv:store",
              props: { name: "c", refId: flatMapOutput(freshSeed.tier, () => freshA.id) },
            },
          ],
        }).pipe(
          Effect.flatMap((p) => applyPlan(p, { retry: false })),
          Effect.provide(layer),
        ),
      ),
    )
    expect(Exit.isFailure(applyMutualExit)).toBe(true)
    if (Exit.isFailure(applyMutualExit)) {
      const err = Cause.squash(applyMutualExit.cause) as { readonly _tag?: string }
      expect(err._tag).toBe("DeclarationCycleError")
    }

    // 2b. applyPlan dynamic-plus-static cycle (a dynamically awaits c; c statically waits on a)
    const freshScope2 = { stack: "cyc-apply-2", stage: "fresh" }
    const applyDynStaticExit = await Effect.runPromise(
      Effect.exit(
        makePlan({
          ...freshScope2,
          resources: [
            { logicalId: "seed", type: "kv:store", props: { name: "seed", tier: "go" } },
            {
              logicalId: "a",
              type: "kv:store",
              props: { name: "a", refId: flatMapOutput(freshSeed.tier, () => freshC.id) },
            },
            {
              logicalId: "c",
              type: "kv:store",
              props: { name: "c", refId: freshA.id },
            },
          ],
        }).pipe(
          Effect.flatMap((p) => applyPlan(p, { retry: false })),
          Effect.provide(layer),
        ),
      ),
    )
    expect(Exit.isFailure(applyDynStaticExit)).toBe(true)
    if (Exit.isFailure(applyDynStaticExit)) {
      const err = Cause.squash(applyDynStaticExit.cause) as { readonly _tag?: string }
      expect(err._tag).toBe("DeclarationCycleError")
    }

    // 3. Non-cycle consumer reading a cycle member via flatMapOutput awaits readyStableMap (NEVER reads unfinished precreate output!)
    const precreateDone = await Effect.runPromise(Deferred.make<void>())
    const releaseW1Reconcile = await Effect.runPromise(Deferred.make<void>())
    let observedByConsumer: unknown = undefined

    const cycleProvider = defineProvider<
      { readonly name: string; readonly observed?: unknown },
      { readonly id: string; readonly phase: string; readonly observed?: unknown },
      never
    >({
      type: "cyc:node",
      precreate: ({ fqn }) =>
        Effect.gen(function* () {
          if (fqn === "w1") {
            yield* Deferred.succeed(precreateDone, undefined)
          }
          return { id: `${fqn}-pre`, phase: "precreate" }
        }),
      reconcile: ({ fqn, news }) =>
        Effect.gen(function* () {
          if (fqn === "w1") {
            yield* Deferred.await(releaseW1Reconcile)
          }
          if (fqn === "consumer") {
            observedByConsumer = news.observed
          }
          return { id: `${fqn}-final`, phase: "reconciled", observed: news.observed }
        }),
      delete: () => Effect.void,
    })

    const cycMem = await Effect.runPromise(makeInMemoryStateStore)
    const cycLayer = Layer.merge(cycMem.layer, ProviderRegistryLayer([cycleProvider]))

    const w1Out = outputProxy<{ readonly id: string; readonly phase: string }>(resourceOutput("w1"))
    const w2Out = outputProxy<{ readonly id: string; readonly phase: string }>(resourceOutput("w2"))
    const triggerOut = outputProxy<{ readonly id: string; readonly phase: string }>(
      resourceOutput("trigger"),
    )

    const applyFiber = Effect.runFork(
      makePlan({
        stack: "stable-order",
        stage: "prod",
        resources: [
          { logicalId: "trigger", type: "cyc:node", props: { name: "trigger" } },
          {
            logicalId: "w1",
            type: "cyc:node",
            props: { name: "w1" },
            bindings: [{ sid: "b-w2", tag: "peer", data: { peerId: w2Out.id } }],
          },
          {
            logicalId: "w2",
            type: "cyc:node",
            props: { name: "w2" },
            bindings: [{ sid: "b-w1", tag: "peer", data: { peerId: w1Out.id } }],
          },
          {
            logicalId: "consumer",
            type: "cyc:node",
            props: {
              name: "consumer",
              // Dynamic flatMapOutput reads w1 AFTER trigger finishes, while w1 is mid-precreate!
              observed: flatMapOutput(triggerOut.id, () => w1Out.phase),
            },
          },
        ],
      }).pipe(
        Effect.flatMap((p) => applyPlan(p, { retry: false })),
        Effect.provide(cycLayer),
      ),
    )

    // Wait until w1 has published its precreate output into outputsMap/readyMap,
    // and give consumer plenty of time to attempt reading w1 BEFORE w1 finishes reconcile.
    await Effect.runPromise(Deferred.await(precreateDone))
    await Effect.runPromise(Effect.sleep(Duration.millis(25)))
    expect(observedByConsumer).toBeUndefined()

    // Release w1 reconcile -> w1 reaches readyStableMap -> consumer sees "reconciled"!
    await Effect.runPromise(Deferred.succeed(releaseW1Reconcile, undefined))
    const stableRes = await Effect.runPromise(Fiber.join(applyFiber))
    expect(observedByConsumer).toBe("reconciled")
    expect((stableRes.outputs.consumer as { readonly observed: string }).observed).toBe("reconciled")
  })

  test("Blocking #7: LookupOfManagedResourceError inspects updating.old and replacing .old chains, and ignores null/empty identity fields", async () => {
    // 1. matchesManagedResourceAttr rejects null/empty optional identity matches
    expect(
      matchesManagedResourceAttr(
        { id: "id-1", arn: null, name: "alpha" },
        { id: "id-2", arn: null, name: "beta" },
      ),
    ).toBe(false)
    expect(
      matchesManagedResourceAttr(
        { id: "", arn: "arn-1" },
        { id: "", arn: "arn-2" },
      ),
    ).toBe(false)
    expect(
      matchesManagedResourceAttr(
        { arn: "" },
        { arn: "" },
        ["arn"],
      ),
    ).toBe(false)
    expect(
      matchesManagedResourceAttr(
        { arn: null },
        { arn: null },
        ["arn"],
      ),
    ).toBe(false)
    expect(
      matchesManagedResourceAttr(
        { arn: "arn:aws:s3:::bucket-a" },
        { arn: "arn:aws:s3:::bucket-a" },
        ["arn"],
      ),
    ).toBe(true)

    // 2. End-to-end lookupOutput during in-flight `updating` (attr: undefined, old.attr matches)
    //    and `replacing` (attr: undefined, old chain matches), in BOTH makePlan and applyPlan!
    const managedRecord: KvAttr = {
      id: "kv-managed-1",
      name: "owned-inflight",
      tier: "standard",
      endpoint: { host: "owned-inflight.internal", port: 5432 },
    }
    const distinctExternal: Record<string, unknown> = {
      id: "ext-distinct",
      arn: null,
      name: "external-distinct",
      tier: "standard",
      endpoint: { host: "ext.internal", port: 5432 },
    }
    const kv = makeKvCloudProvider({
      externalRecords: {
        "kv-managed-1": managedRecord,
        "ext-distinct": distinctExternal as unknown as KvAttr,
      },
    })
    const mem = await Effect.runPromise(makeInMemoryStateStore)
    const layer = Layer.merge(mem.layer, ProviderRegistryLayer([kv.provider]))
    const scope = { stack: "lkp", stage: "prod" }

    // Seed an in-flight `updating` row with attr: undefined and old.attr matching managedRecord
    await Effect.runPromise(
      mem.seed(scope, [
        {
          kind: "resource",
          status: "updating",
          fqn: "inflightDb",
          logicalId: "inflightDb",
          resourceType: "kv:store",
          instanceId: "inst-upd",
          providerVersion: 1,
          downstream: [],
          props: { name: "owned-inflight", tier: "v2" },
          bindings: [],
          attr: undefined,
          old: {
            props: { name: "owned-inflight", tier: "standard" },
            bindings: [],
            attr: managedRecord,
          },
        },
      ]),
    )

    const updatingPlanExit = await Effect.runPromise(
      Effect.exit(
        makePlan({
          ...scope,
          resources: [
            {
              logicalId: "reader",
              type: "kv:store",
              props: {
                name: "reader",
                refId: lookupOutput<KvAttr>("kv:store", { name: "owned-inflight" }).id,
              },
            },
          ],
        }).pipe(Effect.provide(layer)),
      ),
    )
    expect(Exit.isFailure(updatingPlanExit)).toBe(true)
    if (Exit.isFailure(updatingPlanExit)) {
      const err = Cause.squash(updatingPlanExit.cause) as { readonly _tag?: string; readonly fqn?: string }
      expect(err._tag).toBe("LookupOfManagedResourceError")
      expect(err.fqn).toBe("inflightDb")
    }

    // Seed an in-flight `replacing` row with attr: undefined and `.old` matching managedRecord,
    // and test applyPlan path via unresolved query (depends on a resource created during apply)
    const scopeRep = { stack: "lkp-rep", stage: "prod" }
    await Effect.runPromise(
      mem.seed(scopeRep, [
        {
          kind: "resource",
          status: "replacing",
          fqn: "replacingDb",
          logicalId: "replacingDb",
          resourceType: "kv:store",
          instanceId: "inst-rep-new",
          providerVersion: 1,
          downstream: [],
          props: { name: "owned-inflight-v2" },
          bindings: [],
          attr: undefined,
          deleteFirst: false,
          old: {
            kind: "resource",
            status: "created",
            fqn: "replacingDb",
            logicalId: "replacingDb",
            resourceType: "kv:store",
            instanceId: "inst-rep-old",
            providerVersion: 1,
            downstream: [],
            props: { name: "owned-inflight" },
            bindings: [],
            attr: managedRecord,
          },
        },
      ]),
    )

    const seedRes = outputProxy<KvAttr>(resourceOutput<KvAttr>("seed"))
    const replacingApplyExit = await Effect.runPromise(
      Effect.exit(
        makePlan({
          ...scopeRep,
          resources: [
            { logicalId: "seed", type: "kv:store", props: { name: "owned-inflight" } },
            {
              logicalId: "reader",
              type: "kv:store",
              props: {
                name: "reader",
                // Query depends on `seed.name`, so lookup evaluates inside `applyPlan`!
                refId: lookupOutput<KvAttr>("kv:store", { name: seedRes.name }).id,
              },
            },
          ],
        }).pipe(
          Effect.flatMap((p) => applyPlan(p, { retry: false })),
          Effect.provide(layer),
        ),
      ),
    )
    expect(Exit.isFailure(replacingApplyExit)).toBe(true)
    if (Exit.isFailure(replacingApplyExit)) {
      const err = Cause.squash(replacingApplyExit.cause) as { readonly _tag?: string; readonly fqn?: string }
      expect(err._tag).toBe("LookupOfManagedResourceError")
      expect(err.fqn).toBe("replacingDb")
    }

    // Distinct resource with matching `arn: null` does NOT false-positive!
    const scopeNull = { stack: "lkp-null", stage: "prod" }
    await Effect.runPromise(
      mem.seed(scopeNull, [
        {
          kind: "resource",
          status: "created",
          fqn: "managedNullArn",
          logicalId: "managedNullArn",
          resourceType: "kv:store",
          instanceId: "inst-null",
          providerVersion: 1,
          downstream: [],
          props: { name: "managed-null" },
          bindings: [],
          attr: { id: "kv-other", arn: null, name: "managed-null" },
        },
      ]),
    )
    const nullArnRes = await Effect.runPromise(
      makePlan({
        ...scopeNull,
        resources: [
          {
            logicalId: "reader",
            type: "kv:store",
            props: {
              name: "reader",
              refId: lookupOutput<KvAttr>("kv:store", { name: "external-distinct" }).id,
            },
          },
        ],
      }).pipe(
        Effect.flatMap((p) => applyPlan(p, { retry: false })),
        Effect.provide(layer),
      ),
    )
    expect((nullArnRes.outputs.reader as KvAttr).refId).toBe("ext-distinct")
  })

  test("Blocking #8 & Polish items: outputProxy Object.prototype methods, Secrets strict/nested/hasOwn, physicalName non-finite guard, and testing.ts polish", async () => {
    // 1. Blocking #8: outputProxy preserves Object.prototype methods
    const p = outputProxy<KvAttr>(resourceOutput<KvAttr>("db"))
    expect(Object.prototype.hasOwnProperty.call(p, "kind")).toBe(true)
    expect(p.hasOwnProperty("kind")).toBe(true)
    expect(p.hasOwnProperty("nonexistent")).toBe(false)
    expect(p.propertyIsEnumerable("kind")).toBe(true)
    expect(p.isPrototypeOf({})).toBe(false)
    expect(typeof p.toLocaleString()).toBe("string")

    // 2. Polish #1: Secrets fails closed on non-string decrypted secret, guards Object.hasOwn on stage, and discovers `/` & uppercase `_` nested prefixes
    const enc = await Effect.runPromise(makePassphraseEncryption("polish-sec", { iterations: 1000 }))
    const nonStringEnv = await Effect.runPromise(
      enc.encrypt({ notAString: 42 }, secretEncryptionContext({ stage: "prod", key: "OBJ_SECRET" })),
    )
    const nonStringLayer = Secrets.layer({
      stage: "prod",
      encryption: enc,
      secrets: { stages: { prod: { OBJ_SECRET: nonStringEnv } } },
    })
    const nonStringExit = await Effect.runPromise(
      Effect.exit(Secrets.string("OBJ_SECRET").pipe(Effect.provide(nonStringLayer))),
    )
    expect(Exit.isFailure(nonStringExit)).toBe(true)

    // Stage named "toString" does not read Object.prototype
    const protoStageLayer = Secrets.layer({
      stage: "toString",
      secrets: { defaults: { SAFE: "ok" }, stages: { prod: { SAFE: "prod" } } },
    })
    const protoSafe = await Effect.runPromise(Secrets.string("SAFE").pipe(Effect.provide(protoStageLayer)))
    expect(protoSafe).toBe("ok")

    // Nested prefix discovery supports `/` and uppercase `_`
    const nestedProvider = Secrets.makeProvider({
      stage: "prod",
      secrets: {
        stages: {
          prod: {
            "svc/host": "slash.internal",
            "SVC_PORT": "8080",
          },
        },
      },
    })
    const slashChild = await Effect.runPromise(nestedProvider.load(["svc"]))
    expect(slashChild?._tag).toBe("Record")
    if (slashChild?._tag === "Record") {
      expect(slashChild.keys.has("host")).toBe(true)
      expect(slashChild.keys.has("PORT")).toBe(true)
    }

    // 3. Polish #3: physicalName guards NaN / Infinity maxLength & hashLength
    const nanName = physicalName({
      stack: "app",
      stage: "prod",
      fqn: "db",
      maxLength: Number.NaN,
      hashLength: Number.POSITIVE_INFINITY,
    })
    expect(nanName.length).toBeGreaterThanOrEqual(8)
    expect(nanName.length).toBeLessThanOrEqual(63)
    expect(nanName).toMatch(/^app-prod-db-[0-9a-f]{8}$/)

    // 4. Polish #2: testing.ts — sync throw in body still runs teardown, `{ stack: undefined }` keeps defaultStack,
    //    fault-injecting store traces/faults setOutput & deleteStack, simulateCheckpointCrashes decodes encrypted rows
    const kv = makeKvCloudProvider()
    const harness = await Effect.runPromise(
      createTestHarness({
        providers: [kv.provider],
        defaultStack: "preserved-default",
      }),
    )

    // { stack: undefined } does not clobber defaultStack
    const resolvedStack = await Effect.runPromise(
      harness.withScratchStack(
        (scratch) => Effect.succeed(scratch.stack),
        { stack: undefined, testName: "keep-default" },
      ),
    )
    expect(resolvedStack).toBe("preserved-default")

    // Sync throw inside body(handle) triggers teardown cleanly
    const syncThrowExit = await Effect.runPromise(
      Effect.exit(
        harness.withScratchStack((_scratch) => {
          throw new Error("sync-body-boom")
        }),
      ),
    )
    expect(Exit.isFailure(syncThrowExit)).toBe(true)

    // makeFaultInjectingStateStore traces & faults setOutput and deleteStack
    const rawMem = await Effect.runPromise(makeInMemoryStateStore)
    const faultStore = await Effect.runPromise(makeFaultInjectingStateStore(rawMem.store))
    await Effect.runPromise(
      faultStore.store.setOutput({ stack: "s", stage: "d", value: { ok: true } }),
    )
    await Effect.runPromise(faultStore.store.deleteStack({ stack: "s", stage: "d" }))
    const trace = await Effect.runPromise(faultStore.trace)
    expect(trace.map((e) => e.op)).toEqual(["setOutput", "deleteStack"])

    await Effect.runPromise(faultStore.setPolicy({ onStatus: "output", phase: "before-write" }))
    const outputFaultExit = await Effect.runPromise(
      Effect.exit(faultStore.store.setOutput({ stack: "s", stage: "d", value: { fail: true } })),
    )
    expect(Exit.isFailure(outputFaultExit)).toBe(true)

    // simulateCheckpointCrashes decodes encrypted rows and verifies settled status + props + outputs
    const encSim = await Effect.runPromise(makePassphraseEncryption("sim-enc", { iterations: 1000 }))
    const encSimReport = await Effect.runPromise(
      simulateCheckpointCrashes({
        stack: "sim-enc",
        stage: "test",
        phases: ["after-write"],
        createEnv: () =>
          Effect.sync(() => ({
            providerLayer: ProviderRegistryLayer([makeKvCloudProvider().provider]),
            encryption: encSim,
          })),
        operation: Effect.gen(function* () {
          const plan = yield* makePlan({
            stack: "sim-enc",
            stage: "test",
            resources: [
              {
                logicalId: "secretDb",
                type: "kv:store",
                props: { name: "vault", secret: Redacted.make("sim-secret-value") },
              },
            ],
            output: { dbName: "vault" },
          })
          return yield* applyPlan(plan, { retry: false })
        }),
        verify: ({ snapshot }) =>
          Effect.sync(() => {
            const row = snapshot.get("secretDb") as ResourceState
            const decodedSecret = (row.props as Record<string, unknown>).secret
            expect(Redacted.isRedacted(decodedSecret)).toBe(true)
            expect(Redacted.value(decodedSecret as Redacted.Redacted<string>)).toBe("sim-secret-value")
          }),
      }),
    )
    expect(encSimReport.allRecovered).toBe(true)
    expect(encSimReport.observedStatuses).toContain("output")
  })
})
