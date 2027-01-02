import { strict as assert } from "node:assert"
import { randomBytes } from "node:crypto"
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { resolve } from "node:path"
import { inflateRawSync } from "node:zlib"

const exe = resolve(process.argv[2])
const levels = (process.argv[3] ?? "0,64").split(",").map(Number)
const quietSeconds = Number(process.argv[4] ?? 30)
const maxPersonConnections = 16
const openTogether = 64
assert.ok(levels.every((level) => Number.isInteger(level) && level >= 0 && level <= 20000))
assert.ok(levels.every((level, place) => place === 0 || level >= levels[place - 1]), "connection counts must not go down")
const query = "?orgId=org_demo&environmentId=dev"
const page = "/v1/objects/inventory.Bin" + query + "&limit=50"
const ticksPerSecond = 100
const round = (value) => Math.round(value * 1000) / 1000
const model = `import { Norn, T } from "@norn/authoring/v2"
export const inventory = Norn.domain({ namespace:"inventory", version:"1.0.0", scope:["org","environment"], access:"inventory.floor" })
export const Bin = Norn.object(inventory, { name:"Bin", implements:["inventory.Location"], properties:{ quantity:T.int({lo:0,hi:100000}) } })
export const receive = Norn.action(inventory, { id:"receive", produces:{bin:Bin}, input:{qty:T.int({lo:1,hi:1000})}, decide:ctx=>({write:{bin:{quantity:ctx.input.qty}}}) })
export const floor = Norn.access(inventory, { id:"floor", roles:["clerk"] })
`
const firstPage = (data) => {
  const { type, id, status, message } = JSON.parse(typeof data === "string" ? data : inflateRawSync(data).toString())
  assert.notEqual(type, "refused", "the page was refused: " + message)
  if (type !== "snapshot" || id !== "p") return false
  assert.equal(status, 200, "the page was refused")
  return true
}
function used(pid) {
  const memory = readFileSync("/proc/" + pid + "/smaps_rollup", "utf8")
  const held = (name) => Number(memory.match(new RegExp("^" + name + ":\\s+(\\d+) kB$", "m"))[1])
  const stat = readFileSync("/proc/" + pid + "/stat", "utf8").split(") ")[1].split(" ")
  const kernelPages = Number(readFileSync("/proc/net/sockstat", "utf8").match(/^TCP:.* mem (\d+)$/m)[1])
  return {
    privateKiB: held("Private_Dirty"),
    pssKiB: held("Pss"),
    threads: readdirSync("/proc/" + pid + "/task").length,
    cpuSeconds: (Number(stat[11]) + Number(stat[12])) / ticksPerSecond,
    kernelTcpKiB: kernelPages * 4,
  }
}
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
  return { child, base, headers: { "x-norn-dev-token": secret, "x-norn-actor": "clerk-0", "x-norn-roles": "member,clerk" } }
}
function open({ base, headers }, index, follows, lost) {
  const socket = new WebSocket(base.replace("http:", "ws:") + "/v1/subscribe" + query, {
    headers: { ...headers, "x-norn-actor": "clerk-" + Math.floor(index / maxPersonConnections) },
    protocols: ["norn.live.v2"],
  })
  socket.binaryType = "nodebuffer"
  const ready = new Promise((ok, fail) => {
    socket.onclose = ({ code, reason }) => {
      lost.count++
      fail(new Error("Socket " + index + " closed with " + code + " " + reason))
    }
    socket.onopen = () => (follows ? socket.send(JSON.stringify({ type: "subscribe", id: "p", path: page })) : ok())
    socket.onmessage = ({ data }) => {
      try {
        if (firstPage(data)) ok()
      } catch (error) {
        fail(error)
      }
    }
  })
  return { socket, ready }
}
async function measure(server, follows) {
  const results = []
  const sockets = []
  const lost = { count: 0 }
  const empty = used(server.child.pid)
  for (const level of levels) {
    while (sockets.length < level) {
      const batch = Array.from({ length: Math.min(openTogether, level - sockets.length) }, (_, place) => open(server, sockets.length + place, follows, lost))
      sockets.push(...batch.map(({ socket }) => socket))
      await Promise.all(batch.map(({ ready }) => ready))
    }
    await Bun.sleep(2000)
    const before = used(server.child.pid)
    const began = performance.now()
    await Bun.sleep(quietSeconds * 1000)
    const after = used(server.child.pid)
    const seconds = (performance.now() - began) / 1000
    assert.equal(lost.count, 0, "sockets closed before they were measured")
    const each = (name) => (level ? round((after[name] - empty[name]) / level) : 0)
    const result = {
      sockets: level,
      follows: follows ? "one page" : "nothing",
      privateKiB: after.privateKiB,
      privateKiBEach: each("privateKiB"),
      kernelTcpKiBEach: each("kernelTcpKiB"),
      threads: after.threads,
      idleCpuPercent: round(((after.cpuSeconds - before.cpuSeconds) / seconds) * 100),
    }
    console.error(JSON.stringify(result))
    results.push(result)
  }
  for (const socket of sockets) socket.close()
  return results
}
const results = []
for (const follows of [false, true]) {
  const scratch = mkdtempSync(resolve(tmpdir(), "norn-idle-"))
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
    results.push(...(await measure(server, follows)))
  } finally {
    server?.child.kill()
    await server?.child.exited
    rmSync(scratch, { recursive: true, force: true })
  }
}
console.log(JSON.stringify(results, null, 2))
