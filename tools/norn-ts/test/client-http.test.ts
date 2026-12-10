import { expect, test } from "bun:test"
import { type FetchLike, type Masked, actionCaller, createHttpTransport, createNornClient, isMasked, maskedValue, objectDecoder, objectIdOf, parseDecimal, revealed, viewQuery } from "../src/client/index.ts"
import type { Decimal, ObjectId } from "../src/v2/brand.ts"

interface CountRow { readonly band: "exact" | "major"; readonly variance: Masked<Decimal> }
interface ReconcileCall { readonly ids: { readonly count: ObjectId<"treasury.CashCount"> }; readonly input: { readonly counted: Decimal } }
const blind = ["treasury.blind_count"]
const DEC = "an exact decimal with at most 2 fraction digits"
const Count = objectDecoder<CountRow, "treasury.CashCount">("treasury.CashCount", { band: { kind: "enum", values: ["exact", "major"] }, variance: { kind: "decimal", scale: 2, lo: "-100.00", hi: "100.00" } }, { variance: blind })
type Refused = { readonly code: "treasury.variance_out_of_band"; readonly payload: { readonly band: "exact" | "major" } }
const reconcile = actionCaller<ReconcileCall, unknown, "treasury.reconcile_count", Refused>("treasury.reconcile_count", { count: "treasury.CashCount" }, {
  counted: { kind: "decimal", scale: 2, lo: "0", hi: "100.00" },
}, { "treasury.variance_out_of_band": { band: { kind: "enum", values: ["exact", "major"] } } })
const receipt = { outcome: "committed", objectType: "treasury.CashCount", objectId: "c1", version: 2, receipt: { receiptHash: "h1", commitSeq: 9, recordedAtMs: 5 } }
const row = (band: string) => ({ objectType: "treasury.CashCount", id: "c1", scope: "o/e", version: 1, values: { band, variance: "•••" }, withheld: false, withheldProperties: [], masked: { variance: { mode: "redacted", markings: ["treasury.blind_count"], revealable: false } } })

/** A scripted host: answers each request in order and records what it was sent. */
function host(answers: ReadonlyArray<readonly [number, unknown]>) {
  const sent: Array<{ readonly method: string; readonly url: URL; readonly body: unknown; readonly headers: Record<string, string> }> = []
  const fetch: FetchLike = async (url, init) => {
    sent.push({ method: init.method, url: new URL(url), body: init.body === undefined ? null : JSON.parse(init.body), headers: init.headers })
    const [status, body] = answers[sent.length - 1] ?? [500, null]
    return { status, json: async () => body }
  }
  let keys = 0
  const transport = createHttpTransport({ baseUrl: "https://host.test/", orgId: "o", environmentId: "e", headers: { authorization: "Bearer t" }, fetch, newIdempotencyKey: () => `k${++keys}` })
  return { sent, client: createNornClient(transport, { newIdempotencyKey: () => `c${++keys}` }) }
}

const call = (counted: string): ReconcileCall => {
  const id = objectIdOf("treasury.CashCount").parse("c1")
  const amount = parseDecimal(counted)
  if (id === null || amount === null) throw new Error("bad fixture")
  return { ids: { count: id }, input: { counted: amount } }
}

