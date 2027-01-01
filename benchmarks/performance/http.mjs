import { strict as assert } from "node:assert"
import { randomBytes } from "node:crypto"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { connect } from "node:net"
import { tmpdir } from "node:os"
import { resolve } from "node:path"

const exe = resolve(process.argv[2])
const seconds = Number(process.argv[3] ?? 5)
const query = "?orgId=org_demo&environmentId=dev"
const round = (value) => Math.round(value * 1000) / 1000
const model = `import { Norn, T } from "@norn/authoring/v2"
export const inventory = Norn.domain({ namespace:"inventory", version:"1.0.0", scope:["org","environment"], access:"inventory.floor" })
export const Bin = Norn.object(inventory, { name:"Bin", implements:["inventory.Location"], properties:{ quantity:T.int({lo:0,hi:100000}) } })
export const receive = Norn.action(inventory, { id:"receive", produces:{bin:Bin}, input:{qty:T.int({lo:1,hi:1000})}, decide:ctx=>({write:{bin:{quantity:ctx.input.qty}}}) })
export const floor = Norn.access(inventory, { id:"floor", roles:["clerk"] })
`
async function start(scratch) {
  const secret = randomBytes(32).toString("hex")
  writeFileSync(scratch + "/token", secret, { mode: 0o600 })
  writeFileSync(scratch + "/inventory.ts", model)
  const child = Bun.spawn(
    [
      ...[exe, "serve", "--org", "org_demo", "--env", "dev", "--source", scratch + "/inventory.ts"],
      ...["--data-dir", scratch, "--token-file", scratch + "/token", "--bind", "127.0.0.1:0", "--no-cache"],
    ],
    { stdout: "ignore", stderr: "pipe" },
  )
  const reader = child.stderr.getReader()
  let banner = ""
  let base
  while (!base) {
    const { done, value } = await reader.read()
    if (done) throw new Error("No listener: " + banner.slice(-650))
    banner += new TextDecoder().decode(value)
    base = banner.match(/listening on (http:\/\/127\.0\.0\.1:\d+)/)?.[1]
  }
  void (async () => {
    while (!(await reader.read()).done);
  })()
  return { child, base, headers: { "x-norn-dev-token": secret, "x-norn-actor": "clerk-1", "x-norn-roles": "member,clerk" } }
}
function caller(port, head) {
  let socket
  let connections = 0
  const ask = () =>
    new Promise((ok, fail) => {
      let text = ""
      let wanted
      const reuse = socket && !socket.destroyed && socket.writable
      if (!reuse) {
        connections++
        socket = connect({ port, host: "127.0.0.1", noDelay: true })
      }
      const mine = socket
      const done = (closes) => {
        mine.removeAllListeners()
        mine.on("error", () => {})
        if (closes) mine.destroy()
        ok(text)
      }
      mine.on("data", (part) => {
        text += part.toString("latin1")
        const end = text.indexOf("\r\n\r\n")
        if (wanted === undefined && end >= 0) {
          const length = text.slice(0, end).match(/\r\ncontent-length: (\d+)/i)
          assert.ok(length, "no content-length")
          wanted = end + 4 + Number(length[1])
        }
        if (wanted !== undefined && text.length >= wanted) done(/\r\nconnection: close/i.test(text.slice(0, end < 0 ? undefined : end)))
      })
      mine.on("error", fail)
      mine.on("close", () => fail(new Error("closed before the answer: " + text.slice(0, 200))))
      mine.write(head)
    })
  return { ask, connections: () => connections, end: () => socket?.destroy() }
}
async function load(server, path, clients) {
  const { port } = new URL(server.base)
  const headers = Object.entries({ host: "127.0.0.1", ...server.headers })
  const head = "GET " + path + " HTTP/1.1\r\n" + headers.map(([name, value]) => name + ": " + value).join("\r\n") + "\r\n\r\n"
  const waits = []
  let connections = 0
  const began = performance.now()
  await Promise.all(
    Array.from({ length: clients }, async () => {
      const client = caller(Number(port), head)
      while (performance.now() - began < seconds * 1000) {
        const asked = performance.now()
        const answer = await client.ask()
        waits.push(performance.now() - asked)
        assert.ok(answer.startsWith("HTTP/1.1 200"), answer.slice(0, 300))
      }
      connections += client.connections()
      client.end()
    }),
  )
  const spent = (performance.now() - began) / 1000
  waits.sort((a, b) => a - b)
  const at = (share) => round(waits[Math.ceil(waits.length * share) - 1])
  return { clients, answers: waits.length, connections, perSecond: round(waits.length / spent), p50Ms: at(0.5), p95Ms: at(0.95), p99Ms: at(0.99) }
}
const scratch = mkdtempSync(resolve(tmpdir(), "norn-http-"))
let server
try {
  server = await start(scratch)
  for (let bin = 0; bin < 50; bin++) {
    const response = await fetch(server.base + "/v2/actions/inventory.receive" + query, {
      method: "POST",
      headers: { ...server.headers, "content-type": "application/json" },
      body: JSON.stringify({ ids: { bin: "b" + bin }, input: { qty: 1 }, idempotencyKey: "r" + bin }),
    })
    assert.equal(response.status, 200, await response.text())
  }
  const result = {}
  for (const [name, path] of Object.entries({
    health: "/healthz",
    record: "/v1/objects/inventory.Bin/b1" + query,
    page: "/v1/objects/inventory.Bin" + query + "&limit=50",
  })) {
    result[name] = []
    for (const clients of [1, 8, 32]) {
      const level = await load(server, path, clients)
      console.error(name, JSON.stringify(level))
      result[name].push(level)
    }
  }
  console.log(JSON.stringify(result, null, 2))
} finally {
  server?.child.kill()
  await server?.child.exited
  rmSync(scratch, { recursive: true, force: true })
}
