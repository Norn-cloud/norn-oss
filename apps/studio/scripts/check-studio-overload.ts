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
function dashboard(activation = () => Response.json({ success: true, activeOrganizationId: "south" })) {
  let active = "north"
  return async (path: string) => {
    if (path === "/api/workspaces" || path.startsWith("/api/workspaces?")) return Response.json({ contextVersion: 0,
      workspaces: ["north", "south"].map(id => ({ id, name: id, active: id === active, practice: false, managed: false })) })
    if (path === "/api/auth/sign-out") return Response.json({ success: true })
    if (path.endsWith("/activate")) {
      const answer = activation()
      if (answer.ok) active = "south"
      return answer
    }
    return Response.json({ user: { id: "person", name: "Person", email: "person@example.invalid" },
      organization: { id: active, name: active }, operations: true, sessionPin: (active === "north" ? "a" : "b").repeat(64) })
  }
}
const failed = () => new Response(null, { status: 500 })
type Tab = ReturnType<typeof createWorkspaceTab>
const leavings: Record<string, [boolean, (tab: Tab) => Promise<unknown>]> = {
  restore: [true, tab => tab.restore("other")],
  "sign out": [true, tab => tab.select(pin, "")],
  activate: [true, tab => tab.select(pin, "south")],
  "failed activation": [false, tab => tab.select(pin, "south")],
}
let paused = 0
for (const [name, [leaves, leave]] of Object.entries(leavings)) for (let held = 0; ; held++) {
  const sent: string[] = [], begun: Promise<unknown>[] = []
  const answer = name === "failed activation" ? dashboard(failed) : dashboard()
  let requests = 0
  const save = () => begun.push(tab.capture()("/v1/check", { method: "POST" }).then(answer => answer.status, () => "stopped"))
  const tab = createWorkspaceTab(async path => {
    sent.push(path)
    if (path === "/v1/check") return answers.busy!()
    if (requests++ === held) {
      save()
      await new Promise(done => setTimeout(done, overloadWaits[0]! + 50))
    }
    return name === "restore" && path === "/api/me" ? new Response(null, { status: 401 }) : answer(path)
  }, "https://studio.example.invalid")
  save()
  const left = await leave(tab).then(() => true, () => false)
  assert.equal(left, leaves, name + " " + held)
  const after = sent.length
  if (requests <= held) break
  await Promise.all(begun)
  assert.deepEqual(sent.slice(after), [], name + " " + held)
  const change = sent.findIndex(path => path === "/api/auth/sign-out" || path.endsWith("/activate"))
  if (change >= 0) assert(sent.slice(change).filter(path => path === "/v1/check").length <= 1, name + " " + held)
  paused++
}
assert(paused >= 8, String(paused))

{
  const sent: string[] = [], reached = Promise.withResolvers<void>(), over = Promise.withResolvers<void>()
  let activations = 0
  const answer = dashboard()
  const tab = createWorkspaceTab(async path => {
    sent.push(path)
    if (path === "/v1/check") return answers.busy!()
    if (path.endsWith("/activate")) {
      if (++activations > 1) return failed()
      reached.resolve()
      await over.promise
    }
    return answer(path)
  }, "https://studio.example.invalid")
  const first = tab.select(pin, "south")
  await reached.promise
  await assert.rejects(tab.select(pin, "south"))
  const save = tab.capture()("/v1/check", { method: "POST" })
  await new Promise(done => setTimeout(done, overloadWaits[0]! + 50))
  over.resolve()
  await Promise.all([first, save])
  assert.equal(sent.filter(path => path === "/v1/check").length, 1)
  paused++
}

{
  let busyFor = 0, sends = 0
  const answer = dashboard()
  const tab = createWorkspaceTab(async path => {
    if (path !== "/v1/check") return answer(path)
    sends++
    return busyFor-- > 0 ? answers.busy!() : answers.done!()
  }, "https://studio.example.invalid")
  for (const workspace of ["north", "south"]) {
    if (workspace === "south") await tab.select(pin, workspace)
    busyFor = 2
    sends = 0
    assert.equal((await tab.capture()("/v1/check", { method: "POST" })).status, 200, workspace)
    assert.equal(sends, 3, workspace)
    paused++
  }
}
console.log("Studio overload checks:", (tries + 1) * kinds.length * 2 + tries - 1 + paused)
