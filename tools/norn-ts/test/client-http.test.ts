import { test } from "bun:test"
import assert from "node:assert/strict"
import { wasmLocalCell, capacitySchedules, type CapacityGoal, type RowCount, viewQuery, type FetchLike, type Masked, NornRequestError, acceptReview, actionCaller, confirmedFacts, historyFor, createHttpTransport, createNornClient, decodeField, decodeRefusal, isMasked, objectDecoder, objectIdOf, parseDecimal, reviewEvidence } from "../src/client/index.ts"
import type { Decimal, ObjectId } from "../src/v2/brand.ts"
import { currencies } from "../src/client/currencies.ts"
import { submitAction } from "../src/client/effect.ts"
import { registryCurrencies } from "./registry-currencies.ts"
import { Arbitrary, Effect, between, checkProperty, literals, matching, constantFrom, oneOf } from "./property.ts"
interface CountRow { readonly band: "exact" | "major"; readonly variance: Masked<Decimal> }
interface ReconcileCall { readonly ids: { readonly count: ObjectId<"treasury.CashCount"> }; readonly input: { readonly counted: Decimal } }
const blind = ["treasury.blind_count"]
const Count = objectDecoder<CountRow, "treasury.CashCount">("treasury.CashCount", { band: { kind: "enum", values: ["exact", "major"] }, variance: { kind: "decimal", scale: 2, lo: "-100.00", hi: "100.00" } }, { variance: blind })
type Refused = { readonly code: "treasury.variance_out_of_band"; readonly payload: { readonly band: "exact" | "major" } }
const reconcile = actionCaller<ReconcileCall, unknown, "treasury.reconcile_count", Refused>("treasury.reconcile_count", { count: "treasury.CashCount" }, {
  counted: { kind: "decimal", scale: 2, lo: "0", hi: "100.00" },
}, { "treasury.variance_out_of_band": { band: { kind: "enum", values: ["exact", "major"] } } })
const receipt = { ok: true, output: { count: { band: "exact" } }, receiptHash: "h1" }
function host(answers: ReadonlyArray<readonly [number, unknown]>) {
  const sent: Array<{ readonly method: string; readonly url: URL; readonly body: unknown; readonly headers: Record<string, string> }> = []
  const fetch: FetchLike = (url, init) => Effect.runPromise(Effect.sync(() => {
    sent.push({ method: init.method, url: new URL(url), body: init.body === undefined ? null : JSON.parse(init.body), headers: init.headers })
    const [status, body] = answers[sent.length - 1] ?? [500, null]
    return { status, json: () => Effect.runPromise(Effect.sync(() => { return body })) }
  }))
  let keys = 0
  const transport = createHttpTransport({ baseUrl: "https://host.test/", orgId: "o", environmentId: "e", headers: { authorization: "Bearer t" }, fetch, newIdempotencyKey: () => `k${++keys}` })
  return { sent, transport, client: createNornClient(transport, { newIdempotencyKey: () => `c${++keys}` }) }
}
test("HTTP transport rejects remote cleartext before requesting credentials", () => {
  const options = { orgId: "o", environmentId: "e", headers: () => assert.fail("unexpected credentials") }
  for (const baseUrl of ["http://host.test", "http://localhost.example", "http://localhost@host.test", "ftp://localhost"]) {
    assert.throws(() => createHttpTransport({ ...options, baseUrl }), TypeError)
  }
  for (const baseUrl of ["http://localhost:3000", "http://127.0.0.1", "http://[::1]"]) {
    assert.doesNotThrow(() => createHttpTransport({ ...options, baseUrl }))
  }
})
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
    const { sent, client } = host([[200, { ok: true }], [200, receipt], [200, receipt]])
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
    assert.deepEqual(outcomes.map(outcome => (outcome.ok ? outcome.status : outcome.refusal.code)), ["norn.intent.mismatch", "accepted", "accepted", "norn.preflight.stale", "norn.intent.unknown"])
    const encoded = { actionId: reconcile.actionId, ids: { count: "c1" }, input: { counted: amount } }
    const route = `/v2/actions/${reconcile.actionId}`
    assert.deepEqual(sent.map(request => request.url.pathname), [`${route}/preflight`, route, route])
    assert.deepEqual(sent.map(request => request.body), [encoded, ...[0, 1].map(() => ({ ...encoded, idempotencyKey: intent.idempotencyKey }))])
  }),
  { runs: 40 },
)))
test("masked fields cannot become readable through a malformed projection", () => Effect.runPromise(checkProperty(
  "a masked projection stays masked and only an in-band decimal decodes",
  Arbitrary.all({
    mode: literals(["redacted", "null", "refuse", "pseudonym"]),
    projection: oneOf<string | null>(Arbitrary.map(between(-10_000, 10_000), value => (value < 0 ? "-" : "") + cents(Math.abs(value))),
      matching(/^\[?[a-z*]{1,12}\]?$/i), Arbitrary.Constant(null)),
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
    if (projection === null || !/^-?\d/.test(projection)) assert(!Count.decode(record.values).ok)
  }),
  { runs: 60 },
)))

test("review transmits only a pinned evidence reference and refuses mismatched replies", async () => {
  const { sent, transport } = host([[200, { ok: false, finding: { missing: "amount" } }], [200, { ok: true }]])
  const action = { actionId: "sample.allocate", reviewSubject: "sample.Scan" }
  const answer = await reviewEvidence(transport, action, "scan", 3, 5)
  assert.deepEqual(answer, { ok: false, finding: { missing: "amount" } })
  assert.equal(sent[0]?.url.pathname, "/v2/actions/sample.allocate/review")
  assert.equal(sent[0]?.url.searchParams.get("orgId"), "o")
  assert.deepEqual(sent[0]?.body, { definitionsVersion: 5, evidence: { objectType: "sample.Scan", key: "scan", version: 3 } })
  assert.equal((await reviewEvidence(transport, action, "scan", 3, 5)).ok, false)
  assert.equal((await reviewEvidence(transport, action, "scan", 0, 5)).ok, false)
  assert.equal(sent.length, 2)
})

