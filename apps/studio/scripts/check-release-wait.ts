import assert from "node:assert/strict"
import { throughRelease } from "../exact/release-wait.ts"
import type { Send } from "../exact/work-session.ts"

const pinOf = (person: string, revision: string, roles = ["member"]) => JSON.stringify(["user:" + person, "org", "env", roles, revision, "session", true, false])
const me = { principal: "user:sam", organization: { id: "org" }, environmentId: "env", roles: ["member"], sessionPin: "session" }
let cases = 0, clock = 0

async function run(answer: (at: number) => Response, own = answer) {
  const start = clock += 100_000
  let reads = 0
  const send: Send = async path => (path === "/api/me" ? own : answer)(clock - start)
  const pin = pinOf("sam", "one")
  const shown = await throughRelease(send, pin, async listen => {
    reads++
    const account = await listen("/api/me", {}), body = account.ok ? await account.json() as { revision: string; principal: string; roles: string[] } : null
    if (!body || pinOf(body.principal.slice(5), body.revision, body.roles) !== pin) throw Error("Workspace changed")
    return (await listen("/api/host/v1/objects/a.B", {})).ok
  }, ok => !ok, () => clock, async ms => { clock += ms }).catch(() => false)
  cases++
  return { shown, reads, clock: clock - start }
}

const same = () => Response.json({ ...me, revision: "one" })
const stale = () => Response.json({ status: "stale" }, { status: 409 })
for (let length = 0; length <= 40_000; length += 500) {
  const held = await run(at => at < length ? stale() : Response.json({}), same)
  if (length <= 30_000 || length > 32_000) assert.equal(held.shown, length <= 30_000, "a release of " + length + " ms")
  assert(held.clock <= 32_000)
}
for (const refusal of [() => new Response(null, { status: 403 }), () => Response.json({ status: "inactive" }, { status: 403 }), () => new Response(null, { status: 401 }),
  () => new Response(null, { status: 503 }), () => Response.json({ code: "object.snapshot_moved" }, { status: 409 }), () => Response.json({ status: "busy" }, { status: 409 })])
  assert.deepEqual(await run(refusal, same), { shown: false, reads: 1, clock: 0 })
for (const change of [{ principal: "user:kim" }, { roles: [] }, { roles: ["member", "chair"] }, { sessionPin: "other" }, { organization: { id: "other" } }, { standing: "inactive" }, { environmentId: "other" }])
  assert.deepEqual(await run(same, () => Response.json({ ...me, revision: "two", ...change })), { shown: false, reads: 1, clock: 0 })
for (let length = 500; length <= 20_000; length += 500) {
  const taken = await run(stale, at => at < length ? same() : Response.json({ ...me, revision: "two", roles: [] }))
  assert.equal(taken.shown, false)
  assert(taken.clock < length + 2_000, "a role taken away ends the wait")
}
let turns = 0
const older = throughRelease(async () => stale(), pinOf("sam", "one"), async send => (await send("/api/me", {})).ok, ok => !ok, () => clock, async () => {
  if (!turns++) await throughRelease(async () => same(), pinOf("sam", "two"), async send => (await send("/api/me", {})).ok, ok => !ok)
})
assert.equal(await older, false)
assert.equal(turns, 1, "a newer page ends the older wait")
console.log("release wait: " + cases + " cases, loading only while a release arrives; refusals, other people and changed roles end it at once")
