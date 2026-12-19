import { test } from "bun:test"
import assert from "node:assert/strict"
import { Data } from "effect"
import served from "./fixtures/action-call.json"
import { createNornClient, NornUnavailable } from "../src/legacy/index.ts"
import { Arbitrary, Effect, Schema, between, checkProperty, literals, matching, oneOf } from "../../../tools/norn-ts/test/property.ts"

class CallFailure extends Data.TaggedError("CallFailure")<{ readonly cause: unknown }> {}

const ANSWERS = [
  [409, served.conflict, ["format", "code", "retryable", "category", "message", "reason", "explanation"]],
  [200, served.committed, ["outcome", "receipt", "version"]],
  [202, served.pending, ["outcome", "decision"]],
] as const

test("scope and idempotency stay bound across retries and malformed responses cannot certify an outcome", () => Effect.runPromise(checkProperty(
  "every call carries exactly its scope and key and a response missing a field is an unknown outcome",
  Arbitrary.all({
    orgId: oneOf(literals(["a", "org&environmentId=other", "north/east"]), matching(/^[\x20-\x7e\u00a0-\u00ff\u4e00-\u4e20]{1,24}$/)),
    environmentId: matching(/^[\x20-\x7e\u00a0-\u00ff]{1,16}$/),
    answer: between(0, ANSWERS.length - 1),
    key: Arbitrary.schema(Schema.NonEmptyString),
  }),
  ({ orgId, environmentId, answer, key }) => Effect.gen(function* () {
    const [status, response, fields] = ANSWERS[answer]!
    const seen: unknown[] = []
    let current: unknown = response
    const client = createNornClient({ scope: { orgId, environmentId }, fetch: (url, init) => Promise.resolve().then(() => {
      const params = new URL(url, "https://cell.test").searchParams
      seen.push([params.getAll("orgId"), params.getAll("environmentId"), JSON.parse(String(init?.body)).idempotencyKey])
      return Response.json(current, { status })
    }) })
    const call = () => client.call("any.action", {}, { idempotencyKey: key })
    const result = yield* Effect.promise(call)
    assert(result.kind === (status === 409 ? "refused" : status === 202 ? "pending" : "receipt"))
    for (const field of fields) {
      current = { ...response, [field]: undefined }
      const { cause: failed } = yield* Effect.flip(Effect.tryPromise({ try: call, catch: cause => new CallFailure({ cause }) }))
      assert(failed instanceof NornUnavailable && failed.outcome === "unknown", field)
    }
    assert.deepEqual(seen, Array.from({ length: fields.length + 1 }, () => [[orgId], [environmentId], key]))
  }),
)))
