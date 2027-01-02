import { describe, expect, test } from "bun:test"
import { Cause, Duration, Effect, Exit, Layer, Random, Redacted } from "effect"
import {
  Arbitrary,
  between,
  checkOracle,
  checkProperty,
  constantFrom,
  literals,
} from "../../../tools/norn-ts/test/property.ts"
import {
  applyPlan,
  canonicalString,
  canonicalize,
  collectReferences,
  collectRefs,
  collectUpstream,
  createReconcilerActor,
  decodeSecretsInValue,
  deepEqual,
  defineProvider,
  DeleteInProgress,
  detectDrift,
  encodeSecretsInValue,
  evaluateAvailable,
  evaluateOutputs,
  getIn,
  hashInput,
  havePropsChanged,
  isEncryptedEnvelope,
  isResolved,
  isResourceState,
  lookupOutput,
  makeCollectingEventSink,
  makeDestroyPlan,
  makeInMemoryStateStore,
  makePassphraseEncryption,
  makePlan,
  mapOutput,
  matchesManagedResourceAttr,
  materializeStableRefs,
  omitRenamePolicy,
  outputEncryptionContext,
  planDrift,
  prop,
  ProviderRegistryLayer,
  rebindSameStackRefs,
  renamedFrom,
  repairDrift,
  resourceOutput,
  rowEncryptionContext,
  setIn,
  StateStore,
  StateStoreError,
  stripEffects,
  stripUnresolved,
  withStateEncryption,
  type ActionState,
  type ActorFencing,
  type CreatedResourceState,
  type EncryptedEnvelope,
  type FQN,
  type RanActionState,
  type ReplacedResourceState,
  type ResourceState,
  type StackSpec,
  type StateStoreShape,
  type UpdatingResourceState,
} from "../src/index.ts"

function expectFailureTag(exit: Exit.Exit<unknown, unknown>, expectedTag: string): Record<string, unknown> {
  expect(Exit.isFailure(exit)).toBe(true)
  if (!Exit.isFailure(exit)) {
    throw new Error(`expected failure tag ${expectedTag}`)
  }
  const err = Cause.squash(exit.cause) as {
    readonly _tag?: string
    readonly cause?: { readonly _tag?: string; readonly cause?: { readonly _tag?: string } }
  }
  const tags = [err._tag, err.cause?._tag, err.cause?.cause?._tag]
  expect(tags).toContain(expectedTag)
  return err as Record<string, unknown>
}

function makeSharedDag(depth: number, leaf: Record<string, unknown> = { ok: true, count: 7 }): Record<string, unknown> {
  let node: Record<string, unknown> = leaf
  for (let i = 0; i < depth; i += 1) {
    node = { left: node, right: node }
  }
  return node
}