test("review binds confirmation to the exact returned claim and a successful preflight", async () => {
  const action = { actionId: "sample.record", reviewSubject: "sample.Scan" }
  const claim = {
    claimId: "c", predicate: "present", subjectType: "sample.Scan", subjectId: "event", value: true,
    occurredOn: "2026-03-01T10:00:00Z", recordedAt: "2026-03-01T10:02:00Z",
    sourceRef: { system: "sample", record: "1" }, evidenceDigest: "digest", confidenceBps: 7800,
  }
  const proposal = {
    actionId: action.actionId, actionVersion: "1.0.0", subjectType: claim.subjectType, subjectId: claim.subjectId,
    scope: { orgId: "o", environmentId: "e" }, markings: [], input: { ids: {}, input: {} },
    facts: { event: { objectType: "sample.Attendance", key: "event", version: 5 } },
    history: { claims: [claim] }, confirmed: { present: "c" }, frontier: { needsReviewCount: 1 }, finding: null, acceptance: "accepted-pin",
  }
  const answer = { ok: true, definitionsVersion: 5, evidence: { objectType: "sample.Scan", key: "event", version: 3 }, proposal }
  const { transport, sent } = host([[200, answer], [200, { ok: true, receiptHash: "receipt" }], [200, { ...answer, proposal: { ...proposal, finding: "invalidInput" } }],
    [200, { ...answer, proposal: { ...proposal, confirmed: { present: "unseen" } } }]])
  const read = () => reviewEvidence(transport, action, "event", 3, 5)
  const result = await read()
  assert(result.ok && "proposal" in result)
  assert.equal(historyFor(result, "present")[0]?.confidenceBps, 7800)
  assert.deepEqual(confirmedFacts([result, result], "present"), { ok: true, facts: [claim] })
  const unconfirmed = { ...result, proposal: { ...result.proposal, confirmed: {} } }
  assert.deepEqual(confirmedFacts([unconfirmed], "present"), { ok: true, facts: [] })
  assert.deepEqual(confirmedFacts([result, unconfirmed], "present"), { ok: false, finding: { ambiguous: "present" } })
  assert.deepEqual(await acceptReview(transport, result), { ok: true, receiptHash: "receipt" })
  assert.equal(sent[1]?.url.pathname, "/v2/actions/sample.record/accept-review")
  assert.deepEqual(sent[1]?.body, { definitionsVersion: 5, evidence: answer.evidence, acceptance: "accepted-pin" })
  assert.equal((await read()).ok, false)
  assert.equal((await read()).ok, false)
})

test("generated bounds apply to inputs and projected values using exact arithmetic", async () => {
  const { client, sent } = host([])
  assert.equal((await client.check(reconcile, call("100.01"))).canRun, false)
  assert.deepEqual([...currencies], registryCurrencies)
  const currency = { kind: "currency" } as const
  const charge = actionCaller("billing.charge", {}, { currency })
  for (const code of registryCurrencies) assert(decodeField(currency, code).ok, code)
  for (const code of ["", "ZZZ", "XXX", "XTS", "usd", "USD ", "€", null]) {
    const rejected = await client.check(charge, { ids: {}, input: { currency: code } })
    assert(!rejected.canRun && rejected.refusal.code === "norn.input.invalid")
    assert(!decodeField(currency, code).ok)
  }
  assert.equal(sent.length, 0)
  const schema = { kind: "decimal", scale: 2, lo: "-0.01", hi: "9007199254740992.01" } as const
  assert(decodeField(schema, schema.hi).ok)
  assert(!decodeField(schema, "9007199254740992.02").ok)
  assert(!decodeField(schema, "-0.02").ok)
  assert(decodeField({ kind: "quantity", amount: schema }, schema.lo).ok)
  assert(!decodeField({ kind: "int", lo: "-9223372036854775808", hi: 3 }, 4).ok)
})

test("object reads decode exact numeric tokens only at declared decimal and quantity fields", async () => {
  const amount = { kind: "decimal", scale: 2, lo: "-10.00", hi: "9007199254740993.01" } as const
  const decoder = objectDecoder("sample.Entry", {
    amount, units: { kind: "option", inner: { kind: "quantity", amount } },
    items: { kind: "list", maxLen: 2, elem: { kind: "record", members: { cost: amount } } },
    index: { kind: "int", lo: 0, hi: 10 }, label: { kind: "text", maxBytes: 4 },
  })
  const values = '{"amount":9007199254740993.01,"units":-2.20,"items":[{"cost":0.07},{"cost":1}],"index":2,"label":"1"}'
  const row = { amount: "9007199254740993.01", units: "-2.20", items: [{ cost: "0.07" }, { cost: "1" }], index: 2, label: "1" }
  const envelope = (id: string, data: string) => `{"objectType":"sample.Entry","id":"${id}","version":1,"values":${data},"withheld":false}`
  const records = [values, values.replace("93.01", "93.02"), values.replace("0.07", "0.071"),
    values.replace('"1"', "1"), values.replace("-2.20", "null")].map((data, i) => envelope(String(i), data))
  const page = `{"records":[${records.join(",")}],"next":null,"quarantineCount":0}`
  const fetch: FetchLike = url => Effect.runPromise(Effect.sync(() => new Response(new URL(url).pathname.endsWith("/0") ? records[0] : page)))
  const transport = createHttpTransport({ baseUrl: "https://host.test", orgId: "o", environmentId: "e", fetch })
  const single = await transport.load(decoder.objectType, "0")
  assert(single && typeof single === "object" && "values" in single)
  assert.deepEqual(decoder.decode(single.values), { ok: true, value: row })
  const listed = await createNornClient(transport).list(decoder)
  assert(listed.ok)
  const states = listed.page.items.map(item => item.state)
  assert.deepEqual(states.map(s => s.status), ["ready", "error", "error", "error", "ready"])
  assert.deepEqual(states[0]?.row, row)
  assert.deepEqual(states[4]?.row, { ...row, units: null })
  assert(!decoder.decode(JSON.parse(values)).ok)
  assert(!decodeField(amount, 0.07).ok)
})

