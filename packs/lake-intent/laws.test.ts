import { test } from "bun:test"
import assert from "node:assert/strict"
import { Arbitrary, Effect, between, checkOracle, checkProperty, constantFrom, literals, matching } from "../../tools/norn-ts/test/property.ts"
import { clef, classify, suggest, weekends } from "./adapter/decide.ts"
import { gateway } from "./adapter/gateway.ts"
import { resolver, scopedReader, type Observation, type Target } from "./adapter/resolve.ts"
import { evidenceInput } from "./adapter/review.ts"
import { message, scope, tasks, transfers } from "./inbox.ts"

const law = <A>(title: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => Promise<void> | void, runs = 200) =>
  test(title, () => Effect.runPromise(checkProperty(title, inputs, value => Effect.promise(async () => { await holds(value) }), { runs })), 60_000)
const flag = literals([true, false])
const filler = matching(/^[b-z]{2,6}$/)
const AMOUNTS = { "5000": true, "5k": true, "5,000": true, "５０００": true, "50000": false, "-5000": false, "": false } as const
const said = Arbitrary.all({ name: flag, east: flag, west: flag, amount: constantFrom(Object.keys(AMOUNTS) as Array<keyof typeof AMOUNTS>), filler, first: flag })
type Said = typeof said extends Arbitrary.Arbitrary<infer Made> ? Made : never
const wording = ({ name, east, west, amount, filler: other, first }: Said) => {
  const words = [name ? "AHMED" : "", east ? "east" : "", west ? "west" : "", amount].filter(Boolean)
  return [other, ...(first ? words : words.reverse()), other].join(" ")
}
const inbox = (source: Observation, targets: readonly Target[], complete = true) => {
  const sources = new Map([["m1", source]]), grants = new Map([["m1", targets]])
  return { sources, grants, ...resolver(scopedReader(scope, sources, grants, complete)) }
}

test("a message is matched only as far as its own words allow", () => Effect.runPromise(checkOracle("the words alone decide the outcome", Arbitrary.all({ said, complete: flag }), {
  oracle: ({ said: words, complete }) => Effect.sync(() => {
    const amount = AMOUNTS[words.amount]
    if (!complete) return "narrow"
    if (words.east && words.west) return "conflict"
    if (!words.name && !amount && !words.east && !words.west) return "unresolved"
    if (!words.name || !amount) return "insufficient"
    return words.east || words.west ? "review" : "ambiguous"
  }),
  subject: ({ said: words, complete }) => Effect.sync(() => inbox(message(wording(words)), transfers, complete).inspect(scope, "m1").reason),
}, { runs: 400 })))

law("a selection holds only for what its reviewer saw, and quotes the message itself", Arbitrary.all({
  said, pick: literals(["east", "west", "north"]), change: literals(["none", "none", "none", "scope", "revoked", "withdrawn", "revised", "replaced"]), field: constantFrom(Object.keys(scope)),
}), ({ said: words, pick, change, field }) => {
  const source = message(wording(words))
  const { sources, grants, inspect, select } = inbox(source, transfers)
  const plan = inspect(scope, "m1")
  assert(!("graph" in plan))
  assert.deepEqual(inspect(scope, "m1"), plan)
  const target = transfers.find(each => each.id === pick)
  if (change === "revoked") grants.delete("m1")
  if (change === "withdrawn") grants.set("m1", transfers.filter(each => each !== target))
  if (change === "revised") grants.set("m1", transfers.map(each => ({ ...each, revision: "2" })))
  if (change === "replaced") sources.set("m1", message(`${wording(words)} again`))
  const choose = () => select(change === "scope" ? { ...scope, [field]: "other" } : scope, "m1", plan.revision, pick)
  assert.throws(() => inspect({ ...scope, [field]: "other" }, "m1"), /Unavailable/)
  if (change === "replaced") assert.throws(() => inspect(scope, "m1"), /conflict/)
  const named = words.name && AMOUNTS[words.amount]
  const open = named && (plan.reason === "ambiguous" || plan.reason === "review" && words[pick === "west" ? "west" : "east"])
  const same = change === "none" || change === "withdrawn" && !target
  if (!open || !target || !same) {
    if (change !== "revised" || plan.options.length > 0) assert.throws(choose, /Unavailable|Stale|Clarification|conflict/)
    return
  }
  const { selection, graph, digest } = choose()
  assert.equal(digest, source.digest)
  assert.equal(selection.observation, plan.id)
  const text = source.segments[0]?.text ?? ""
  for (const anchor of selection.anchors) {
    assert.equal(anchor.quote, text.slice(anchor.start, anchor.end))
    assert(["AHMED", "east", "west", words.amount].includes(anchor.quote))
  }
  assert(graph.claims.every(claim => claim.evidenceDigest === source.digest && claim.confidenceBps === 0))
}, 500)