describe("P1-P9 and Perf-4/Perf-5 hardening properties and oracles", () => {
  test("P1: crash or failure during update or Phase 3 convergence on status='replaced' preserves baseline so retry reconciles live infra", () =>
    Effect.runPromise(
      checkProperty(
        "replaced resource update never silently drops live updates on reconcile failure",
        ["update-phase1", "converge-phase3"] as const,
        (scenario) =>
          Effect.gen(function* () {
            if (scenario === "update-phase1") {
              const cloud = new Map<string, Record<string, unknown>>()
              const oldGen: CreatedResourceState = {
                kind: "resource",
                status: "created",
                fqn: "db",
                logicalId: "db",
                resourceType: "svc:db",
                instanceId: "inst-old",
                providerVersion: 1,
                downstream: [],
                props: { name: "db-old", tier: "v0" },
                bindings: [],
                attr: { id: "id-old", name: "db-old", tier: "v0" },
              }
              const replacedRow: ReplacedResourceState = {
                kind: "resource",
                status: "replaced",
                fqn: "db",
                logicalId: "db",
                resourceType: "svc:db",
                instanceId: "inst-new",
                providerVersion: 1,
                downstream: [],
                props: { name: "db-new", tier: "v1" },
                bindings: [{ sid: "b1", tag: "cfg", data: { mode: "v1" } }],
                attr: { id: "id-new", name: "db-new", tier: "v1", mode: "v1" },
                old: oldGen,
                deleteFirst: false,
              }
              cloud.set("db-old", { ...oldGen.attr })
              cloud.set("db-new", { ...replacedRow.attr })

              let failReconcile = true
              let reconcileCalls = 0
              const prov = defineProvider<Record<string, unknown>, Record<string, unknown>>({
                type: "svc:db",
                version: 1,
                reconcile: (input) =>
                  Effect.suspend(() => {
                    reconcileCalls += 1
                    if (failReconcile) {
                      return Effect.fail(new Error("transient-reconcile-crash"))
                    }
                    const nextAttr = {
                      id: String(input.output?.id ?? "id-new"),
                      name: String(input.news.name),
                      tier: String(input.news.tier),
                      mode: String((input.bindings[0]?.data as Record<string, unknown> | undefined)?.mode ?? ""),
                    }
                    cloud.set(String(input.news.name), nextAttr)
                    return Effect.succeed(nextAttr)
                  }),
                delete: (input) =>
                  Effect.sync(() => {
                    cloud.delete(String(input.output.name))
                  }),
              })

              const mem = yield* makeInMemoryStateStore
              const scope = { stack: "p1", stage: "prod" }
              yield* mem.seed(scope, [replacedRow])
              const env = Layer.mergeAll(mem.layer, ProviderRegistryLayer([prov]))

              const desiredSpec: StackSpec = {
                ...scope,
                resources: [
                  {
                    logicalId: "db",
                    type: "svc:db",
                    props: { name: "db-new", tier: "v2" },
                    bindings: [{ sid: "b1", tag: "cfg", data: { mode: "v2" } }],
                  },
                ],
              }

              const plan1 = yield* makePlan(desiredSpec).pipe(Effect.provide(env), Random.withSeed(1))
              expect(plan1.resources.db?.action).toBe("update")

              const crashExit = yield* Effect.exit(
                applyPlan(plan1, { retry: false }).pipe(Effect.provide(env), Random.withSeed(1)),
              )
              expect(Exit.isFailure(crashExit)).toBe(true)

              const snapAfterCrash = yield* mem.snapshot(scope)
              const rowAfterCrash = snapAfterCrash.get("db") as ResourceState
              expect(rowAfterCrash.status).toBe("replaced")
              expect((rowAfterCrash.props as Record<string, unknown>).tier).toBe("v1")
              expect((rowAfterCrash.bindings[0]?.data as Record<string, unknown> | undefined)?.mode).toBe("v1")
              expect(cloud.get("db-new")?.tier).toBe("v1")

              failReconcile = false
              const plan2 = yield* makePlan(desiredSpec).pipe(Effect.provide(env), Random.withSeed(2))
              expect(plan2.resources.db?.action).toBe("update")

              yield* applyPlan(plan2, { retry: false }).pipe(Effect.provide(env), Random.withSeed(2))
              const snapAfterRetry = yield* mem.snapshot(scope)
              const rowAfterRetry = snapAfterRetry.get("db") as ResourceState
              expect(rowAfterRetry.status).toBe("created")
              expect((rowAfterRetry.props as Record<string, unknown>).tier).toBe("v2")
              expect((rowAfterRetry.attr as Record<string, unknown>).tier).toBe("v2")
              expect((rowAfterRetry.attr as Record<string, unknown>).mode).toBe("v2")
              expect(cloud.get("db-new")?.tier).toBe("v2")
              expect(cloud.get("db-new")?.mode).toBe("v2")
              expect(cloud.has("db-old")).toBe(false)
              expect(reconcileCalls).toBe(2)
              return
            }

            const cloud = new Map<string, Record<string, unknown>>()
            let drainBlocked = true
            let failConverge = false
            let w1ReconcileCount = 0

            const workerProv = defineProvider<Record<string, unknown>, Record<string, unknown>>({
              type: "cyc:w",
              version: 1,
              diff: (input) =>
                Effect.sync(() =>
                  input.olds.gen !== input.news.gen
                    ? { action: "replace" as const, deleteFirst: false }
                    : undefined,
                ),
              precreate: (input) =>
                Effect.sync(() => {
                  const attr = { id: `${input.fqn}:${input.instanceId.slice(0, 6)}`, ver: 0 }
                  cloud.set(input.instanceId, attr)
                  return attr
                }),
              reconcile: (input) =>
                Effect.suspend(() => {
                  if (input.fqn === "w1") {
                    w1ReconcileCount += 1
                    if (input.op === "update" && failConverge) {
                      return Effect.fail(new Error("phase3-converge-crash"))
                    }
                  }
                  const peerId = String(input.bindings[0]?.data ?? "")
                  const nextAttr = {
                    id: `${input.fqn}:${input.instanceId.slice(0, 6)}:${String(input.news.gen)}`,
                    gen: input.news.gen,
                    peerId,
                  }
                  cloud.set(input.instanceId, nextAttr)
                  return Effect.succeed(nextAttr)
                }),
              delete: (input) =>
                Effect.suspend(() => {
                  if (drainBlocked) {
                    return Effect.fail(new DeleteInProgress({ fqn: input.fqn, message: "draining" }))
                  }
                  cloud.delete(input.instanceId)
                  return Effect.void
                }),
            })

            const mem = yield* makeInMemoryStateStore
            const scope = { stack: "p1-cyc", stage: "prod" }
            const env = Layer.mergeAll(mem.layer, ProviderRegistryLayer([workerProv]))

            const makeCycleSpec = (gen: number): StackSpec => ({
              ...scope,
              resources: [
                {
                  logicalId: "w1",
                  type: "cyc:w",
                  props: { gen },
                  bindings: [{ sid: "peer", tag: "rpc", data: prop(resourceOutput("w2"), "id") }],
                },
                {
                  logicalId: "w2",
                  type: "cyc:w",
                  props: { gen },
                  bindings: [{ sid: "peer", tag: "rpc", data: prop(resourceOutput("w1"), "id") }],
                },
              ],
            })

            const initPlan = yield* makePlan(makeCycleSpec(1)).pipe(Effect.provide(env), Random.withSeed(10))
            yield* applyPlan(initPlan, { retry: false }).pipe(Effect.provide(env), Random.withSeed(10))

            failConverge = true
            w1ReconcileCount = 0
            const repPlan = yield* makePlan(makeCycleSpec(2)).pipe(Effect.provide(env), Random.withSeed(11))
            const phase3Crash = yield* Effect.exit(
              applyPlan(repPlan, { retry: false }).pipe(Effect.provide(env), Random.withSeed(11)),
            )
            expect(Exit.isFailure(phase3Crash)).toBe(true)

            const midSnap = yield* mem.snapshot(scope)
            const w1Mid = midSnap.get("w1") as ResourceState
            const w2Mid = midSnap.get("w2") as ResourceState
            expect(w1Mid.status).toBe("replaced")
            expect(w1Mid.bindings[0]?.data).not.toBe(w2Mid.attr?.id)

            failConverge = false
            drainBlocked = false
            const retryPlan = yield* makePlan(makeCycleSpec(2)).pipe(Effect.provide(env), Random.withSeed(12))
            expect(retryPlan.resources.w1?.action).toBe("update")

            yield* applyPlan(retryPlan, { retry: false }).pipe(Effect.provide(env), Random.withSeed(12))
            const finalSnap = yield* mem.snapshot(scope)
            const w1Final = finalSnap.get("w1") as ResourceState
            const w2Final = finalSnap.get("w2") as ResourceState
            expect(w1Final.status).toBe("created")
            expect(w2Final.status).toBe("created")
            expect(w1Final.bindings[0]?.data).toBe(w2Final.attr?.id)
            expect((w1Final.attr as Record<string, unknown>).peerId).toBe(w2Final.attr?.id)
            expect(cloud.get(w1Final.instanceId)?.peerId).toBe(w2Final.attr?.id)
            expect(w1ReconcileCount).toBeGreaterThanOrEqual(2)
          }),
      ),
    ))

  test("P2: chained rename migrations execute strictly sequentially in destination-first order without losing state on crash", () =>
    Effect.runPromise(
      checkProperty(
        "chained rename migrations never overwrite source before destination commits",
        [0, 1, 2] as const,
        (crashAtWriteIndex) =>
          Effect.gen(function* () {
            const mem = yield* makeInMemoryStateStore
            const scope = { stack: "p2", stage: "prod" }
            const writeOrder: FQN[] = []
            let writeCount = 0

            const delayedStore: StateStoreShape = {
              ...mem.store,
              set: (args) =>
                Effect.gen(function* () {
                  const delayMs = args.fqn === "D" ? 25 : args.fqn === "C" ? 15 : 1
                  yield* Effect.sleep(Duration.millis(delayMs))
                  const idx = writeCount
                  writeCount += 1
                  if (crashAtWriteIndex > 0 && idx === crashAtWriteIndex) {
                    return yield* Effect.fail(
                      new StateStoreError({
                        operation: "set",
                        message: `simulated-crash-at-${idx}`,
                      }),
                    )
                  }
                  writeOrder.push(args.fqn)
                  yield* mem.store.set(args)
                }),
            }

            const prov = defineProvider<Record<string, unknown>, Record<string, unknown>>({
              type: "svc",
              reconcile: (input) => Effect.succeed({ id: `id-${String(input.news.name)}`, ...input.news }),
              delete: () => Effect.void,
            })

            const initialRows: readonly CreatedResourceState[] = [
              {
                kind: "resource",
                status: "created",
                fqn: "A",
                logicalId: "A",
                resourceType: "svc",
                instanceId: "inst-A",
                providerVersion: 1,
                downstream: [],
                props: { name: "a" },
                bindings: [],
                attr: { id: "id-a", name: "a" },
              },
              {
                kind: "resource",
                status: "created",
                fqn: "B",
                logicalId: "B",
                resourceType: "svc",
                instanceId: "inst-B",
                providerVersion: 1,
                downstream: [],
                props: { name: "b" },
                bindings: [],
                attr: { id: "id-b", name: "b" },
              },
              {
                kind: "resource",
                status: "created",
                fqn: "C",
                logicalId: "C",
                resourceType: "svc",
                instanceId: "inst-C",
                providerVersion: 1,
                downstream: [],
                props: { name: "c" },
                bindings: [],
                attr: { id: "id-c", name: "c" },
              },
            ]
            yield* mem.seed(scope, initialRows)

            const spec: StackSpec = {
              ...scope,
              resources: [
                { logicalId: "D", type: "svc", props: { name: "c" }, renamedFrom: renamedFrom("C") },
                { logicalId: "C", type: "svc", props: { name: "b" }, renamedFrom: renamedFrom("B") },
                { logicalId: "B", type: "svc", props: { name: "a" }, renamedFrom: renamedFrom("A") },
              ],
            }

            const delayedEnv = Layer.mergeAll(
              Layer.succeed(StateStore, delayedStore),
              ProviderRegistryLayer([prov]),
            )
            const normalEnv = Layer.mergeAll(mem.layer, ProviderRegistryLayer([prov]))

            const plan = yield* makePlan(spec).pipe(Effect.provide(normalEnv), Random.withSeed(1))
            expect(plan.renameMigrations.map((m) => m.fqn)).toEqual(["D", "C", "B"])

            if (crashAtWriteIndex === 0) {
              yield* applyPlan(plan, { retry: false }).pipe(Effect.provide(delayedEnv), Random.withSeed(1))
              expect(writeOrder.slice(0, 3)).toEqual(["D", "C", "B"])
              const finalSnap = yield* mem.snapshot(scope)
              expect((finalSnap.get("D") as ResourceState).instanceId).toBe("inst-C")
              expect((finalSnap.get("C") as ResourceState).instanceId).toBe("inst-B")
              expect((finalSnap.get("B") as ResourceState).instanceId).toBe("inst-A")
              expect(finalSnap.has("A")).toBe(false)
            } else {
              const exit = yield* Effect.exit(
                applyPlan(plan, { retry: false }).pipe(Effect.provide(delayedEnv), Random.withSeed(1)),
              )
              expect(Exit.isFailure(exit)).toBe(true)
              const midSnap = yield* mem.snapshot(scope)
              const liveIds = new Set(
                [...midSnap.values()]
                  .filter(isResourceState)
                  .map((r) => r.instanceId),
              )
              expect(liveIds.has("inst-A")).toBe(true)
              expect(liveIds.has("inst-B")).toBe(true)
              expect(liveIds.has("inst-C")).toBe(true)

              const recoveryPlan = yield* makePlan(spec).pipe(Effect.provide(normalEnv), Random.withSeed(2))
              yield* applyPlan(recoveryPlan, { retry: false }).pipe(Effect.provide(normalEnv), Random.withSeed(2))
              const recoveredSnap = yield* mem.snapshot(scope)
              expect((recoveredSnap.get("D") as ResourceState).instanceId).toBe("inst-C")
              expect((recoveredSnap.get("C") as ResourceState).instanceId).toBe("inst-B")
              expect((recoveredSnap.get("B") as ResourceState).instanceId).toBe("inst-A")
              expect(recoveredSnap.has("A")).toBe(false)
            }
          }),
      ),
    ))

  test("P3: intra-row ciphertext swaps and AAD boundary collisions fail GCM authentication with StateEncryptionError", () =>
    Effect.runPromise(
      checkProperty(
        "every intra-row field swap and AAD encoding ambiguity is rejected by AES-256-GCM",
        [
          "swap-props-fields",
          "swap-props-attr",
          "swap-props-binding",
          "swap-bindings-sids",
          "swap-updating-old-to-props",
          "swap-replaced-old-to-props",
          "swap-replaced-gen1-gen2",
          "swap-action-input-output",
          "aad-injectivity",
          "aad-path-escaping",
        ] as const,
        (vector) =>
          Effect.gen(function* () {
            const enc = yield* makePassphraseEncryption("p3-master", { keyId: "k1", iterations: 1000 })
            const mem = yield* makeInMemoryStateStore
            const store = withStateEncryption(mem.store, enc)
            const scope = { stack: "app", stage: "prod" }

            if (vector === "aad-injectivity") {
              const encUndefKey = yield* makePassphraseEncryption("p3-master", { iterations: 1000 })
              const encEmptyKey = yield* makePassphraseEncryption("p3-master", { keyId: "", iterations: 1000 })
              const envUndefKey = yield* encUndefKey.encrypt("s1", "ctx")
              expectFailureTag(
                yield* Effect.exit(encEmptyKey.decrypt({ ...envUndefKey, keyId: "" }, "ctx")),
                "StateEncryptionError",
              )

              const envNoCtx = yield* enc.encrypt("s2", undefined)
              expectFailureTag(yield* Effect.exit(enc.decrypt(envNoCtx, "")), "StateEncryptionError")

              const structCtx = rowEncryptionContext({ ...scope, fqn: "db" })
              const spoofedStringCtx = JSON.stringify(["row", "app", "prod", "db", ""])
              const envStruct = yield* enc.encrypt("s3", structCtx)
              expectFailureTag(
                yield* Effect.exit(enc.decrypt(envStruct, spoofedStringCtx)),
                "StateEncryptionError",
              )

              yield* store.setOutput({ ...scope, value: Redacted.make("root-secret") })
              const rawRootEnv = (yield* mem.store.getOutput(scope)) as EncryptedEnvelope
              expect(isEncryptedEnvelope(rawRootEnv)).toBe(true)
              yield* mem.store.setOutput({ ...scope, value: { "": rawRootEnv } })
              expectFailureTag(yield* Effect.exit(store.getOutput(scope)), "StateEncryptionError")

              expectFailureTag(
                yield* Effect.exit(
                  enc.decrypt(rawRootEnv, outputEncryptionContext({ ...scope, key: "" })),
                ),
                "StateEncryptionError",
              )
              expect(yield* enc.decrypt(rawRootEnv, outputEncryptionContext(scope))).toBe("root-secret")
              return
            }

            if (vector === "aad-path-escaping") {
              yield* store.setOutput({
                ...scope,
                value: {
                  "a.b": Redacted.make("dotted"),
                  a: { b: Redacted.make("nested") },
                  "a\\": { b: Redacted.make("backslash-nested") },
                  "a\\.b": Redacted.make("backslash-dotted"),
                },
              })
              const rawOut = (yield* mem.store.getOutput(scope)) as Record<string, unknown>
              const dottedEnv = rawOut["a.b"] as EncryptedEnvelope
              const nestedEnv = (rawOut.a as Record<string, unknown>).b as EncryptedEnvelope
              const bsNestedEnv = (rawOut["a\\"] as Record<string, unknown>).b as EncryptedEnvelope
              const bsDottedEnv = rawOut["a\\.b"] as EncryptedEnvelope

              yield* mem.store.setOutput({
                ...scope,
                value: { ...rawOut, "a.b": nestedEnv, a: { b: dottedEnv } },
              })
              expectFailureTag(yield* Effect.exit(store.getOutput(scope)), "StateEncryptionError")

              yield* mem.store.setOutput({
                ...scope,
                value: { ...rawOut, "a\\": { b: bsDottedEnv }, "a\\.b": bsNestedEnv },
              })
              expectFailureTag(yield* Effect.exit(store.getOutput(scope)), "StateEncryptionError")
              return
            }

            if (vector === "swap-action-input-output") {
              const actRow: RanActionState = {
                kind: "action",
                status: "ran",
                fqn: "act",
                logicalId: "act",
                actionType: "task",
                downstream: [],
                inputHash: "sha256:abc",
                input: { secret: Redacted.make("in-sec") },
                output: { secret: Redacted.make("out-sec") },
              }
              yield* store.set({ ...scope, fqn: "act", value: actRow })
              const rawAct = (yield* mem.snapshot(scope)).get("act") as RanActionState
              const inEnv = (rawAct.input as Record<string, unknown>).secret as EncryptedEnvelope
              yield* mem.seed(scope, [{ ...rawAct, output: { secret: inEnv } }])
              expectFailureTag(
                yield* Effect.exit(store.get({ ...scope, fqn: "act" })),
                "StateEncryptionError",
              )
              return
            }

            if (vector === "swap-updating-old-to-props") {
              const updRow: UpdatingResourceState = {
                kind: "resource",
                status: "updating",
                fqn: "u",
                logicalId: "u",
                resourceType: "svc",
                instanceId: "inst-u",
                providerVersion: 1,
                downstream: [],
                props: { token: Redacted.make("active-token") },
                bindings: [],
                attr: { id: "1" },
                old: {
                  props: { token: Redacted.make("revoked-token") },
                  bindings: [],
                  attr: { id: "1" },
                },
              }
              yield* store.set({ ...scope, fqn: "u", value: updRow })
              const rawUpd = (yield* mem.snapshot(scope)).get("u") as UpdatingResourceState
              const revokedEnv = (rawUpd.old.props as Record<string, unknown>).token as EncryptedEnvelope
              yield* mem.seed(scope, [{ ...rawUpd, props: { token: revokedEnv } }])
              expectFailureTag(
                yield* Effect.exit(store.get({ ...scope, fqn: "u" })),
                "StateEncryptionError",
              )
              return
            }

            if (vector === "swap-replaced-old-to-props" || vector === "swap-replaced-gen1-gen2") {
              const gen2: CreatedResourceState = {
                kind: "resource",
                status: "created",
                fqn: "r",
                logicalId: "r",
                resourceType: "svc",
                instanceId: "inst-0",
                providerVersion: 1,
                downstream: [],
                props: { token: Redacted.make("gen2-revoked") },
                bindings: [],
                attr: { id: "0" },
              }
              const gen1: ReplacedResourceState = {
                kind: "resource",
                status: "replaced",
                fqn: "r",
                logicalId: "r",
                resourceType: "svc",
                instanceId: "inst-1",
                providerVersion: 1,
                downstream: [],
                props: { token: Redacted.make("gen1-revoked") },
                bindings: [],
                attr: { id: "1" },
                old: gen2,
                deleteFirst: false,
              }
              const head: ReplacedResourceState = {
                kind: "resource",
                status: "replaced",
                fqn: "r",
                logicalId: "r",
                resourceType: "svc",
                instanceId: "inst-2",
                providerVersion: 1,
                downstream: [],
                props: { token: Redacted.make("active") },
                bindings: [],
                attr: { id: "2" },
                old: gen1,
                deleteFirst: false,
              }
              yield* store.set({ ...scope, fqn: "r", value: head })
              const rawHead = (yield* mem.snapshot(scope)).get("r") as ReplacedResourceState
              const rawGen1 = rawHead.old as ReplacedResourceState
              const rawGen2 = rawGen1.old as CreatedResourceState

              if (vector === "swap-replaced-old-to-props") {
                const envGen1 = (rawGen1.props as Record<string, unknown>).token as EncryptedEnvelope
                yield* mem.seed(scope, [{ ...rawHead, props: { token: envGen1 } }])
              } else {
                const envGen2 = (rawGen2.props as Record<string, unknown>).token as EncryptedEnvelope
                yield* mem.seed(scope, [{ ...rawHead, old: { ...rawGen1, props: { token: envGen2 } } }])
              }
              expectFailureTag(
                yield* Effect.exit(store.get({ ...scope, fqn: "r" })),
                "StateEncryptionError",
              )
              return
            }

            const baseRow: CreatedResourceState = {
              kind: "resource",
              status: "created",
              fqn: "db",
              logicalId: "db",
              resourceType: "svc",
              instanceId: "inst-db",
              providerVersion: 1,
              downstream: [],
              props: {
                adminPassword: Redacted.make("admin-pw"),
                readonlyPassword: Redacted.make("ro-pw"),
              },
              bindings: [
                { sid: "a.b", tag: "k", data: { secret: Redacted.make("bind-ab") } },
                { sid: "a", tag: "k", data: { b: { secret: Redacted.make("bind-a-b") } } },
              ],
              attr: {
                adminPassword: Redacted.make("attr-admin-pw"),
              },
            }
            yield* store.set({ ...scope, fqn: "db", value: baseRow })
            const raw = (yield* mem.snapshot(scope)).get("db") as CreatedResourceState
            const rawProps = raw.props as Record<string, EncryptedEnvelope>
            const rawAttr = raw.attr as Record<string, EncryptedEnvelope>
            const rawBind0 = raw.bindings[0]!.data as Record<string, EncryptedEnvelope>
            const rawBind1 = raw.bindings[1]!.data as Record<string, Record<string, EncryptedEnvelope>>

            if (vector === "swap-props-fields") {
              yield* mem.seed(scope, [
                { ...raw, props: { adminPassword: rawProps.readonlyPassword, readonlyPassword: rawProps.adminPassword } },
              ])
            } else if (vector === "swap-props-attr") {
              yield* mem.seed(scope, [
                { ...raw, props: { ...rawProps, adminPassword: rawAttr.adminPassword }, attr: { adminPassword: rawProps.adminPassword } },
              ])
            } else if (vector === "swap-props-binding") {
              const fromBind = rawBind0.secret
              yield* mem.seed(scope, [
                { ...raw, props: { ...rawProps, adminPassword: fromBind } },
              ])
            } else {
              yield* mem.seed(scope, [
                {
                  ...raw,
                  bindings: [
                    { ...raw.bindings[0]!, data: { secret: rawBind1.b!.secret } },
                    raw.bindings[1]!,
                  ],
                },
              ])
            }
            expectFailureTag(
              yield* Effect.exit(store.get({ ...scope, fqn: "db" })),
              "StateEncryptionError",
            )
          }),
      ),
    ))

  test("P4: ReconcilerActor rejects NaN, 0, negative, non-integer, and empty-token fencing without disabling fencing", () =>
    Effect.runPromise(
      checkProperty(
        "malformed fencing tokens never mutate actor fencing state or bypass subsequent enforcement",
        [
          { epoch: Number.NaN, token: "nan-tok" },
          { epoch: 0, token: "zero-tok" },
          { epoch: -1, token: "neg-tok" },
          { epoch: Number.POSITIVE_INFINITY, token: "inf-tok" },
          { epoch: Number.NEGATIVE_INFINITY, token: "ninf-tok" },
          { epoch: 1.5, token: "float-tok" },
          { epoch: Number.MAX_SAFE_INTEGER + 1, token: "unsafe-tok" },
          { epoch: 5, token: "" },
          { epoch: 5, token: null as unknown as string },
          null as unknown as ActorFencing,
          "bad-payload" as unknown as ActorFencing,
        ] as const,
        (badFencing) =>
          Effect.gen(function* () {
            const mem = yield* makeInMemoryStateStore
            const prov = defineProvider<Record<string, unknown>, Record<string, unknown>>({
              type: "box",
              reconcile: (input) => Effect.succeed({ id: String(input.news.v) }),
              delete: () => Effect.void,
            })
            const env = Layer.mergeAll(mem.layer, ProviderRegistryLayer([prov]))
            const actor = yield* createReconcilerActor("fence-actor")
            const spec: StackSpec = {
              stack: "s",
              stage: "prod",
              resources: [{ logicalId: "x", type: "box", props: { v: 1 } }],
            }

            const firstBad = yield* Effect.exit(
              actor.apply(spec, { fencing: badFencing, apply: { retry: false } }).pipe(Effect.provide(env)),
            )
            expect(Exit.isFailure(firstBad) && Cause.hasDies(firstBad.cause)).toBe(false)
            expectFailureTag(firstBad, "FencingMismatchError")

            yield* actor
              .apply(spec, { fencing: { epoch: 2, token: "valid-2" }, apply: { retry: false } })
              .pipe(Effect.provide(env), Random.withSeed(1))

            const afterFencedBad = yield* Effect.exit(
              actor.apply(spec, { fencing: badFencing, apply: { retry: false } }).pipe(Effect.provide(env)),
            )
            expectFailureTag(afterFencedBad, "FencingMismatchError")

            const unfencedExit = yield* Effect.exit(
              actor.apply(spec, { apply: { retry: false } }).pipe(Effect.provide(env)),
            )
            expectFailureTag(unfencedExit, "FencingMismatchError")

            const staleExit = yield* Effect.exit(
              actor
                .apply(spec, { fencing: { epoch: 1, token: "stale" }, apply: { retry: false } })
                .pipe(Effect.provide(env)),
            )
            expectFailureTag(staleExit, "FencingMismatchError")

            const st = yield* actor.status
            expect(st.lastEpoch).toBe(2)
            expect(st.lastToken).toBe("valid-2")
          }),
      ),
    ))

  test("P5: Object.prototype keys (toString, constructor, __proto__, valueOf) work safely across plan, apply, drift, destroy, policies, and output", () =>
    Effect.runPromise(
      checkProperty(
        "prototype property names never collide or vanish across reconcile lifecycle",
        ["toString", "constructor", "__proto__", "valueOf", "hasOwnProperty"] as const,
        (protoId) =>
          Effect.gen(function* () {
            const cloud = new Map<string, Record<string, unknown>>()
            const prov = defineProvider<Record<string, unknown>, Record<string, unknown>>({
              type: "proto:res",
              stables: ["id", "toString"],
              read: (input) => Effect.sync(() => cloud.get(input.fqn)),
              reconcile: (input) =>
                Effect.sync(() => {
                  const rec: Record<string, unknown> = Object.create(null)
                  rec.id = `id-${input.fqn}`
                  rec.val = input.news.val
                  cloud.set(input.fqn, rec)
                  return rec
                }),
              delete: (input) =>
                Effect.sync(() => {
                  cloud.delete(input.fqn)
                }),
            })

            const mem = yield* makeInMemoryStateStore
            const env = Layer.mergeAll(mem.layer, ProviderRegistryLayer([prov]))
            const scope = { stack: "proto", stage: "prod" }

            const propsWithProto: Record<string, unknown> = { val: 1, renamedFrom: ["old"] }
            Object.defineProperty(propsWithProto, "__proto__", {
              value: "own-proto-value",
              enumerable: true,
              writable: true,
              configurable: true,
            })
            const cleaned = omitRenamePolicy(propsWithProto) as Record<string, unknown>
            expect(Object.hasOwn(cleaned, "__proto__")).toBe(true)
            expect(cleaned["__proto__"]).toBe("own-proto-value")
            expect(Object.getPrototypeOf(cleaned)).toBe(Object.prototype)

            expect(getIn({ a: 1 }, [protoId])).toBeUndefined()
            const nested = setIn({}, [protoId, "leaf"], "ok") as Record<string, unknown>
            expect(Object.hasOwn(nested, protoId)).toBe(true)
            expect(getIn(nested, [protoId, "leaf"])).toBe("ok")
            expect(matchesManagedResourceAttr({ id: "a" }, { id: "b" }, [protoId])).toBe(false)

            const spec: StackSpec = {
              ...scope,
              resources: [
                {
                  logicalId: protoId,
                  type: "proto:res",
                  props: { val: 1 },
                  bindings: [{ sid: protoId, tag: "b", data: { k: 1 } }],
                },
                {
                  logicalId: "consumer",
                  type: "proto:res",
                  props: { val: prop(resourceOutput(protoId), "id") },
                },
              ],
            }

            const plan1 = yield* makePlan(spec).pipe(Effect.provide(env), Random.withSeed(1))
            expect(Object.hasOwn(plan1.resources, protoId)).toBe(true)
            expect(plan1.resources[protoId]?.action).toBe("create")

            const res1 = yield* applyPlan(plan1, { retry: false }).pipe(Effect.provide(env), Random.withSeed(1))
            expect(Object.hasOwn(res1.outputs, protoId)).toBe(true)
            expect(Object.hasOwn(res1.statuses, protoId)).toBe(true)
            expect(res1.statuses[protoId]).toBe("created")

            const driftRes = yield* detectDrift({ ...scope, retry: false }).pipe(Effect.provide(env))
            expect(Object.hasOwn(driftRes.entries, protoId)).toBe(true)
            expect(driftRes.entries[protoId]?.action).toBe("unchanged")

            const preview = yield* planDrift({ ...scope, retry: false }).pipe(Effect.provide(env))
            expect(Object.hasOwn(preview.nodes, protoId)).toBe(true)

            const destroyPlan = yield* makeDestroyPlan(scope).pipe(Effect.provide(env), Random.withSeed(2))
            expect(Object.hasOwn(destroyPlan.deletions, protoId)).toBe(true)
            yield* applyPlan(destroyPlan, { retry: false }).pipe(Effect.provide(env), Random.withSeed(2))
            expect((yield* mem.snapshot(scope)).size).toBe(0)
            expect(cloud.size).toBe(0)
          }),
      ),
    ))

  test("P6: repairDrift orders transitive and diamond consumers deterministically and re-queues post-execution impacted consumers", () =>
    Effect.runPromise(
      checkProperty(
        "transitive and diamond drift repairs never leave stale downstream state or miss stale computed refs",
        ["chain-drifted-c", "diamond-undrifted", "diamond-computed-ref", "chain-both-missing"] as const,
        (mode) =>
          Effect.gen(function* () {
            const cloud = new Map<string, Record<string, unknown>>()
            let seq = 0
            const order: string[] = []

            const prov = defineProvider<Record<string, unknown>, Record<string, unknown>>({
              type: "node",
              read: (input) => Effect.sync(() => cloud.get(input.fqn)),
              reconcile: (input) =>
                Effect.gen(function* () {
                  const delayMs = input.fqn === "B" ? 25 : input.fqn === "C" ? 1 : 2
                  yield* Effect.sleep(Duration.millis(delayMs))
                  order.push(`${input.fqn}:${input.op}`)
                  const id =
                    input.op === "create"
                      ? `${input.fqn}-${++seq}`
                      : input.fqn === "B"
                        ? `B-v${++seq}-${String(input.news.aId ?? "")}`
                        : String(input.output?.id ?? `${input.fqn}-${++seq}`)
                  const next = { id, ...input.news }
                  cloud.set(input.fqn, next)
                  return next
                }),
              delete: (input) =>
                Effect.sync(() => {
                  cloud.delete(input.fqn)
                }),
            })

            const mem = yield* makeInMemoryStateStore
            const env = Layer.mergeAll(mem.layer, ProviderRegistryLayer([prov]))
            const scope = { stack: `p6-${mode}`, stage: "prod" }

            const spec: StackSpec =
              mode === "diamond-computed-ref"
                ? {
                    ...scope,
                    resources: [
                      { logicalId: "A", type: "node", props: { name: "A" } },
                      { logicalId: "B", type: "node", props: { name: "B", aId: prop(resourceOutput("A"), "id") } },
                      {
                        logicalId: "C",
                        type: "node",
                        props: {
                          name: "C",
                          aId: prop(resourceOutput("A"), "id"),
                          bUrl: mapOutput(prop<string>(resourceOutput("B"), "id"), (id) => `svc://${id}`),
                        },
                      },
                    ],
                  }
                : mode === "diamond-undrifted"
                  ? {
                      ...scope,
                      resources: [
                        { logicalId: "A", type: "node", props: { name: "A" } },
                        { logicalId: "B", type: "node", props: { name: "B", aId: prop(resourceOutput("A"), "id") } },
                        {
                          logicalId: "C",
                          type: "node",
                          props: {
                            name: "C",
                            aId: prop(resourceOutput("A"), "id"),
                            bId: prop(resourceOutput("B"), "id"),
                          },
                        },
                      ],
                    }
                  : {
                      ...scope,
                      resources: [
                        { logicalId: "A", type: "node", props: { name: "A" } },
                        { logicalId: "B", type: "node", props: { name: "B", aId: prop(resourceOutput("A"), "id") } },
                        { logicalId: "C", type: "node", props: { name: "C", bId: prop(resourceOutput("B"), "id") } },
                      ],
                    }

            const p = yield* makePlan(spec).pipe(Effect.provide(env), Random.withSeed(1))
            yield* applyPlan(p, { retry: false }).pipe(Effect.provide(env), Random.withSeed(1))
            order.length = 0

            cloud.delete("A")
            if (mode === "chain-drifted-c") {
              cloud.set("C", { ...cloud.get("C")!, drifted: true })
            } else if (mode === "chain-both-missing") {
              cloud.delete("C")
            }

            if (mode === "diamond-computed-ref") {
              const exit = yield* Effect.exit(
                repairDrift({ ...scope, retry: false }).pipe(Effect.provide(env)),
              )
              expectFailureTag(exit, "DriftStaleReferenceError")
              return
            }

            yield* repairDrift({ ...scope, retry: false }).pipe(Effect.provide(env))
            const snap = yield* mem.snapshot(scope)
            const aRow = snap.get("A") as ResourceState
            const bRow = snap.get("B") as ResourceState
            const cRow = snap.get("C") as ResourceState

            expect((bRow.props as Record<string, unknown>).aId).toBe(aRow.attr?.id)
            expect((cRow.props as Record<string, unknown>).bId).toBe(bRow.attr?.id)
            expect(cloud.get("C")?.bId).toBe(bRow.attr?.id)
            if (mode === "diamond-undrifted") {
              expect((cRow.props as Record<string, unknown>).aId).toBe(aRow.attr?.id)
              expect(order.indexOf("B:update")).toBeLessThan(order.indexOf("C:update"))
            }
            if (mode === "chain-drifted-c") {
              expect(order.indexOf("B:update")).toBeLessThan(order.indexOf("C:update"))
            }
          }),
      ),
    ))

  test("P7: 30-level shared-object DAG completes in linear time across all recursive walkers", () =>
    Effect.runPromise(
      checkProperty(
        "30-level shared DAG never triggers exponential traversal",
        [24, 30] as const,
        (depth) =>
          Effect.gen(function* () {
            const dag1 = makeSharedDag(depth, { leaf: "a", num: 1 })
            const dag2 = makeSharedDag(depth, { leaf: "a", num: 1 })
            const dagDiff = makeSharedDag(depth, { leaf: "b", num: 1 })

            const start = performance.now()
            expect(isResolved(dag1)).toBe(true)
            expect(collectUpstream(dag1).size).toBe(0)
            expect(collectRefs(dag1).length).toBe(0)
            expect(collectReferences(dag1).length).toBe(0)
            expect(rebindSameStackRefs(dag1, () => false)).toBeDefined()
            expect(evaluateOutputs(dag1, new Map()).ok).toBe(true)
            expect(evaluateAvailable(dag1, new Map())).toBeDefined()
            expect(materializeStableRefs(dag1)).toBeDefined()
            expect(stripUnresolved(dag1)).toBeDefined()
            expect(stripEffects(dag1)).toBeDefined()
            expect(canonicalize(dag1)).toBeDefined()
            expect(deepEqual(dag1, dag2)).toBe(true)
            expect(deepEqual(dag1, dagDiff)).toBe(false)
            expect(havePropsChanged(dag1, dag2)).toBe(false)
            expect(havePropsChanged(dag1, dagDiff)).toBe(true)

            const enc = yield* makePassphraseEncryption("dag-pass", { iterations: 1000 })
            const encoded = yield* encodeSecretsInValue(dag1, enc)
            const decoded = yield* decodeSecretsInValue(encoded, enc)
            expect(decoded.storedInOldForm).toBe(false)
            expect(deepEqual(decoded.value, dag1)).toBe(true)

            const elapsedMs = performance.now() - start
            expect(elapsedMs).toBeLessThan(500)
          }),
      ),
    ))

  test("P8 & Perf-4: direct structural deepEqual matches canonicalString oracle across special values, __nornType spoofing, and cycles", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        const specialLeaf = constantFrom<unknown>([
          undefined,
          null,
          true,
          false,
          0,
          -0,
          1,
          -1,
          42.5,
          Number.NaN,
          Number.POSITIVE_INFINITY,
          Number.NEGATIVE_INFINITY,
          0n,
          10n,
          -99999999999999999999n,
          "",
          "hello",
          "__nornType",
          new Date("2026-06-01T00:00:00.000Z"),
          new Date(Number.NaN),
          new Uint8Array([]),
          new Uint8Array([1, 2, 3]),
          new Uint8Array([1, 2, 4]),
          Duration.seconds(5),
          Duration.millis(5000),
          Duration.infinity,
          Redacted.make("sec-a"),
          Redacted.make("sec-b"),
          Redacted.make(undefined),
          Redacted.make(null),
          { __nornType: "bigint", value: "10" },
          { __nornType: "number", value: "NaN" },
          { __nornType: "number", value: "Infinity" },
          { __nornType: "number", value: "-Infinity" },
          { __nornType: "date", iso: "Invalid Date" },
          { __nornType: "redacted", value: "sec-a" },
          { __nornType: "cycle" },
          { __nornType: "object", value: { a: 1 } },
          { __nornType: undefined },
          () => 1,
        ])

        const nodeArb = Arbitrary.map(
          Arbitrary.all({
            v1: specialLeaf,
            v2: specialLeaf,
            v3: specialLeaf,
            shape: between(0, 5),
            stripNullish: literals([false, true]),
          }),
          ({ v1, v2, v3, shape, stripNullish }) => {
            if (shape === 0) return { a: v1, b: v2, stripNullish }
            if (shape === 1) return { a: [v1, v2], b: [v2, v1], stripNullish }
            if (shape === 2) return { a: { x: v1, y: v2, z: v3 }, b: { z: v3, x: v1, y: v2 }, stripNullish }
            if (shape === 3) {
              const c1: Record<string, unknown> = { v: v1 }
              c1.self = c1
              const c2: Record<string, unknown> = { v: v2 }
              c2.self = c2
              return { a: c1, b: c2, stripNullish }
            }
            if (shape === 4) {
              const c: Record<string, unknown> = { v: v1 }
              c.next = c
              return { a: c, b: { v: v1, next: c }, stripNullish }
            }
            const shared = { k: v1, nested: [v2] }
            return {
              a: { left: shared, right: shared },
              b: { right: { nested: [v2], k: v1 }, left: { k: v1, nested: [v3] } },
              stripNullish,
            }
          },
        )

        yield* checkOracle(
          "deepEqual agrees with canonicalString equality on every value and cycle shape",
          nodeArb,
          {
            oracle: ({ a, b, stripNullish }) =>
              Effect.sync(
                () =>
                  canonicalString(a, { stripNullish }) ===
                  canonicalString(b, { stripNullish }),
              ),
            subject: ({ a, b, stripNullish }) =>
              Effect.sync(() => deepEqual(a, b, { stripNullish })),
          },
          { runs: 150 },
        )

        expect(deepEqual(Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY)).toBe(false)
        expect(deepEqual(Number.POSITIVE_INFINITY, null)).toBe(false)
        expect(deepEqual(Number.NEGATIVE_INFINITY, null)).toBe(false)
        expect(deepEqual(Number.POSITIVE_INFINITY, Number.POSITIVE_INFINITY)).toBe(true)
        expect(deepEqual(new Date(Number.NaN), new Date(Number.NaN))).toBe(true)
        expect(canonicalString(new Date(Number.NaN))).toContain("Invalid Date")
        expect(deepEqual({ __nornType: "bigint", value: "10" }, 10n)).toBe(false)
        expect(deepEqual({ __nornType: "redacted", value: "abc" }, Redacted.make("abc"))).toBe(false)
        expect(hashInput({ x: Number.POSITIVE_INFINITY })).not.toBe(hashInput({ x: null }))
        expect(hashInput({ x: Number.POSITIVE_INFINITY })).not.toBe(
          hashInput({ x: Number.NEGATIVE_INFINITY }),
        )
      }),
    ))

  test("P9: runtime-noop Action persists lazy re-encryption and updated downstream", () =>
    Effect.runPromise(
      checkProperty(
        "runtime-noop action persists storedInOldForm re-encryption and downstream changes",
        ["rotate-key", "update-downstream"] as const,
        (mode) =>
          Effect.gen(function* () {
            const mem = yield* makeInMemoryStateStore
            const enc1 = yield* makePassphraseEncryption("act-pass-1", { keyId: "k1", iterations: 1000 })
            const enc2 = yield* makePassphraseEncryption("act-pass-2", {
              keyId: "k2",
              iterations: 1000,
              fallbackPassphrases: ["act-pass-1"],
            })
            const enc2Only = yield* makePassphraseEncryption("act-pass-2", {
              keyId: "k2",
              iterations: 1000,
            })

            const prov = defineProvider<Record<string, unknown>, Record<string, unknown>>({
              type: "box",
              reconcile: (input) =>
                Effect.succeed({
                  id: "stable-box-id",
                  label: input.news.label,
                }),
              delete: () => Effect.void,
            })
            const providerLayer = ProviderRegistryLayer([prov])
            const scope = { stack: `p9-${mode}`, stage: "prod" }
            let actionRuns = 0

            const makeSpec = (label: string, withConsumer: boolean): StackSpec => ({
              ...scope,
              resources: [
                { logicalId: "src", type: "box", props: { label } },
                ...(withConsumer
                  ? [
                      {
                        logicalId: "sink",
                        type: "box",
                        props: { label: "sink", fromAct: prop(resourceOutput("act"), "tag") },
                      },
                    ]
                  : []),
              ],
              actions: [
                {
                  logicalId: "act",
                  type: "task:noop-check",
                  input: {
                    srcId: prop(resourceOutput("src"), "id"),
                    secret: Redacted.make("action-secret-in"),
                  },
                  run: () =>
                    Effect.sync(() => {
                      actionRuns += 1
                      return { tag: "done", outSecret: Redacted.make("action-secret-out") }
                    }),
                },
              ],
            })

            const store1 = withStateEncryption(mem.store, enc1)
            const env1 = Layer.mergeAll(Layer.succeed(StateStore, store1), providerLayer)
            const p1 = yield* makePlan(makeSpec("v1", false)).pipe(Effect.provide(env1), Random.withSeed(1))
            yield* applyPlan(p1, { retry: false }).pipe(Effect.provide(env1), Random.withSeed(1))
            expect(actionRuns).toBe(1)

            const store2 = withStateEncryption(mem.store, enc2)
            const env2 = Layer.mergeAll(Layer.succeed(StateStore, store2), providerLayer)
            const p2 = yield* makePlan(makeSpec("v2", mode === "update-downstream")).pipe(
              Effect.provide(env2),
              Random.withSeed(2),
            )
            expect(p2.actions.act?.action).toBe("run")
            yield* applyPlan(p2, { retry: false }).pipe(Effect.provide(env2), Random.withSeed(2))
            expect(actionRuns).toBe(1)

            const store2Only = withStateEncryption(mem.store, enc2Only)
            const readRow = (yield* store2Only.get({ ...scope, fqn: "act" })) as ActionState
            expect(readRow.storedInOldForm).toBeUndefined()
            if (mode === "update-downstream") {
              expect(readRow.downstream).toContain("sink")
            }
            const rawSnap = yield* mem.snapshot(scope)
            const rawAct = rawSnap.get("act") as RanActionState
            expect(((rawAct.input as Record<string, unknown>).secret as EncryptedEnvelope).keyId).toBe("k2")
            expect(((rawAct.output as Record<string, unknown>).outSecret as EncryptedEnvelope).keyId).toBe("k2")
          }),
      ),
    ))

  test("Perf-5: collecting sink, in-memory store, and apply lookup cache avoid O(L*N) store scans while catching newly created managed resources", () =>
    Effect.runPromise(
      checkProperty(
        "apply lookup uses single store load and tracks newly committed managed resources",
        [5, 15] as const,
        (lookupCount) =>
          Effect.gen(function* () {
            const sink = yield* makeCollectingEventSink
            const mem = yield* makeInMemoryStateStore
            let listCalls = 0
            let getCalls = 0
            const countedStore: StateStoreShape = {
              ...mem.store,
              list: (scope) =>
                Effect.suspend(() => {
                  listCalls += 1
                  return mem.store.list(scope)
                }),
              get: (args) =>
                Effect.suspend(() => {
                  getCalls += 1
                  return mem.store.get(args)
                }),
            }

            const prov = defineProvider<Record<string, unknown>, Record<string, unknown>>({
              type: "kv",
              reconcile: (input) =>
                Effect.succeed({ id: `id-${String(input.news.name)}`, name: input.news.name }),
              delete: () => Effect.void,
              lookup: (query) => {
                const q = query as Record<string, unknown>
                return Effect.succeed({ id: `id-${String(q.target)}`, name: String(q.target) })
              },
            })

            const env = Layer.mergeAll(
              Layer.succeed(StateStore, countedStore),
              ProviderRegistryLayer([prov]),
              sink.layer,
            )
            const scope = { stack: `perf5-${lookupCount}`, stage: "prod" }

            const baseResources = Array.from({ length: 20 }, (_, i) => ({
              logicalId: `base-${i}`,
              type: "kv",
              props: { name: `base-${i}` },
            }))
            const pSeed = yield* makePlan({ ...scope, resources: baseResources }).pipe(
              Effect.provide(env),
              Random.withSeed(1),
            )
            yield* applyPlan(pSeed, { retry: false }).pipe(Effect.provide(env), Random.withSeed(1))

            const lookupResources = [
              ...baseResources,
              { logicalId: "trigger", type: "kv", props: { name: "trigger" } },
              ...Array.from({ length: lookupCount }, (_, i) => ({
                logicalId: `reader-${i}`,
                type: "kv",
                props: {
                  name: `reader-${i}`,
                  ext: lookupOutput("kv", {
                    target: mapOutput(prop<string>(resourceOutput("trigger"), "id"), () => `ext-${i}`),
                  }),
                },
              })),
            ]
            const pLookup = yield* makePlan({ ...scope, resources: lookupResources }).pipe(
              Effect.provide(env),
              Random.withSeed(2),
            )
            listCalls = 0
            getCalls = 0
            yield* applyPlan(pLookup, { retry: false }).pipe(Effect.provide(env), Random.withSeed(2))
            expect(listCalls).toBe(1)
            expect(getCalls).toBeLessThanOrEqual(baseResources.length + lookupCount + 2)

            const events = yield* sink.events
            expect(events.length).toBeGreaterThan(0)

            const managedCollisionPlan = yield* makePlan({
              stack: `perf5-col-${lookupCount}`,
              stage: "prod",
              resources: [
                { logicalId: "fresh", type: "kv", props: { name: "fresh-managed" } },
                {
                  logicalId: "bad-reader",
                  type: "kv",
                  props: {
                    name: "bad-reader",
                    ext: lookupOutput("kv", {
                      target: prop(resourceOutput("fresh"), "name"),
                    }),
                  },
                },
              ],
            }).pipe(Effect.provide(env), Random.withSeed(3))
            const colExit = yield* Effect.exit(
              applyPlan(managedCollisionPlan, { retry: false }).pipe(
                Effect.provide(env),
                Random.withSeed(3),
              ),
            )
            expectFailureTag(colExit, "LookupOfManagedResourceError")
          }),
      ),
    ))

  test("Review #1 & #4: deepEqual agrees with canonicalString on distinct Duration instances, non-enumerable own props, and null-prototype arrays", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        const makeNullProtoArr = (items: readonly unknown[]): unknown =>
          Object.setPrototypeOf([...items], null)
        const makeHiddenPropObj = (visible: Record<string, unknown>, hiddenKey: string, hiddenVal: unknown): Record<string, unknown> => {
          const obj: Record<string, unknown> = { ...visible }
          Object.defineProperty(obj, hiddenKey, {
            value: hiddenVal,
            enumerable: false,
            configurable: true,
            writable: true,
          })
          return obj
        }

        const cases: readonly { readonly a: unknown; readonly b: unknown; readonly stripNullish: boolean; readonly expected: boolean }[] = [
          { a: Duration.seconds(1), b: Duration.seconds(1), stripNullish: false, expected: true },
          { a: Duration.seconds(5), b: Duration.millis(5000), stripNullish: false, expected: true },
          { a: Duration.zero, b: Duration.millis(0), stripNullish: false, expected: true },
          { a: Duration.infinity, b: Duration.infinity, stripNullish: false, expected: true },
          { a: Duration.seconds(1), b: Duration.seconds(2), stripNullish: false, expected: false },
          { a: Duration.seconds(1), b: Duration.infinity, stripNullish: false, expected: false },
          { a: { d: Duration.seconds(3) }, b: { d: Duration.millis(3000) }, stripNullish: true, expected: true },
          { a: { x: 1 }, b: makeHiddenPropObj({ y: 2 }, "x", 1), stripNullish: false, expected: false },
          { a: makeHiddenPropObj({ y: 2 }, "x", 1), b: { x: 1 }, stripNullish: false, expected: false },
          { a: { x: 1 }, b: makeHiddenPropObj({}, "x", 1), stripNullish: false, expected: false },
          { a: makeHiddenPropObj({}, "x", 1), b: { x: 1 }, stripNullish: false, expected: false },
          { a: { message: "boom" }, b: new Error("boom"), stripNullish: false, expected: false },
          { a: new Error("boom"), b: { message: "boom" }, stripNullish: false, expected: false },
          { a: makeNullProtoArr([1, 2]), b: { "0": 1, "1": 2 }, stripNullish: false, expected: false },
          { a: { "0": 1, "1": 2 }, b: makeNullProtoArr([1, 2]), stripNullish: false, expected: false },
          { a: makeNullProtoArr([1, 2]), b: [1, 2], stripNullish: false, expected: true },
          { a: [1, 2], b: makeNullProtoArr([1, 2]), stripNullish: false, expected: true },
          { a: makeNullProtoArr([1, 2]), b: makeNullProtoArr([1, 2]), stripNullish: false, expected: true },
          { a: makeNullProtoArr([1, 2]), b: makeNullProtoArr([1, 3]), stripNullish: false, expected: false },
        ]

        yield* checkOracle(
          "deepEqual matches canonicalString on distinct Duration, non-enumerable own props, and null-prototype arrays",
          cases,
          {
            oracle: ({ a, b, stripNullish }) =>
              Effect.sync(
                () =>
                  canonicalString(a, { stripNullish }) ===
                  canonicalString(b, { stripNullish }),
              ),
            subject: ({ a, b, stripNullish }) =>
              Effect.sync(() => deepEqual(a, b, { stripNullish })),
          },
        )

        for (const c of cases) {
          expect(deepEqual(c.a, c.b, { stripNullish: c.stripNullish })).toBe(c.expected)
        }
      }),
    ))

  test("Review #2: concurrent and retried Effect executions isolate walker ancestors so Redacted secrets never leak unencrypted or undecrypted", () =>
    Effect.runPromise(
      checkProperty(
        "concurrent execution of the same encode/decode Effect encrypts and decrypts every fiber without leaking secrets",
        [2, 5] as const,
        (fanout) =>
          Effect.gen(function* () {
            const enc = yield* makePassphraseEncryption("concurrent-pass", { keyId: "k-conc", iterations: 1000 })
            const mem = yield* makeInMemoryStateStore
            const store = withStateEncryption(mem.store, enc)
            const scope = { stack: `conc-${fanout}`, stage: "prod" }
            const payload = {
              db: {
                password: Redacted.make("super-secret-password"),
                nested: [Redacted.make("array-secret-0"), Redacted.make("array-secret-1")],
              },
              label: "plain",
            }
            const ctx = outputEncryptionContext(scope)

            const encodeEff = encodeSecretsInValue(payload, enc, ctx)
            const encodedBatch = yield* Effect.all(
              Array.from({ length: fanout }, () => encodeEff),
              { concurrency: "unbounded" },
            )
            for (const encoded of encodedBatch) {
              const rec = encoded as unknown as {
                readonly db: { readonly password: unknown; readonly nested: readonly unknown[] }
              }
              expect(Redacted.isRedacted(rec.db.password)).toBe(false)
              expect(isEncryptedEnvelope(rec.db.password)).toBe(true)
              expect(isEncryptedEnvelope(rec.db.nested[0])).toBe(true)
              expect(isEncryptedEnvelope(rec.db.nested[1])).toBe(true)
            }

            const decodeEff = decodeSecretsInValue(encodedBatch[0]!, enc, ctx)
            const decodedBatch = yield* Effect.all(
              Array.from({ length: fanout }, () => decodeEff),
              { concurrency: "unbounded" },
            )
            for (const decoded of decodedBatch) {
              const rec = decoded.value as unknown as {
                readonly db: { readonly password: unknown; readonly nested: readonly unknown[] }
              }
              expect(Redacted.isRedacted(rec.db.password)).toBe(true)
              expect(Redacted.value(rec.db.password as Redacted.Redacted<string>)).toBe("super-secret-password")
              expect(Redacted.isRedacted(rec.db.nested[0])).toBe(true)
              expect(Redacted.value(rec.db.nested[0] as Redacted.Redacted<string>)).toBe("array-secret-0")
              expect(Redacted.value(rec.db.nested[1] as Redacted.Redacted<string>)).toBe("array-secret-1")
            }

            const setOutEff = store.setOutput({ ...scope, value: payload })
            yield* Effect.all(
              Array.from({ length: fanout }, () => setOutEff),
              { concurrency: "unbounded" },
            )
            const rawStored = (yield* mem.store.getOutput(scope)) as {
              readonly db: { readonly password: unknown; readonly nested: readonly unknown[] }
            }
            expect(Redacted.isRedacted(rawStored.db.password)).toBe(false)
            expect(isEncryptedEnvelope(rawStored.db.password)).toBe(true)
            expect(isEncryptedEnvelope(rawStored.db.nested[0])).toBe(true)
            expect(isEncryptedEnvelope(rawStored.db.nested[1])).toBe(true)

            const getOutEff = store.getOutput(scope)
            const readBatch = yield* Effect.all(
              Array.from({ length: fanout }, () => getOutEff),
              { concurrency: "unbounded" },
            )
            for (const item of readBatch) {
              const rec = item as {
                readonly db: { readonly password: unknown; readonly nested: readonly unknown[] }
              }
              expect(Redacted.isRedacted(rec.db.password)).toBe(true)
              expect(Redacted.value(rec.db.password as Redacted.Redacted<string>)).toBe("super-secret-password")
              expect(Redacted.value(rec.db.nested[0] as Redacted.Redacted<string>)).toBe("array-secret-0")
            }
          }),
      ),
    ))

  test("Review #3: array index AAD is strictly disjoint from object keys '0' and '[0]' in both row and output encryption", () =>
    Effect.runPromise(
      checkProperty(
        "array index segments never collide with object keys '0' or '[0]' under AES-256-GCM AAD",
        ["row", "output"] as const,
        (target) =>
          Effect.gen(function* () {
            const enc = yield* makePassphraseEncryption("arr-obj-aad", { keyId: "k-arr", iterations: 1000 })
            const mem = yield* makeInMemoryStateStore
            const store = withStateEncryption(mem.store, enc)
            const scope = { stack: `aad-${target}`, stage: "prod" }

            if (target === "output") {
              yield* store.setOutput({ ...scope, value: { items: [Redacted.make("arr-0")] } })
              const rawArrOut = (yield* mem.store.getOutput(scope)) as { readonly items: readonly EncryptedEnvelope[] }
              const rawEnv0 = rawArrOut.items[0]!
              expect(isEncryptedEnvelope(rawEnv0)).toBe(true)

              yield* mem.store.setOutput({ ...scope, value: { items: { "0": rawEnv0 } } })
              expectFailureTag(yield* Effect.exit(store.getOutput(scope)), "StateEncryptionError")

              yield* mem.store.setOutput({ ...scope, value: { items: { "[0]": rawEnv0 } } })
              expectFailureTag(yield* Effect.exit(store.getOutput(scope)), "StateEncryptionError")

              yield* store.setOutput({
                ...scope,
                value: { items: { "0": Redacted.make("obj-0"), "[0]": Redacted.make("obj-bracket-0") } },
              })
              const rawObjOut = (yield* mem.store.getOutput(scope)) as {
                readonly items: Record<string, EncryptedEnvelope>
              }
              yield* mem.store.setOutput({ ...scope, value: { items: [rawObjOut.items["0"]!] } })
              expectFailureTag(yield* Effect.exit(store.getOutput(scope)), "StateEncryptionError")

              yield* mem.store.setOutput({ ...scope, value: { items: [rawObjOut.items["[0]"]!] } })
              expectFailureTag(yield* Effect.exit(store.getOutput(scope)), "StateEncryptionError")
              return
            }

            const row: CreatedResourceState = {
              kind: "resource",
              status: "created",
              fqn: "db",
              logicalId: "db",
              resourceType: "svc",
              instanceId: "inst-1",
              providerVersion: 1,
              downstream: [],
              props: { items: [Redacted.make("row-arr-0")] },
              bindings: [],
              attr: { id: "1" },
            }
            yield* store.set({ ...scope, fqn: "db", value: row })
            const rawRow = (yield* mem.snapshot(scope)).get("db") as CreatedResourceState
            const rawEnv0 = ((rawRow.props as Record<string, unknown>).items as readonly EncryptedEnvelope[])[0]!
            expect(isEncryptedEnvelope(rawEnv0)).toBe(true)

            yield* mem.seed(scope, [{ ...rawRow, props: { items: { "0": rawEnv0 } } }])
            expectFailureTag(
              yield* Effect.exit(store.get({ ...scope, fqn: "db" })),
              "StateEncryptionError",
            )

            yield* mem.seed(scope, [{ ...rawRow, props: { items: { "[0]": rawEnv0 } } }])
            expectFailureTag(
              yield* Effect.exit(store.get({ ...scope, fqn: "db" })),
              "StateEncryptionError",
            )

            yield* store.set({
              ...scope,
              fqn: "db",
              value: { ...row, props: { items: { "0": Redacted.make("obj-0"), "[0]": Redacted.make("obj-b0") } } },
            })
            const rawObjRow = (yield* mem.snapshot(scope)).get("db") as CreatedResourceState
            const objItems = (rawObjRow.props as Record<string, Record<string, EncryptedEnvelope>>).items!

            yield* mem.seed(scope, [{ ...rawObjRow, props: { items: [objItems["0"]!] } }])
            expectFailureTag(
              yield* Effect.exit(store.get({ ...scope, fqn: "db" })),
              "StateEncryptionError",
            )

            yield* mem.seed(scope, [{ ...rawObjRow, props: { items: [objItems["[0]"]!] } }])
            expectFailureTag(
              yield* Effect.exit(store.get({ ...scope, fqn: "db" })),
              "StateEncryptionError",
            )
          }),
      ),
    ))

  test("Review #5: repairDrift fails with DriftResourceError on oscillating non-convergence and propagates v1->v2->v1 rebind reverts to consumers", () =>
    Effect.runPromise(
      checkProperty(
        "repairDrift fails closed on oscillation and repairs consumers after upstream v1->v2->v1 revert",
        ["oscillating-cycle", "revert-rebind"] as const,
        (scenario) =>
          Effect.gen(function* () {
            const mem = yield* makeInMemoryStateStore
            const scope = { stack: `rev5-${scenario}`, stage: "prod" }

            if (scenario === "oscillating-cycle") {
              let tick = 0
              const cloud = new Map<string, Record<string, unknown>>([
                ["a", { id: "a-drifted", peer: "b-0" }],
                ["b", { id: "b-0", peer: "a-0" }],
              ])
              const oscProv = defineProvider<Record<string, unknown>, Record<string, unknown>>({
                type: "osc",
                read: (input) => Effect.sync(() => cloud.get(input.fqn)),
                reconcile: (input) =>
                  Effect.sync(() => {
                    tick += 1
                    const next = { id: `${input.fqn}-${tick}`, peer: input.news.peer }
                    cloud.set(input.fqn, next)
                    return next
                  }),
                delete: () => Effect.void,
              })
              yield* mem.seed(scope, [
                {
                  kind: "resource",
                  status: "created",
                  fqn: "a",
                  logicalId: "a",
                  resourceType: "osc",
                  instanceId: "inst-a",
                  providerVersion: 1,
                  downstream: ["b"],
                  props: { peer: "b-0" },
                  bindings: [],
                  attr: { id: "a-0", peer: "b-0" },
                  refs: { props: [{ fqn: "b", attr: ["id"], path: ["peer"], computed: false }] },
                },
                {
                  kind: "resource",
                  status: "created",
                  fqn: "b",
                  logicalId: "b",
                  resourceType: "osc",
                  instanceId: "inst-b",
                  providerVersion: 1,
                  downstream: ["a"],
                  props: { peer: "a-0" },
                  bindings: [],
                  attr: { id: "b-0", peer: "a-0" },
                  refs: { props: [{ fqn: "a", attr: ["id"], path: ["peer"], computed: false }] },
                },
              ])
              const env = Layer.mergeAll(mem.layer, ProviderRegistryLayer([oscProv]))
              const exit = yield* Effect.exit(
                repairDrift({ ...scope, retry: false }).pipe(Effect.provide(env)),
              )
              expectFailureTag(exit, "DriftResourceError")
              return
            }

            const cloud = new Map<string, Record<string, unknown>>()
            const prov = defineProvider<Record<string, unknown>, Record<string, unknown>>({
              type: "rev",
              read: (input) => Effect.sync(() => cloud.get(input.fqn)),
              reconcile: (input) =>
                Effect.sync(() => {
                  if (input.fqn === "A") {
                    const id = input.bindings.length === 0 ? "A-temp" : "A-1"
                    const next = { id, name: input.news.name }
                    cloud.set("A", next)
                    return next
                  }
                  const next = { id: "B-2", name: input.news.name, aId: input.news.aId }
                  cloud.set("B", next)
                  return next
                }),
              delete: (input) =>
                Effect.sync(() => {
                  cloud.delete(input.fqn)
                }),
            })

            yield* mem.seed(scope, [
              {
                kind: "resource",
                status: "created",
                fqn: "A",
                logicalId: "A",
                resourceType: "rev",
                instanceId: "inst-A",
                providerVersion: 1,
                downstream: ["B"],
                props: { name: "A" },
                bindings: [{ sid: "cfg", tag: "cfg", data: { mode: "final" } }],
                attr: { id: "A-1", name: "A" },
              },
              {
                kind: "resource",
                status: "created",
                fqn: "B",
                logicalId: "B",
                resourceType: "rev",
                instanceId: "inst-B",
                providerVersion: 1,
                downstream: [],
                props: { name: "B", aId: "A-1" },
                bindings: [],
                attr: { id: "B-1", name: "B", aId: "A-1" },
                refs: { props: [{ fqn: "A", attr: ["id"], path: ["aId"], computed: false }] },
              },
            ])

            const env = Layer.mergeAll(mem.layer, ProviderRegistryLayer([prov]))
            const res = yield* repairDrift({ ...scope, retry: false }).pipe(Effect.provide(env))
            expect(res.recreatedCount).toBe(2)

            const snap = yield* mem.snapshot(scope)
            const aRow = snap.get("A") as ResourceState
            const bRow = snap.get("B") as ResourceState
            expect(aRow.attr?.id).toBe("A-1")
            expect((bRow.props as Record<string, unknown>).aId).toBe("A-1")
            expect(bRow.attr?.aId).toBe("A-1")
            expect(cloud.get("B")?.aId).toBe("A-1")
          }),
      ),
    ))
})