test("action results preserve exact numeric tokens across commit, retry, capacity and review", async () => {
  const values = '[9007199254740993.01,-9007199254740993.01,9007199254740992,1.0000000000000001,10.01,3,true,null,"001"]'
  const output = { ticket: { values: ["9007199254740993.01", "-9007199254740993.01", "9007199254740992", "1.0000000000000001", 10.01, 3, true, null, "001"] } }
  const raw = '{"ok":true,"receiptHash":"same","output":{"ticket":{"values":' + values + '}}}'
  const fetch: FetchLike = () => Effect.runPromise(Effect.sync(() => new Response(raw)))
  const transport = createHttpTransport({ baseUrl: "https://host.test", orgId: "o", environmentId: "e", fetch })
  const options = { idempotencyKey: "key" }
  const expected = { ok: true, status: "accepted", output, receiptHash: "same" }
  assert.deepEqual(await transport.submit("sample.issue", {}, options), expected)
  assert.deepEqual(await transport.submit("sample.issue", {}, options), expected)
  assert.deepEqual(await transport.applyCapacity?.("sample.issue", {}, options, { viewId: "slots", goal: {}, certificateId: "pin", index: 0 }), expected)
  assert.deepEqual(await transport.review?.("sample.issue", {}), { ok: true, output, receiptHash: "same" })
  const lost = await host([[200, JSON.parse(raw)]]).transport.submit("sample.issue", {}, options)
  assert(!lost.ok && lost.refusal.code === "norn.submit.unknown")
})

test("preflight requires affirmative scoped evidence and binds the checked input", async () => {
  const { sent, client } = host([
    [403, { ok: false, refusal: { code: "authz.denied", category: "permission" } }],
    [500, { ok: true }], [200, {}], [200, { ok: true }], [202, { outcome: "pending", decision: { id: "p", expiresAtMs: 20 } }],
  ])
  const denied = await client.check(reconcile, call("1.00"))
  assert(!denied.canRun)
  assert.equal(denied.refusal.code, "authz.denied")
  assert.equal((await client.check(reconcile, call("1.00"))).canRun, false)
  assert.equal((await client.check(reconcile, call("1.00"))).canRun, false)
  const state = await client.check(reconcile, call("1.00"))
  assert(state.canRun)
  const changed = await state.submit(call("2.00"), state.proof)
  assert(!changed.ok)
  assert.equal(changed.refusal.code, "norn.preflight.stale")
  assert.equal(sent.length, 4)
  assert.equal((await state.submit(call("1.00"), state.proof)).status, "pending")
  assert.equal(client.useNornAction(reconcile, call("1.00")).canRun, false)
  assert(sent.every(request => request.url.searchParams.get("orgId") === "o" && request.url.searchParams.get("environmentId") === "e"))
})

test("review mappings cannot be sent through ordinary client calls", async () => {
  const { client, sent } = host([])
  const reviewed = { ...reconcile, reviewSubject: "sample.Scan" }
  assert.equal((await client.check(reviewed, call("1.00"))).canRun, false)
  assert.equal(client.prepare(reviewed, call("1.00")).ok, false)
  assert.equal(sent.length, 0)
})

test("live reads invalidate outstanding checks and never retain a refused snapshot", async () => {
  const { transport, sent } = host([[200, { ok: true }]])
  let receive: (body: unknown) => void = () => assert.fail()
  let denied: () => void = () => assert.fail()
  let stopped = 0
  const client = createNornClient({ ...transport, watch: (_type, _id, next, refuse) => {
    receive = next
    denied = refuse
    return () => { stopped++ }
  } })
  const id = call("1.00").ids.count
  const stop = client.watchObject(Count, id)
  const row = { objectType: Count.objectType, id, version: 1, withheld: false, values: { band: "exact", variance: "2.00" },
    masked: { variance: { mode: "redacted", markings: blind, revealable: false } }, withheldProperties: [] }
  receive(row)
  const read = () => client.useNornObject(Count, id)
  const first = read()
  assert(first.status === "ready" && isMasked(first.row.variance))
  const state = await client.check(reconcile, call("1.00"))
  assert(state.canRun)
  receive({ ...row, version: 2 })
  assert.equal((await state.submit(call("1.00"), state.proof)).ok, false)
  assert.equal(sent.length, 1)
  receive({ ...row, id: "other" })
  assert.equal(read().status, "withheld")
  receive(row)
  denied()
  assert.equal(read().status, "withheld")
  stop()
  receive(row)
  assert.equal(read().status, "withheld")
  assert.equal(stopped, 1)
  const loaded = Promise.withResolvers<void>()
  const fallback = createNornClient({ ...transport, watch: () => () => {}, load: async () => { loaded.resolve(); return row } })
  fallback.watchObject(Count, id)()
  fallback.useNornObject(Count, id)
  await loaded.promise
})

test("invalidating a pending host check prevents a late grant", async () => {
  const { transport } = host([])
  const gate = Promise.withResolvers<{ ok: true }>()
  const started = Promise.withResolvers<void>()
  const client = createNornClient({ ...transport, preflight: () => {
    started.resolve()
    return gate.promise
  } })
  const pending = client.check(reconcile, call("1.00"))
  await started.promise
  client.invalidate({ objectType: Count.objectType })
  gate.resolve({ ok: true })
  assert.equal((await pending).canRun, false)
  assert.equal(client.useNornAction(reconcile).canRun, false)
})

test("keyed views bind the exact selection and a single snapshot without a list fallback", async () => {
  type Row = { region: string; reference: string; amount: number }
  const view = viewQuery<Row>("demo.orders", {
    region: { kind: "text", maxBytes: 16 },
    reference: { kind: "text", maxBytes: 32 },
    amount: { kind: "int", lo: 0, hi: 100 },
  }, 50, 500)()
  const key = { region: "west", reference: "ref/501" }
  const row = { ...key, amount: 25 }
  const good = { viewId: view.viewId, limit: 1, rows: [row], snapshotVersion: 41 }
  const bad = [
    { rows: [{ ...row, region: "north" }] }, { rows: [row, row] }, { limit: 2 },
    { rows: [{ ...row, amount: 250 }] }, { viewId: "demo.other" }, { snapshotVersion: -1 },
    { snapshotVersion: undefined }, { snapshotVersion: Number.MAX_SAFE_INTEGER + 1 },
  ]
  const { sent, client, transport } = host([[200, good], [200, { ...good, rows: [] }],
    ...bad.map(change => [200, { ...good, ...change }] as const),
    [403, { code: "view.withheld", message: "denied", category: "permission", retryable: false }],
  ])
  assert.deepEqual(await client.lookupView(view, key), { ok: true, row, snapshotVersion: 41 })
  assert.equal(sent[0]?.method, "POST")
  assert.equal(sent[0]?.url.pathname, "/v1/views/demo.orders/lookup")
  assert.equal(sent[0]?.url.search, "?orgId=o&environmentId=e")
  assert.deepEqual(sent[0]?.body, { key })
  assert.deepEqual(await client.lookupView(view, key), { ok: true, row: null, snapshotVersion: 41 })
  for (const _change of bad) assert.equal((await client.lookupView(view, key)).ok, false)
  assert.equal((await client.lookupView(view, key)).ok, false)
  const emptied = { ...key }
  for (const name of Object.keys(emptied)) Reflect.deleteProperty(emptied, name)
  assert.equal((await client.lookupView(view, emptied)).ok, false)
  const custom = {
    ...transport,
    response: good,
    async lookupView(id: string, selected: Readonly<Record<string, string>>) {
      assert.equal(id, view.viewId)
      assert.equal(Reflect.set(selected, "region", "north"), false)
      return this.response
    },
  }
  assert.deepEqual(await createNornClient(custom).lookupView(view, key), { ok: true, row, snapshotVersion: 41 })
  const { lookupView: _unused, ...legacy } = transport
  assert.equal((await createNornClient(legacy).lookupView(view, key)).ok, false)
  assert.equal(sent.length, bad.length + 3)
})