test("a submit posts the scoped wire body, commits once and invalidates cached reads", async () => {
  const { sent, client } = host([[200, row("exact")], [200, receipt], [200, { ...receipt, outcome: "replayed" }], [200, row("major")]])
  const id = call("1.00").ids.count
  expect(client.useNornObject(Count, id).status).toBe("loading")
  await Bun.sleep(0)
  const state = await client.check(reconcile, call("1.00"))
  if (!state.canRun) throw new Error(state.refusal.message)
  expect(client.useNornAction(reconcile, call("1.00"))).toBe(state)
  expect(client.useNornAction(reconcile, call("2.00")).canRun).toBe(false)
  const [first, again] = [await state.submit(call("1.00"), state.proof), await state.submit(call("1.00"), state.proof)]
  expect([first.status, again.status, first.ok && first.receiptHash]).toEqual(["committed", "replayed", "h1"])
  expect([sent[1]?.method, `${sent[1]?.url.pathname}${sent[1]?.url.search}`, sent[1]?.headers.authorization, sent[1]?.body, sent[2]?.body]).toEqual(["POST", "/v1/actions/treasury.reconcile_count?orgId=o&environmentId=e", "Bearer t", ...[0, 1].map(() => ({ input: { ids: { count: "c1" }, input: { counted: "1.00" } }, idempotencyKey: "c1" }))])
  expect(client.useNornAction(reconcile, call("1.00")).canRun).toBe(false)
  expect(client.useNornObject(Count, id).status).toBe("loading")
  await Bun.sleep(0)
  const reloaded = client.useNornObject(Count, id)
  expect(reloaded.status === "ready" && reloaded.row.band).toBe("major")
})

test("a 202 parks the call as pending and a refusal@2 keeps its reason.values operands", async () => {
  const refusal = { format: "norn/refusal@2", retryable: false, reason: { law: "treasury.variance_out_of_band", subject: "c1", values: { band: "major" } }, code: "treasury.variance_out_of_band", category: "precondition", message: "out of band", explanation: "ask" }
  const { client } = host([[202, { outcome: "pending", decision: { id: "d1", expiresAtMs: 9 } }], [409, refusal], [409, { code: "mock.refusal", payload: { band: "exact" } }], [503, "not json"]])
  const state = await client.check(reconcile, call("1.00"))
  if (!state.canRun) throw new Error("unchecked")
  const parked = await state.submit(call("1.00"), state.proof)
  expect([parked.status === "pending" && parked.decision, parked.ok || parked.refusal.code]).toEqual([{ id: "d1", expiresAtMs: 9 }, "approval.pending"])
  const refused = await state.submit(call("1.00"), state.proof, { idempotencyKey: "mine" })
  expect(refused.ok || [refused.refusal.code, refused.refusal.reason?.values]).toEqual(["treasury.variance_out_of_band", { band: "major" }])
  const mocked = await state.submit(call("1.00"), state.proof)
  expect(mocked.ok || mocked.refusal.reason?.values).toEqual({ band: "exact" })
  expect([refused.ok || reconcile.refused(refused.refusal), mocked.ok || reconcile.refused(mocked.refusal)]).toEqual([{ code: "treasury.variance_out_of_band", payload: { band: "major" } }, null])
  const broken = await state.submit(call("1.00"), state.proof)
  expect(broken.ok || [broken.refusal.code, broken.refusal.category]).toEqual(["transport.malformed_refusal", "internal"])
})