law("evidence that cannot be kept whole is refused", Arbitrary.all({ gap: between(8000, 14000) }), ({ gap }) => {
  const target: Target = { id: "wide", revision: "1", label: "wide", signals: [{ field: "name", values: ["Ahmed site"] }, { field: "amount", values: ["5000"] }] }
  const { inspect, select } = inbox(message(`Ahmed${"\u3000".repeat(gap)}site 5000`), [target])
  const stage = () => evidenceInput(select(scope, "m1", inspect(scope, "m1").revision, "wide"))
  const size = Buffer.byteLength(JSON.stringify(select(scope, "m1", inspect(scope, "m1").revision, "wide").selection))
  if (size > 32768) assert.throws(stage, /Split evidence/)
  else assert.equal(stage().input.selection.length > gap, true)
}, 40)

const options = Object.entries(tasks.intent.choices).flatMap(([choice, { phrases }]) => phrases.map(phrase => ({ choice, phrase })))
law("a phrase suggests a choice only when no other choice is named", Arbitrary.all({ picks: Arbitrary.array(constantFrom(options), { maxLength: 3 }), filler, cut: between(0, 4) }), ({ picks, filler: other, cut }) => {
  const named = new Set(picks.map(each => each.choice))
  const text = [other, ...picks.flatMap(each => [each.phrase, other])].join(" ")
  assert.equal(suggest(tasks, text)["intent"]?.choice, named.size === 1 ? [...named][0] : null)
  const typed = picks[0]
  if (typed && named.size === 1 && typed.phrase.length - cut >= 3) assert.equal(suggest(tasks, `${other} ${typed.phrase.slice(0, typed.phrase.length - cut)}`, true)["intent"]?.choice, typed.choice)
})

law("the next two weekends start on the right local day", Arbitrary.all({ minutes: between(0, 60 * 24 * 800), east: between(-11, 12), firstDay: between(0, 6) }), ({ minutes, east, firstDay }) => {
  const instant = new Date(Date.UTC(2026, 0, 1) + minutes * 60_000)
  const local = Math.floor((instant.getTime() + east * 3_600_000) / 86_400_000)
  const [first, second] = weekends(instant.toISOString(), `Etc/GMT${east > 0 ? "-" : "+"}${Math.abs(east)}`, firstDay)
  const day = (date: string | undefined) => Date.parse(`${date}T00:00:00Z`) / 86_400_000
  assert.equal(new Date(day(first?.start) * 86_400_000).getUTCDay(), firstDay)
  assert(day(first?.start) >= local && day(first?.start) < local + 7)
  assert.deepEqual([day(first?.end), day(second?.start), day(second?.end)].map(each => each - day(first?.start)), [1, 7, 8])
})

const priority = { priority: tasks.priority }
law("a model answer counts only when it is well formed, clear and strong", Arbitrary.all({
  urgent: between(0, 100), split: between(0, 100), fault: literals(["none", "none", "none", "unlisted", "loser", "sum", "negative", "missing", "extra", "words"]),
}), async ({ urgent, split, fault }) => {
  const routine = Math.floor((100 - urgent) * split / 100)
  const scores = { urgent, routine, other: 100 - urgent - routine }
  const ranked = Object.entries(scores).sort((a, b) => b[1] - a[1])
  const [top, next] = ranked
  assert(top && next)
  const probabilities: Record<string, unknown> = Object.fromEntries(Object.entries(scores).map(([name, score]) => [name, score / 100]))
  if (fault === "sum") probabilities["urgent"] = urgent / 100 + 0.01
  if (fault === "negative") probabilities["urgent"] = -0.5
  if (fault === "missing") delete probabilities["routine"]
  if (fault === "extra") probabilities["more"] = 0
  if (fault === "words") probabilities["urgent"] = String(urgent / 100)
  const choice = fault === "unlisted" ? "unlisted" : fault === "loser" ? ranked[2]?.[0] : top[0]
  const answer = clef(async (_model, body) => {
    assert.deepEqual(Object.keys(body.questions["priority"]?.criteria ?? {}), ["urgent", "routine", "other"])
    return { answers: { priority: { choice, confidence: 0.9, probabilities } } }
  }, "synthetic", priority, "text")
  if (fault !== "none" && !(fault === "loser" && ranked[2]?.[1] === top[1])) return assert.rejects(answer)
  const kept = (await answer)["priority"]?.choice
  const clear = top[1] - next[1] >= 20 && top[1] >= 70 && top[0] !== "other"
  if (top[1] - next[1] !== 20) assert.equal(kept, clear ? top[0] : null)
}, 500)