test("capacity plans re-read governed evidence and preflight only the selected immediate decision", async () => {
  type Row = { period: number; visitors: RowCount<"demo.Admission"> }
  const view = viewQuery<Row>("demo.attendance", {
    visitors: { kind: "int", rowType: "demo.Admission", lo: 0, hi: 100 },
    period: { kind: "int", lo: 0, hi: 9999 },
  }, 20, 20)()
  const goal: CapacityGoal<Row> = {
    target: { actionId: "demo.staff", ids: {}, input: "units" },
    count: "visitors", population: "demo.Admission", period: "period", through: 5, historyBlocks: 5, horizon: 1,
    maxMae: 1, minCoverageBps: 9000, capacityPerUnit: 10, unitCost: 1, changeCost: 0, maxCost: 3,
    current: [0], committed: [null], alternatives: [[0], [1]],
  }
  const certificate = {
    format: "norn.capacity/1", scope: "o/e", seriesId: "e".repeat(64), actor: "tester", certificateId: "b".repeat(64), model: "seasonal-block-v1", viewId: view.viewId, population: goal.population,
    snapshotVersion: "11", fieldMarkings: {}, revealPurposes: {}, blocker: null,
    forecast: { through: 5, evidenceDigest: "a".repeat(64), paths: [[1], [1], [1], [1], [1]], p10: [1], p50: [1], p90: [1],
      byStep: [{ predictions: 2, absoluteError: 0, seasonalNaiveError: 0, insideP10P90: 2 }],
      validation: { predictions: 2, absoluteError: 0, seasonalNaiveError: 0, insideP10P90: 2 },
      frontier: [{ index: 1, changes: 1, cost: 1, uncovered: 0, worstShortfall: 0, coveredPaths: 5 }], feasible: 1, blocker: null },
  }
  const { sent, client } = host([[200, certificate], [200, certificate], [200, certificate], [200, { ok: true }],
    [200, { ...certificate, certificateId: "c".repeat(64), snapshotVersion: "12" }]])
  const action = actionCaller<{ ids: Record<string, never>; input: { units: number } }, unknown>("demo.staff", {}, { units: { kind: "int", lo: 0, hi: 3 } })
  assert.deepEqual(capacitySchedules(action, "units", [0, 2], [null, 3], 1), [[0, 3], [1, 3]])
  assert.throws(() => capacitySchedules(action, "units", [1, 1, 1, 1, 1, 1], Array(6).fill(null), 1))
  const plan = await client.planCapacity(view, goal)
  assert(plan.ok)
  const check = (units: number) => client.checkCapacity(view, goal, plan.certificate, 1, action, { ids: {}, input: { units } }, "units")
  assert.equal((await check(2)).canRun, false)
  const ready = await check(1)
  assert(ready.canRun)
  assert.equal((await check(1)).canRun, false)
  assert.equal((await ready.submit({ ids: {}, input: { units: 1 } }, ready.proof)).ok, false)
  assert.equal(sent.filter(s => s.url.pathname.endsWith("/preflight")).length, 1)
  assert.equal(sent[0]?.url.pathname, "/v1/views/demo.attendance/decision")
  assert.deepEqual(sent[0]?.body, goal)
  assert.equal(sent.length, 5)
  const bound = host([[200, { ...certificate, snapshotVersion: "12" }], [200, { ok: true }], [200, receipt]])
  const call = { ids: {}, input: { units: 1 } }
  const state = await bound.client.checkCapacity(view, goal, plan.certificate, 1, action, call, "units")
  assert(state.canRun)
  assert((await state.submit(call, state.proof)).ok)
  assert.equal(bound.sent[2]?.url.pathname, "/v2/actions/demo.staff/apply-capacity")
  assert.deepEqual(bound.sent[2]?.body, {
    goal, certificateId: certificate.certificateId, index: 1, viewId: view.viewId,
    call: { ...call, actionId: action.actionId, idempotencyKey: "c1" },
  })
  const ordinary = host([[200, { ok: true }], [200, certificate], [200, { ok: true }], [200, receipt]])
  assert((await ordinary.client.check(action, call)).canRun)
  const intent = ordinary.client.prepare(action, call)
  assert(intent.ok)
  assert((await ordinary.client.checkCapacity(view, goal, plan.certificate, 1, action, call, "units")).canRun)
  assert((await ordinary.client.submit(action, intent.intent.intentId, call)).ok)
  assert.equal(ordinary.sent[3]?.url.pathname, "/v2/actions/demo.staff")
  const planning = Promise.withResolvers<unknown>()
  const started = Promise.withResolvers<void>()
  const interruptedPlan = createNornClient({ ...ordinary.transport, decision: () => { started.resolve(); return planning.promise } })
  const checking = interruptedPlan.checkCapacity(view, goal, plan.certificate, 1, action, call, "units")
  await started.promise
  interruptedPlan.invalidate({ actionId: action.actionId })
  planning.resolve(certificate)
  assert.equal((await checking).canRun, false)
  assert.equal(ordinary.sent.length, 4)
  const lost = host([[200, certificate], [200, { ok: true }], [200, null], [200, receipt]])
  const pending = await lost.client.checkCapacity(view, goal, plan.certificate, 1, action, call, "units")
  assert(pending.canRun && pending.recoverReceipt)
  const unknown = await pending.submit(call, pending.proof)
  assert(!unknown.ok && unknown.refusal.code === "norn.submit.unknown")
  lost.client.invalidate()
  assert((await pending.recoverReceipt()).ok)
  assert.deepEqual(lost.sent[3]?.body, { ...bound.sent[2]?.body as object, recoverOnly: true })
  let changed = () => {}
  let disconnect = () => {}
  let stopped = 0
  const responses: string[] = []
  const feed = host([[200, certificate]])
  const live = createNornClient({ ...feed.transport, watchView: (id, next, stale) => {
    assert.equal(id, view.viewId)
    changed = next
    disconnect = stale
    return () => { stopped++ }
  } })
  const received = Promise.withResolvers<void>()
  const dispose = live.watchCapacity(view, goal, answer => {
    responses.push(answer.ok ? answer.certificate.snapshotVersion : answer.refusal.code)
    if (answer.ok) received.resolve()
  })
  changed()
  await received.promise
  disconnect()
  dispose()
  changed()
  assert.equal(stopped, 1)
  assert.deepEqual(responses, ["decision.refreshing", "11", "decision.stale"])
  const interrupted = live.watchCapacity(view, goal, answer => {
    if (!answer.ok && answer.refusal.code === "decision.refreshing") disconnect()
  })
  changed()
  await new Promise<void>(resolve => { setTimeout(resolve, 0) })
  interrupted()
  assert.equal(feed.sent.length, 1)
})