test("a masked row decodes with honest maskedFields; list pages by cursor and retry rechecks", async () => {
  const page = (records: ReadonlyArray<unknown>, next: string | null) => ({ objectType: "treasury.CashCount", records, quarantineCount: 0, query: { sort: [], filter: null }, next, total: { count: 3, approximate: false } })
  const withheld = { objectType: "treasury.CashCount", id: "c3", scope: "o/e", version: null, values: null, withheld: true, withheldProperties: [] }
  const { sent, client } = host([[200, page([row("exact"), { ...row("major"), id: "c2" }], "cur1")], [200, page([withheld], null)]])
  const first = await client.list(Count, { filter: [{ property: "band", op: "in", value: ["exact", "major"] }], sort: [{ property: "band", direction: "desc" }], limit: 2 })
  if (!first.ok) throw new Error(first.refusal.message)
  const [one] = first.page.items
  expect(one?.state.status === "ready" && [one.state.row.band, one.state.maskedFields]).toEqual(["exact", [{ pointer: "/variance", marking: "treasury.blind_count", revealable: false, mode: "redacted" }]])
  expect(client.useNornObject(Count, call("1.00").ids.count).status).toBe("ready")
  const second = await client.list(Count, { limit: 2, after: first.page.next ?? "" })
  expect(second.ok && [second.page.items.map((item) => item.state.status), second.page.next]).toEqual([["withheld"], null])
  expect(Object.fromEntries(sent[0]?.url.searchParams ?? [])).toEqual({ orgId: "o", environmentId: "e", limit: "2", sort: "band:desc", filter: '{"all":[{"property":"band","op":"in","value":["exact","major"]}]}' })
  expect(sent[1]?.url.searchParams.get("after")).toBe("cur1")
  const checked = await client.check(reconcile, call("1.00"))
  expect(await client.retry(reconcile, call("1.00"))).not.toBe(checked)
  client.invalidate({ objectType: "treasury.CashCount", id: "c1" })
  expect(client.useNornAction(reconcile).canRun).toBe(true)
  const c2 = objectIdOf("treasury.CashCount").parse("c2")
  if (c2 === null) throw new Error("bad fixture")
  expect(client.useNornObject(Count, c2).status).toBe("ready")
  client.invalidate({ actionId: "treasury.reconcile_count", objectType: "treasury.CashCount" })
  expect([client.useNornAction(reconcile).canRun, client.useNornObject(Count, c2).status]).toEqual([false, "loading"])
  await client.check(reconcile, call("1.00"))
  client.invalidate()
  expect(client.useNornAction(reconcile).canRun).toBe(false)
})

test("a view read sends its checked limit, decodes typed rows and keeps a withheld refusal", async () => {
  const totals = viewQuery<{ readonly region: "north" | "south"; readonly total: Decimal }, "sales.totals">("sales.totals", { region: { kind: "enum", values: ["north", "south"] }, total: { kind: "decimal", scale: 2, lo: "0", hi: "9.00" } }, 20, 200)
  const withheld = { format: "norn/refusal@2", retryable: false, code: "view.withheld", category: "permission", message: "withheld", explanation: "ask" }
  const { sent, client } = host([[200, { viewId: "sales.totals", limit: 5, rows: [{ region: "north", total: "4.50" }] }], [403, withheld], [200, { viewId: "sales.totals", limit: 5, rows: [{ region: "west", total: "1.00" }] }]])
  const read = await client.view(totals({ limit: 5 }))
  const total = parseDecimal("4.50")
  if (total === null) throw new Error("bad fixture")
  expect(read.ok && read.rows).toEqual([{ region: "north", total }])
  expect(`${sent[0]?.url.pathname}${sent[0]?.url.search}`).toBe("/v1/views/sales.totals?orgId=o&environmentId=e&limit=5")
  const [refused, malformed] = [await client.view(totals({ limit: 5 })), await client.view(totals({ limit: 5 }))]
  expect([refused.ok || refused.refusal.code, malformed.ok || malformed.refusal.code]).toEqual(["view.withheld", "transport.malformed_view"])
  expect(() => totals({ limit: 201 })).toThrow(RangeError)
})

test("a prepared intent freezes its bytes and key: mutated input and key reuse across payloads refuse", async () => {
  const { sent, client } = host([[200, receipt], [200, { ...receipt, outcome: "replayed" }]])
  const [state, prepared] = [await client.check(reconcile, call("1.00")), client.prepare(reconcile, call("1.00"))]
  if (!state.canRun || !prepared.ok) throw new Error("unchecked")
  const { intent } = prepared
  expect([Object.isFrozen(intent), intent.body, Reflect.set(intent, "idempotencyKey", "other")]).toEqual([true, '{"actionId":"treasury.reconcile_count","ids":{"count":"c1"},"input":{"counted":"1.00"}}', false])
  const outcomes = [await client.submit(reconcile, intent.intentId, call("2.00")), await client.submit(reconcile, intent.intentId, call("1.00")), await client.submit(reconcile, intent.intentId, call("1.00")), await state.submit(call("2.00"), state.proof, { idempotencyKey: intent.idempotencyKey }), await client.submit(reconcile, intent.body as never, call("1.00"))]
  expect(outcomes.map((outcome) => (outcome.ok ? outcome.status : outcome.refusal.code))).toEqual(["norn.intent.mismatch", "committed", "replayed", "norn.intent.key_reused", "norn.intent.unknown"])
  expect(sent.map((request) => request.body)).toEqual([0, 1].map(() => ({ input: { ids: { count: "c1" }, input: { counted: "1.00" } }, idempotencyKey: intent.idempotencyKey })))
})

