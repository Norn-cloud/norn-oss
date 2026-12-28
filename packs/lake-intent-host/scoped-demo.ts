import assert from "node:assert/strict"
import { Database } from "bun:sqlite"
import { generated } from "../lake-intent/gateway-demo.ts"
import { cell } from "../lake-intent/cell.ts"
import { message, scope, tasks, transfers } from "../lake-intent/inbox.ts"
import { inferenceDigest, schema, scopedInbox } from "./scoped.ts"
import { resolver, scopedReader } from "../lake-intent/adapter/resolve.ts"
import { retain } from "../lake-intent/adapter/review.ts"
import { configuredGateway } from "../lake-intent/adapter/gateway.ts"

await cell(async (request, transport, { baseUrl, bearer }) => {
  using db = new Database(":memory:")
  db.run("PRAGMA foreign_keys=ON")
  db.exec(schema)
  const session = { principal: scope, baseUrl, bearer: bearer("reviewer") }
  const inbox = scopedInbox(db, session)
  const ref = "m1"
  const text = "I sent Ahmed 5k for site expenses"
  const source = message(text)
  const reader = scopedReader(scope, new Map([[ref, source]]), new Map([[ref, []]]), true)
  await retain(resolver(reader), transport, scope, ref)
  for (const { id, label } of transfers) {
    assert(
      (
        await transport.submit("inbox.register", {
          ids: { target: id },
          input: { id, title: label },
          idempotencyKey: "register-" + id,
        })
      ).ok,
    )
  }
  const grant = (actor: string, index: number, egress: string | null = null) => {
    const { id, revision, signals } = transfers[index]!
    db.run("INSERT OR REPLACE INTO observation_access VALUES (?,?,?,?,?,?,?,?,unixepoch()+120)", [
      scope.org,
      scope.environment,
      scope.tenant,
      actor,
      ref,
      JSON.stringify(source),
      1,
      egress,
    ])
    db.run("INSERT INTO candidate_access VALUES (?,?,?,?,?,?,?,?)", [
      scope.org,
      scope.environment,
      scope.tenant,
      actor,
      ref,
      id,
      revision,
      JSON.stringify(signals),
    ])
  }
  const denied = /Unavailable/
  await assert.rejects(
    inbox.predict(ref, tasks, async () => assert.fail("remote URL"), "https://example.org/a.png"),
    denied,
  )
  grant("second", 1)
  await assert.rejects(inbox.inspect(ref), denied)
  grant(scope.actor, 0)
  for (const field of Object.keys(scope)) {
    await assert.rejects(
      scopedInbox(db, { ...session, principal: { ...scope, [field]: "different" } }).inspect(ref),
      denied,
    )
  }
  await assert.rejects(
    scopedInbox(db, { ...session, principal: { ...scope, actor: "second" } }).inspect(ref),
    denied,
  )
  await assert.rejects(scopedInbox(db, { ...session, bearer: bearer("observer") }).inspect(ref), denied)
  const plan = await inbox.inspect(ref)
  assert.deepEqual(
    plan.options.map((x) => x.id),
    ["east"],
  )
  const { version } = await request("/v1/definitions")
  assert(typeof version === "number")
  await assert.rejects(inbox.review(ref, plan.revision, "west", version), /Clarification/)
  const before = await transport.load("inbox.Target", "east")
  assert((await inbox.review(ref, plan.revision, "east", version)).ok)
  assert.deepEqual(await transport.load("inbox.Target", "east"), before)
  await assert.rejects(
    inbox.predict(ref, tasks, async () => assert.fail("unauthorized inference")),
    denied,
  )
  grant(scope.actor, 0, inferenceDigest(text, tasks))
  await assert.rejects(
    inbox.predict(ref, { intent: tasks.intent }, async () => assert.fail("unauthorized tasks")),
    denied,
  )
  await assert.rejects(
    inbox.predict(ref, tasks, async (_id, body) => {
      db.run("DELETE FROM observation_access")
      return {
        answers: Object.fromEntries(
          Object.entries(body.questions).map(([k, q]) => [
            k,
            {
              choice: "other",
              confidence: 1,
              probabilities: Object.fromEntries(
                Object.keys(q.criteria).map((c) => [c, c === "other" ? 1 : 0]),
              ),
            },
          ]),
        ),
      }
    }),
    denied,
  )
  await assert.rejects(inbox.inspect(ref), denied)
  grant(scope.actor, 0)
  db.run("UPDATE candidate_access SET revision='2'")
  await assert.rejects(inbox.inspect(ref), denied)
  db.run("DELETE FROM candidate_access")
  assert.equal((await inbox.inspect(ref)).reason, "unresolved")
  db.run("UPDATE observation_access SET expires=unixepoch()")
  await assert.rejects(inbox.inspect(ref), denied)
  console.log("Scoped retrieval, signed reveals, selection, egress denial and in-flight revocation passed.")
  if (process.argv.includes("--live") && process.argv.includes("--media")) {
    const run = configuredGateway()
    for (const kind of ["image", "audio", "video"] as const) {
      const sample = generated(kind)
      const uri = Object.values(sample.media ?? {}).flat()[0]
      assert(uri && sample.digest)
      const item = {
        ...message(sample.state),
        record: kind,
        source: kind,
        extractor: "direct/1",
        digest: sample.digest,
        segments: [],
      }
      const inputs = scopedReader(scope, new Map([[kind, item]]), new Map([[kind, []]]), true)
      await retain(resolver(inputs), transport, scope, kind)
      db.run("INSERT INTO observation_access VALUES (?,?,?,?,?,?,?,?,unixepoch()+120)", [
        scope.org,
        scope.environment,
        scope.tenant,
        scope.actor,
        kind,
        JSON.stringify(item),
        1,
        inferenceDigest(sample.state, tasks, uri),
      ])
      const result = await inbox.predict(kind, tasks, run, uri)
      console.log(kind, Object.fromEntries(Object.entries(result.decisions).map(([k, v]) => [k, v.choice])))
    }
  } else if (process.argv.includes("--live")) {
    grant(scope.actor, 0, inferenceDigest(text, tasks))
    const result = await inbox.predict(ref, tasks, configuredGateway())
    console.log(
      "Live decisions",
      Object.fromEntries(Object.entries(result.decisions).map(([k, v]) => [k, [v.choice, v.confidence]])),
    )
  }
})