test("native refusal envelopes preserve >2^53 decimals and user-facing copy across HTTP and local preflight", async () => {
  const amount = { kind: "decimal", scale: 2, lo: "-10000000000000000.00", hi: "9007199254740993.01" } as const
  const limitAmount = { kind: "decimal", scale: 2, lo: "-100.00", hi: "100.00" } as const
  type ExactRefused =
    | {
        readonly code: "treasury.variance_out_of_band"
        readonly payload: {
          readonly band: "exact" | "major"
          readonly variance: Decimal
          readonly limit: Decimal | null
          readonly items: ReadonlyArray<{ readonly cost: Decimal }>
          readonly count: number
          readonly label: string
        }
      }
    | { readonly code: "treasury.shift_closed" }
    | { readonly code: "treasury.optional_note"; readonly payload: { readonly note: string | null } }
  const reconcileExact = actionCaller<ReconcileCall, unknown, "treasury.reconcile_count", ExactRefused>(
    "treasury.reconcile_count",
    { count: "treasury.CashCount" },
    { counted: { kind: "decimal", scale: 2, lo: "0", hi: "100.00" } },
    {
      "treasury.variance_out_of_band": {
        band: { kind: "enum", values: ["exact", "major"] },
        variance: amount,
        limit: { kind: "option", inner: { kind: "quantity", amount: limitAmount } },
        items: { kind: "list", maxLen: 2, elem: { kind: "record", members: { cost: amount } } },
        count: { kind: "int", lo: 0, hi: "9223372036854775807" },
        label: { kind: "text", maxBytes: 16 },
      },
      "treasury.shift_closed": {},
      "treasury.optional_note": { note: { kind: "option", inner: { kind: "text", maxBytes: 40 } } },
    },
  )
  const copy = "Variance exceeds the allowed threshold for this shift."
  const refusalJson = (valuesJson: string) =>
    `{"format":"norn/refusal@2","retryable":true,"reason":{"law":"treasury.reconcile_count.refuse.variance_out_of_band","subject":"treasury.CashShift/shift-1","values":${valuesJson}},"code":"treasury.variance_out_of_band","category":"precondition","message":${JSON.stringify(copy)},"explanation":${JSON.stringify(copy)}}`
  const envelopeJson = (valuesJson: string) => `{"ok":false,"refusal":${refusalJson(valuesJson)}}`
  const validValues = '{"band":"major","variance":9007199254740993.01,"limit":-2.20,"items":[{"cost":0.07},{"cost":9007199254740993.01}],"count":2,"label":"ok"}'
  const decimal = (raw: string): Decimal => {
    const parsed = parseDecimal(raw)
    if (parsed === null) assert.fail("bad decimal")
    return parsed
  }
  const expectedPayload = {
    band: "major" as const,
    variance: decimal("9007199254740993.01"),
    limit: decimal("-2.20"),
    items: [{ cost: decimal("0.07") }, { cost: decimal("9007199254740993.01") }],
    count: 2,
    label: "ok",
  }
  function localRefusal(values: string) {
    const local = wasmLocalCell({
      loadSnapshot: () => ({ apply: () => undefined }),
      preflight: () => `{"canRun":false,"refusal":${refusalJson(values)},"maskedFields":[],"revealPrompt":null,"optimisticPreview":null}`,
      explain: () => "{}",
    }, {}, {})
    const result = local.preflight({ actionId: "treasury.reconcile_count", ids: { count: "one" }, input: {}, idempotencyKey: "local" }, null, 1)
    assert(!result.canRun && result.refusal)
    return result.refusal
  }
  const offline = localRefusal(validValues)
  assert.deepEqual(reconcileExact.refused(offline), { code: "treasury.variance_out_of_band", payload: expectedPayload })
  assert.deepEqual(reconcileExact.projectRefusal(offline), {
    code: "treasury.variance_out_of_band",
    category: "precondition",
    message: copy,
    retryable: true,
    payload: expectedPayload,
  })
  const invalid = localRefusal(validValues.replace('"count":2', '"count":9007199254740991.01'))
  assert.equal(reconcileExact.projectRefusal(invalid), null)
  const responses = [
    new Response(envelopeJson(validValues), { status: 422, headers: { "content-type": "application/json" } }),
    new Response('{"ok":true}', { status: 200, headers: { "content-type": "application/json" } }),
    new Response(envelopeJson(validValues), { status: 422, headers: { "content-type": "application/json" } }),
    new Response(envelopeJson(validValues), { status: 422, headers: { "content-type": "application/json" } }),
    new Response(refusalJson(validValues), { status: 422, headers: { "content-type": "application/json" } }),
    new Response(envelopeJson(validValues), { status: 422, headers: { "content-type": "application/json" } }),
    new Response(refusalJson(validValues), { status: 422, headers: { "content-type": "application/json" } }),
  ]
  let idx = 0
  const transport = createHttpTransport({
    baseUrl: "https://host.test",
    orgId: "o",
    environmentId: "e",
    fetch: () => Effect.runPromise(Effect.sync(() => responses[idx++] ?? new Response("null", { status: 500 }))),
  })
  const client = createNornClient(transport, { newIdempotencyKey: () => "exact-key" })
  const checkDenied = await client.check(reconcileExact, call("1.00"))
  assert(!checkDenied.canRun)
  assert.equal(checkDenied.refusal.message, copy)
  assert.equal(checkDenied.refusal.category, "precondition")
  assert.equal(checkDenied.refusal.retryable, true)
  assert.deepEqual(reconcileExact.refused(checkDenied.refusal), { code: "treasury.variance_out_of_band", payload: expectedPayload })
  assert.deepEqual(reconcileExact.projectRefusal(checkDenied.refusal), {
    code: "treasury.variance_out_of_band",
    category: "precondition",
    message: copy,
    retryable: true,
    payload: expectedPayload,
  })
  const granted = await client.check(reconcileExact, call("1.00"))
  assert(granted.canRun)
  const submitDenied = await granted.submit(call("1.00"), granted.proof)
  assert(!submitDenied.ok && submitDenied.status === "refused")
  assert.deepEqual(reconcileExact.refused(submitDenied.refusal), { code: "treasury.variance_out_of_band", payload: expectedPayload })
  assert.deepEqual(reconcileExact.projectRefusal(submitDenied.refusal), {
    code: "treasury.variance_out_of_band",
    category: "precondition",
    message: copy,
    retryable: true,
    payload: expectedPayload,
  })
  assert.equal(client.useNornAction(reconcileExact, call("1.00")).canRun, false)
  const replayDenied = await granted.submit(call("1.00"), granted.proof)
  assert(!replayDenied.ok && replayDenied.refusal.code === "norn.preflight.stale")
  const capacityDenied = await transport.applyCapacity?.(
    reconcileExact.actionId,
    { actionId: reconcileExact.actionId, ids: { count: "c1" }, input: { counted: "1.00" } },
    { idempotencyKey: "cap-1" },
    { viewId: "slots", goal: {}, certificateId: "pin", index: 0 },
  )
  assert(capacityDenied && !capacityDenied.ok)
  assert.deepEqual(reconcileExact.refused(capacityDenied.refusal), { code: "treasury.variance_out_of_band", payload: expectedPayload })
  let loadError: unknown = null
  try {
    await transport.load("treasury.CashCount", "c1")
  } catch (error) {
    loadError = error
  }
  assert(loadError instanceof NornRequestError)
  assert.deepEqual(reconcileExact.refused(loadError.refusal), { code: "treasury.variance_out_of_band", payload: expectedPayload })
  const reviewed = await reviewEvidence(transport, { actionId: reconcileExact.actionId, reviewSubject: "treasury.Scan" }, "scan-1", 1, 1)
  assert(!reviewed.ok && "refusal" in reviewed)
  assert.deepEqual(reconcileExact.refused(reviewed.refusal), { code: "treasury.variance_out_of_band", payload: expectedPayload })
  type Row = { period: number; visitors: RowCount<"demo.Admission"> }
  const view = viewQuery<Row>("demo.attendance", {
    visitors: { kind: "int", rowType: "demo.Admission", lo: 0, hi: 100 },
    period: { kind: "int", lo: 0, hi: 9999 },
  }, 20, 20)()
  const goal: CapacityGoal<Row> = {
    count: "visitors", population: "demo.Admission", period: "period", through: 5, historyBlocks: 5, horizon: 1,
    maxMae: 1, minCoverageBps: 9000, capacityPerUnit: 10, unitCost: 1, changeCost: 0, maxCost: 3,
    current: [0], committed: [null], alternatives: [[0]],
  }
  const planned = await client.planCapacity(view, goal)
  assert(!planned.ok)
  assert.deepEqual(reconcileExact.refused(planned.refusal), { code: "treasury.variance_out_of_band", payload: expectedPayload })

  const badPrecision = [
    validValues.replace("9007199254740993.01", "9007199254740993.02"),
    validValues.replace('"count":2', '"count":9007199254740993'),
    validValues.replace('"count":2', '"count":9007199254740991.01'),
    validValues.replace('"label":"ok"', '"label":9007199254740993.01'),
  ]
  for (const payloadValues of badPrecision) {
    const rawTransport = createHttpTransport({
      baseUrl: "https://host.test",
      orgId: "o",
      environmentId: "e",
      fetch: () => Effect.runPromise(Effect.sync(() => new Response(envelopeJson(payloadValues), { status: 422 }))),
    })
    const res = await rawTransport.preflight(reconcileExact.actionId, {})
    assert(!res.ok)
    assert.equal(res.refusal.code, "treasury.variance_out_of_band")
    assert.equal(res.refusal.message, copy)
    assert.equal(reconcileExact.refused(res.refusal), null)
    assert.equal(reconcileExact.projectRefusal(res.refusal), null)
  }

  const lossy = await host([[422, JSON.parse(envelopeJson(validValues))]]).transport.preflight(reconcileExact.actionId, {})
  assert(!lossy.ok)
  assert.equal(lossy.refusal.code, "treasury.variance_out_of_band")
  assert.equal(reconcileExact.refused(lossy.refusal), null)
  assert.equal(reconcileExact.projectRefusal(lossy.refusal), null)
})

