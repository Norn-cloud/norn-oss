import assert from "node:assert/strict"
import { overloadWaits, retryOverloaded } from "../exact/overloaded.ts"
import { createWorkspaceTab } from "../exact/workspace-context.ts"

const busy = JSON.stringify({ format: "norn/refusal@2", code: "host.overloaded", message: "too many requests are waiting", retryable: true })
const answers: Record<string, () => Response> = {
  busy: () => new Response(busy, { status: 503 }),
  done: () => Response.json({ ok: true }),
  refused: () => Response.json({ code: "host.overloaded" }, { status: 409 }),
  unavailable: () => Response.json({ code: "host.unavailable" }, { status: 503 }),
  broken: () => new Response("busy", { status: 503 }),
  timeout: () => Response.json({ code: "host.overloaded" }, { status: 504 }),
}
const kinds = [...Object.keys(answers), "lost"]
const tries = overloadWaits.length + 1

for (let busyFor = 0; busyFor <= tries; busyFor++) for (const kind of kinds) for (const method of ["GET", "POST"]) {
  const sent: [string, RequestInit][] = []
  const waited: number[] = []
  const init = { method, headers: { "x-check": kind } }
  const send = retryOverloaded(async (path, given) => {
    sent.push([path, given])
    const now = sent.length <= busyFor ? "busy" : kind
    if (now === "lost") throw Error("lost")
    return answers[now]!()
  }, () => {}, async ms => { waited.push(ms) })
  const last = busyFor >= tries || kind === "busy" ? "busy" : kind
  const expected = last === "busy" ? tries : busyFor + 1
  const answer = await send("/v1/check", init).catch(() => null)
  assert.equal(sent.length, expected)
  assert(sent.every(([path, given]) => path === "/v1/check" && given === init))
  assert.equal(waited.length, expected - 1)
  assert(waited.every((ms, turn) => ms >= overloadWaits[turn]! / 2 && ms <= overloadWaits[turn]!))
  assert.equal(answer === null, last === "lost")
  if (!answer) continue
  const wanted = answers[last]!()
  assert.equal(answer.status, wanted.status)
  assert.equal(await answer.text(), await wanted.text())
}

for (let turn = 1; turn < tries; turn++) {
  const sent: string[] = []
  let asked = 0
  const send = retryOverloaded(async path => { sent.push(path); return answers.busy!() },
    () => { if (++asked === turn) throw Error("no longer wanted") }, async () => {})
  await assert.rejects(send("/v1/check", {}), /no longer wanted/)
  assert.equal(sent.length, turn)
}

const pin = JSON.stringify(["person", "north", "a".repeat(64)])
const legacy = { contextVersion: 0, workspaces: [
  { id: "north", name: "North", active: true, practice: false, managed: false },
  { id: "south", name: "South", active: false, practice: false, managed: false }] }
const account = { user: { id: "person", name: "Person", email: "person@example.invalid" },
  organization: { id: "north", name: "North" }, operations: true, sessionPin: "a".repeat(64) }
type Tab = ReturnType<typeof createWorkspaceTab>
const leavings: Record<string, (tab: Tab) => Promise<unknown>> = {
  restore: tab => tab.restore("other"),
  "sign out": tab => tab.select(pin, ""),
  activate: tab => tab.select(pin, "south"),
}
for (const [name, leave] of Object.entries(leavings)) {
  const sent: string[] = []
  const over = Promise.withResolvers<void>(), pending = Promise.withResolvers<void>()
  const tab = createWorkspaceTab(async path => {
    sent.push(path)
    if (path === "/v1/check") return answers.busy!()
    if (path === "/api/workspaces" || path.startsWith("/api/workspaces?")) return Response.json(legacy)
    if (path === "/api/auth/sign-out" || path.endsWith("/activate")) { pending.resolve(); await over.promise; return Response.json({ success: true }) }
    return name === "restore" ? new Response(null, { status: 401 }) : Response.json(account)
  }, "https://studio.example.invalid")
  const waiting = assert.rejects(tab.capture()("/v1/check", { method: "POST" }), /Workspace changed/)
  const leaving = leave(tab).catch(() => null)
  await waiting
  assert.equal(sent.filter(path => path === "/v1/check").length, 1, name)
  if (name !== "restore") assert(sent.some(path => path === "/api/auth/sign-out" || path.endsWith("/activate")), name + " " + sent)
  if (name === "activate") {
    await pending.promise
    const begun = assert.rejects(tab.capture()("/v1/check", { method: "POST" }), /Workspace changed/)
    over.resolve()
    await begun
    assert.equal(sent.filter(path => path === "/v1/check").length, 2)
  }
  over.resolve()
  await leaving
}
console.log("Studio overload checks:", (tries + 1) * kinds.length * 2 + tries - 1 + Object.keys(leavings).length)
