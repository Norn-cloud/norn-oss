import { test } from "bun:test"
import assert from "node:assert/strict"
import { type CapacityGoal, type FetchLike, type Masked, NornRequestError, type Refusal, type RowCount, acceptReview, actionCaller, capacitySchedules, confirmedFacts, createHttpTransport, createNornClient, decodeField, historyFor, isMasked, objectDecoder, objectIdOf, parseDecimal, reviewEvidence, viewQuery, wasmLocalCell } from "../src/client/index.ts"
import type { Decimal, ObjectId } from "../src/v2/brand.ts"
import { currencies } from "../src/client/currencies.ts"
import { registryCurrencies } from "./registry-currencies.ts"
import { Arbitrary, Effect, between, checkOracle, checkProperty, constantFrom, literals, matching, oneOf } from "./property.ts"

interface CountRow { readonly band: "exact" | "major"; readonly variance: Masked<Decimal> }
interface ReconcileCall { readonly ids: { readonly count: ObjectId<"sample.Count"> }; readonly input: { readonly counted: Decimal } }
const blind = ["sample.blind_count"]
const Count = objectDecoder<CountRow, "sample.Count">("sample.Count", { band: { kind: "enum", values: ["exact", "major"] }, variance: { kind: "decimal", scale: 2, lo: "-100.00", hi: "100.00" } }, { variance: blind })
const reconcile = actionCaller<ReconcileCall, unknown, "sample.reconcile">("sample.reconcile", { count: "sample.Count" }, { counted: { kind: "decimal", scale: 2, lo: "0", hi: "100.00" } })
const receipt = { ok: true, output: { count: { band: "exact" } }, receiptHash: "h1" }
const scope = { baseUrl: "https://host.test/", orgId: "o", environmentId: "e" }

const law = <A>(title: string, inputs: Arbitrary.Arbitrary<A> | ReadonlyArray<A>, holds: (value: A) => Promise<void> | void, runs = 100) =>
  test(title, () => Effect.runPromise(checkProperty(title, inputs, value => Effect.promise(async () => { await holds(value) }), { runs })), 60_000)

function host(answers: ReadonlyArray<readonly [number, unknown]>) {
  const sent: Array<{ readonly method: string; readonly url: URL; readonly body: unknown; readonly headers: Record<string, string> }> = []
  const fetch: FetchLike = (url, init) => Effect.runPromise(Effect.sync(() => {
    sent.push({ method: init.method, url: new URL(url), body: init.body === undefined ? null : JSON.parse(init.body), headers: init.headers })
    const [status, body] = answers[sent.length - 1] ?? [500, null]
    return typeof body === "string" ? new Response(body, { status }) : { status, json: () => Promise.resolve(body) }
  }))
  let keys = 0
  const transport = createHttpTransport({ ...scope, headers: { authorization: "Bearer t" }, fetch, newIdempotencyKey: () => `k${++keys}` })
  return { sent, transport, client: createNornClient(transport, { newIdempotencyKey: () => `c${++keys}` }) }
}
const call = (counted: string): ReconcileCall => {
  const id = objectIdOf("sample.Count").parse("c1")
  const amount = parseDecimal(counted)
  if (id === null || amount === null) assert.fail("bad fixture")
  return { ids: { count: id }, input: { counted: amount } }
}
const fixed = (units: bigint, scale: number) => {
  const digits = String(units < 0n ? -units : units).padStart(scale + 1, "0")
  return `${units < 0n ? "-" : ""}${digits.slice(0, digits.length - scale)}${scale ? "." : ""}${digits.slice(digits.length - scale)}`
}
const cents = (value: number) => fixed(BigInt(value), 2)
const top = 900_719_925_474_099_301n
const money = oneOf(Arbitrary.map(between(-1_500, 1_500), BigInt), Arbitrary.map(between(-3, 3), step => top + BigInt(step)))

