import { test } from "bun:test"
import assert from "node:assert/strict"
import { capacitySchedules, type CapacityGoal, type RowCount, viewQuery, type FetchLike, type Masked, acceptReview, actionCaller, confirmedFacts, historyFor, createHttpTransport, createNornClient, decodeField, isMasked, objectDecoder, objectIdOf, parseDecimal, reviewEvidence } from "../src/client/index.ts"
import type { Decimal, ObjectId } from "../src/v2/brand.ts"
import { currencies } from "../src/client/currencies.ts"
import { registryCurrencies } from "./registry-currencies.ts"
import { Arbitrary, Effect, between, checkProperty, literals, matching, oneOf } from "./property.ts"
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
  assert(result.ok)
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
    [200, { ...certificate, snapshotVersion: "12" }]])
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
  const bound = host([[200, certificate], [200, { ok: true }], [200, receipt]])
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
