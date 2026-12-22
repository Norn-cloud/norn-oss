import { test } from "bun:test"
import { deepStrictEqual, ok } from "node:assert/strict"
import { installedAction } from "../exact/installed.ts"
import { csvHeader, planReceivables } from "../exact/receivables-import.ts"
import { receivables } from "../exact/receivables.ts"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import { importData } from "../exact/work-import.ts"
import type { WorkPage } from "../exact/work-pages.ts"
import { workSession, type Send } from "../exact/work-session.ts"
import { Arbitrary, between, checkProperty, constantFrom, Effect, literals } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 200) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.promise(async () => holds(value)), { runs })), 60_000)

const flag = literals([true, false])
const fault = constantFrom(["none", "none", "none", "before", "after", "500", "502", "503", "504", "408", "receipt", "garbled"])
const faults = Arbitrary.array(fault, { minLength: 1, maxLength: 12 })
const hash = "sha256:" + "a".repeat(64)

function cell(plan: readonly string[]) {
  const commits = new Map<string, { action: string; body: string; ids: Record<string, string>; input: Record<string, unknown> }>(), sent: string[] = []
  let step = 0
  const act: Send = async (path, init) => {
    const body = String(init.body), { ids, input, idempotencyKey } = JSON.parse(body) as { ids: Record<string, string>; input: Record<string, unknown>; idempotencyKey: string }
    const [, action = "", check] = /\/v2\/actions\/([^/?]+)(\/preflight)?/.exec(path) ?? [], known = commits.get(idempotencyKey)
    const refuse = (code: string, status = 409) => Response.json({ format: "norn/refusal@2", code, retryable: false }, { status })
    if (known && known.body !== body) return refuse("commit.v2.replay_mismatch")
    if (check) return known ? refuse("commit.v2.replayed") : Response.json({ ok: true })
    sent.push(body)
    const now = plan[step++ % plan.length]!
    if (now === "before") throw new TypeError("offline")
    if (/^\d/.test(now) && Number(now) % 2) return refuse("busy", Number(now))
    if (!known) commits.set(idempotencyKey, { action, body, ids, input })
    if (now === "after") throw new TypeError("offline")
    if (/^\d/.test(now)) return refuse("host.timeout", Number(now))
    if (now === "garbled") return new Response("<html>", { status: 200 })
    return Response.json({ ok: true, output: {}, ...now === "receipt" ? {} : { receiptHash: hash } })
  }
  return { act, commits, sent }
}

law("pressing a step again after a lost answer records it once and never claims more than the receipt proves", Arbitrary.all({ faults, presses: between(1, 6) }), async made => {
  const { act, commits, sent } = cell(made.faults)
  for (let press = 0; press < made.presses; press++) {
    const before = sent.length, answer = await installedAction(act, "shop.pay", { order: "o1" }, { amount: 5 }, "intent")
    deepStrictEqual(sent.length, before + 1)
    ok(answer.kind === "committed" || answer.kind === "unknown")
    if (answer.kind === "committed") deepStrictEqual([commits.size, answer.receipt], [1, hash])
    deepStrictEqual(answer.kind === "committed", made.faults[press % made.faults.length] === "none")
  }
  deepStrictEqual(new Set(sent).size, 1)
  ok(commits.size <= 1)
})

law("a check that fails sends nothing", Arbitrary.all({ status: literals([400, 403, 408, 409, 500, 502, 503, 504]), code: literals(["busy", "commit.v2.replayed", "commit.v2.replay_mismatch", "action.permission_denied", "action.receipt_unavailable"]) }), async ({ status, code }) => {
  const paths: string[] = []
  const answer = await installedAction(async path => { paths.push(path); return path.endsWith("/preflight") ? Response.json({ format: "norn/refusal@2", code, retryable: false }, { status })
    : Response.json({ ok: true, output: {}, receiptHash: hash }) }, "shop.pay", { order: "o1" }, {}, "intent")
  const uncertain = status === 408 || status >= 500 || code === "action.receipt_unavailable", replay = !uncertain && code === "commit.v2.replayed"
  deepStrictEqual([answer.kind, paths.length], [uncertain ? "unknown" : replay ? "committed" : "refused", replay ? 2 : 1])
  if (answer.kind === "committed") ok(answer.replayed)
})

const type = "receivables.Receivable"
const page: WorkPage = { id: "receivables", title: "Receivables", size: 12, source: type, definition: "a".repeat(64), accent: "indigo", bindings: [
  { action: "receivables.request_evidence", scope: "record", after: "record", roles: ["collector"], ids: ["receivable", "request"], inputs: [{ name: "request_code", kind: "text" }, { name: "reason", kind: "text" }] },
  { action: "receivables.open_receivable", scope: "import", after: "queue", roles: ["collector"], ids: ["receivable"], inputs: ["order_ref", "customer", "account_ref", "currency"].map(name => ({ name, kind: "text" as const })).concat([{ name: "amount_minor", kind: "int" as never }]) },
] }
const me = { operations: true, principal: "user:sam", clock: { date: "2026-03-01", timezone: "UTC", asOf: "2026-03-01T10:00:00.000Z" }, organization: { id: "one" }, user: { id: "sam" }, roles: ["collector"], environmentId: "main",
  revision: "1", sessionPin: "s", practice: false, operationPages: [page] }