test("refusal projection distinguishes withheld reason from missing fields, unknown codes, and untrusted bodies", async () => {
  type RefusalUnion =
    | { readonly code: "treasury.variance_out_of_band"; readonly payload: { readonly band: "exact" | "major" } }
    | { readonly code: "treasury.optional_note"; readonly payload: { readonly note: string | null } }
    | { readonly code: "treasury.shift_closed" }
  const action = actionCaller<ReconcileCall, unknown, "treasury.reconcile_count", RefusalUnion>(
    "treasury.reconcile_count",
    { count: "treasury.CashCount" },
    { counted: { kind: "decimal", scale: 2, lo: "0", hi: "100.00" } },
    {
      "treasury.variance_out_of_band": { band: { kind: "enum", values: ["exact", "major"] } },
      "treasury.optional_note": { note: { kind: "option", inner: { kind: "text", maxBytes: 40 } } },
      "treasury.shift_closed": {},
    },
  )
  const copy = "Variance exceeds the allowed threshold for this shift."
  const unproven = "diagnostic detail is unavailable under the caller's disclosure authority"
  const sendRaw = async (status: number, bodyText: string) => {
    const transport = createHttpTransport({
      baseUrl: "https://host.test",
      orgId: "o",
      environmentId: "e",
      fetch: () => Effect.runPromise(Effect.sync(() => new Response(bodyText, { status }))),
    })
    return transport.preflight(action.actionId, {})
  }

  const withheld = await sendRaw(
    422,
    JSON.stringify({
      ok: false,
      refusal: {
        format: "norn/refusal@2",
        retryable: false,
        reason: null,
        code: "treasury.variance_out_of_band",
        category: "precondition",
        message: copy,
        explanation: unproven,
      },
    }),
  )
  assert(!withheld.ok)
  assert.equal(withheld.refusal.code, "treasury.variance_out_of_band")
  assert.equal(withheld.refusal.message, copy)
  assert.equal(withheld.refusal.explanation, unproven)
  assert.equal(withheld.refusal.category, "precondition")
  assert.equal(withheld.refusal.retryable, false)
  assert.equal(withheld.refusal.reason, null)
  assert.equal(action.refused(withheld.refusal), null)
  assert.deepEqual(action.projectRefusal(withheld.refusal), {
    code: "treasury.variance_out_of_band",
    category: "precondition",
    message: copy,
    retryable: false,
    payload: null,
  })

  const hidden = await sendRaw(
    404,
    JSON.stringify({
      ok: false,
      refusal: {
        format: "norn/refusal@2",
        retryable: false,
        reason: null,
        code: "treasury.variance_out_of_band",
        category: "visibility",
        message: "not found",
        explanation: unproven,
      },
    }),
  )
  assert(!hidden.ok)
  assert.equal(action.refused(hidden.refusal), null)
  assert.deepEqual(action.projectRefusal(hidden.refusal), {
    code: "treasury.variance_out_of_band",
    category: "visibility",
    message: "not found",
    retryable: false,
    payload: null,
  })

  const optionalWithheld = await sendRaw(
    422,
    JSON.stringify({
      ok: false,
      refusal: {
        format: "norn/refusal@2",
        retryable: true,
        reason: null,
        code: "treasury.optional_note",
        category: "conflict",
        message: "Review required.",
        explanation: unproven,
      },
    }),
  )
  assert(!optionalWithheld.ok)
  assert.equal(action.refused(optionalWithheld.refusal), null)
  assert.deepEqual(action.projectRefusal(optionalWithheld.refusal), {
    code: "treasury.optional_note",
    category: "conflict",
    message: "Review required.",
    retryable: true,
    payload: null,
  })

  const optionalDisclosed = await sendRaw(
    422,
    JSON.stringify({
      ok: false,
      refusal: {
        format: "norn/refusal@2",
        retryable: false,
        reason: { law: "treasury.law", subject: "s1", values: {} },
        code: "treasury.optional_note",
        category: "precondition",
        message: "Review required.",
        explanation: "Review required.",
      },
    }),
  )
  assert(!optionalDisclosed.ok)
  assert.deepEqual(action.refused(optionalDisclosed.refusal), { code: "treasury.optional_note", payload: { note: null } })
  assert.deepEqual(action.projectRefusal(optionalDisclosed.refusal), {
    code: "treasury.optional_note",
    category: "precondition",
    message: "Review required.",
    retryable: false,
    payload: { note: null },
  })

  const closedWithheld = await sendRaw(
    422,
    JSON.stringify({
      ok: false,
      refusal: {
        format: "norn/refusal@2",
        retryable: false,
        reason: null,
        code: "treasury.shift_closed",
        category: "precondition",
        message: "This shift is already closed.",
        explanation: unproven,
      },
    }),
  )
  assert(!closedWithheld.ok)
  assert.deepEqual(action.refused(closedWithheld.refusal), { code: "treasury.shift_closed" })
  assert.deepEqual(action.projectRefusal(closedWithheld.refusal), {
    code: "treasury.shift_closed",
    category: "precondition",
    message: "This shift is already closed.",
    retryable: false,
    payload: null,
  })

  const missingField = await sendRaw(
    422,
    JSON.stringify({
      ok: false,
      refusal: {
        format: "norn/refusal@2",
        retryable: false,
        reason: { law: "treasury.law", subject: "s1", values: {} },
        code: "treasury.variance_out_of_band",
        category: "precondition",
        message: copy,
        explanation: copy,
      },
    }),
  )
  assert(!missingField.ok)
  assert.equal(missingField.refusal.message, copy)
  assert.equal(action.refused(missingField.refusal), null)
  assert.equal(action.projectRefusal(missingField.refusal), null)

  const malformedValue = await sendRaw(
    422,
    JSON.stringify({
      ok: false,
      refusal: {
        format: "norn/refusal@2",
        retryable: false,
        reason: { law: "treasury.law", subject: "s1", values: { band: "unexpected" } },
        code: "treasury.variance_out_of_band",
        category: "precondition",
        message: copy,
        explanation: copy,
      },
    }),
  )
  assert(!malformedValue.ok)
  assert.equal(action.refused(malformedValue.refusal), null)
  assert.equal(action.projectRefusal(malformedValue.refusal), null)

  const unknownCode = await sendRaw(
    403,
    JSON.stringify({
      ok: false,
      refusal: {
        format: "norn/refusal@2",
        retryable: false,
        reason: null,
        code: "authz.denied",
        category: "permission",
        message: "the action is not permitted",
        explanation: unproven,
      },
    }),
  )
  assert(!unknownCode.ok)
  assert.equal(unknownCode.refusal.code, "authz.denied")
  assert.equal(unknownCode.refusal.message, "the action is not permitted")
  assert.equal(unknownCode.refusal.category, "permission")
  assert.equal(unknownCode.refusal.retryable, false)
  assert.equal(action.refused(unknownCode.refusal), null)
  assert.equal(action.projectRefusal(unknownCode.refusal), null)

  const untrustedBodies = [
    "<html>502 Bad Gateway</html>",
    "",
    "null",
    "[]",
    JSON.stringify({ ok: true }),
    JSON.stringify({ ok: false, refusal: null, code: "treasury.variance_out_of_band" }),
    JSON.stringify({ ok: false, refusal: "bad", code: "treasury.variance_out_of_band" }),
    JSON.stringify({ ok: false, refusal: { format: "other/1", code: "treasury.variance_out_of_band", category: "precondition", message: copy, reason: null, retryable: false } }),
    JSON.stringify({ ok: false, refusal: { code: "   ", category: "precondition", message: copy } }),
    JSON.stringify({ ok: false, refusal: { code: "treasury.variance_out_of_band", category: "made_up", message: copy } }),
    JSON.stringify({ ok: false, refusal: { code: "treasury.variance_out_of_band", category: "precondition", retryable: "yes", message: copy } }),
    JSON.stringify({ ok: false, refusal: { code: "treasury.variance_out_of_band", category: "precondition", message: 123 } }),
    JSON.stringify({ ok: false, refusal: { code: "treasury.variance_out_of_band", category: "precondition", message: copy, reason: "corrupt" } }),
    JSON.stringify({ ok: false, refusal: { code: "treasury.variance_out_of_band", category: "precondition", message: copy, reason: {} } }),
    JSON.stringify({ ok: false, refusal: { code: "treasury.variance_out_of_band", category: "precondition", message: copy, reason: { law: "l", subject: "s", values: "bad" } } }),
    JSON.stringify({ ok: false, refusal: { code: "treasury.variance_out_of_band", category: "precondition", message: copy, payload: "bad" } }),
    JSON.stringify({ ok: false, refusal: { code: "treasury.variance_out_of_band", category: "precondition", message: copy, reason: null, payload: { band: "small" } } }),
    JSON.stringify({ ok: false, refusal: { format: "norn/refusal@2", code: "treasury.variance_out_of_band", category: "precondition", message: copy, payload: { band: "small" } } }),
    JSON.stringify({ ok: false, refusal: { code: "treasury.variance_out_of_band", category: "precondition", message: copy, diagnostics: "bad" } }),
  ]
  for (const body of untrustedBodies) {
    const verdict = await sendRaw(422, body)
    assert(!verdict.ok)
    assert.equal(verdict.refusal.code, "transport.malformed_refusal")
    assert.equal(verdict.refusal.category, "internal")
    assert.equal(verdict.refusal.retryable, false)
    assert.equal(verdict.refusal.reason, null)
    assert.equal(action.refused(verdict.refusal), null)
    assert.equal(action.projectRefusal(verdict.refusal), null)
  }

  const non2xxGrant = await createHttpTransport({
    baseUrl: "https://host.test",
    orgId: "o",
    environmentId: "e",
    fetch: () => Effect.runPromise(Effect.sync(() => new Response('{"ok":true,"receiptHash":"h1","output":{}}', { status: 422 }))),
  }).submit(action.actionId, { ids: { count: "c1" }, input: { counted: "1.00" } }, { idempotencyKey: "k1" })
  assert(!non2xxGrant.ok && non2xxGrant.status === "refused" && non2xxGrant.refusal.code === "transport.malformed_refusal")

  const okWithRefusal = await sendRaw(
    200,
    JSON.stringify({ ok: true, refusal: { format: "norn/refusal@2", retryable: false, reason: null, code: "treasury.shift_closed", category: "precondition", message: "Closed.", explanation: "Closed." } }),
  )
  assert(!okWithRefusal.ok)
  assert.deepEqual(action.projectRefusal(okWithRefusal.refusal), {
    code: "treasury.shift_closed",
    category: "precondition",
    message: "Closed.",
    retryable: false,
    payload: null,
  })

  const blankMessage = decodeRefusal({ code: "treasury.shift_closed", category: "precondition", message: "   ", reason: null })
  assert.equal(blankMessage.message, "treasury.shift_closed")
  assert.equal(action.projectRefusal(blankMessage)?.message, "This request could not be completed.")
  assert.equal(action.refused({ ...withheld.refusal, format: "other/1" as "norn/refusal@2" }), null)
  assert.equal(action.projectRefusal({ ...withheld.refusal, message: "   " }), null)
})
const choiceRequired = "action.outcome_choice_required"
const refusals: Record<string, number> = {
  [choiceRequired]: 400, "action.invalid": 400, "action.outcome_withheld": 403, "action.outcome_unopened": 503, "treasury.short": 422, "action.seen_changed": 409,
}
const answered = constantFrom(["accepted", "broken", ...Object.keys(refusals)])
const answerOf = (code: string): readonly [number, unknown] => code === "accepted" ? [200, receipt] : code === "broken" ? [500, null]
  : [refusals[code]!, { ok: false, refusal: { code, message: "no", category: "invalid" } }]