test("a bare row decodes a marked property as revealed or wrapped-masked; an unmasked invalid value fails closed", () => {
  const wrapped = { masked: true, markings: blind, revealable: true, mode: "redacted", projected: "[REDACTED]" } as const
  for (const [variance, expected] of [["4.50", revealed("4.50")], [wrapped, wrapped], [{ masked: true, mode: "bogus" }, null], [{ masked: true, markings: blind, revealable: false, extra: 1 }, null], ["[REDACTED]", null], [4.5, null], [{ masked: false, value: "1.00" }, null]] as const) {
    expect<unknown>(Count.decode({ band: "exact", variance })).toEqual(expected === null ? { ok: false, pointer: "/variance", expected: DEC } : { ok: true, value: { band: "exact", variance: expected } })
  }
  expect([Count.decode({ band: "x", variance: "1.00" }).ok, Count.decode("row").ok, objectDecoder("a.B", {}).markings, isMasked(revealed(1)), isMasked(wrapped)]).toEqual([false, false, {}, false, true])
})

test("an envelope masks a marked property in every mode without checking its projection; an unmasked bad value errors", async () => {
  const mask = (mode: string, revealable = false) => ({ variance: { mode, markings: blind, revealable } })
  const cases = [
    [{ variance: "[REDACTED]" }, mask("redacted"), [], { masked: true, markings: blind, mode: "redacted", revealable: false, projected: "[REDACTED]" }],
    [{ variance: null }, mask("null", true), [], maskedValue(blind, true, "null")],
    [{ variance: "p_7f3a" }, mask("pseudonym"), [], maskedValue(blind, false, "pseudonym", "p_7f3a")],
    [{}, mask("refuse"), [], maskedValue(blind, false, "refuse")],
    [{}, {}, ["variance"], maskedValue(blind, false, "refuse")],
    [{ variance: "2.00" }, {}, [], revealed("2.00")],
    [{ variance: "[REDACTED]" }, {}, [], `/variance must be ${DEC}`],
    [{ variance: { masked: true, markings: blind, revealable: false } }, {}, [], `/variance must be ${DEC}`],
  ] as const
  const records = cases.map(([values, masked, withheldProperties], index) => ({ objectType: "treasury.CashCount", id: `c${index}`, version: 1, values: { band: "exact", ...values }, withheld: false, withheldProperties, masked }))
  const { client } = host([[200, { objectType: "treasury.CashCount", records, quarantineCount: 0, next: null }]])
  const floor = parseDecimal("2.00")
  const listed = await client.list(Count, { filter: floor === null ? [] : [{ property: "variance", op: "gte", value: floor }] })
  expect<unknown>(listed.ok && listed.page.items.map(({ state }) => (state.status === "ready" ? state.row.variance : state.error))).toEqual(cases.map((entry) => entry[3]))
})

test("an action caller carries its consumption, required confirmation and sorted refusal codes", () => {
  const meta = [[undefined, "unrestricted", "none"], [{ consumption: "affine", requiredConfirmation: "click" }, "affine", "click"], [{ consumption: "linear" }, "linear", "none"], [{ requiredConfirmation: "typed" }, "unrestricted", "typed"]] as const
  for (const [given, consumption, requiredConfirmation] of meta) {
    const caller = actionCaller("a.close", { item: "a.Item" }, {}, { "a.short": {}, "a.busy": {} }, given)
    expect([caller.consumption, caller.requiredConfirmation, caller.refusalCodes]).toEqual([consumption, requiredConfirmation, ["a.busy", "a.short"]])
  }
})