const { pin } = workSession(me, [receivables])

function workspace(plan: readonly string[], opened: boolean) {
  const { act, commits, sent } = cell(plan), profile = { ...me }
  const send: Send = async (path, init) => {
    if (path === "/api/me") return Response.json(profile)
    if (path.includes("/v2/actions/")) return act(path, init)
    const objectType = new URL(path, "http://localhost").pathname.split("/").at(-1)!, of = (action: string) => [...commits.values()].filter(entry => entry.action === "receivables." + action)
    const record = (id: string, values: Record<string, unknown>) => ({ id, objectType, version: 1, scope: "one/main", withheld: false, withheldProperties: [], values })
    const records = objectType === type ? [...opened ? [record("ORD-1", { order_ref: "ORD-1", customer: "C", account_ref: "A", currency: "USD", amount_minor: 900, received_minor: 0, reported_minor: 300, report_reference: "P", status: "open" })] : [],
      ...of("open_receivable").map(({ ids, input }) => record(ids.receivable!, { ...input, received_minor: 0, reported_minor: 0, report_reference: "", status: "open" }))]
      : objectType === "receivables.EvidenceRequest" ? of("request_evidence").map(({ ids, input }) => record(ids.request!, { ...input, order_ref: "ORD-1", status: "open", requested_at: "2026-03-01T09:00:00.000Z", requested_by: "user:sam" })) : []
    return Response.json({ objectType, records, next: null, quarantineCount: 0, total: { count: records.length, approximate: false } })
  }
  return { send, commits, sent, profile }
}

law("a step needs a fresh check, the same person and the same record, and one approval records at most one step",
  Arbitrary.all({ faults, proof: literals(["good", "good", "forged", "old"]), leaves: flag, presses: between(1, 4) }), async made => {
    const { send, commits, sent, profile } = workspace(made.faults, true)
    const { stamp, offers } = await loadQueue(send, [receivables], page.id, pin, "ORD-1", "", 0, "all")
    deepStrictEqual(offers.map(offer => offer.id), ["request_evidence"])
    const step = [page.id, pin, "ORD-1", "request_evidence", ""] as const
    const ready = await prepareStep(send, [receivables], ...step, stamp)
    deepStrictEqual([ready.status, sent.length], ["ready", 0])
    if (made.leaves) profile.sessionPin = "other"
    const proof = made.proof === "good" ? ready.proof : made.proof === "old" ? stamp : "0".repeat(64)
    for (let press = 0; press < made.presses; press++) {
      const answer = await submitStep(send, [receivables], ...step, proof)
      if (made.leaves || made.proof !== "good") deepStrictEqual([answer.status, sent.length], ["stale", 0])
      else if (!press) deepStrictEqual(sent.length, 1)
      if (answer.receipt) deepStrictEqual(commits.size, 1)
    }
    ok(commits.size <= 1 && new Set(sent).size <= 1)
  }, 120)

law("importing the same file again records each order once, whatever the network does", Arbitrary.all({ faults: Arbitrary.array(fault, { minLength: 1, maxLength: 6 }), orders: Arbitrary.array(Arbitrary.all({ at: between(1, 4), amount: between(1, 900) }), { minLength: 1, maxLength: 5 }) }), async made => {
  const { send, commits, sent } = workspace([...made.faults, "none"], false)
  const text = [csvHeader, ...made.orders.map(order => ["order", "ORD-" + order.at, "C", "A", "USD", order.amount + ".00", "", "", "", "", ""].join(","))].join("\n")
  const run = (approval: string) => importData(send, [{ ...receivables, planImport: planReceivables }], page.id, pin, text, false, approval)
  deepStrictEqual([(await run("forged")).outcome, commits.size], ["failed", 0])
  for (let round = 0; round < 40; round++) {
    const before = commits.size, review = await run("")
    deepStrictEqual(commits.size, before)
    if (!review.ready) break
    const done = await run(review.proof)
    ok(done.created <= commits.size - before)
  }
  const intent = (body: string) => JSON.stringify([JSON.parse(body).ids, JSON.parse(body).input])
  deepStrictEqual(new Set(sent).size, new Set(sent.map(intent)).size)
  const first = new Map(made.orders.toReversed().map(order => ["ORD-" + order.at, order.amount * 100]))
  deepStrictEqual([...commits.values()].map(entry => entry.ids.receivable).sort(), [...first.keys()].sort())
  for (const { ids, input } of commits.values()) ok(made.orders.some(order => "ORD-" + order.at === ids.receivable && order.amount * 100 === input.amount_minor))
}, 60)
