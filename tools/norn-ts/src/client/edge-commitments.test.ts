import { describe, expect, it } from "bun:test"
import {
  EdgeCellCommitmentClient,
  EdgeSyncError,
  createIndexedDbCommitmentStorage,
  createMemoryCommitmentStorage,
  createWebStorageCommitmentAdapter,
  deriveChainRootHex,
  deriveCommitmentDigestHex,
  edgeCommitmentStorageKey,
  sha256Hex,
  type EdgeCommitment,
  type EdgeCommitmentHeader,
  type EdgeCommitmentIdentity,
  type EdgeCommitmentIndexedDbFactory,
  type EdgeCommitmentStorage,
  type EdgeStorageAuthenticator,
  type LocalCellDelta,
  type SyncSuffixStep,
} from "./edge-commitments.ts"
import type { LocalCell } from "./local-cell.ts"

const CELL_A = "cell-treasury-1"
const CELL_B = "cell-treasury-2"
const SCOPE_A = "org:acme/ws:prod"
const SCOPE_B = "org:acme/ws:staging"
const RECIPIENT_A = "user:actor-a"
const RECIPIENT_B = "user:actor-b"

const IDENTITY_A: EdgeCommitmentIdentity = {
  cellId: CELL_A,
  scopeKey: SCOPE_A,
  recipient: RECIPIENT_A,
}

const IDENTITY_B: EdgeCommitmentIdentity = {
  cellId: CELL_A,
  scopeKey: SCOPE_A,
  recipient: RECIPIENT_B,
}

const ALLOWED_DELTA_KEYS = new Set(["scopeKey", "baseVersion", "version", "rows", "consumed", "nowMs"])
const hexFill = (byteHex: string): string => byteHex.repeat(32)

async function makeCommitment(header: EdgeCommitmentHeader): Promise<EdgeCommitment> {
  const commitmentDigest = await deriveCommitmentDigestHex(header)
  return { ...header, commitmentDigest }
}

async function makeStep(
  prevChainRoot: string,
  commitSeq: number,
  epoch: number,
  nextStateRoot: string,
  ackedIntentId?: string,
): Promise<{ step: SyncSuffixStep; nextChainRoot: string }> {
  const nextChainRoot = await deriveChainRootHex(prevChainRoot, commitSeq, epoch, nextStateRoot, ackedIntentId)
  return {
    step: {
      commitSeq,
      epoch,
      prevChainRoot,
      nextChainRoot,
      nextStateRoot,
      ...(ackedIntentId !== undefined ? { ackedIntentId } : {}),
    },
    nextChainRoot,
  }
}

async function expectEdgeError(promise: Promise<unknown>, code: string): Promise<void> {
  try {
    await promise
    throw new Error(`expected EdgeSyncError(${code}) but promise resolved`)
  } catch (error) {
    expect(error).toBeInstanceOf(EdgeSyncError)
    expect((error as EdgeSyncError).code as string).toBe(code)
  }
}