law("a model sees only what was granted, and its answer counts only while the grant stands", Arbitrary.all({ grant: literals(["given", "none", "revoked", "changed", "source"]), said, state: filler }), async ({ grant, said: words, state }) => {
  const source = message(wording(words))
  const adapter = inbox(source, transfers)
  const before = adapter.inspect(scope, "m1")
  let calls = 0
  let revision = "one"
  const answer = classify(adapter, scope, "m1", (principal, id, digest) => {
    assert.deepEqual([principal, id, digest], [scope, before.id, source.digest])
    return grant === "none" || revision === "" ? undefined : { revision, tasks: priority, state }
  }, async (_model, body) => {
    calls++
    assert.equal(body.state, state)
    assert(transfers.every(target => !JSON.stringify(body).includes(target.label)))
    if (grant === "revoked") revision = ""
    if (grant === "changed") revision = "two"
    if (grant === "source") adapter.grants.set("m1", [])
    return { answers: { priority: { choice: "urgent", confidence: 1, probabilities: { urgent: 1, routine: 0, other: 0 } } } }
  })
  const moved = grant !== "given" && !(grant === "source" && before.options.length === 0)
  if (moved) await assert.rejects(answer, /Unavailable|Stale/)
  else assert.deepEqual([(await answer).decisions["priority"]?.choice, (await answer).revision], ["urgent", before.revision])
  assert.equal(calls, grant === "none" ? 0 : 1)
})

const route = { accountId: "a".repeat(32), gatewayId: "default", token: "example" }
law("the gateway call is private and only a fresh, complete reply is used", Arbitrary.all({
  reply: literals(["good", "good", "unnamed", "cached", "refused", "unsuccessful", "other model", "text", "lost"]), status: between(400, 599), state: matching(/^Q[QZ]{4,8}$/),
}), async ({ reply, status, state }) => {
  const original = globalThis.fetch
  let calls = 0
  globalThis.fetch = (async (url: string, init: RequestInit) => {
    calls++
    assert.equal(url, `https://api.cloudflare.com/client/v4/accounts/${route.accountId}/ai/run/@cf/cloudflare/clef-omni`)
    assert.equal(init.redirect, "error")
    const headers = new Headers(init.headers)
    assert.deepEqual(["authorization", "cf-aig-gateway-id", "cf-aig-skip-cache", "cf-aig-collect-log", "cf-aig-collect-log-payload"].map(name => headers.get(name)), ["Bearer example", "default", "true", "false", "false"])
    assert(!String(init.body).includes(route.token))
    if (reply === "lost") throw new Error(`lost ${state}`)
    if (reply === "refused") return new Response(`private ${state}`, { status })
    if (reply === "text") return new Response(state, { headers: { "cf-aig-request-id": "one" } })
    return Response.json({ success: reply !== "unsuccessful", result: { model: reply === "other model" ? "other" : "clef-omni", answers: { state } } }, {
      headers: { ...(reply === "unnamed" ? {} : { "cf-aig-request-id": "one" }), "cf-aig-cache-status": reply === "cached" ? "hit" : "MISS" },
    })
  }) as unknown as typeof fetch
  try {
    const answer = gateway(route)("@cf/cloudflare/clef-omni", { model: "clef-omni", state, questions: {} })
    if (reply === "good") assert.deepEqual(await answer, { answers: { state } })
    else await assert.rejects(answer, (error: Error) => !error.message.includes(state) && !error.message.includes("private"))
    assert.equal(calls, 1)
  } finally {
    globalThis.fetch = original
  }
})

law("a gateway address or key cannot carry anything else", Arbitrary.all({ field: constantFrom(Object.keys(route) as Array<keyof typeof route>), bad: literals(["", "../", "a b", "a\nb", "a\u0000"]) }), ({ field, bad }) => {
  const make = () => gateway({ ...route, [field]: bad })
  if (field === "token" && bad === "../") assert.doesNotThrow(make)
  else assert.throws(make)
}, 60)
