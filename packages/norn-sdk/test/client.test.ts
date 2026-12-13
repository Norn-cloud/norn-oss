import { test } from "bun:test"
import assert from "node:assert/strict"
import { Data, Effect } from "effect"
import served from "./fixtures/action-call.json"
import { createNornClient, NornUnavailable } from "../src/index.ts"

class CallFailure extends Data.TaggedError("CallFailure")<{ readonly cause: unknown }> {}

test("scope and idempotency stay bound across retries and malformed responses cannot certify an outcome", () => Effect.runPromise(Effect.gen(function* () {
  for (const orgId of ["a", "org&environmentId=other", "north/east"]) for (const environmentId of ["prod", "test"]) {
    for (const [status, response, fields] of [
      [409, served.conflict, ["format", "code", "retryable", "category", "message", "reason", "explanation"]],
      [200, served.committed, ["outcome", "receipt", "version"]],
      [202, served.pending, ["outcome", "decision"]],
    ] as const) {
      const key = `intent-${status}-${orgId.length}-${environmentId}`
      const seen: unknown[] = []
      let answer: unknown = response
      const client = createNornClient({ scope: { orgId, environmentId }, fetch: (url, init) => Promise.resolve().then(() => {
        const params = new URL(url, "https://cell.test").searchParams
        seen.push([params.getAll("orgId"), params.getAll("environmentId"), JSON.parse(String(init?.body)).idempotencyKey])
        return Response.json(answer, { status })
      }) })
      const call = () => client.call("any.action", {}, { idempotencyKey: key })
      const result = yield* Effect.promise(call)
      assert(result.kind === (status === 409 ? "refused" : status === 202 ? "pending" : "receipt"))
      for (const field of fields) {
        answer = { ...response, [field]: undefined }
        const { cause: failed } = yield* Effect.flip(Effect.tryPromise({ try: call, catch: cause => new CallFailure({ cause }) }))
        assert(failed instanceof NornUnavailable && failed.outcome === "unknown", field)
      }
      assert.deepEqual(seen, Array.from({ length: fields.length + 1 }, () => [[orgId], [environmentId], key]))
    }
  }
})))