describe("EdgeCellCommitmentClient", () => {
  it("matches shared Rust<->TS golden SHA-256 chain root and commitment digest vectors", async () => {
    const prev = hexFill("01")
    const state = hexFill("21")
    const policy = hexFill("10")
    const chain = await deriveChainRootHex(prev, 11, 1, state, "intent-golden-1")
    expect(chain).toBe("6f5b50c14456bd948cf282559402eab49027fb0df67506a22eb0c144a9a3324b")
    const commit = await deriveCommitmentDigestHex({
      cellId: CELL_A,
      scopeKey: SCOPE_A,
      recipient: RECIPIENT_A,
      epoch: 1,
      commitSeq: 11,
      chainRoot: chain,
      stateRoot: state,
      policyHash: policy,
    })
    expect(commit).toBe("454db0eb0888575d041fd02697815fdc343eedd875daca473db033a91b4257ff")
  })

  it("passes only deny_unknown_fields-compatible cellDelta to LocalCell.apply and rolls back storage if apply throws", async () => {
    const appliedDeltas: Array<unknown> = []
    let throwOnApply = false
    const localCell: LocalCell = {
      preflight: () => ({
        canRun: true,
        refusal: null,
        maskedFields: [],
        revealPrompt: null,
        optimisticPreview: {
          writes: { "invoice:1": { status: "approved" } },
          removed: [],
          consumedClaims: [],
        } as unknown as NonNullable<ReturnType<LocalCell["preflight"]>["optimisticPreview"]>,
      }),
      explain: () => ({
        code: "ok",
        category: "none",
        summary: "",
        fix: "",
        law: null,
        subject: null,
        retryable: false,
      }),
      apply: (delta) => {
        if (typeof delta !== "object" || delta === null) {
          throw new Error("delta must be an object")
        }
        for (const key of Object.keys(delta as Record<string, unknown>)) {
          if (!ALLOWED_DELTA_KEYS.has(key)) {
            throw new Error(`deny_unknown_fields rejected ${key}`)
          }
        }
        if (throwOnApply) {
          throw new Error("wasm apply refused delta")
        }
        appliedDeltas.push(delta)
      },
    }

    const storage = createMemoryCommitmentStorage()
    const client = new EdgeCellCommitmentClient({ storage, localCell, identity: IDENTITY_A })
    const policyV1 = hexFill("10")
    const root0 = hexFill("01")
    const state0 = hexFill("20")
    const anchor0 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 10,
      chainRoot: root0,
      stateRoot: state0,
      policyHash: policyV1,
    })

    await client.pinCommitment(anchor0)
    const payloadDigest1 = await sha256Hex('{"invoice":"1","action":"approve"}')
    await client.stageOptimisticIntent({
      intentId: "intent-1",
      actionId: "treasury.approve",
      payloadDigest: payloadDigest1,
      actionMsg: { actionId: "treasury.approve", ids: { invoice: "1" }, input: {}, idempotencyKey: "k1" },
      nowMs: 1_700_000_000_000,
    })

    const state1 = hexFill("21")
    const state2 = hexFill("22")
    const s1 = await makeStep(root0, 11, 1, state1, "intent-1")
    const s2 = await makeStep(s1.nextChainRoot, 12, 1, state2)
    const head2 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 12,
      chainRoot: s2.nextChainRoot,
      stateRoot: state2,
      policyHash: policyV1,
    })

    const cellDelta: LocalCellDelta = {
      scopeKey: SCOPE_A,
      baseVersion: 10,
      version: 12,
      rows: [],
      consumed: [],
    }

    await expectEdgeError(
      client.verifyAndAdvance({ suffix: [], serverHead: anchor0, delta: { commitSeq: 10, cellDelta } }),
      "edge_sync.invalid_delta",
    )
    await expectEdgeError(
      client.verifyAndAdvance({ suffix: [s1.step, s2.step], serverHead: head2, delta: { commitSeq: 99, cellDelta } }),
      "edge_sync.invalid_delta",
    )
    await expectEdgeError(
      client.verifyAndAdvance({
        suffix: [s1.step, s2.step],
        serverHead: head2,
        delta: { commitSeq: 12, stateRoot: hexFill("ff"), cellDelta },
      }),
      "edge_sync.invalid_delta",
    )

    throwOnApply = true
    await expect(
      client.verifyAndAdvance({
        suffix: [s1.step, s2.step],
        serverHead: head2,
        delta: { commitSeq: 12, stateRoot: state2, cellDelta },
      }),
    ).rejects.toThrow("wasm apply refused delta")
    expect(client.pinnedCommitment()?.commitSeq).toBe(10)
    const freshReader = new EdgeCellCommitmentClient({ storage })
    expect((await freshReader.hydrate(IDENTITY_A))?.commitSeq).toBe(10)

    throwOnApply = false
    const report = await client.verifyAndAdvance({
      suffix: [s1.step, s2.step],
      serverHead: head2,
      delta: { commitSeq: 12, stateRoot: state2, cellDelta },
    })
    expect(report.anchor).toEqual(head2)
    expect(report.retiredIntentIds).toEqual(["intent-1"])
    expect(appliedDeltas).toEqual([cellDelta])
  })

  it("keeps rebaseRequired sticky across quiet second sync and policy A -> B -> A revert, and supports discardPendingIntent", async () => {
    const client = new EdgeCellCommitmentClient({ identity: IDENTITY_A })
    const policyA = hexFill("10")
    const policyB = hexFill("11")
    const root0 = hexFill("01")
    const state0 = hexFill("20")
    const anchor0 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 10,
      chainRoot: root0,
      stateRoot: state0,
      policyHash: policyA,
    })
    await client.pinCommitment(anchor0)
    await client.stageOptimisticIntent({
      intentId: "intent-a",
      actionId: "treasury.post",
      payloadDigest: hexFill("41"),
    })

    const state1 = hexFill("21")
    const s1 = await makeStep(root0, 11, 2, state1)
    const head1 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 2,
      commitSeq: 11,
      chainRoot: s1.nextChainRoot,
      stateRoot: state1,
      policyHash: policyB,
    })
    const report1 = await client.verifyAndAdvance({ suffix: [s1.step], serverHead: head1 })
    expect(report1.rebaseRequiredIntentIds).toEqual(["intent-a"])

    const state2 = hexFill("22")
    const s2 = await makeStep(s1.nextChainRoot, 12, 2, state2)
    const head2 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 2,
      commitSeq: 12,
      chainRoot: s2.nextChainRoot,
      stateRoot: state2,
      policyHash: policyB,
    })
    const report2 = await client.verifyAndAdvance({ suffix: [s2.step], serverHead: head2 })
    expect(report2.rebaseRequiredIntentIds).toEqual(["intent-a"])
    expect(report2.carryForwardIntentIds).toEqual([])

    await client.stageOptimisticIntent({
      intentId: "intent-b",
      actionId: "treasury.close",
      payloadDigest: hexFill("42"),
    })
    const state3 = hexFill("23")
    const s3 = await makeStep(s2.nextChainRoot, 13, 2, state3)
    const head3 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 2,
      commitSeq: 13,
      chainRoot: s3.nextChainRoot,
      stateRoot: state3,
      policyHash: policyA,
    })
    const report3 = await client.verifyAndAdvance({ suffix: [s3.step], serverHead: head3 })
    expect(report3.rebaseRequiredIntentIds).toEqual(["intent-a", "intent-b"])

    expect(await client.discardPendingIntent("intent-a")).toBe(true)
    expect(await client.discardPendingIntent("intent-a")).toBe(false)
    expect(client.pendingIntents().map((item) => item.intentId)).toEqual(["intent-b"])
  })

  it("handles all 4 clearOnSessionSwitch races and concurrent out-of-order syncs cleanly", async () => {
    const backing = new Map<string, string>()
    let releaseSlowSave: (() => void) | null = null
    let slowSaveStarted: (() => void) | null = null
    let failNextRemove = false

    const storage: EdgeCommitmentStorage = {
      load: (key) => backing.get(key) ?? null,
      save: async (key, value) => {
        if (slowSaveStarted !== null) {
          const notify = slowSaveStarted
          slowSaveStarted = null
          notify()
          await new Promise<void>((resolve) => {
            releaseSlowSave = resolve
          })
        }
        backing.set(key, value)
      },
      remove: async (key) => {
        if (failNextRemove) {
          failNextRemove = false
          throw new Error("TransientRemoveFailure")
        }
        backing.delete(key)
      },
    }

    const anchor0 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 10,
      chainRoot: hexFill("01"),
      stateRoot: hexFill("20"),
      policyHash: hexFill("10"),
    })

    const clientNoId = new EdgeCellCommitmentClient({ storage })
    const saveEntered = new Promise<void>((resolve) => {
      slowSaveStarted = resolve
    })
    const slowPin = clientNoId.pinCommitment(anchor0)
    await saveEntered
    const clearDuringFirstPin = clientNoId.clearOnSessionSwitch()
    expect(clientNoId.pinnedCommitment()).toBeNull()
    expect(clientNoId.pendingIntents()).toEqual([])
    const releaseSave = releaseSlowSave as (() => void) | null
    releaseSave?.()
    await expectEdgeError(slowPin, "edge_sync.session_switched")
    await clearDuringFirstPin
    expect(backing.size).toBe(0)

    await clientNoId.pinCommitment(anchor0)
    expect(backing.size).toBe(1)
    await Promise.all([clientNoId.clearOnSessionSwitch(), clientNoId.clearOnSessionSwitch()])
    expect(backing.size).toBe(0)

    await clientNoId.pinCommitment(anchor0)
    failNextRemove = true
    await expect(clientNoId.clearOnSessionSwitch()).rejects.toThrow("TransientRemoveFailure")
    expect(clientNoId.pinnedCommitment()).toBeNull()
    expect(backing.size).toBe(1)
    await clientNoId.clearOnSessionSwitch()
    expect(backing.size).toBe(0)

    const clientConcurrent = new EdgeCellCommitmentClient({ storage, identity: IDENTITY_A })
    await clientConcurrent.pinCommitment(anchor0)
    const state1 = hexFill("21")
    const state2 = hexFill("22")
    const s1 = await makeStep(hexFill("01"), 11, 1, state1)
    const s2 = await makeStep(s1.nextChainRoot, 12, 1, state2)
    const head1 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 11,
      chainRoot: s1.nextChainRoot,
      stateRoot: state1,
      policyHash: hexFill("10"),
    })
    const head2 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 12,
      chainRoot: s2.nextChainRoot,
      stateRoot: state2,
      policyHash: hexFill("10"),
    })
    const [res12, res11] = await Promise.allSettled([
      clientConcurrent.verifyAndAdvance({ suffix: [s1.step, s2.step], serverHead: head2 }),
      clientConcurrent.verifyAndAdvance({ suffix: [s1.step], serverHead: head1 }),
    ])
    expect(res12.status).toBe("fulfilled")
    expect(res11.status).toBe("rejected")
    if (res11.status === "rejected") {
      expect((res11.reason as EdgeSyncError).code).toBe("edge_sync.rollback")
    }
    expect(clientConcurrent.pinnedCommitment()?.commitSeq).toBe(12)
  })

  it("enforces bound hydrate identity, refuses rollback hydration, and JSON-normalizes optimisticPreview (Date)", async () => {
    const rawMap = new Map<string, string>()
    const webStorage = createWebStorageCommitmentAdapter({
      getItem: (key) => rawMap.get(key) ?? null,
      setItem: (key, value) => {
        rawMap.set(key, value)
      },
      removeItem: (key) => {
        rawMap.delete(key)
      },
    })
    const auth: EdgeStorageAuthenticator = {
      sign: (payload) => sha256Hex(`secret-key:${payload}`),
      verify: async (payload, tag) => (await sha256Hex(`secret-key:${payload}`)) === tag,
    }

    const client = new EdgeCellCommitmentClient({
      storage: webStorage,
      identity: IDENTITY_A,
      storageAuthenticator: auth,
    })
    await expectEdgeError(client.hydrate(IDENTITY_B), "edge_sync.recipient_mismatch")

    const anchor0 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 0,
      chainRoot: hexFill("01"),
      stateRoot: hexFill("20"),
      policyHash: hexFill("10"),
    })
    await client.pinCommitment(anchor0)
    await client.stageOptimisticIntent({
      intentId: "intent-date",
      actionId: "treasury.post",
      payloadDigest: hexFill("61"),
      optimisticPreview: { createdAt: new Date("2026-12-30T00:00:00Z") },
    })

    const savedAtSeq0 = rawMap.get(edgeCommitmentStorageKey(IDENTITY_A))
    expect(savedAtSeq0).toBeDefined()

    const reloaded = new EdgeCellCommitmentClient({ storage: webStorage, storageAuthenticator: auth })
    await reloaded.hydrate(IDENTITY_A)
    expect(reloaded.readOptimisticIntent("intent-date")?.optimisticPreview).toEqual({
      createdAt: "2026-12-30T00:00:00.000Z",
    })

    const state1 = hexFill("21")
    const s1 = await makeStep(hexFill("01"), 1, 1, state1)
    const head1 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 1,
      chainRoot: s1.nextChainRoot,
      stateRoot: state1,
      policyHash: hexFill("10"),
    })
    await client.verifyAndAdvance({ suffix: [s1.step], serverHead: head1 })
    expect(client.pinnedCommitment()?.commitSeq).toBe(1)

    rawMap.set(edgeCommitmentStorageKey(IDENTITY_A), savedAtSeq0!)
    await expectEdgeError(client.hydrate(IDENTITY_A), "edge_sync.rollback")
    expect(client.pinnedCommitment()?.commitSeq).toBe(1)

    await expectEdgeError(
      client.stageOptimisticIntent({
        intentId: "intent-bigint",
        actionId: "treasury.post",
        payloadDigest: hexFill("62"),
        optimisticPreview: { amount: 10n },
      }),
      "edge_sync.invalid_field",
    )
  })

  it("defends against TOCTOU stateful getter on suffix.ackedIntentId", async () => {
    const client = new EdgeCellCommitmentClient({ identity: IDENTITY_A })
    const root0 = hexFill("01")
    const state0 = hexFill("20")
    const policy = hexFill("10")
    const anchor0 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 10,
      chainRoot: root0,
      stateRoot: state0,
      policyHash: policy,
    })
    await client.pinCommitment(anchor0)
    await client.stageOptimisticIntent({
      intentId: "intent-victim",
      actionId: "treasury.post",
      payloadDigest: hexFill("66"),
    })

    const state1 = hexFill("21")
    const validNoAck = await makeStep(root0, 11, 1, state1)
    const head1 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 11,
      chainRoot: validNoAck.nextChainRoot,
      stateRoot: state1,
      policyHash: policy,
    })

    let reads = 0
    const maliciousStep: SyncSuffixStep = {
      commitSeq: 11,
      epoch: 1,
      prevChainRoot: root0,
      nextChainRoot: validNoAck.nextChainRoot,
      nextStateRoot: state1,
      get ackedIntentId(): string | null {
        reads += 1
        return reads === 1 ? null : "intent-victim"
      },
    }

    const report = await client.verifyAndAdvance({ suffix: [maliciousStep], serverHead: head1 })
    expect(reads).toBe(1)
    expect(report.retiredIntentIds).toEqual([])
    expect(report.carryForwardIntentIds).toEqual(["intent-victim"])
    expect(client.readOptimisticIntent("intent-victim")?.intentId).toBe("intent-victim")
  })

  it("defends against caller reference mutation, malformed storage, and rollback/fork/cross-cell/scope/recipient attacks", async () => {
    const rawMap = new Map<string, string>()
    const webStorage = createWebStorageCommitmentAdapter({
      getItem: (key) => rawMap.get(key) ?? null,
      setItem: (key, value) => {
        rawMap.set(key, value)
      },
      removeItem: (key) => {
        rawMap.delete(key)
      },
    })
    const client = new EdgeCellCommitmentClient({ storage: webStorage, identity: IDENTITY_A })
    const policyV1 = hexFill("10")
    const root0 = hexFill("01")
    const state0 = hexFill("20")
    const anchor0 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 2,
      commitSeq: 10,
      chainRoot: root0,
      stateRoot: state0,
      policyHash: policyV1,
    })
    await client.pinCommitment(anchor0)
    await client.stageOptimisticIntent({
      intentId: "intent-keep",
      actionId: "treasury.approve",
      payloadDigest: hexFill("51"),
      optimisticPreview: { nested: { amount: 42 } },
    })

    const leakedAnchor = client.pinnedCommitment() as { commitSeq: number; recipient: string }
    leakedAnchor.commitSeq = 999
    leakedAnchor.recipient = "attacker"
    expect(client.pinnedCommitment()?.commitSeq).toBe(10)
    expect(client.pinnedCommitment()?.recipient).toBe(RECIPIENT_A)

    const leakedPending = client.pendingIntents() as unknown as Array<{
      optimisticPreview: { nested: { amount: number } }
    }>
    leakedPending[0]!.optimisticPreview.nested.amount = 999_999
    expect((client.pendingIntents()[0]?.optimisticPreview as { nested: { amount: number } }).nested.amount).toBe(42)

    const rollbackHead = await makeCommitment({
      ...IDENTITY_A,
      epoch: 2,
      commitSeq: 9,
      chainRoot: root0,
      stateRoot: state0,
      policyHash: policyV1,
    })
    await expectEdgeError(client.verifyAndAdvance({ suffix: [], serverHead: rollbackHead }), "edge_sync.rollback")

    const epochRegHead = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 10,
      chainRoot: root0,
      stateRoot: state0,
      policyHash: policyV1,
    })
    await expectEdgeError(
      client.verifyAndAdvance({ suffix: [], serverHead: epochRegHead }),
      "edge_sync.epoch_regression",
    )

    const state1 = hexFill("21")
    const valid = await makeStep(root0, 11, 2, state1)
    const head1 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 2,
      commitSeq: 11,
      chainRoot: valid.nextChainRoot,
      stateRoot: state1,
      policyHash: policyV1,
    })
    await expectEdgeError(
      client.verifyAndAdvance({
        suffix: [{ ...valid.step, prevChainRoot: hexFill("ff") }],
        serverHead: head1,
      }),
      "edge_sync.broken_chain_link",
    )

    const crossCell = await makeCommitment({
      cellId: CELL_B,
      scopeKey: SCOPE_A,
      recipient: RECIPIENT_A,
      epoch: 2,
      commitSeq: 11,
      chainRoot: valid.nextChainRoot,
      stateRoot: state1,
      policyHash: policyV1,
    })
    await expectEdgeError(client.verifyAndAdvance({ suffix: [valid.step], serverHead: crossCell }), "edge_sync.cell_mismatch")

    const crossScope = await makeCommitment({
      cellId: CELL_A,
      scopeKey: SCOPE_B,
      recipient: RECIPIENT_A,
      epoch: 2,
      commitSeq: 11,
      chainRoot: valid.nextChainRoot,
      stateRoot: state1,
      policyHash: policyV1,
    })
    await expectEdgeError(client.verifyAndAdvance({ suffix: [valid.step], serverHead: crossScope }), "edge_sync.scope_mismatch")

    const crossRecipient = await makeCommitment({
      ...IDENTITY_B,
      epoch: 2,
      commitSeq: 11,
      chainRoot: valid.nextChainRoot,
      stateRoot: state1,
      policyHash: policyV1,
    })
    await expectEdgeError(
      client.verifyAndAdvance({ suffix: [valid.step], serverHead: crossRecipient }),
      "edge_sync.recipient_mismatch",
    )

    const freshClient = new EdgeCellCommitmentClient({ storage: webStorage })
    rawMap.set(
      edgeCommitmentStorageKey(IDENTITY_A),
      JSON.stringify({ version: 1, payload: { version: 1, pending: [null] }, integrityDigest: hexFill("00") }),
    )
    await expectEdgeError(freshClient.hydrate(IDENTITY_A), "edge_sync.corrupt_storage")
  })

  it("closes IndexedDB handles cleanly after every operation and enforces preflight/duplicate refusals", async () => {
    const idbData = new Map<string, string>()
    const idbStores = new Set<string>()
    let openCount = 0
    let closeCount = 0
    const mockIdbFactory: EdgeCommitmentIndexedDbFactory = {
      open: () => {
        openCount += 1
        const req = {
          result: {
            objectStoreNames: { contains: (name: string) => idbStores.has(name) },
            createObjectStore: (name: string) => {
              idbStores.add(name)
              return {
                get: () => ({ result: undefined, onsuccess: null, onerror: null }),
                put: () => ({ result: undefined, onsuccess: null, onerror: null }),
                delete: () => ({ result: undefined, onsuccess: null, onerror: null }),
              }
            },
            transaction: () => {
              const tx = {
                objectStore: () => ({
                  get: (key: string) => {
                    const getReq = { result: idbData.get(key), onsuccess: null as (() => void) | null, onerror: null }
                    queueMicrotask(() => getReq.onsuccess?.())
                    return getReq
                  },
                  put: (value: string, key: string) => {
                    idbData.set(key, value)
                    queueMicrotask(() => tx.oncomplete?.())
                    return { result: undefined, onsuccess: null, onerror: null }
                  },
                  delete: (key: string) => {
                    idbData.delete(key)
                    queueMicrotask(() => tx.oncomplete?.())
                    return { result: undefined, onsuccess: null, onerror: null }
                  },
                }),
                oncomplete: null as (() => void) | null,
                onabort: null,
                onerror: null,
              }
              return tx
            },
            close: () => {
              closeCount += 1
            },
          },
          onupgradeneeded: null as (() => void) | null,
          onsuccess: null as (() => void) | null,
          onerror: null,
        }
        queueMicrotask(() => {
          req.onupgradeneeded?.()
          req.onsuccess?.()
        })
        return req
      },
    }

    const refusingLocalCell: LocalCell = {
      preflight: () => ({
        canRun: false,
        refusal: {
          code: "authz.denied",
          category: "permission",
          message: "actor lacks approval role",
          explanation: "refresh permissions",
          retryable: false,
        } as unknown as NonNullable<ReturnType<LocalCell["preflight"]>["refusal"]>,
        maskedFields: [],
        revealPrompt: null,
        optimisticPreview: null,
      }),
      explain: () => ({
        code: "authz.denied",
        category: "permission",
        summary: "denied",
        fix: "refresh",
        law: null,
        subject: null,
        retryable: false,
      }),
      apply: () => {},
    }

    const idbStorage = createIndexedDbCommitmentStorage(mockIdbFactory)
    const client = new EdgeCellCommitmentClient({ storage: idbStorage, localCell: refusingLocalCell })
    const anchor0 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 1,
      chainRoot: hexFill("01"),
      stateRoot: hexFill("20"),
      policyHash: hexFill("10"),
    })
    await client.pinCommitment(anchor0)
    await expectEdgeError(
      client.stageOptimisticIntent({
        intentId: "intent-denied",
        actionId: "treasury.approve",
        payloadDigest: hexFill("71"),
        actionMsg: { actionId: "treasury.approve", ids: {}, input: {}, idempotencyKey: "k-deny" },
        nowMs: 100,
      }),
      "edge_sync.preflight_refused",
    )
    await client.stageOptimisticIntent({
      intentId: "intent-ok",
      actionId: "treasury.post",
      payloadDigest: hexFill("72"),
    })
    await expectEdgeError(
      client.stageOptimisticIntent({
        intentId: "intent-ok",
        actionId: "treasury.post",
        payloadDigest: hexFill("72"),
      }),
      "edge_sync.duplicate_intent",
    )

    const reloaded = new EdgeCellCommitmentClient({ storage: idbStorage })
    expect(await reloaded.hydrate(IDENTITY_A)).toEqual(anchor0)
    await reloaded.clearOnSessionSwitch()
    expect(openCount).toBeGreaterThan(0)
    expect(closeCount).toBe(openCount)
  })

  it("recovers idempotently when storage.save fails after strict baseVersion LocalCell.apply succeeds", async () => {
    const backing = new Map<string, string>()
    let failNextSave = false
    const storage: EdgeCommitmentStorage = {
      load: (key) => backing.get(key) ?? null,
      save: (key, value) => {
        if (failNextSave) {
          failNextSave = false
          throw new Error("QuotaExceededError")
        }
        backing.set(key, value)
      },
      remove: (key) => {
        backing.delete(key)
      },
    }

    let cellVersion = 10
    let applyCalls = 0
    const strictCell: LocalCell = {
      preflight: () => ({
        canRun: true,
        refusal: null,
        maskedFields: [],
        revealPrompt: null,
        optimisticPreview: null,
      }),
      explain: () => ({
        code: "ok",
        category: "none",
        summary: "",
        fix: "",
        law: null,
        subject: null,
        retryable: false,
      }),
      apply: (raw) => {
        const delta = raw as LocalCellDelta
        if (delta.baseVersion !== cellVersion) {
          throw new Error(`delta.out_of_order: expected baseVersion ${cellVersion}, got ${delta.baseVersion}`)
        }
        cellVersion = delta.version
        applyCalls += 1
      },
    }

    const client = new EdgeCellCommitmentClient({ storage, localCell: strictCell, identity: IDENTITY_A })
    const policy = hexFill("10")
    const root0 = hexFill("01")
    const state0 = hexFill("20")
    const anchor0 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 10,
      chainRoot: root0,
      stateRoot: state0,
      policyHash: policy,
    })
    await client.pinCommitment(anchor0)

    const state1 = hexFill("21")
    const s1 = await makeStep(root0, 11, 1, state1)
    const head1 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 11,
      chainRoot: s1.nextChainRoot,
      stateRoot: state1,
      policyHash: policy,
    })
    const cellDelta1: LocalCellDelta = { scopeKey: SCOPE_A, baseVersion: 10, version: 11, rows: [] }

    failNextSave = true
    await expect(
      client.verifyAndAdvance({
        suffix: [s1.step],
        serverHead: head1,
        delta: { commitSeq: 11, stateRoot: state1, cellDelta: cellDelta1 },
      }),
    ).rejects.toThrow("QuotaExceededError")
    expect(applyCalls).toBe(1)
    expect(cellVersion).toBe(11)
    expect(client.pinnedCommitment()?.commitSeq).toBe(10)

    const state2 = hexFill("22")
    const s2 = await makeStep(s1.nextChainRoot, 12, 1, state2)
    const head2 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 12,
      chainRoot: s2.nextChainRoot,
      stateRoot: state2,
      policyHash: policy,
    })
    await expectEdgeError(
      client.verifyAndAdvance({
        suffix: [s1.step, s2.step],
        serverHead: head2,
        delta: { commitSeq: 12, stateRoot: state2, cellDelta: { scopeKey: SCOPE_A, baseVersion: 10, version: 12 } },
      }),
      "edge_sync.invalid_delta",
    )

    const report = await client.verifyAndAdvance({
      suffix: [s1.step],
      serverHead: head1,
      delta: { commitSeq: 11, stateRoot: state1, cellDelta: cellDelta1 },
    })
    expect(report.anchor).toEqual(head1)
    expect(applyCalls).toBe(1)
    expect(client.pinnedCommitment()?.commitSeq).toBe(11)
  })

  it("blocks authenticated older-envelope replay, same-seq epoch equivocation, and hydrate/clear race", async () => {
    const backing = new Map<string, string>()
    let releaseSlowLoad: (() => void) | null = null
    let loadEntered: (() => void) | null = null
    const storage: EdgeCommitmentStorage = {
      load: async (key) => {
        if (loadEntered !== null) {
          const notify = loadEntered
          loadEntered = null
          notify()
          await new Promise<void>((resolve) => {
            releaseSlowLoad = resolve
          })
        }
        return backing.get(key) ?? null
      },
      save: (key, value) => {
        backing.set(key, value)
      },
      remove: (key) => {
        backing.delete(key)
      },
    }
    const auth: EdgeStorageAuthenticator = {
      sign: (payload) => sha256Hex(`hmac-key:${payload}`),
      verify: async (payload, tag) => (await sha256Hex(`hmac-key:${payload}`)) === tag,
    }

    const client = new EdgeCellCommitmentClient({
      storage,
      identity: IDENTITY_A,
      storageAuthenticator: auth,
    })
    const keyA = edgeCommitmentStorageKey(IDENTITY_A)
    const root0 = hexFill("01")
    const state0 = hexFill("20")
    const policy = hexFill("10")
    const anchor0 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 1,
      chainRoot: root0,
      stateRoot: state0,
      policyHash: policy,
    })
    await client.pinCommitment(anchor0)
    await client.stageOptimisticIntent({
      intentId: "intent-discard-me",
      actionId: "treasury.post",
      payloadDigest: hexFill("81"),
    })
    const olderAuthenticatedEnvelope = backing.get(keyA)!

    expect(await client.discardPendingIntent("intent-discard-me")).toBe(true)
    expect(client.pendingIntents()).toEqual([])

    backing.set(keyA, olderAuthenticatedEnvelope)
    await expectEdgeError(client.hydrate(IDENTITY_A), "edge_sync.rollback")
    expect(client.pendingIntents()).toEqual([])

    const sameSeqHigherEpoch = await makeCommitment({
      ...IDENTITY_A,
      epoch: 2,
      commitSeq: 1,
      chainRoot: root0,
      stateRoot: state0,
      policyHash: policy,
    })
    const equivWriter = new EdgeCellCommitmentClient({ storage, storageAuthenticator: auth })
    await equivWriter.pinCommitment(sameSeqHigherEpoch)
    await equivWriter.stageOptimisticIntent({ intentId: "bump-rev-1", actionId: "a", payloadDigest: hexFill("82") })
    await equivWriter.stageOptimisticIntent({ intentId: "bump-rev-2", actionId: "a", payloadDigest: hexFill("83") })
    await equivWriter.stageOptimisticIntent({ intentId: "bump-rev-3", actionId: "a", payloadDigest: hexFill("84") })
    await expectEdgeError(client.hydrate(IDENTITY_A), "edge_sync.head_mismatch")
    expect(client.pinnedCommitment()?.epoch).toBe(1)

    const freshClient = new EdgeCellCommitmentClient({ storage, storageAuthenticator: auth })
    const waitLoad = new Promise<void>((resolve) => {
      loadEntered = resolve
    })
    const hydrating = freshClient.hydrate(IDENTITY_A)
    await waitLoad
    const clearing = freshClient.clearOnSessionSwitch()
    const releaseLoad = releaseSlowLoad as (() => void) | null
    releaseLoad?.()
    await expectEdgeError(hydrating, "edge_sync.session_switched")
    await clearing
    expect(backing.has(keyA)).toBe(false)
  })

  it("rejects non-JSON function/symbol previews and __proto__ tampered storage envelopes", async () => {
    const backing = new Map<string, string>()
    const storage: EdgeCommitmentStorage = {
      load: (key) => backing.get(key) ?? null,
      save: (key, value) => {
        backing.set(key, value)
      },
      remove: (key) => {
        backing.delete(key)
      },
    }
    const client = new EdgeCellCommitmentClient({ storage, identity: IDENTITY_A })
    const anchor0 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 1,
      chainRoot: hexFill("01"),
      stateRoot: hexFill("20"),
      policyHash: hexFill("10"),
    })
    await client.pinCommitment(anchor0)

    await expectEdgeError(
      client.stageOptimisticIntent({
        intentId: "intent-fn",
        actionId: "treasury.post",
        payloadDigest: hexFill("91"),
        optimisticPreview: () => "not-json",
      }),
      "edge_sync.invalid_field",
    )
    await expectEdgeError(
      client.stageOptimisticIntent({
        intentId: "intent-sym",
        actionId: "treasury.post",
        payloadDigest: hexFill("92"),
        optimisticPreview: Symbol("not-json"),
      }),
      "edge_sync.invalid_field",
    )

    const keyA = edgeCommitmentStorageKey(IDENTITY_A)
    backing.set(
      keyA,
      `{"version":1,"payload":{"version":1,"storageRevision":5,"anchor":${JSON.stringify(anchor0)},"pending":[],"__proto__":{"polluted":true}},"integrityDigest":"${hexFill("aa")}"}`,
    )
    const fresh = new EdgeCellCommitmentClient({ storage })
    await expectEdgeError(fresh.hydrate(IDENTITY_A), "edge_sync.corrupt_storage")
    expect(({} as Record<string, unknown>).polluted).toBeUndefined()
  })

  it("clears persisted storage on synchronous hydrate + immediate clearOnSessionSwitch and rejects equal-revision payload equivocation", async () => {
    const backing = new Map<string, string>()
    const storage: EdgeCommitmentStorage = {
      load: (key) => backing.get(key) ?? null,
      save: (key, value) => {
        backing.set(key, value)
      },
      remove: (key) => {
        backing.delete(key)
      },
    }
    const auth: EdgeStorageAuthenticator = {
      sign: (payload) => sha256Hex(`hmac-key:${payload}`),
      verify: async (payload, tag) => (await sha256Hex(`hmac-key:${payload}`)) === tag,
    }

    const keyA = edgeCommitmentStorageKey(IDENTITY_A)
    const anchor0 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 1,
      chainRoot: hexFill("01"),
      stateRoot: hexFill("20"),
      policyHash: hexFill("10"),
    })

    const writer1 = new EdgeCellCommitmentClient({ storage, storageAuthenticator: auth })
    await writer1.pinCommitment(anchor0)
    await writer1.stageOptimisticIntent({
      intentId: "intent-alpha",
      actionId: "treasury.post",
      payloadDigest: hexFill("a1"),
    })
    const writer1Envelope = backing.get(keyA)!

    const writer2 = new EdgeCellCommitmentClient({ storage, storageAuthenticator: auth })
    await writer2.pinCommitment(anchor0)
    await writer2.stageOptimisticIntent({
      intentId: "intent-beta",
      actionId: "treasury.post",
      payloadDigest: hexFill("b2"),
    })
    expect(backing.get(keyA)).not.toBe(writer1Envelope)

    await expectEdgeError(writer1.hydrate(IDENTITY_A), "edge_sync.head_mismatch")
    expect(writer1.pendingIntents().map((item) => item.intentId)).toEqual(["intent-alpha"])

    const freshClient = new EdgeCellCommitmentClient({ storage, storageAuthenticator: auth })
    const hydratePromise = freshClient.hydrate(IDENTITY_A)
    const clearPromise = freshClient.clearOnSessionSwitch()
    await expectEdgeError(hydratePromise, "edge_sync.session_switched")
    await clearPromise
    expect(backing.has(keyA)).toBe(false)

    const recoveryClient = new EdgeCellCommitmentClient({ storage, storageAuthenticator: auth })
    expect(await recoveryClient.hydrate(IDENTITY_A)).toBeNull()
    expect(recoveryClient.pendingIntents()).toEqual([])
  })

  it("reserves provisional identity on concurrent hydrate(A)/hydrate(B) so clearOnSessionSwitch leaves B untouched", async () => {
    const backing = new Map<string, string>()
    const storage: EdgeCommitmentStorage = {
      load: (key) => backing.get(key) ?? null,
      save: (key, value) => {
        backing.set(key, value)
      },
      remove: (key) => {
        backing.delete(key)
      },
    }

    const keyA = edgeCommitmentStorageKey(IDENTITY_A)
    const keyB = edgeCommitmentStorageKey(IDENTITY_B)
    const anchorA = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 1,
      chainRoot: hexFill("01"),
      stateRoot: hexFill("20"),
      policyHash: hexFill("10"),
    })
    const anchorB = await makeCommitment({
      ...IDENTITY_B,
      epoch: 1,
      commitSeq: 2,
      chainRoot: hexFill("02"),
      stateRoot: hexFill("21"),
      policyHash: hexFill("10"),
    })

    const seedA = new EdgeCellCommitmentClient({ storage })
    await seedA.pinCommitment(anchorA)
    const seedB = new EdgeCellCommitmentClient({ storage })
    await seedB.pinCommitment(anchorB)
    expect(backing.has(keyA)).toBe(true)
    expect(backing.has(keyB)).toBe(true)

    const racingClient = new EdgeCellCommitmentClient({ storage })
    await expectEdgeError(
      racingClient.hydrate(null as unknown as EdgeCommitmentIdentity),
      "edge_sync.invalid_field",
    )

    const [resA, resB] = await Promise.allSettled([
      racingClient.hydrate(IDENTITY_A),
      racingClient.hydrate(IDENTITY_B),
    ])
    expect(resA.status).toBe("fulfilled")
    expect(resB.status).toBe("rejected")
    if (resB.status === "rejected") {
      expect(resB.reason).toBeInstanceOf(EdgeSyncError)
      expect((resB.reason as EdgeSyncError).code).toBe("edge_sync.recipient_mismatch")
    }

    await racingClient.clearOnSessionSwitch()
    expect(backing.has(keyA)).toBe(false)
    expect(backing.has(keyB)).toBe(true)

    const verifyB = new EdgeCellCommitmentClient({ storage })
    expect(await verifyB.hydrate(IDENTITY_B)).toEqual(anchorB)

    const pinRaceClient = new EdgeCellCommitmentClient({ storage })
    const [pinResA, hydResB] = await Promise.allSettled([
      pinRaceClient.pinCommitment(anchorA),
      pinRaceClient.hydrate(IDENTITY_B),
    ])
    expect(pinResA.status).toBe("fulfilled")
    expect(hydResB.status).toBe("rejected")
    if (hydResB.status === "rejected") {
      expect(hydResB.reason).toBeInstanceOf(EdgeSyncError)
      expect((hydResB.reason as EdgeSyncError).code).toBe("edge_sync.recipient_mismatch")
    }
    await pinRaceClient.clearOnSessionSwitch()
    expect(backing.has(keyA)).toBe(false)
    expect(backing.has(keyB)).toBe(true)

    const verifyBAfterPinRace = new EdgeCellCommitmentClient({ storage })
    expect(await verifyBAfterPinRace.hydrate(IDENTITY_B)).toEqual(anchorB)

    const forgedPinClient = new EdgeCellCommitmentClient({ storage })
    await expectEdgeError(
      forgedPinClient.pinCommitment({ ...anchorB, commitmentDigest: hexFill("ee") }),
      "edge_sync.commitment_digest_mismatch",
    )
    await forgedPinClient.pinCommitment(anchorA)
    await forgedPinClient.clearOnSessionSwitch()
    expect(backing.has(keyA)).toBe(false)
    expect(backing.has(keyB)).toBe(true)

    const verifyBAfterForgedPin = new EdgeCellCommitmentClient({ storage })
    expect(await verifyBAfterForgedPin.hydrate(IDENTITY_B)).toEqual(anchorB)
  })

  it("refuses concurrent multi-client storage overwrite in memory and IndexedDB", async () => {
    const anchor = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 1,
      chainRoot: hexFill("01"),
      stateRoot: hexFill("20"),
      policyHash: hexFill("10"),
    })

    const memoryStorage = createMemoryCommitmentStorage()
    const seeder = new EdgeCellCommitmentClient({ storage: memoryStorage })
    await seeder.pinCommitment(anchor)

    const clientX = new EdgeCellCommitmentClient({ storage: memoryStorage })
    const clientY = new EdgeCellCommitmentClient({ storage: memoryStorage })
    expect(await clientX.hydrate(IDENTITY_A)).toEqual(anchor)
    expect(await clientY.hydrate(IDENTITY_A)).toEqual(anchor)

    await clientX.stageOptimisticIntent({
      intentId: "intent-x",
      actionId: "treasury.close_shift",
      payloadDigest: hexFill("aa"),
    })
    await expectEdgeError(
      clientY.stageOptimisticIntent({
        intentId: "intent-y",
        actionId: "treasury.close_shift",
        payloadDigest: hexFill("bb"),
      }),
      "edge_sync.storage_conflict",
    )

    const reader = new EdgeCellCommitmentClient({ storage: memoryStorage })
    await reader.hydrate(IDENTITY_A)
    expect(reader.pendingIntents().map((i) => i.intentId)).toEqual(["intent-x"])

    const idbTables = new Map<string, Map<string, string>>()
    let abortedCount = 0
    const domStyleFactory = {
      open: (name: string, _version?: number) => {
        const openReq: {
          result: {
            objectStoreNames: { contains: (s: string) => boolean }
            createObjectStore: (s: string) => unknown
            transaction: (s: string, mode: "readonly" | "readwrite") => unknown
            close: () => void
          }
          onsuccess: ((this: unknown, ev: { readonly type: string }) => unknown) | null
          onerror: ((this: unknown, ev: { readonly type: string }) => unknown) | null
          onupgradeneeded: ((this: unknown, ev: { readonly oldVersion: number }) => unknown) | null
        } = {
          result: {
            objectStoreNames: { contains: (s: string) => idbTables.has(`${name}:${s}`) },
            createObjectStore: (s: string) => {
              const map = new Map<string, string>()
              idbTables.set(`${name}:${s}`, map)
              return {}
            },
            transaction: (s: string, _mode: "readonly" | "readwrite") => {
              const map = idbTables.get(`${name}:${s}`) ?? new Map<string, string>()
              idbTables.set(`${name}:${s}`, map)
              let aborted = false
              const tx: {
                objectStore: (storeName: string) => {
                  get: (k: string) => {
                    result: unknown
                    onsuccess: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                    onerror: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                  }
                  put: (v: string, k: string) => {
                    result: unknown
                    onsuccess: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                    onerror: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                  }
                  delete: (k: string) => {
                    result: unknown
                    onsuccess: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                    onerror: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                  }
                }
                abort: () => void
                oncomplete: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                onabort: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                onerror: ((this: unknown, ev: { readonly type: string }) => unknown) | null
              } = {
                objectStore: () => ({
                  get: (k: string) => {
                    const req: {
                      result: unknown
                      onsuccess: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                      onerror: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                    } = { result: map.get(k), onsuccess: null, onerror: null }
                    queueMicrotask(() => {
                      if (!aborted) {
                        req.onsuccess?.call(req, { type: "success" })
                        if (!aborted) {
                          queueMicrotask(() => {
                            if (!aborted) {
                              tx.oncomplete?.call(tx, { type: "complete" })
                            }
                          })
                        }
                      }
                    })
                    return req
                  },
                  put: (v: string, k: string) => {
                    map.set(k, v)
                    const req: {
                      result: unknown
                      onsuccess: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                      onerror: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                    } = { result: k, onsuccess: null, onerror: null }
                    queueMicrotask(() => {
                      if (!aborted) {
                        req.onsuccess?.call(req, { type: "success" })
                      }
                    })
                    return req
                  },
                  delete: (k: string) => {
                    map.delete(k)
                    const req: {
                      result: unknown
                      onsuccess: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                      onerror: ((this: unknown, ev: { readonly type: string }) => unknown) | null
                    } = { result: undefined, onsuccess: null, onerror: null }
                    queueMicrotask(() => {
                      if (!aborted) {
                        req.onsuccess?.call(req, { type: "success" })
                        tx.oncomplete?.call(tx, { type: "complete" })
                      }
                    })
                    return req
                  },
                }),
                abort: () => {
                  aborted = true
                  abortedCount += 1
                  queueMicrotask(() => {
                    tx.onabort?.call(tx, { type: "abort" })
                  })
                },
                oncomplete: null,
                onabort: null,
                onerror: null,
              }
              return tx
            },
            close: () => undefined,
          },
          onsuccess: null,
          onerror: null,
          onupgradeneeded: null,
        }
        queueMicrotask(() => {
          openReq.onupgradeneeded?.call(openReq, { oldVersion: 0 })
          openReq.onsuccess?.call(openReq, { type: "success" })
        })
        return openReq
      },
    }
    const idbFactory: EdgeCommitmentIndexedDbFactory = domStyleFactory as EdgeCommitmentIndexedDbFactory
    const idbStorage = createIndexedDbCommitmentStorage(idbFactory)
    const idbSeed = new EdgeCellCommitmentClient({ storage: idbStorage })
    await idbSeed.pinCommitment(anchor)

    const idbX = new EdgeCellCommitmentClient({ storage: idbStorage })
    const idbY = new EdgeCellCommitmentClient({ storage: idbStorage })
    await idbX.hydrate(IDENTITY_A)
    await idbY.hydrate(IDENTITY_A)
    await idbX.stageOptimisticIntent({
      intentId: "idb-intent-x",
      actionId: "treasury.close_shift",
      payloadDigest: hexFill("cc"),
    })
    await expectEdgeError(
      idbY.stageOptimisticIntent({
        intentId: "idb-intent-y",
        actionId: "treasury.close_shift",
        payloadDigest: hexFill("dd"),
      }),
      "edge_sync.storage_conflict",
    )
    expect(abortedCount).toBeGreaterThanOrEqual(1)

    const idbReader = new EdgeCellCommitmentClient({ storage: idbStorage })
    await idbReader.hydrate(IDENTITY_A)
    expect(idbReader.pendingIntents().map((i) => i.intentId)).toEqual(["idb-intent-x"])
  })

  it("holds provisional identity reservation until all overlapping matching callers finish", async () => {
    const backing = new Map<string, string>()
    const keyB = edgeCommitmentStorageKey(IDENTITY_B)
    let releaseFirstLoad: () => void = () => undefined
    let loadCount = 0
    const storage: EdgeCommitmentStorage = {
      load: async (key) => {
        loadCount += 1
        if (loadCount === 1) {
          await new Promise<void>((resolve) => {
            releaseFirstLoad = resolve
          })
        }
        return backing.get(key) ?? null
      },
      save: async (key, value) => {
        backing.set(key, value)
      },
      remove: async (key) => {
        backing.delete(key)
      },
    }

    const anchorB = await makeCommitment({
      ...IDENTITY_B,
      epoch: 1,
      commitSeq: 1,
      chainRoot: hexFill("02"),
      stateRoot: hexFill("21"),
      policyHash: hexFill("10"),
    })
    const seedB = new EdgeCellCommitmentClient({ storage: createMemoryCommitmentStorage() })
    await seedB.pinCommitment(anchorB)
    const rawB = await (async () => {
      const m = new Map<string, string>()
      const s: EdgeCommitmentStorage = {
        load: (k) => m.get(k) ?? null,
        save: (k, v) => {
          m.set(k, v)
        },
        remove: (k) => {
          m.delete(k)
        },
      }
      const c = new EdgeCellCommitmentClient({ storage: s })
      await c.pinCommitment(anchorB)
      return m.get(keyB) ?? ""
    })()
    backing.set(keyB, rawB)

    const client = new EdgeCellCommitmentClient({ storage })
    const p1 = client.hydrate(IDENTITY_A)
    const p2 = client.hydrate(IDENTITY_A)
    await Promise.resolve()
    releaseFirstLoad()
    await p1
    await expectEdgeError(client.hydrate(IDENTITY_B), "edge_sync.recipient_mismatch")
    await p2
    await client.clearOnSessionSwitch()
    expect(backing.has(keyB)).toBe(true)
  })

  it("recovers from revision conflict after delta apply without reapplying delta or losing peer intents", async () => {
    const storage = createMemoryCommitmentStorage()
    const root10 = hexFill("01")
    const state10 = hexFill("20")
    const policy = hexFill("10")
    const anchor10 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 10,
      chainRoot: root10,
      stateRoot: state10,
      policyHash: policy,
    })

    const seeder = new EdgeCellCommitmentClient({ storage })
    await seeder.pinCommitment(anchor10)

    const clientX = new EdgeCellCommitmentClient({ storage })
    expect(await clientX.hydrate(IDENTITY_A)).toEqual(anchor10)

    let cellVersion = 10
    let applyCount = 0
    const strictCell: LocalCell = {
      preflight: () => ({
        canRun: true,
        refusal: null,
        maskedFields: [],
        revealPrompt: null,
        optimisticPreview: null,
      }),
      explain: () => ({
        code: "ok",
        category: "none",
        summary: "",
        fix: "",
        law: null,
        subject: null,
        retryable: false,
      }),
      apply: (delta) => {
        const d = delta as LocalCellDelta
        if (d.baseVersion !== cellVersion) {
          throw new Error(`OutOfOrder: expected ${cellVersion}, got ${d.baseVersion}`)
        }
        applyCount += 1
        cellVersion = d.version
        return { version: cellVersion, applied: 1 }
      },
    }
    const clientY = new EdgeCellCommitmentClient({ storage, localCell: strictCell })
    expect(await clientY.hydrate(IDENTITY_A)).toEqual(anchor10)

    await clientX.stageOptimisticIntent({
      intentId: "intent-x-peer",
      actionId: "treasury.close_shift",
      payloadDigest: hexFill("aa"),
    })

    const state11 = hexFill("21")
    const step11 = await makeStep(root10, 11, 1, state11)
    const head11 = await makeCommitment({
      ...IDENTITY_A,
      epoch: 1,
      commitSeq: 11,
      chainRoot: step11.nextChainRoot,
      stateRoot: state11,
      policyHash: policy,
    })
    const report = await clientY.verifyAndAdvance({
      suffix: [step11.step],
      serverHead: head11,
      delta: {
        commitSeq: 11,
        stateRoot: state11,
        cellDelta: {
          scopeKey: SCOPE_A,
          baseVersion: 10,
          version: 11,
        },
      },
    })
    expect(applyCount).toBe(1)
    expect(cellVersion).toBe(11)
    expect(report.anchor.commitSeq).toBe(11)
    expect(report.carryForwardIntentIds).toEqual(["intent-x-peer"])
    expect(clientY.pinnedCommitment()?.commitSeq).toBe(11)

    await clientY.stageOptimisticIntent({
      intentId: "intent-y-after-recovery",
      actionId: "treasury.close_shift",
      payloadDigest: hexFill("bb"),
    })
    const reader = new EdgeCellCommitmentClient({ storage })
    expect(await reader.hydrate(IDENTITY_A)).toEqual(head11)
    expect(reader.pendingIntents().map((i) => i.intentId)).toEqual([
      "intent-x-peer",
      "intent-y-after-recovery",
    ])
  })
})
