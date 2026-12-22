import { Database } from "bun:sqlite"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { Arbitrary, Effect, checkProperty, constantFrom, literals } from "../../tools/norn-ts/test/property.ts"
import { resolver, scopedReader } from "./adapter/resolve.ts"
import { evidenceInput, propose, retain } from "./adapter/review.ts"
import { inferenceDigest, schema, scopedInbox } from "./adapter/scoped.ts"
import { cell } from "./cell.ts"
import { message, scope, tasks, transfers } from "./inbox.ts"

const flag = literals([true, false])
const text = "I sent Ahmed 5k for site expenses"
const target = literals(["east", "west"])
const register = async (transport: Parameters<Parameters<typeof cell>[0]>[1]) => {
  for (const { id, label } of transfers) assert((await transport.submit("inbox.register", { ids: { target: id }, input: { id, title: label }, idempotencyKey: `register-${id}` })).ok)
}

const access = Arbitrary.all({
  asked: literals(["same", "same", "same", "org", "environment", "tenant", "actor"]), granted: literals(["asked", "asked", "asked", "other", "none"]),
  role: literals(["reviewer", "reviewer", "reviewer", "observer"]), expired: literals([false, false, false, true]),
  east: flag, west: flag, revision: literals(["1", "1", "1", "2"]), pick: target, stale: flag,
  egress: literals(["exact", "exact", "exact", "none", "other text", "fewer tasks"]),
  during: literals(["nothing", "nothing", "someone else", "revoked", "expired", "candidates", "replaced"]),
})
test("a person reaches only what was granted to them, for as long as it is granted", () => cell(async (request, transport, { baseUrl, bearer }) => {
  await retain(resolver(scopedReader(scope, new Map([["m1", message(text)]]), new Map([["m1", []]]), true)), transport, scope, "m1")
  await register(transport)
  const { version } = await request("/v1/definitions")
  assert(typeof version === "number")
  const loaded = () => Promise.all(transfers.map(({ id }) => transport.load("inbox.Target", id)))
  const before = await loaded()
  await Effect.runPromise(checkProperty("access follows the grant", access, world => Effect.promise(async () => {
    using db = new Database(":memory:")
    db.run("PRAGMA foreign_keys=ON")
    db.exec(schema)
    const principal = world.asked === "same" ? scope : { ...scope, [world.asked]: "different" }
    const chosen = transfers.filter(({ id }) => id === "east" ? world.east : world.west)
    const digest = { exact: inferenceDigest(text, tasks), none: null, "other text": inferenceDigest(`${text}.`, tasks), "fewer tasks": inferenceDigest(text, { intent: tasks.intent }) }[world.egress]
    const grant = ({ org, environment, tenant, actor }: typeof scope, expires: number) => {
      db.run("INSERT INTO observation_access VALUES (?,?,?,?,?,?,?,?,unixepoch()+?)", [org, environment, tenant, actor, "m1", JSON.stringify(message(text)), 1, digest, expires])
      for (const { id, signals } of chosen) db.run("INSERT INTO candidate_access VALUES (?,?,?,?,?,?,?,?)", [org, environment, tenant, actor, "m1", id, world.revision, JSON.stringify(signals)])
    }
    if (world.granted !== "none") grant(world.granted === "asked" ? principal : { ...principal, actor: "someone" }, world.expired ? 0 : 120)
    const inbox = scopedInbox(db, { principal, baseUrl, bearer: bearer(world.role) })
    const reachable = world.asked === "same" && world.granted === "asked" && world.role === "reviewer" && !world.expired && (chosen.length === 0 || world.revision === "1")
    let sent = 0
    const predict = () => inbox.predict("m1", tasks, async (_model, body) => {
      sent++
      assert.equal(body.state, text)
      assert(transfers.every(({ label }) => !JSON.stringify(body).includes(label)))
      if (world.during === "someone else") grant({ ...scope, actor: "someone" }, 120)
      if (world.during === "revoked") db.run("DELETE FROM observation_access")
      if (world.during === "expired") db.run("UPDATE observation_access SET expires=unixepoch()")
      if (world.during === "candidates") db.run("DELETE FROM candidate_access")
      if (world.during === "replaced") db.run("UPDATE observation_access SET source=?", [JSON.stringify(message("replaced"))])
      return { answers: Object.fromEntries(Object.entries(body.questions).map(([name, { criteria }]) => [name, {
        choice: "other", confidence: 1, probabilities: Object.fromEntries(Object.keys(criteria).map(choice => [choice, choice === "other" ? 1 : 0])),
      }])) }
    })
    if (!reachable) {
      await assert.rejects(inbox.inspect("m1"), /Unavailable/)
      await assert.rejects(inbox.review("m1", "any", world.pick, version), /Unavailable/)
      await assert.rejects(predict(), /Unavailable/)
      assert.equal(sent, 0)
      return
    }
    const plan = await inbox.inspect("m1")
    assert.deepEqual(plan.options.map(({ id }) => id), chosen.map(({ id }) => id))
    const review = inbox.review("m1", plan.revision, world.pick, world.stale ? version + 1 : version)
    if (chosen.some(({ id }) => id === world.pick)) assert.equal((await review).ok, !world.stale)
    else await assert.rejects(review, /Clarification/)
    const harmless = world.during === "nothing" || world.during === "someone else" || world.during === "candidates" && chosen.length === 0
    if (world.egress === "exact" && harmless) assert.equal((await predict()).revision, plan.revision)
    else await assert.rejects(predict(), /Unavailable/)
    assert.equal(sent, world.egress === "exact" ? 1 : 0)
  }), { runs: 120 }))
  assert.deepEqual(await loaded(), before)
}), 120_000)

