import { test } from "bun:test"
import assert from "node:assert/strict"
import { Data, Result } from "effect"
import served from "./fixtures/action-call.json"
import { createNornClient, NornUnavailable } from "../src/legacy/index.ts"
import { Arbitrary, Effect, Schema, between, checkProperty, constantFrom, literals, matching, oneOf } from "../../../tools/norn-ts/test/property.ts"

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

test("dot-segment and empty path parameters are rejected before transport across actions and routes", () => Effect.runPromise(checkProperty(
  "empty and dot path segments fail with TypeError without invoking fetch while valid segments stay encoded",
  Arbitrary.all({
    bad: literals(["", ".", ".."]),
    good: oneOf(literals(["..safe", "a/b", "payout.approve", "id%2F1", "fork-1"]), matching(/^[a-zA-Z0-9._-]{3,16}$/)),
    key: matching(/^k_[a-z0-9]{1,12}$/),
  }),
  ({ bad, good, key }) => Effect.gen(function* () {
    const fetched: string[] = []
    let headerCalls = 0
    const client = createNornClient({
      scope: { orgId: "o", environmentId: "e" },
      headers: () => { headerCalls += 1; return { authorization: "Bearer token" } },
      fetch: (url) => Promise.resolve().then(() => {
        fetched.push(url)
        return Response.json(served.committed, { status: 200 })
      }),
    })
    const checks: ReadonlyArray<() => Promise<unknown>> = [
      () => client.scenarios.call(bad, "payout.approve", {}, { idempotencyKey: key }),
      () => client.scenarios.call("fork-1", bad, {}, { idempotencyKey: key }),
      () => client.objects.get(bad, "rec-1"),
      () => client.objects.get("Order", bad),
      () => client.call(bad, {}, { idempotencyKey: key }),
      () => client.callEncoded(bad, "{}", { idempotencyKey: key }),
    ]
    for (const run of checks) {
      const { cause } = yield* Effect.flip(Effect.tryPromise({ try: run, catch: cause => new CallFailure({ cause }) }))
      assert(cause instanceof TypeError)
    }
    const intentAttempt = Result.try(() => client.intent(bad, {}))
    assert(Result.isFailure(intentAttempt) && intentAttempt.failure instanceof TypeError)
    const pathAttempt = Result.try(() => client.path("/v1/objects/{type}/{id}", { path: { type: "Order", id: bad } }))
    assert(Result.isFailure(pathAttempt) && pathAttempt.failure instanceof TypeError)
    assert.equal(fetched.length, 0)
    assert.equal(headerCalls, 0)

    const okPath = client.path("/v1/objects/{type}/{id}", { path: { type: "Order", id: good } })
    assert(okPath.startsWith(`/v1/objects/Order/${encodeURIComponent(good)}?`))
    const result = yield* Effect.promise(() => client.call(good, {}, { idempotencyKey: key }))
    assert.equal(result.kind, "receipt")
    assert.equal(fetched.length, 1)
    assert(fetched[0]!.startsWith(`/v1/actions/${encodeURIComponent(good)}?`))
  }),
  { runs: 40 },
)))

