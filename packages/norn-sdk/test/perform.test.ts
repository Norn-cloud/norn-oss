import { test } from "bun:test"
import assert from "node:assert/strict"
import { Effect } from "effect"
import vectors from "../../../fixtures/canonical/norn1-vectors.json"
import {
  canonicalJson,
  computeOutputManifestDigest,
  createPerformerRegistry,
  definePerformer,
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


test("only admitted live invocations can perform and every receipt binds its dispatch", () => Effect.runPromise(Effect.gen(function* () {
  for (const world of ["main", "fork:scenario", "historical"]) {
    for (const manifest of [MANIFEST, DISPATCH]) for (const deadlineMillis of [0, 1000, 10000]) {
      const commandId = `${world}-${manifest}-${deadlineMillis}`
      const calls: string[] = []
      const performer = definePerformer({ id: "p", version: "1", manifest: MANIFEST, run: (_, ctx) => Promise.resolve().then(() => {
        calls.push(ctx.operationId)
        return { commandId }
      }) })
      const registry = createPerformerRegistry([performer], { ...registryOptions, clock: () => 1000 })
      const result = yield* Effect.promise(() => registry.execute(makeEnvelope({ commandId, world, manifest, deadlineMillis })))
      const refusal = world !== "main" ? "perform.non_main_world" : manifest !== MANIFEST ? "perform.unknown_manifest" : null
      assert.deepEqual(calls, !refusal && deadlineMillis > 1000 ? [commandId] : [])
      if (refusal) {
        assert(result.kind === "refused" && result.code === refusal)
        continue
      }
      assert(result.kind === "receipt")
      const receipt = result.receipt
      assert.deepEqual([receipt.commandId, receipt.dispatch, receipt.manifest, receipt.inputIdentity, receipt.dependencyToken, receipt.executionProfile],
        [commandId, DISPATCH, MANIFEST, INPUT_ID, DEP_TOKEN, PROFILE])
      if (deadlineMillis <= 1000) assert.deepEqual(receipt.outcome, { deadline_exceeded: {} })
      else {
        assert("success" in receipt.outcome)
        assert.deepEqual(receipt.outcome.success.summary, { commandId })
        assert.equal(receipt.outcome.success.outputManifest, yield* Effect.promise(() => computeOutputManifestDigest([], { commandId })))
      }
    }
  }
})))

test("Rust canonical vectors determine the exact bytes hashed for every output manifest", () => Effect.runPromise(Effect.gen(function* () {
  for (const key of ["value", "nested"]) {
    assert(vectors.length > 0)
    for (const [source, expected] of vectors) {
      const exact = JSON.parse(source!, (_key: string, value: unknown, ctx: { source?: string }) =>
        typeof value === "number" ? JSON.rawJSON(ctx.source!) : value)
      assert.equal(canonicalJson(exact), expected)
      const wire = `{"outputs":[],"summary":{"${key}":${expected}}}`
      const hash = new Bun.CryptoHasher("sha256").update("norn.function/output-manifest/v1\0").update(wire).digest("hex")
      assert.equal(yield* Effect.promise(() => computeOutputManifestDigest([], { [key]: exact })), `sha256:${hash}`)
    }
  }
})))
