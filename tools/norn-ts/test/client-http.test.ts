import { test } from "bun:test"
import assert from "node:assert/strict"
import { type FetchLike, type Masked, actionCaller, createHttpTransport, createNornClient, isMasked, objectDecoder, objectIdOf, parseDecimal } from "../src/client/index.ts"
import type { Decimal, ObjectId } from "../src/v2/brand.ts"
import { Arbitrary, Effect, between, checkProperty, literals, matching, oneOf } from "./property.ts"

interface CountRow { readonly band: "exact" | "major"; readonly variance: Masked<Decimal> }
interface ReconcileCall { readonly ids: { readonly count: ObjectId<"treasury.CashCount"> }; readonly input: { readonly counted: Decimal } }
const blind = ["treasury.blind_count"]
const Count = objectDecoder<CountRow, "treasury.CashCount">("treasury.CashCount", { band: { kind: "enum", values: ["exact", "major"] }, variance: { kind: "decimal", scale: 2, lo: "-100.00", hi: "100.00" } }, { variance: blind })
type Refused = { readonly code: "treasury.variance_out_of_band"; readonly payload: { readonly band: "exact" | "major" } }
const reconcile = actionCaller<ReconcileCall, unknown, "treasury.reconcile_count", Refused>("treasury.reconcile_count", { count: "treasury.CashCount" }, {
  counted: { kind: "decimal", scale: 2, lo: "0", hi: "100.00" },
}, { "treasury.variance_out_of_band": { band: { kind: "enum", values: ["exact", "major"] } } })
const receipt = { outcome: "committed", objectType: "treasury.CashCount", objectId: "c1", version: 2, receipt: { receiptHash: "h1", commitSeq: 9, recordedAtMs: 5 } }
function host(answers: ReadonlyArray<readonly [number, unknown]>) {
  const sent: Array<{ readonly method: string; readonly url: URL; readonly body: unknown; readonly headers: Record<string, string> }> = []
  const fetch: FetchLike = (url, init) => Effect.runPromise(Effect.sync(() => {
    sent.push({ method: init.method, url: new URL(url), body: init.body === undefined ? null : JSON.parse(init.body), headers: init.headers })
    const [status, body] = answers[sent.length - 1] ?? [500, null]
    return { status, json: () => Effect.runPromise(Effect.sync(() => { return body })) }
  }))
  let keys = 0
  const transport = createHttpTransport({ baseUrl: "https://host.test/", orgId: "o", environmentId: "e", headers: { authorization: "Bearer t" }, fetch, newIdempotencyKey: () => `k${++keys}` })
  return { sent, client: createNornClient(transport, { newIdempotencyKey: () => `c${++keys}` }) }
}

const call = (counted: string): ReconcileCall => {
  const id = objectIdOf("treasury.CashCount").parse("c1")
  const amount = parseDecimal(counted)
  if (id === null || amount === null) assert.fail("bad fixture")
  return { ids: { count: id }, input: { counted: amount } }
}

const cents = (value: number) => `${Math.floor(value / 100)}.${String(value % 100).padStart(2, "0")}`

test("retries preserve intent bytes and reject changed amounts", () => Effect.runPromise(checkProperty(
  "an intent replays only its own amount and keys",
  Arbitrary.all({ amount: between(0, 10_000), shift: between(1, 10_000) }),
  ({ amount: raw, shift }) => Effect.gen(function* () {
    const amount = cents(raw), other = cents((raw + shift) % 10_001)
    const { sent, client } = host([[200, receipt], [200, { ...receipt, outcome: "replayed" }]])
    const state = yield* Effect.promise(() => client.check(reconcile, call(amount)))
    const prepared = client.prepare(reconcile, call(amount))
    if (!state.canRun || !prepared.ok) assert.fail("unchecked")
    const { intent } = prepared
    const outcomes = [
      yield* Effect.promise(() => client.submit(reconcile, intent.intentId, call(other))),
      yield* Effect.promise(() => client.submit(reconcile, intent.intentId, call(amount))),
      yield* Effect.promise(() => client.submit(reconcile, intent.intentId, call(amount))),
      yield* Effect.promise(() => state.submit(call(other), state.proof, { idempotencyKey: intent.idempotencyKey })),
      yield* Effect.promise(() => client.submit(reconcile, intent.body as never, call(amount))),
    ]
    assert.deepEqual(outcomes.map(outcome => (outcome.ok ? outcome.status : outcome.refusal.code)), ["norn.intent.mismatch", "committed", "replayed", "norn.intent.key_reused", "norn.intent.unknown"])
    assert.deepEqual(sent.map(request => request.body), [0, 1].map(() => ({ input: { ids: { count: "c1" }, input: { counted: amount } }, idempotencyKey: intent.idempotencyKey })))
  }),
  { runs: 40 },
)))

test("masked fields cannot become readable through a malformed projection", () => Effect.runPromise(checkProperty(
  "a masked projection stays masked and only an in-band decimal decodes",
  Arbitrary.all({
    mode: literals(["redacted", "null", "refuse", "pseudonym"]),
    projection: oneOf<string | null>(Arbitrary.map(between(-10_000, 10_000), value => (value < 0 ? "-" : "") + cents(Math.abs(value))),
      matching(/^\[?[A-Za-z*]{1,12}\]?$/), Arbitrary.Constant(null)),
  }),
  ({ mode, projection }) => Effect.gen(function* () {
    const record = {
      objectType: "treasury.CashCount", id: "c1", version: 1, values: { band: "exact", variance: projection },
      withheld: false, withheldProperties: [], masked: { variance: { mode, markings: blind, revealable: false } },
    }
    const { client } = host([[200, { objectType: record.objectType, records: [record], quarantineCount: 0, next: null }]])
    const listed = yield* Effect.promise(() => client.list(Count, {}))
    assert(listed.ok)
    const state = listed.page.items[0]?.state
    assert(state?.status === "ready" && isMasked(state.row.variance))
    if (projection === null || !/^-?[0-9]/.test(projection)) assert(!Count.decode(record.values).ok)
  }),
  { runs: 60 },
)))
