import vectors from "../../../fixtures/canonical/norn1-vectors.json"
import { describe, expect, test } from "bun:test"
import {
  canonicalJson,
  computeOutputManifestDigest,
  createPerformerRegistry,
  defineEffectPerformer,
  definePerformer,
  MAX_RECEIPT_SUMMARY_BYTES,
  OUTPUT_MANIFEST_DOMAIN,
  PerformerError,
  type Digest,
  type FunctionInvocationEnvelope,
} from "../src/index.ts"

const MANIFEST: Digest = `sha256:${"a".repeat(64)}`
const DISPATCH: Digest = `sha256:${"b".repeat(64)}`
const INPUT_ID: Digest = `sha256:${"c".repeat(64)}`
const DEP_TOKEN: Digest = `sha256:${"d".repeat(64)}`
const RUNTIME: Digest = `sha256:${"e".repeat(64)}`
const PROFILE: Digest = `sha256:${"f".repeat(64)}`

function makeEnvelope(
  overrides: Partial<FunctionInvocationEnvelope> = {},
): FunctionInvocationEnvelope {
  return {
    tenant: "org_demo",
    world: "main",
    commandId: "cmd_receipt_001",
    run: { runId: "run_1", generation: 1 },
    attempt: 1,
    dispatch: DISPATCH,
    manifest: MANIFEST,
    inputIdentity: INPUT_ID,
    dependencyToken: DEP_TOKEN,
    inputs: { receiptId: "R-17", quantity: "12.500" },
    deadlineMillis: 10_000,
    fencing: { token: "fence_1", issuedAtMillis: 1_000 },
    ...overrides,
  }
}

const registryOptions = { executor: "w", placement: "p", runtimeDigest: RUNTIME, executionProfileDigest: PROFILE }

