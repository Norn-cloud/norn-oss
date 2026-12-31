import assert from "node:assert/strict"
import { installedAction } from "../exact/installed.ts"
import { overloaded, overloadWaits, retryOverloaded } from "../exact/overloaded.ts"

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
  }, async ms => { waited.push(ms) })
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
  assert.equal(await overloaded(answer), last === "busy")
  assert.equal(await answer.text(), await wanted.text())
}

const hash = "sha256:" + "a".repeat(64)
for (const refusedAt of ["preflight", "submit"]) for (const kind of kinds) {
  if (kind === "done") continue
  const result = await installedAction(async path => {
    const at = path.endsWith("/preflight") ? "preflight" : "submit"
    if (at !== refusedAt) return Response.json({ format: "norn/preflight@2", ok: true, receiptHash: hash, output: {} })
    if (kind === "lost") throw Error("lost")
    return answers[kind]!()
  }, "example.save", { id: "one" }, {}, "key")
  if (kind === "busy" || kind === "refused") {
    assert.equal(result.kind, "refused", refusedAt + " " + kind)
    assert("code" in result && result.code === "host.overloaded")
  } else assert.equal(result.kind, "unknown", refusedAt + " " + kind)
}
console.log("Studio overload checks:", (tries + 1) * kinds.length * 2 + 2 * (kinds.length - 1))
