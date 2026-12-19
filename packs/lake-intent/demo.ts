import assert from "node:assert/strict"
import { propose, retain, evidenceInput } from "./adapter/review.ts"
import { cell } from "./cell.ts"
import { scope, message, preview, transfers } from "./inbox.ts"
import { tasks } from "./draft.ts"
import { clef, classify } from "./adapter/decide.ts"
import { suggest } from "./adapter/phrases.ts"
import { resolver, scopedReader } from "./adapter/resolve.ts"

const sample = message("I sent Ahmed 5k for site expenses")
const records = new Map([["m1", sample]])
const grants = new Map([["m1", structuredClone(transfers)]])
const read = scopedReader(scope, records, grants, true)
const adapter = resolver(read)
const plan = adapter.inspect(scope, "m1")
assert.equal(plan.reason, "ambiguous")
assert.deepEqual(
  plan.options.map((x) => x.id),
  ["east", "west"],
)
assert(!("graph" in plan))
assert.deepEqual(adapter.inspect(scope, "m1"), plan)
for (const field of Object.keys(scope)) {
  assert.throws(() => adapter.inspect({ ...scope, [field]: "other" }, "m1"), /Unavailable/)
}
assert.equal(preview(message("Ahmed")).reason, "insufficient")
assert.equal(preview(message("Ahmed 50000")).reason, "insufficient")
assert.equal(preview(message("Ahmed east 50000")).reason, "insufficient")
assert.equal(preview(message("Ahmed east -5000")).reason, "insufficient")
assert.equal(preview(message("east 5000")).reason, "insufficient")
assert.equal(preview(message("Ahmed 5k east or west")).reason, "conflict")
assert.equal(preview(message("Ahmed 5k east")).reason, "review")
assert.equal(preview(message("Other")).reason, "unresolved")
assert.equal(resolver(scopedReader(scope, records, grants, false)).inspect(scope, "m1").reason, "narrow")
const long = preview(message("Ahmed 5k".padEnd(32001)))
assert.equal(long.reason, "ambiguous")
assert.equal(long.phraseStatus, "input_too_long")
assert.deepEqual(long.decisions, {})
const choose = () => adapter.select(scope, "m1", plan.revision, "east")
assert.throws(() => adapter.select(scope, "m1", plan.revision, "unseen"), /Clarification/)
grants.delete("m1")
assert.throws(choose, /Unavailable/)
grants.set("m1", transfers.slice(1))
assert.throws(choose, /Stale/)
grants.set("m1", transfers)
records.set("m1", message("replaced"))
assert.throws(choose, /conflict/)
records.set("m1", sample)
const selected = choose()
const { selection } = selected
assert.equal(selection.observation, plan.id)
const wide = message("Ahmed" + "　".repeat(11000) + "site 5000")
const targetWithPhrase = {
  ...transfers[0]!,
  signals: [
    { field: "name", values: ["Ahmed site"] },
    { field: "amount", values: ["5000"] },
  ],
}
const wideAdapter = resolver(
  scopedReader(scope, new Map([["m1", wide]]), new Map([["m1", [targetWithPhrase]]]), true),
)
const widePlan = wideAdapter.inspect(scope, "m1")
assert.equal(widePlan.reason, "review")
assert.throws(
  () => evidenceInput(wideAdapter.select(scope, "m1", widePlan.revision, targetWithPhrase.id)),
  /Split evidence/,
)
assert.deepEqual(
  selection.anchors.map((a) => a.quote),
  ["Ahmed", "5k"],
)
console.log("Scoped replay, stale grants and conflicts checked. Two matches. Simulated reviewer chose east.")

const leave = preview(message("I want to take time off next weekend"))
assert.deepEqual(leave.dates, [
  { start: "2026-12-18", end: "2026-12-19" },
  { start: "2026-12-25", end: "2026-12-26" },
])
assert.equal(suggest(tasks, "Can I take time o", true).intent?.choice, "leave")
const outage = preview(message("All customers can't sign in"))
assert.deepEqual(
  Object.values(outage.decisions).map((d) => d.choice),
  ["help", "urgent", "accounts"],
)
assert.equal(suggest(tasks, "no rush but everyone is blocked").priority?.choice, null)
console.log("Leave requires dates", leave.dates, "Access incident suggests help, urgent, accounts.")

const mock = async (choice: string, urgent: number, routine: number) =>
  clef(
    async (model, body) => {
      assert.equal(model, "@cf/cloudflare/clef-omni")
      assert.equal(body.questions.priority?.type, "choice")
      return {
        answers: { priority: { choice, confidence: 0.9, probabilities: { urgent, routine, other: 0 } } },
      }
    },
    "synthetic",
    { priority: tasks.priority },
    "synthetic",
  )
assert.equal((await mock("urgent", 0.9, 0.1)).priority?.choice, "urgent")
assert.equal((await mock("urgent", 0.5, 0.5)).priority?.choice, null)
await assert.rejects(mock("unlisted", 0.9, 0.1))
await assert.rejects(mock("urgent", 1.5, -0.5))
let calls = 0
const predict = async (_id: string, body: { state: string }) => {
  calls++
  assert.equal(body.state, "Sent [amount]")
  return {
    answers: {
      priority: { choice: "other", confidence: 0.9, probabilities: { routine: 0, urgent: 0.1, other: 0.9 } },
    },
  }
}
await assert.rejects(
  classify(adapter, scope, "m1", () => undefined, predict),
  /Unavailable/,
)
assert.equal(calls, 0)
const prediction = await classify(
  adapter,
  scope,
  "m1",
  (_principal, id, digest) => {
    assert.equal(id, plan.id)
    assert.equal(digest, sample.digest)
    return { revision: "mock/1", tasks: { priority: tasks.priority }, state: "Sent [amount]" }
  },
  predict,
)
assert.equal(prediction.decisions.priority?.choice, null)
assert.equal(prediction.revision, plan.revision)
assert.equal(calls, 1)
console.log("Model response checks passed using synthetic replies.")