test("callEncoded rejects non-JSON and envelope-injection inputs and preserves valid single JSON values", () => Effect.runPromise(checkProperty(
  "only a single complete RFC 8259 JSON value is accepted by callEncoded",
  Arbitrary.all({
    bad: literals([
      "",
      "   ",
      '{},"idempotencyKey":"forged"',
      '{},"trace":{"requestId":"forged"}',
      "{}{}",
      '1,"extra":true',
      "undefined",
      "NaN",
      "{a:1}",
      "[1,]",
      123 as unknown as string,
      null as unknown as string,
    ]),
    good: literals([
      '{"amount":12.500}',
      "null",
      "false",
      '""',
      "0",
      "[1,2,3]",
      "123.4500",
    ]),
    key: matching(/^k_[a-z0-9]{1,12}$/),
  }),
  ({ bad, good, key }) => Effect.gen(function* () {
    const bodies: string[] = []
    const client = createNornClient({
      scope: { orgId: "o", environmentId: "e" },
      fetch: (_url, init) => Promise.resolve().then(() => {
        bodies.push(String(init?.body))
        return Response.json(served.committed, { status: 200 })
      }),
    })
    const { cause } = yield* Effect.flip(Effect.tryPromise({
      try: () => client.callEncoded("payout.approve", bad, { idempotencyKey: key }),
      catch: cause => new CallFailure({ cause }),
    }))
    assert(cause instanceof TypeError)
    const nonJsonOptions: ReadonlyArray<{ readonly idempotencyKey: string; readonly trace?: { readonly traceId: string } }> = [
      { idempotencyKey: undefined as unknown as string },
      { idempotencyKey: { toJSON: () => undefined } as unknown as string },
      { idempotencyKey: key, trace: { toJSON: () => undefined } as unknown as { readonly traceId: string } },
    ]
    for (const opts of nonJsonOptions) {
      const { cause: metaCause } = yield* Effect.flip(Effect.tryPromise({
        try: () => client.callEncoded("payout.approve", good, opts),
        catch: err => new CallFailure({ cause: err }),
      }))
      assert(metaCause instanceof TypeError)
    }
    assert.equal(bodies.length, 0)

    const ok = yield* Effect.promise(() => client.callEncoded("payout.approve", good, { idempotencyKey: key, trace: { traceId: "trace-1" } }))
    assert.equal(ok.kind, "receipt")
    assert.equal(bodies.length, 1)
    assert.equal(bodies[0], `{"input":${good},"idempotencyKey":${JSON.stringify(key)},"trace":{"traceId":"trace-1"}}`)
    const decoded = JSON.parse(bodies[0]!) as Record<string, unknown>
    assert.equal(decoded["idempotencyKey"], key)
    assert.deepEqual(Object.keys(decoded).sort(), ["idempotencyKey", "input", "trace"])
  }),
  { runs: 40 },
)))

test("baseUrl validation enforces HTTPS or loopback HTTP without credentials, query or fragment and disables redirects", () => Effect.runPromise(checkProperty(
  "disallowed baseUrl forms fail with TypeError and every request passes redirect error",
  Arbitrary.all({
    invalid: literals([
      "http://example.test",
      "http://localhost.evil.test",
      "http://127.0.0.2:8080",
      "http://[::2]:8080",
      "ftp://example.test",
      "javascript:alert(1)",
      "not-a-url",
      "   ",
      "/relative/path",
      "https://user:pass@example.test",
      "https://user@example.test",
      "https://:pass@example.test",
      "https://example.test?a=1",
      "https://example.test/?",
      "https://example.test#frag",
      "https://example.test/#",
    ]),
    valid: constantFrom([
      [undefined, ""],
      ["", ""],
      ["https://cell.example.test", "https://cell.example.test"],
      ["https://cell.example.test/", "https://cell.example.test"],
      ["https://cell.example.test/api///", "https://cell.example.test/api"],
      ["http://localhost:8080/", "http://localhost:8080"],
      ["http://127.0.0.1:8080/prefix/", "http://127.0.0.1:8080/prefix"],
      ["http://[::1]:8080/", "http://[::1]:8080"],
    ] as const),
  }),
  ({ invalid, valid }) => Effect.gen(function* () {
    const rejected = Result.try(() => createNornClient({ baseUrl: invalid, scope: { orgId: "o", environmentId: "e" } }))
    assert(Result.isFailure(rejected) && rejected.failure instanceof TypeError)

    const [baseUrl, expectedBase] = valid
    const seen: Array<{ readonly url: string; readonly redirect: RequestRedirect | undefined }> = []
    const client = createNornClient({
      ...baseUrl === undefined ? {} : { baseUrl },
      scope: { orgId: "o", environmentId: "e" },
      fetch: (url, init) => Promise.resolve().then(() => {
        seen.push({ url, redirect: init?.redirect })
        return Response.json(served.committed, { status: 200 })
      }),
    })
    const result = yield* Effect.promise(() => client.call("any.action", {}, { idempotencyKey: "k1" }))
    assert.equal(result.kind, "receipt")
    assert.equal(seen.length, 1)
    assert.equal(seen[0]!.redirect, "error")
    assert(seen[0]!.url.startsWith(`${expectedBase}/v1/actions/any.action?`))
  }),
  { runs: 40 },
)))