describe("durable perform worker boundary", () => {
  test("PERFORM-1: executes plain performer with stable operationId and canonical FunctionReceipt", async () => {
    let seenOpId = ""
    const postReceipt = definePerformer({
      id: "erp.post_receipt",
      version: "1.0.0",
      manifest: MANIFEST,
      run: async (input, ctx) => {
        seenOpId = ctx.operationId
        return { erpRef: `ERP-${String(input.receiptId)}`, posted: true }
      },
    })
    let now = 2_000
    const registry = createPerformerRegistry([postReceipt], {
      executor: "rivet-worker-1",
      placement: "eu-west",
      runtimeDigest: RUNTIME,
      executionProfileDigest: PROFILE,
      clock: () => {
        now += 15
        return now
      },
    })

    const res = await registry.execute(makeEnvelope())
    expect(seenOpId).toBe("cmd_receipt_001")
    expect(res.kind).toBe("receipt")
    if (res.kind !== "receipt") throw new Error("expected receipt")

    expect(res.receipt.commandId).toBe("cmd_receipt_001")
    expect(res.receipt.dispatch).toBe(DISPATCH)
    expect(res.receipt.manifest).toBe(MANIFEST)
    expect(res.receipt.executionProfile).toBe(PROFILE)
    expect(res.receipt.provenance).toEqual({
      executor: "rivet-worker-1",
      placement: "eu-west",
      runtime: RUNTIME,
    })
    expect(res.receipt.cache).toEqual({ miss: {} })
    expect(res.receipt.resources.wallMillis).toBe(15)
    expect("success" in res.receipt.outcome).toBe(true)
    if (!("success" in res.receipt.outcome)) throw new Error("expected success")

    const expectedSummary = { erpRef: "ERP-R-17", posted: true }
    expect(res.receipt.outcome.success.outputManifest).toBe(await computeOutputManifestDigest([], expectedSummary))
    expect(res.receipt.outcome.success.summary).toEqual(expectedSummary)

    // Canonical JSON sorts keys deterministically and matches domain prefix contract.
    expect(canonicalJson({ b: 1, a: 2 })).toBe('{"a":2,"b":1}')
    expect(OUTPUT_MANIFEST_DOMAIN).toBe("norn.function/output-manifest/v1\0")
  })

  test("PERFORM-2: refuses non-main worlds without executing external side effects", async () => {
    let called = false
    const performer = definePerformer({
      id: "erp.post_receipt",
      version: "1.0.0",
      manifest: MANIFEST,
      run: async () => {
        called = true
        return { ok: true }
      },
    })
    const registry = createPerformerRegistry([performer], {
      executor: "rivet-worker-1",
      placement: "eu-west",
      runtimeDigest: RUNTIME,
      executionProfileDigest: PROFILE,
      clock: () => 1_000,
    })

    const res = await registry.execute(makeEnvelope({ world: "fork:what-if-1" }))
    expect(called).toBe(false)
    expect(res.kind).toBe("refused")
    if (res.kind === "refused") {
      expect(res.code).toBe("perform.non_main_world")
    }
  })

  test("PERFORM-3: refuses unknown manifest and rejects malformed or duplicate manifests", async () => {
    expect(() =>
      definePerformer({
        id: "bad",
        version: "1.0.0",
        manifest: "sha256:not-a-digest" as Digest,
        run: async () => ({}),
      }),
    ).toThrow()

    const p1 = definePerformer({ id: "a", version: "1.0.0", manifest: MANIFEST, run: async () => ({}) })
    const p2 = definePerformer({ id: "b", version: "1.0.0", manifest: MANIFEST, run: async () => ({}) })
    expect(() =>
      createPerformerRegistry([p1, p2], registryOptions),
    ).toThrow()

    const registry = createPerformerRegistry([p1], registryOptions)
    const res = await registry.execute(makeEnvelope({ manifest: `sha256:${"0".repeat(64)}` }))
    expect(res.kind).toBe("refused")
    if (res.kind === "refused") expect(res.code).toBe("perform.unknown_manifest")
  })

  test("PERFORM-4: expired deadline returns deadline_exceeded without invoking performer", async () => {
    let called = false
    const p = definePerformer({
      id: "erp.post_receipt",
      version: "1.0.0",
      manifest: MANIFEST,
      run: async () => {
        called = true
        return { ok: true }
      },
    })
    const registry = createPerformerRegistry([p], { ...registryOptions, clock: () => 10_000 })

    const res = await registry.execute(makeEnvelope({ deadlineMillis: 10_000 }))
    expect(called).toBe(false)
    expect(res.kind).toBe("receipt")
    if (res.kind === "receipt") {
      expect(res.receipt.outcome).toEqual({ deadline_exceeded: {} })
    }
  })

  test("canonical output matches the shared Rust Norn1 bytes", async () => {
    for (const [source, expected] of vectors) {
      const exact = JSON.parse(source!, (_key: string, value: unknown, ctx: { source?: string }) =>
        typeof value === "number" ? JSON.rawJSON(ctx.source!) : value)
      expect(canonicalJson(exact)).toBe(expected!)
      const wire = `{"outputs":[],"summary":{"value":${expected}}}`
      const hash = new Bun.CryptoHasher("sha256").update(OUTPUT_MANIFEST_DOMAIN).update(wire).digest("hex")
      expect(await computeOutputManifestDigest([], { value: exact })).toBe(`sha256:${hash}`)
    }
    expect(canonicalJson([1e-7, -0, 1e21])).toBe("[0.0000001,0,1000000000000000000000]")
    expect(() => canonicalJson({ "é": 1, "e\u0301": 2 })).toThrow("duplicate")
  })

  test.each(["never settles", "returns after deadline"] as const)("deadline when performer %s", async (mode) => {
    let now = 0
    let signal: AbortSignal | undefined
    const performer = definePerformer({ id: "p", version: "1", manifest: MANIFEST, run: async (_input, ctx) => {
      signal = ctx.signal
      if (mode === "never settles") return new Promise<never>(() => {})
      now = ctx.deadlineMillis + 1
      return { ok: true }
    } })
    const registry = createPerformerRegistry([performer], { ...registryOptions, clock: () => now })
    const result = await registry.execute(makeEnvelope({ deadlineMillis: mode === "never settles" ? 5 : 10_000 }))
    expect(result).toMatchObject({ kind: "receipt", receipt: { outcome: { deadline_exceeded: {} } } })
    expect(signal?.aborted).toBe(true)
  }, 1000)

  test("PERFORM-5: separates typed PerformerError, transient crash, and oversize summary", async () => {
    const manifestFail: Digest = `sha256:${"1".repeat(64)}`
    const manifestCrash: Digest = `sha256:${"2".repeat(64)}`
    const manifestBig: Digest = `sha256:${"3".repeat(64)}`

    const registry = createPerformerRegistry(
      [
        definePerformer({
          id: "erp.reject",
          version: "1.0.0",
          manifest: manifestFail,
          run: async (input) => {
            if (input.invalid) throw new PerformerError("erp.invalid", { "é": 1, "e\u0301": 2 })
            throw new PerformerError("erp.duplicate_voucher", { voucher: "V-9" })
          },
        }),
        definePerformer({
          id: "erp.crash",
          version: "1.0.0",
          manifest: manifestCrash,
          run: async () => {
            throw new Error("ECONNRESET")
          },
        }),
        definePerformer({
          id: "erp.big",
          version: "1.0.0",
          manifest: manifestBig,
          run: async () => ({ blob: "x".repeat(MAX_RECEIPT_SUMMARY_BYTES + 100) }),
        }),
      ],
      { ...registryOptions, clock: () => 1_000 },
    )

    const failRes = await registry.execute(makeEnvelope({ manifest: manifestFail }))
    expect(failRes).toMatchObject({ kind: "receipt", receipt: { outcome: {
      failure: { code: "erp.duplicate_voucher", detail: { voucher: "V-9" } },
    } } })
    const invalid = await registry.execute(makeEnvelope({ manifest: manifestFail, inputs: { invalid: true } }))
    expect(invalid.kind).toBe("retryable_crash")

    const crashRes = await registry.execute(makeEnvelope({ manifest: manifestCrash }))
    expect(crashRes.kind).toBe("retryable_crash")
    if (crashRes.kind === "retryable_crash") {
      expect(crashRes.retryable).toBe(true)
      expect(crashRes.commandId).toBe("cmd_receipt_001")
    }

    const bigRes = await registry.execute(makeEnvelope({ manifest: manifestBig }))
    expect(bigRes.kind).toBe("receipt")
    if (bigRes.kind === "receipt") {
      expect(bigRes.receipt.outcome).toEqual({
        resource_exhausted: { resource: "output" },
      })
    }
  })

  test("PERFORM-6: defineEffectPerformer maps Effect v4 Success, Fail, Interrupt, and Die", async () => {
    const mOk: Digest = `sha256:${"4".repeat(64)}`
    const mFail: Digest = `sha256:${"5".repeat(64)}`
    const mInt: Digest = `sha256:${"6".repeat(64)}`
    const mDie: Digest = `sha256:${"7".repeat(64)}`

    const mockRuntime: import("../src/index.ts").EffectRuntimeLike<never> = {
      runPromiseExit: async <A, E>(eff: import("../src/index.ts").EffectLike<A, E, never>) => {
        const runnable = eff as { readonly _run?: () => Promise<import("../src/index.ts").EffectExitLike<A, E>> }
        return runnable._run ? runnable._run() : { _tag: "Success" as const, value: {} as A }
      },
    }

    const registry = createPerformerRegistry(
      [
        defineEffectPerformer({
          id: "efx.ok",
          version: "1.0.0",
          manifest: mOk,
          runtime: mockRuntime,
          run: (_input, ctx) =>
            ({ _run: async () => ({ _tag: "Success" as const, value: { op: ctx.operationId } }) }) as never,
        }),
        defineEffectPerformer({
          id: "efx.fail",
          version: "1.0.0",
          manifest: mFail,
          runtime: mockRuntime,
          run: () =>
            ({
              _run: async () => ({
                _tag: "Failure" as const,
                cause: { reasons: [{ _tag: "Fail", error: { _tag: "ErpRejected", reason: "closed_period" } }] },
              }),
            }) as never,
        }),
        defineEffectPerformer({
          id: "efx.int",
          version: "1.0.0",
          manifest: mInt,
          runtime: mockRuntime,
          run: () =>
            ({
              _run: async () => ({
                _tag: "Failure" as const,
                cause: { reasons: [{ _tag: "Interrupt" }] },
              }),
            }) as never,
        }),
        defineEffectPerformer({
          id: "efx.die",
          version: "1.0.0",
          manifest: mDie,
          runtime: mockRuntime,
          run: () =>
            ({
              _run: async () => ({
                _tag: "Failure" as const,
                cause: { reasons: [{ _tag: "Die", defect: new Error("socket hang up") }] },
              }),
            }) as never,
        }),
      ],
      { ...registryOptions, clock: () => 1_000 },
    )

    const rOk = await registry.execute(makeEnvelope({ manifest: mOk }))
    expect(rOk.kind).toBe("receipt")
    if (rOk.kind === "receipt" && "success" in rOk.receipt.outcome) {
      expect(rOk.receipt.outcome.success.summary).toEqual({ op: "cmd_receipt_001" })
    } else {
      throw new Error("expected success receipt")
    }

    const rFail = await registry.execute(makeEnvelope({ manifest: mFail }))
    expect(rFail.kind).toBe("receipt")
    if (rFail.kind === "receipt") {
      expect(rFail.receipt.outcome).toEqual({
        failure: { code: "ErpRejected", detail: { reason: "closed_period" } },
      })
    }

    const rInt = await registry.execute(makeEnvelope({ manifest: mInt }))
    expect(rInt.kind).toBe("receipt")
    if (rInt.kind === "receipt") {
      expect(rInt.receipt.outcome).toEqual({ cancelled: {} })
    }

    const rDie = await registry.execute(makeEnvelope({ manifest: mDie }))
    expect(rDie.kind).toBe("retryable_crash")
  })
})