const step = Arbitrary.all({ act: literals(["stage", "stage as observer", "stage changed", "review", "review stale", "observe", "observe replaced", "reveal", "reveal as observer"]), pick: target, field: constantFrom(["observation_id", "source_system", "observable_property", "payload_digest", "digest", "occurred_at", "observed_at"]) })
test("a draft is kept once, and no retry, stale pin or other role changes it", () => cell(async (request, transport) => {
  await register(transport)
  const { version } = await request("/v1/definitions")
  assert(typeof version === "number")
  const loaded = () => Promise.all(transfers.map(({ id }) => transport.load("inbox.Target", id)))
  const before = await loaded()
  let made = 0
  await Effect.runPromise(checkProperty("every order keeps one receipt per draft", Arbitrary.array(step, { minLength: 1, maxLength: 8 }), steps => Effect.promise(async () => {
    const source = { ...message(text), record: `record-${++made}` }
    const open = (observation: typeof source) => resolver(scopedReader(scope, new Map([["m1", observation]]), new Map([["m1", transfers]]), true))
    const adapter = open(source)
    const plan = adapter.inspect(scope, "m1")
    const receipts = new Map<string, unknown>()
    const once = (name: string, receipt: unknown) => {
      assert.match(String(receipt), /^sha256:[a-f0-9]{64}$/)
      assert.equal(receipts.get(name) ?? receipt, receipt)
      receipts.set(name, receipt)
    }
    once("observed", (await retain(adapter, transport, scope, "m1")).receipt)
    const known: Record<string, string> = { observation_id: plan.id, source_system: source.source, observable_property: "content", payload_digest: source.digest, digest: source.digest, occurred_at: source.occurredOn, observed_at: source.recordedAt }
    let reads = 0
    for (const { act, pick, field } of steps) {
      const draft = evidenceInput(adapter.select(scope, "m1", plan.revision, pick))
      const stage = (body: unknown, role?: string) => request("/v2/actions/inbox.stage", body, role)
      const refusal = (reply: Record<string, unknown>) => {
        assert.equal(reply["ok"], false)
        return reply["refusal"] as { code: string }
      }
      if (act === "stage") once(pick, (await stage(draft))["receiptHash"])
      if (act === "stage as observer") assert.equal(refusal(await stage(draft, "observer")).code, "action.permission_denied")
      if (act === "stage changed" && receipts.has(pick)) assert.equal(refusal(await stage({ ...draft, input: { ...draft.input, selection: "changed" } })).code, "action.idempotency_conflict")
      if (act === "review" || act === "review stale") {
        const answer = await propose(adapter, transport, scope, { ref: "m1", revision: plan.revision, target: pick, definitionsVersion: act === "review" ? version : version + 1 })
        assert("receipt" in answer && "evidenceId" in answer)
        once(pick, answer.receipt)
        assert.equal(answer.evidenceId, draft.input.id)
        if (act === "review") assert(answer.ok && answer.digest === source.digest && answer.target.key === pick && answer.target.version === 1)
        else assert(!answer.ok && "refusal" in answer && answer.refusal.code === "definitions.version_conflict")
      }
      if (act === "observe") once("observed", (await retain(open(source), transport, scope, "m1")).receipt)
      if (act === "observe replaced") await assert.rejects(retain(open({ ...message(`${text} again`), record: source.record }), transport, scope, "m1"), /Observation refused/)
      if (act === "reveal" || act === "reveal as observer") {
        const answer = await request(`/v1/objects/inbox.Observation/${plan.id}/reveal`, { property: field, purpose: "Scoped observation review", idempotencyKey: `read-${made}-${++reads}` }, act === "reveal" ? "reviewer" : "observer")
        if (act === "reveal") assert.equal(field.endsWith("_at") ? new Date(String(answer["value"])).toISOString() : answer["value"], known[field])
        else assert(answer["code"] === "authz.denied" && !("value" in answer))
      }
    }
  }), { runs: 60 }))
  assert.deepEqual(await loaded(), before)
}), 120_000)