await cell(async (request, transport, { restart }) => {
  const { version } = await request("/v1/definitions")
  assert(typeof version === "number")
  grants.set("m1", [])
  const unlinked = await retain(adapter, transport, scope, "m1")
  assert.equal(unlinked.plan.reason, "unresolved")
  assert.equal(unlinked.plan.id, plan.id)
  assert.throws(choose, /Stale/)
  assert.equal(((await transport.load("inbox.Observation", plan.id)) as { version: number }).version, 1)
  const revealPath = "/v1/objects/inbox.Observation/" + plan.id + "/reveal"
  const expected = {
    observation_id: plan.id,
    source_system: sample.source,
    observable_property: "content",
    occurred_at: sample.occurredOn,
    observed_at: sample.recordedAt,
    payload_digest: sample.digest,
  }
  for (const [property, value] of Object.entries(expected)) {
    const purpose = "Scoped observation review"
    const result = await request(revealPath, { property, purpose, idempotencyKey: "read-" + property })
    assert(typeof result.value === "string")
    const actual = property.endsWith("_at") ? new Date(result.value).toISOString() : result.value
    assert.equal(actual, value, "Incorrect observation " + property)
  }
  const hidden = await request(
    revealPath,
    { property: "payload_digest", purpose: "Scoped observation review", idempotencyKey: "hidden-digest" },
    "observer",
  )
  assert.equal(hidden.code, "authz.denied")
  assert(!("value" in hidden))
  const changedSource = resolver(
    scopedReader(scope, new Map([["m1", message("different source")]]), grants, true),
  )
  await assert.rejects(retain(changedSource, transport, scope, "m1"), /Observation refused/)
  grants.set("m1", transfers)
  const replay = await retain(resolver(read), transport, scope, "m1")
  assert.equal(replay.receipt, unlinked.receipt)
  assert.equal(replay.plan.reason, "ambiguous")
  assert.equal(replay.plan.revision, plan.revision)
  console.log("Previously unresolved source reused its receipt when candidates arrived.")
  const target = selection.chosen.id
  const registered = await request("/v2/actions/inbox.register", {
    ids: { target },
    input: { id: target, title: selection.chosen.label },
    idempotencyKey: "register",
  })
  assert.equal(registered.ok, true)
  const stage = evidenceInput(selected)
  const path = "/v2/actions/inbox.stage"
  const denied = await request(path, stage, "observer")
  assert.equal(denied.ok, false)
  assert.equal((denied.refusal as { code: string }).code, "action.permission_denied")
  const review = (definitionsVersion: number) =>
    propose(adapter, transport, scope, { ref: "m1", revision: plan.revision, target, definitionsVersion })
  const before = await transport.load("inbox.Target", target)
  const wrong = adapter.select(scope, "m1", plan.revision, "west")
  assert.notEqual(wrong.id, selected.id)
  const refused = await propose(adapter, transport, scope, {
    ref: "m1",
    revision: plan.revision,
    target: "west",
    definitionsVersion: version + 1,
  })
  assert(!refused.ok && "evidenceId" in refused && refused.evidenceId === wrong.id && refused.receipt)
  const result = await review(version)
  assert(result.ok)
  const receipt = await request(path, stage)
  assert.equal(receipt.receiptHash, result.receipt)
  assert.equal(receipt.ok, true)
  assert.match(String(receipt.receiptHash), /^sha256:[a-f0-9]{64}$/)
  assert.deepEqual(await request(path, stage), receipt)
  const changed = await request(path, { ...stage, input: { ...stage.input, selection: "changed" } })
  assert.equal(changed.ok, false)
  assert.equal((changed.refusal as { code: string }).code, "action.idempotency_conflict")
  const stale = await review(version + 1)
  assert(!stale.ok && "refusal" in stale)
  assert.equal(stale.refusal.code, "definitions.version_conflict")
  assert("receipt" in stale && stale.receipt === result.receipt)
  assert.deepEqual(await review(version), result)
  assert.deepEqual(result.target, {
    objectType: "inbox.Target",
    key: target,
    version: Number(selection.chosen.revision),
  })
  assert.equal(result.digest, sample.digest)
  assert.deepEqual(await transport.load("inbox.Target", target), before)
  console.log(
    "Signed cell refused observer, changed replay and stale definitions. Same receipt on retry.",
    receipt.receiptHash,
  )
  const restored = await restart()
  assert.deepEqual(await request(path, stage), receipt)
  assert.equal((await retain(resolver(read), restored.reviewer, scope, "m1")).receipt, unlinked.receipt)
  assert.deepEqual(await restored.reviewer.load("inbox.Target", target), before)
  const unauthorized = await request(path, stage, "requester")
  assert.equal(unauthorized.ok, false)
  assert.equal((unauthorized.refusal as { code: string }).code, "action.permission_denied")
  console.log("Review proposed", result.target, "Target unchanged after restart.")
})