law("a remote cleartext or decorated host is refused before credentials are read", Arbitrary.all({
  scheme: literals(["http", "https", "ftp", "ws"]), user: literals(["", "", "localhost@", "a:b@"]),
  name: literals(["localhost", "127.0.0.1", "[::1]", "host.test", "localhost.example", "10.0.0.1"]),
  port: literals(["", ":3000"]), tail: literals(["", "/", "/base", "?", "?a=1", "#", "#a"]),
}), ({ scheme, user, name, port, tail }) => {
  const loopback = ["localhost", "127.0.0.1", "[::1]"].includes(name)
  const allowed = user === "" && !/[?#]/.test(tail) && (scheme === "https" || (scheme === "http" && loopback))
  const open = () => createHttpTransport({ ...scope, baseUrl: `${scheme}://${user}${name}${port}${tail}`, headers: () => assert.fail("unexpected credentials") })
  if (allowed) open()
  else assert.throws(open, TypeError)
}, 400)

law("an intent replays only its own amount and keys", Arbitrary.all({ amount: between(0, 10_000), shift: between(1, 10_000) }), async ({ amount: raw, shift }) => {
  const amount = cents(raw), other = cents((raw + shift) % 10_001)
  const { sent, client } = host([[200, { ok: true }], [200, receipt], [200, receipt]])
  const state = await client.check(reconcile, call(amount))
  const prepared = client.prepare(reconcile, call(amount))
  if (!state.canRun || !prepared.ok) assert.fail("unchecked")
  const { intent } = prepared
  const outcomes = [
    await client.submit(reconcile, intent.intentId, call(other)),
    await client.submit(reconcile, intent.intentId, call(amount)),
    await client.submit(reconcile, intent.intentId, call(amount)),
    await state.submit(call(other), state.proof, { idempotencyKey: intent.idempotencyKey }),
    await client.submit(reconcile, intent.body as never, call(amount)),
  ]
  assert.deepEqual(outcomes.map(outcome => (outcome.ok ? outcome.status : outcome.refusal.code)), ["norn.intent.mismatch", "accepted", "accepted", "norn.preflight.stale", "norn.intent.unknown"])
  const encoded = { actionId: reconcile.actionId, ids: { count: "c1" }, input: { counted: amount } }
  const route = `/v2/actions/${reconcile.actionId}`
  assert.deepEqual(sent.map(request => request.url.pathname), [`${route}/preflight`, route, route])
  assert.deepEqual(sent.map(request => request.body), [encoded, ...[0, 1].map(() => ({ ...encoded, idempotencyKey: intent.idempotencyKey }))])
}, 40)

law("a masked projection stays masked and only an in-band decimal decodes", Arbitrary.all({
  mode: literals(["redacted", "null", "refuse", "pseudonym"]),
  projection: oneOf<string | null>(Arbitrary.map(between(-10_000, 10_000), cents), matching(/^\[?[a-z*]{1,12}\]?$/i), Arbitrary.Constant(null)),
}), async ({ mode, projection }) => {
  const record = {
    objectType: Count.objectType, id: "c1", version: 1, values: { band: "exact", variance: projection },
    withheld: false, withheldProperties: [], masked: { variance: { mode, markings: blind, revealable: false } },
  }
  const { client } = host([[200, { objectType: record.objectType, records: [record], quarantineCount: 0, next: null }]])
  const listed = await client.list(Count, {})
  assert(listed.ok)
  const state = listed.page.items[0]?.state
  assert(state?.status === "ready" && isMasked(state.row.variance))
  if (projection === null || !/^-?\d/.test(projection)) assert(!Count.decode(record.values).ok)
}, 60)

const reviewFault = literals(["none", "none", "none", "action", "subject", "subject type", "evidence key", "evidence version", "definitions", "frontier", "claim subject", "confidence", "finding", "unseen", "duplicate", "shape"])
law("a review sends only pinned references and accepts only the exact reply to them", Arbitrary.all({
  fault: reviewFault, key: matching(/^[a-z]{1,8}$/), version: between(0, 4), definitionsVersion: between(0, 4), confidenceBps: between(0, 10_000), replay: literals([true, false, false]),
}), async ({ fault, key, version, definitionsVersion, confidenceBps, replay }) => {
  const action = { actionId: "sample.record", reviewSubject: "sample.Scan" }
  const claim = {
    claimId: "c", predicate: "present", subjectType: action.reviewSubject, subjectId: fault === "claim subject" ? `${key}x` : key, value: true,
    occurredOn: "2026-03-01T10:00:00Z", recordedAt: "2026-03-01T10:02:00Z",
    sourceRef: { system: "sample", record: "1" }, evidenceDigest: "digest", confidenceBps: fault === "confidence" ? 10_001 : confidenceBps,
  }
  const evidence = { objectType: action.reviewSubject, key, version }
  const proposal = {
    actionId: fault === "action" ? "sample.other" : action.actionId, actionVersion: "1.0.0",
    subjectType: fault === "subject type" ? "sample.Other" : claim.subjectType, subjectId: fault === "subject" ? `${key}x` : key,
    scope: { orgId: "o", environmentId: "e" }, markings: [], input: { ids: {}, input: {} }, facts: {},
    history: { claims: fault === "duplicate" ? [claim, claim] : [claim] }, confirmed: { present: fault === "unseen" ? "unseen" : "c" },
    frontier: { needsReviewCount: fault === "frontier" ? 2 : 1 },
    finding: fault === "finding" ? "invalidInput" : replay ? "replay" : null, acceptance: "accepted-pin",
  }
  const answer = fault === "shape" ? { ok: true } : {
    ok: true, proposal, definitionsVersion: definitionsVersion + Number(fault === "definitions"),
    evidence: { ...evidence, key: fault === "evidence key" ? `${key}x` : key, version: version + Number(fault === "evidence version") },
  }
  const { sent, transport } = host([[200, answer], [200, { ok: true, receiptHash: "receipt" }]])
  const result = await reviewEvidence(transport, action, key, version, definitionsVersion)
  const pinned = version > 0 && definitionsVersion > 0
  assert.equal(result.ok, pinned && fault === "none")
  assert.deepEqual(sent.map(each => [each.url.pathname, each.url.search, each.body]),
    pinned ? [["/v2/actions/sample.record/review", "?orgId=o&environmentId=e", { definitionsVersion, evidence }]] : [])
  const accepted = await acceptReview(transport, result)
  assert.equal(accepted.ok, result.ok && !replay)
  assert.deepEqual(sent.slice(1).map(each => [each.url.pathname, each.body]),
    accepted.ok ? [["/v2/actions/sample.record/accept-review", { definitionsVersion, evidence, acceptance: "accepted-pin" }]] : [])
  if (!result.ok) return
  assert.deepEqual(historyFor(result, "present"), [claim])
  const open = { ...result, proposal: { ...result.proposal, confirmed: {} } }
  assert.deepEqual(confirmedFacts([result, result], "present"), { ok: true, facts: [claim] })
  assert.deepEqual(confirmedFacts([open], "present"), { ok: true, facts: [] })
  assert.deepEqual(confirmedFacts([result, open], "present"), { ok: false, finding: { ambiguous: "present" } })
}, 400)

const letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZ"
const everyCode = Array.from({ length: 26 ** 3 }, (_, index) => [676, 26, 1].map(unit => letters[Math.floor(index / unit) % 26]).join(""))
test("only the registry's currency codes are currencies", () => Effect.runPromise(checkOracle("every three-letter code", everyCode, {
  oracle: code => Effect.sync(() => [registryCurrencies.filter(each => each === code).length, false, false]),
  subject: code => Effect.sync(() => [Number(currencies.has(code)), ...[code.toLowerCase(), `${code} `].map(each => decodeField({ kind: "currency" }, each).ok)]),
})), 60_000)
law("an unlisted currency never leaves the client", matching(/^[a-z€ ]{0,4}$/i), async currency => {
  const { client, sent } = host([[200, { ok: true }]])
  const state = await client.check(actionCaller<{ ids: Record<string, never>; input: { currency: string } }, unknown>("sample.charge", {}, { currency: { kind: "currency" } }), { ids: {}, input: { currency } })
  assert.equal(state.canRun, registryCurrencies.includes(currency))
  assert.equal(sent.length, Number(state.canRun))
})

const amount = { kind: "decimal", scale: 2, lo: "-10.00", hi: fixed(top, 2) } as const
const within = (units: bigint) => units >= -1_000n && units <= top
law("declared bounds hold exactly for inputs and stored values", Arbitrary.all({ units: money, third: between(0, 9), whole: between(-20, 20) }), async ({ units, third, whole }) => {
  const text = fixed(units, 2)
  for (const field of [amount, { kind: "quantity", amount }] as const) {
    assert.equal(decodeField(field, text).ok, within(units))
    assert(!decodeField(field, `${text}${third}`).ok)
    assert(!decodeField(field, Number(text)).ok)
  }
  assert.equal(decodeField({ kind: "int", lo: "-9223372036854775808", hi: 3 }, whole).ok, whole <= 3)
  const { client, sent } = host([[200, { ok: true }]])
  assert.equal((await client.check(reconcile, call(text))).canRun, units >= 0n && units <= 10_000n)
  assert.equal(sent.length, Number(units >= 0n && units <= 10_000n))
}, 300)

const Entry = objectDecoder("sample.Entry", {
  amount, units: { kind: "option", inner: { kind: "quantity", amount } },
  items: { kind: "list", maxLen: 2, elem: { kind: "record", members: { cost: amount } } },
  index: { kind: "int", lo: 0, hi: 10 }, label: { kind: "text", maxBytes: 4 },
})
law("a stored number is read digit for digit, and only where a decimal is declared", Arbitrary.all({
  main: money, optional: oneOf<bigint | null>(money, Arbitrary.Constant(null)), costs: Arbitrary.array(money, { maxLength: 3 }), quoted: literals([true, true, false]),
}), async ({ main, optional, costs, quoted }) => {
  const values = `{"amount":${fixed(main, 2)},"units":${optional === null ? null : fixed(optional, 2)},"items":[${costs.map(cost => `{"cost":${fixed(cost, 2)}}`).join()}],"index":2,"label":${quoted ? '"1"' : 1}}`
  const envelope = `{"objectType":"sample.Entry","id":"0","version":1,"values":${values},"withheld":false}`
  const { transport, client } = host([[200, envelope], [200, `{"records":[${envelope}],"next":null,"quarantineCount":0}`]])
  const single = await transport.load(Entry.objectType, "0")
  assert(single && typeof single === "object" && "values" in single)
  const decoded = Entry.decode(single.values)
  const valid = quoted && costs.length <= 2 && [main, ...costs, ...(optional === null ? [] : [optional])].every(within)
  assert.equal(decoded.ok, valid)
  const listed = await client.list(Entry)
  assert(listed.ok)
  const state = listed.page.items[0]?.state
  assert.equal(state?.status, valid ? "ready" : "error")
  if (valid) for (const row of [decoded.ok && decoded.value, state?.row])
    assert.deepEqual(row, { amount: fixed(main, 2), units: optional === null ? null : fixed(optional, 2), items: costs.map(cost => ({ cost: fixed(cost, 2) })), index: 2, label: "1" })
  assert(!Entry.decode(JSON.parse(values)).ok)
}, 300)

const token = oneOf(Arbitrary.map(money, units => fixed(units, 2)), Arbitrary.map(between(-3, 3), step => String(9_007_199_254_740_992n + BigInt(step))), Arbitrary.map(between(-50, 50), String),
  Arbitrary.map(between(1, 9), digit => `1.000000000000000${digit}`))
law("an action result keeps every digit on each route or is reported as unknown", Arbitrary.array(token, { minLength: 1, maxLength: 6 }), async tokens => {
  const raw = `{"ok":true,"receiptHash":"same","output":{"entry":{"values":[${tokens.join()},true,null,"001"]}}}`
  const { transport } = host([[200, raw], [200, raw], [200, raw], [200, raw], [200, JSON.parse(raw)]])
  const values = tokens.map(text => text === String(Number(text)) && (text.includes(".") || Number.isSafeInteger(Number(text))) ? Number(text) : text)
  const output = { entry: { values: [...values, true, null, "001"] } }
  const options = { idempotencyKey: "key" }
  const expected = { ok: true, status: "accepted", output, receiptHash: "same" }
  assert.deepEqual(await transport.submit("sample.issue", {}, options), expected)
  assert.deepEqual(await transport.submit("sample.issue", {}, options), expected)
  assert.deepEqual(await transport.applyCapacity?.("sample.issue", {}, options, { viewId: "slots", goal: {}, certificateId: "pin", index: 0 }), expected)
  assert.deepEqual(await transport.review?.("sample.issue", {}), { ok: true, output, receiptHash: "same" })
  const lost = await transport.submit("sample.issue", {}, options)
  if (!tokens.every(text => Number.isSafeInteger(Number(text)))) assert(!lost.ok && lost.refusal.code === "norn.submit.unknown")
}, 200)

law("only an affirmative 200 preflight for the same input lets an action run", Arbitrary.all({
  status: literals([200, 200, 201, 202, 403, 422, 500]), ok: literals([true, true, false, "yes", 1]), refused: literals([true, false, false]),
  amount: between(0, 10_000), shift: between(1, 10_000), pending: literals([true, false]), review: literals([true, false, false]),
}), async ({ status, ok, refused, amount: raw, shift, pending, review }) => {
  const { sent, client } = host([
    [status, { ok, ...(refused ? { refusal: { code: "authz.denied", category: "permission" } } : {}) }],
    pending ? [202, { outcome: "pending", decision: { id: "p", expiresAtMs: 20 } }] : [200, receipt],
  ])
  const action = review ? { ...reconcile, reviewSubject: "sample.Scan" } : reconcile
  const input = call(cents(raw))
  const state = await client.check(action, input)
  assert.equal(client.prepare(action, input).ok, !review)
  assert.equal(state.canRun, !review && status === 200 && ok === true && !refused)
  assert.equal(sent.length, Number(!review))
  if (state.canRun) {
    const changed = await state.submit(call(cents((raw + shift) % 10_001)), state.proof)
    assert(!changed.ok && changed.refusal.code === "norn.preflight.stale")
    assert.equal(sent.length, 1)
    assert.equal((await state.submit(input, state.proof)).status, pending ? "pending" : "accepted")
    assert.equal(client.useNornAction(action, input).canRun, false)
    assert.equal((await state.submit(input, state.proof)).ok, false)
    assert.equal(sent.length, 2)
  } else if (refused && !review) assert.equal(state.refusal?.code, "authz.denied")
  assert(sent.every(each => each.method === "POST" && each.url.search === "?orgId=o&environmentId=e" && each.headers["authorization"] === "Bearer t"))
}, 300)

law("a change during or after a check withdraws the grant", Arbitrary.all({
  change: literals(["none", "unrelated", "row", "other row", "denied", "type", "action", "all", "again"]), early: literals([true, false]),
}), async ({ change, early }) => {
  const { transport, sent } = host([[200, receipt]])
  let receive: (body: unknown) => void = () => assert.fail()
  let denied: () => void = () => assert.fail()
  const gates: Array<PromiseWithResolvers<{ ok: true }>> = []
  const client = createNornClient({
    ...transport,
    watch: (_type, _id, next, refuse) => { receive = next; denied = refuse; return () => {} },
    preflight: () => { const gate = Promise.withResolvers<{ ok: true }>(); gates.push(gate); return gate.promise },
  })
  const id = call("1.00").ids.count
  client.watchObject(Count, id)
  const row = { objectType: Count.objectType, id, version: 2, withheld: false, values: { band: "exact", variance: "2.00" } }
  const act = () => {
    if (change === "row") receive(row)
    else if (change === "other row") receive({ ...row, id: "other" })
    else if (change === "denied") denied()
    else if (change === "type") client.invalidate({ objectType: Count.objectType })
    else if (change === "action") client.invalidate({ actionId: reconcile.actionId })
    else if (change === "unrelated") client.invalidate({ actionId: "sample.other" })
    else if (change === "all") client.invalidate()
    else if (change === "again") void client.check(reconcile, call("1.00"))
  }
  const checking = client.check(reconcile, call("1.00"))
  await Bun.sleep(0)
  if (early) act()
  gates[0]?.resolve({ ok: true })
  const state = await checking
  if (!early) act()
  const kept = change === "none" || change === "unrelated"
  assert.equal(client.useNornAction(reconcile, call("1.00")).canRun, kept)
  if (early) assert.equal(state.canRun, kept)
  if (state.canRun) assert.equal((await state.submit(call("1.00"), state.proof)).ok, kept)
  assert.equal(sent.length, Number(kept))
}, 80)

law("an object left while loading is read from the host next time", between(1, 9), async version => {
  const loaded = Promise.withResolvers<void>()
  const id = call("1.00").ids.count
  const { transport } = host([])
  const client = createNornClient({ ...transport, watch: () => () => {}, load: async () => {
    loaded.resolve()
    return { objectType: Count.objectType, id, version, withheld: false, values: { band: "exact", variance: "2.00" } }
  } })
  client.watchObject(Count, id)()
  assert.equal(client.useNornObject(Count, id).status, "loading")
  await loaded.promise
  await Bun.sleep(0)
  const state = client.useNornObject(Count, id)
  assert.equal(state.status === "ready" ? state.version : undefined, version)
}, 9)

type ViewRow = { region: string; reference: string; amount: number }
const orders = viewQuery<ViewRow>("sample.orders", {
  region: { kind: "text", maxBytes: 16 }, reference: { kind: "text", maxBytes: 32 }, amount: { kind: "int", lo: 0, hi: 100 },
}, 50, 500)()
law("a keyed lookup returns only its own row from one snapshot and never falls back to a list", Arbitrary.all({
  fault: literals(["none", "none", "empty", "other row", "two rows", "limit", "out of bounds", "other view", "negative", "missing", "unsafe", "denied", "no key", "unsupported"]),
  region: matching(/^[a-z]{1,8}$/), reference: matching(/^[a-z/]{1,8}$/), amount: between(0, 100), snapshotVersion: between(0, 1_000_000),
}), async ({ fault, region, reference, amount: value, snapshotVersion }) => {
  const key = { region, reference }
  const row = { ...key, amount: value }
  const good = { viewId: orders.viewId, limit: 1, rows: [row], snapshotVersion }
  const faults = new Map<string, object>([
    ["empty", { rows: [] }], ["other row", { rows: [{ ...row, region: `${region}x` }] }], ["two rows", { rows: [row, row] }], ["limit", { limit: 2 }],
    ["out of bounds", { rows: [{ ...row, amount: 101 + value }] }], ["other view", { viewId: "sample.other" }], ["negative", { snapshotVersion: -1 - snapshotVersion }],
    ["missing", { snapshotVersion: undefined }], ["unsafe", { snapshotVersion: Number.MAX_SAFE_INTEGER + 1 }],
  ])
  const { sent, transport } = host([fault === "denied" ? [403, { code: "view.withheld", category: "permission" }] : [200, { ...good, ...faults.get(fault) }]])
  const { lookupView, ...without } = transport
  const client = createNornClient(fault === "unsupported" ? without : { ...without, lookupView: (id, selected) => {
    assert.equal(Reflect.set(selected, "region", "changed"), false)
    return lookupView?.(id, selected) ?? assert.fail()
  } })
  const found = await client.lookupView(orders, fault === "no key" ? {} as never : key)
  if (fault === "none" || fault === "empty") assert.deepEqual(found, { ok: true, row: fault === "none" ? row : null, snapshotVersion })
  else assert.equal(found.ok, false)
  assert.deepEqual(sent.map(each => [each.method, each.url.pathname, each.url.search, each.body]),
    fault === "no key" || fault === "unsupported" ? [] : [["POST", "/v1/views/sample.orders/lookup", "?orgId=o&environmentId=e", { key }]])
}, 400)

type StaffCall = { ids: Record<string, never>; input: { units: number } }
const staff = actionCaller<StaffCall, unknown>("sample.staff", {}, { units: { kind: "int", lo: 0, hi: 3 } })
test("capacity schedules are exactly the allowed ones", () => Effect.runPromise(checkOracle("brute force over every window", Arbitrary.all({
  window: Arbitrary.array(Arbitrary.all({ units: between(0, 4), pin: oneOf<number | null>(Arbitrary.Constant(null), between(0, 4)) }), { minLength: 1, maxLength: 6 }), change: between(0, 3),
}), {
  oracle: ({ window, change }) => Effect.sync(() => {
    const choices = window.map(({ units, pin }) => [0, 1, 2, 3].filter(value => Math.abs(value - units) <= change && (pin === null || value === pin)))
    const count = choices.reduce((product, each) => product * each.length, 1)
    return count === 0 || count > 256 ? "refused" : choices.reduce<number[][]>((plans, each) => plans.flatMap(plan => each.map(value => [...plan, value])), [[]])
  }),
  subject: ({ window, change }) => Effect.sync(() => {
    try { return capacitySchedules(staff, "units", window.map(each => each.units), window.map(each => each.pin), change) } catch (error) {
      assert(error instanceof RangeError)
      return "refused"
    }
  }),
}, { runs: 300 })), 60_000)

type VisitRow = { period: number; visitors: RowCount<"sample.Admission"> }
const visits = viewQuery<VisitRow>("sample.attendance", { visitors: { kind: "int", rowType: "sample.Admission", lo: 0, hi: 100 }, period: { kind: "int", lo: 0, hi: 9999 } }, 20, 20)()
const goal: CapacityGoal<VisitRow> = {
  target: { actionId: staff.actionId, ids: {}, input: "units" },
  count: "visitors", population: "sample.Admission", period: "period", through: 5, historyBlocks: 5, horizon: 1,
  maxMae: 1, minCoverageBps: 9000, capacityPerUnit: 10, unitCost: 1, changeCost: 0, maxCost: 3,
  current: [0], committed: [null], alternatives: [[0], [1]],
}
const score = { predictions: 2, absoluteError: 0, seasonalNaiveError: 0, insideP10P90: 2 }
const forecast = {
  through: 5, evidenceDigest: "a".repeat(64), paths: [[1], [1], [1], [1], [1]], p10: [1], p50: [1], p90: [1], byStep: [score], validation: score,
  frontier: [{ index: 1, changes: 1, cost: 1, uncovered: 0, worstShortfall: 0, coveredPaths: 5 }], feasible: 1, blocker: null,
}
const certificate = {
  format: "norn.capacity/1", scope: "o/e", seriesId: "e".repeat(64), actor: "tester", certificateId: "b".repeat(64), model: "seasonal-block-v1", viewId: visits.viewId, population: goal.population,
  snapshotVersion: "11", fieldMarkings: {}, revealPurposes: {}, blocker: null, forecast,
}
const drift = new Map<string, object>([
  ["snapshot", { snapshotVersion: "12" }], ["evidence", { forecast: { ...forecast, evidenceDigest: "c".repeat(64) } }], ["certificate", { certificateId: "c".repeat(64) }], ["scope", { scope: "o/other" }],
  ["view", { viewId: "sample.other" }], ["population", { population: "sample.Other" }], ["unqualified", { forecast: { ...forecast, frontier: [], feasible: 0, blocker: "unqualified_forecast" } }],
  ["over budget", { forecast: { ...forecast, frontier: [{ ...forecast.frontier[0], cost: 4 }] } }], ["undercovered", { forecast: { ...forecast, frontier: [{ ...forecast.frontier[0], coveredPaths: 4 }] } }],
  ["inaccurate", { forecast: { ...forecast, byStep: [{ ...score, absoluteError: 3, seasonalNaiveError: 3 }] } }],
])
law("a capacity decision runs only on unchanged evidence, for the selected plan, through its own route", Arbitrary.all({
  fault: constantFrom<string>(["none", "none", "none", "units", "index", "target", "interrupted", ...drift.keys()]),
  answer: literals(["kept", "lost", "newer"]),
}), async ({ fault, answer }) => {
  const { sent, transport, client } = host([[200, certificate], [200, { ...certificate, ...drift.get(fault) }], [200, { ok: true }], ...(answer === "lost" ? [[200, null] as const] : []), [200, receipt]])
  const plan = await client.planCapacity(visits, goal)
  assert(plan.ok)
  const selected = { ids: {}, input: { units: fault === "units" ? 2 : fault === "index" ? 0 : 1 } }
  const aimed = fault === "target" ? { ...goal, target: { actionId: "sample.other", ids: {}, input: "units" } } : goal
  const runner = fault === "interrupted" ? createNornClient({ ...transport, decision: async (...request) => {
    const current = await transport.decision?.(...request)
    runner.invalidate({ actionId: staff.actionId })
    return current
  } }) : client
  const state = await runner.checkCapacity(visits, aimed, plan.certificate, fault === "index" ? 0 : 1, staff, selected, "units")
  assert.equal(state.canRun, fault === "none")
  assert.deepEqual(sent.slice(0, 2).map(each => [each.url.pathname, each.body]), [goal, aimed].map(each => ["/v1/views/sample.attendance/decision", each]))
  assert.equal(sent.length, state.canRun ? 3 : 2)
  if (!state.canRun) return
  assert.equal(sent[2]?.url.pathname, "/v2/actions/sample.staff/preflight")
  if (answer === "newer") {
    await client.checkCapacity(visits, goal, plan.certificate, 1, staff, selected, "units")
    const count = sent.length
    assert.equal((await state.submit(selected, state.proof)).ok, false)
    assert.equal(sent.length, count)
    return
  }
  const body = { goal, certificateId: certificate.certificateId, index: 1, viewId: visits.viewId, call: { ...selected, actionId: staff.actionId, idempotencyKey: "c1" } }
  const first = await state.submit(selected, state.proof)
  assert.equal(first.ok, answer === "kept")
  if (answer === "lost") {
    assert(!first.ok && first.refusal.code === "norn.submit.unknown")
    assert.equal((await state.submit(selected, state.proof)).ok, false)
    client.invalidate()
    assert((await state.recoverReceipt?.())?.ok)
  }
  assert.deepEqual(sent.slice(3).map(each => [each.url.pathname, each.body]),
    [body, ...(answer === "lost" ? [{ ...body, recoverOnly: true }] : [])].map(each => ["/v2/actions/sample.staff/apply-capacity", each]))
}, 300)

law("a capacity check leaves an ordinary prepared action on its own route", between(0, 3), async units => {
  const { sent, client } = host([[200, { ok: true }], [200, certificate], [200, certificate], [200, { ok: true }], [200, receipt]])
  const chosen = { ids: {}, input: { units } }
  assert((await client.check(staff, chosen)).canRun)
  const prepared = client.prepare(staff, chosen)
  const plan = await client.planCapacity(visits, goal)
  assert(prepared.ok && plan.ok)
  assert((await client.checkCapacity(visits, goal, plan.certificate, 1, staff, { ids: {}, input: { units: 1 } }, "units")).canRun)
  assert((await client.submit(staff, prepared.intent.intentId, chosen)).ok)
  assert.equal(sent[4]?.url.pathname, "/v2/actions/sample.staff")
}, 8)

law("a watched decision shows only the answer to the latest change", Arbitrary.array(literals(["change", "change", "answer", "answer", "disconnect", "dispose"]), { minLength: 3, maxLength: 14 }), async acts => {
  const { transport } = host([])
  let change = () => {}
  let disconnect = () => {}
  let stopped = 0
  const asked: Array<PromiseWithResolvers<unknown>> = []
  const client = createNornClient({
    ...transport,
    decision: () => { const gate = Promise.withResolvers<unknown>(); asked.push(gate); return gate.promise },
    watchView: (id, next, stale) => { assert.equal(id, visits.viewId); change = next; disconnect = stale; return () => { stopped++ } },
  })
  const heard: string[] = []
  const due: string[] = []
  const dispose = client.watchCapacity(visits, goal, answer => { heard.push(answer.ok ? answer.certificate.snapshotVersion : answer.refusal.code) })
  let current = -1
  let next = 0
  let open = true
  for (const act of acts) {
    if (act === "change") {
      change()
      if (open) { due.push("decision.refreshing"); current = asked.length - 1 }
    } else if (act === "disconnect") {
      disconnect()
      if (open) due.push("decision.stale")
      current = -1
    } else if (act === "dispose") { dispose(); open = false }
    else if (next < asked.length) {
      asked[next]?.resolve({ ...certificate, snapshotVersion: String(next) })
      if (open && next === current) due.push(String(next))
      next += 1
    }
    await Bun.sleep(0)
    assert.deepEqual(heard, due)
  }
  dispose()
  assert.equal(stopped, 1)
}, 100)

type Declared =
  | { readonly code: "sample.out_of_band"; readonly payload: { readonly band: "exact" | "major"; readonly variance: Decimal; readonly limit: Decimal | null; readonly items: ReadonlyArray<{ readonly cost: Decimal }>; readonly count: number; readonly label: string } }
  | { readonly code: "sample.optional_note"; readonly payload: { readonly note: string | null } }
  | { readonly code: "sample.closed" }
const declared = actionCaller<ReconcileCall, unknown, "sample.reconcile", Declared>("sample.reconcile", { count: "sample.Count" }, { counted: { kind: "decimal", scale: 2, lo: "0", hi: "100.00" } }, {
  "sample.out_of_band": {
    band: { kind: "enum", values: ["exact", "major"] }, variance: amount, limit: { kind: "option", inner: { kind: "quantity", amount } },
    items: { kind: "list", maxLen: 2, elem: { kind: "record", members: { cost: amount } } }, count: { kind: "int", lo: 0, hi: "9223372036854775807" }, label: { kind: "text", maxBytes: 16 },
  },
  "sample.closed": {}, "sample.optional_note": { note: { kind: "option", inner: { kind: "text", maxBytes: 40 } } },
})
type Hosted = ReturnType<typeof host>
const routes: Readonly<Record<string, (hosted: Hosted, document: string) => Promise<Refusal>>> = {
  preflight: async ({ transport }) => { const answer = await transport.preflight(declared.actionId, {}); return answer.ok ? assert.fail() : answer.refusal },
  check: async ({ client }) => (await client.check(declared, call("1.00"))).refusal ?? assert.fail(),
  submit: async ({ transport }) => { const answer = await transport.submit(declared.actionId, {}, { idempotencyKey: "k" }); return answer.ok ? assert.fail() : answer.refusal },
  capacity: async ({ transport }) => {
    const answer = await transport.applyCapacity?.(declared.actionId, {}, { idempotencyKey: "k" }, { viewId: "slots", goal: {}, certificateId: "pin", index: 0 })
    return !answer || answer.ok ? assert.fail() : answer.refusal
  },
  load: async ({ transport }) => transport.load(Count.objectType, "c1").then(() => assert.fail(), (error: unknown) => error instanceof NornRequestError ? error.refusal : assert.fail()),
  review: async ({ transport }) => { const answer = await reviewEvidence(transport, { actionId: declared.actionId, reviewSubject: "sample.Scan" }, "s", 1, 1); return !answer.ok && "refusal" in answer ? answer.refusal : assert.fail() },
  plan: async ({ client }) => { const answer = await client.planCapacity(visits, goal); return answer.ok ? assert.fail() : answer.refusal },
  local: async (_hosted, document) => wasmLocalCell({
    loadSnapshot: () => ({ apply: () => undefined }), explain: () => "{}",
    preflight: () => `{"canRun":false,"refusal":${document},"maskedFields":[],"revealPrompt":null,"optimisticPreview":null}`,
  }, {}, {}).preflight({ actionId: declared.actionId, ids: { count: "one" }, input: {}, idempotencyKey: "local" }, null, 1).refusal ?? assert.fail(),
}
const routed = Arbitrary.all({
  route: constantFrom(Object.keys(routes)), bare: literals([true, false]), status: literals([400, 403, 404, 409, 422, 500]),
  category: literals(["visibility", "permission", "precondition", "conflict", "invalid", "limit", "internal"]), retryable: literals([true, false]), message: matching(/^[A-Z][a-z ]{1,30}\.$/),
})
const deliver = async (route: string, status: number, document: string, bare: boolean) =>
  (routes[route] ?? assert.fail())(host([[status, bare ? document : `{"ok":false,"refusal":${document}}`]]), document)

law("a declared refusal reaches the user with its own words and exact values, or none of them", Arbitrary.all({
  at: routed, code: literals(["sample.out_of_band", "sample.out_of_band", "sample.out_of_band", "sample.optional_note", "sample.closed", "authz.denied"]), disclosed: literals([true, true, false]),
  variance: money, limit: oneOf<bigint | null>(money, Arbitrary.Constant(null)), cost: money, note: oneOf<string | null>(matching(/^[a-z ]{1,20}$/), Arbitrary.Constant(null)),
  count: oneOf(...Array.from({ length: 4 }, () => Arbitrary.map(between(0, 9), String)), Arbitrary.map(between(0, 2), step => String(9_007_199_254_740_991n + BigInt(step))), literals(["1.5", "-1"])), label: literals([...Array.from({ length: 6 }, () => '"ok"' as const), "1", "null"]), band: literals(["exact", "major", "exact", "major", "unknown"]),
}), async ({ at: { route, bare, status, category, retryable, message }, code, disclosed, variance, limit, cost, note, count, label, band }) => {
  const values = code === "sample.optional_note" ? (note === null ? "{}" : JSON.stringify({ note })) : code !== "sample.out_of_band" ? "{}"
    : `{"band":"${band}","variance":${fixed(variance, 2)},"limit":${limit === null ? null : fixed(limit, 2)},"items":[{"cost":${fixed(cost, 2)}}],"count":${count},"label":${label}}`
  const explanation = disclosed ? message : "diagnostic detail is unavailable under the caller's disclosure authority"
  const refusal = await deliver(route, status, `{"format":"norn/refusal@2","retryable":${retryable},"reason":${disclosed ? `{"law":"sample.law","subject":"s1","values":${values}}` : null},"code":"${code}","category":"${category}","message":${JSON.stringify(message)},"explanation":${JSON.stringify(explanation)}}`, bare)
  assert.deepEqual([refusal.code, refusal.category, refusal.retryable, refusal.message, refusal.explanation, refusal.reason === null], [code, category, retryable, message, explanation, !disclosed])
  const known = code !== "authz.denied"
  const valid = code !== "sample.out_of_band" || (band !== "unknown" && label === '"ok"' && [variance, cost, ...(limit === null ? [] : [limit])].every(within) && /^\d+$/.test(count) && Number.isSafeInteger(Number(count)))
  const payload = !disclosed || code === "sample.closed" ? null : code === "sample.optional_note" ? { note }
    : { band, variance: fixed(variance, 2), limit: limit === null ? null : fixed(limit, 2), items: [{ cost: fixed(cost, 2) }], count: Number(count), label: "ok" }
  const readable = known && (!disclosed || valid)
  assert.deepEqual(declared.projectRefusal(refusal), readable ? { code, category, message, retryable, payload } : null)
  assert.deepEqual(declared.refused(refusal), code === "sample.closed" ? { code } : readable && payload !== null ? { code, payload } : null)
  assert.equal(declared.refused({ ...refusal, format: "other/1" as "norn/refusal@2" }), null)
  assert.equal(declared.projectRefusal({ ...refusal, message: "   " }), null)
  if (route === "local") return
  const wordless = await deliver(route, status, JSON.stringify({ code, category }), bare)
  assert.equal(declared.projectRefusal(wordless)?.message, known ? "This request could not be completed." : undefined)
}, 400)

const corrupt: Readonly<Record<string, ReadonlyArray<unknown>>> = {
  format: ["other/1", 1], code: ["   ", " sample.closed", 7, null], category: ["made_up", 1], retryable: ["yes", 0], message: [123, {}], explanation: [123, []],
  reason: ["corrupt", {}, { law: "l", subject: "s", values: "bad" }, { law: 1, values: {} }], payload: ["bad", { band: "exact" }], diagnostics: ["bad", {}],
}
const faults = Object.entries(corrupt).flatMap(([name, values]) => values.map(value => ({ name, value })))
law("an untrusted refusal body is reported as malformed and never quoted", Arbitrary.all({ at: routed, fault: between(0, faults.length + 5) }), async ({ at: { route, status, bare }, fault }) => {
  const known = { format: "norn/refusal@2", retryable: false, reason: null, code: "sample.closed", category: "precondition", message: "Private words." }
  const changed = faults[fault]
  const document = changed ? JSON.stringify({ ...known, [changed.name]: changed.value }) : ["null", "[]", '"bad"', "1", "{}", "true"][fault - faults.length] ?? "null"
  if (route === "local") return
  const refusal = await deliver(route, status, document, bare)
  assert.deepEqual([refusal.code, refusal.category, refusal.retryable, refusal.reason], ["transport.malformed_refusal", "internal", false, null])
  assert(!JSON.stringify(refusal).includes("Private words."))
  assert.deepEqual([declared.refused(refusal), declared.projectRefusal(refusal)], [null, null])
}, 400)

law("no body outside a 200 grant is a grant, and a grant with a refusal is refused", Arbitrary.all({ status: literals([201, 302, 400, 422, 500, 502]), body: oneOf(literals(["", "<html>502</html>", '{"ok":true}']), Arbitrary.Constant(JSON.stringify(receipt))) }), async ({ status, body }) => {
  const { transport } = host([[status, body], [status, body], [200, JSON.stringify({ ...receipt, refusal: { code: "sample.closed", category: "precondition", message: "Closed." } })], [200, '{"ok":true,"refusal":{"code":"sample.closed","category":"precondition","message":"Closed."}}']])
  const submitted = await transport.submit(declared.actionId, {}, { idempotencyKey: "k1" })
  assert(!submitted.ok && submitted.refusal.code === "transport.malformed_refusal")
  assert.equal((await transport.preflight(declared.actionId, {})).ok, false)
  assert.equal((await transport.submit(declared.actionId, {}, { idempotencyKey: "k1" })).ok, false)
  const both = await transport.preflight(declared.actionId, {})
  assert(!both.ok && both.refusal.code === "sample.closed")
}, 60)