test("a save is sent again only to answer the engine's question about its result", () => Effect.runPromise(checkProperty(
  "one key, at most two sends, and a choice only after the engine asked for it",
  Arbitrary.all({
    route: literals(["transport", "state", "intent", "effect"]),
    key: literals(["option", "body", "none"]),
    reason: constantFrom([undefined, "Result of my own action"]),
    given: constantFrom([undefined, "closed"]),
    first: oneOf(constantFrom([choiceRequired]), answered),
    second: answered,
  }),
  ({ route, key, reason, given, first, second }) => Effect.gen(function* () {
    const direct = route === "transport"
    const { sent, transport, client } = host([...direct ? [] : [[200, { ok: true }] as const], answerOf(first), answerOf(second), answerOf("accepted")])
    const opens = reason === undefined ? {} : { openResult: reason }
    const chosen = direct ? given : undefined
    if (direct) {
      const body = { ids: { count: "c1" }, input: { counted: "1.00" }, ...chosen === undefined ? {} : { outcome: chosen }, ...key === "body" ? { idempotencyKey: "mine" } : {} }
      yield* Effect.promise(() => transport.submit(reconcile.actionId, body, { ...opens, ...key === "option" ? { idempotencyKey: "mine" } : {} }))
    } else {
      const state = yield* Effect.promise(() => client.check(reconcile, call("1.00")))
      if (!state.canRun) return assert.fail("unchecked")
      if (route === "effect") yield* submitAction(state, call("1.00"), opens)
      else if (route === "state") yield* Effect.promise(() => state.submit(call("1.00"), state.proof, opens))
      else {
        const prepared = client.prepare(reconcile, call("1.00"))
        if (!prepared.ok) return assert.fail("unprepared")
        yield* Effect.promise(() => client.submit(reconcile, prepared.intent.intentId, call("1.00"), opens))
      }
      const check = sent.shift()
      if (!check?.url.pathname.endsWith("/preflight")) return assert.fail("no check")
      assert.equal(Object.hasOwn(check.body as object, "outcome"), false)
    }
    const bodies = sent.map(request => request.body as Record<string, unknown>)
    const again = first === choiceRequired && reason !== undefined && chosen === undefined
    assert.equal(bodies.length, again ? 2 : 1)
    const [before, after] = bodies
    assert.equal(before!.outcome, chosen)
    assert.equal(typeof before!.idempotencyKey, "string")
    if (direct && key !== "none") assert.equal(before!.idempotencyKey, "mine")
    if (again) assert.deepEqual(after, { ...before, outcome: { open: reason } })
  }),
)))
