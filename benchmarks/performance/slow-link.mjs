import { strict as assert } from "node:assert"
import { randomBytes } from "node:crypto"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { connect, createServer } from "node:net"
import { tmpdir } from "node:os"
import { resolve } from "node:path"
import { inflateRawSync } from "node:zlib"
import { LiveClient } from "../../packages/norn-sdk/src/live.ts"
import { parseExactJson } from "../../packages/norn-sdk/src/exact-json.ts"

const exe = resolve(process.argv[2])
const link = { delayMs: 350, kilobitsPerSecond: 300, lossPercent: 5 }
const records = 128
const seconds = 60
const everyMs = 500
const relayPort = 41877
const query = "?orgId=org_demo&environmentId=dev"
const page = "/v1/objects/inventory.Bin" + query + "&limit=50"
const key = (index) => "b" + String(index).padStart(4, "0")
const round = (value) => Math.round(value * 10) / 10
const model = `import { Norn, T } from "@norn/authoring/v2"
export const inventory = Norn.domain({ namespace:"inventory", version:"1.0.0", scope:["org","environment"], access:"inventory.floor" })
export const Bin = Norn.object(inventory, { name:"Bin", implements:["inventory.Location"], properties:{ quantity:T.int({lo:0,hi:100000}) } })
export const receive = Norn.action(inventory, { id:"receive", produces:{bin:Bin}, input:{qty:T.int({lo:1,hi:1000})}, decide:ctx=>({write:{bin:{quantity:ctx.input.qty}}}) })
export const count = Norn.action(inventory, { id:"count", pins:{bin:Bin}, input:{qty:T.int({lo:0,hi:100000})}, decide:ctx=>({write:{bin:{quantity:ctx.input.qty}}}) })
export const floor = Norn.access(inventory, { id:"floor", roles:["clerk"] })
`
function tc(...args) {
  const run = Bun.spawnSync(["sudo", "-n", "tc", ...args], { stdout: "ignore", stderr: "pipe" })
  assert.equal(run.exitCode, 0, "tc " + args.join(" ") + ": " + run.stderr.toString())
}
function slowDown() {
  tc("qdisc", "add", "dev", "lo", "root", "handle", "1:", "prio")
  const shape = ["delay", link.delayMs + "ms", "rate", link.kilobitsPerSecond + "kbit", "loss", link.lossPercent + "%"]
  tc("qdisc", "add", "dev", "lo", "parent", "1:3", "handle", "30:", "netem", ...shape)
  for (const side of ["sport", "dport"])
    tc(...["filter", "add", "dev", "lo", "parent", "1:0", "protocol", "ip", "u32"], ...["match", "ip", side, String(relayPort), "0xffff", "flowid", "1:3"])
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
  let port
  while (!port) {
    const { done, value } = await reader.read()
    if (done) throw new Error("No listener: " + banner.slice(-650))
    banner += new TextDecoder().decode(value)
    port = banner.match(/listening on http:\/\/127\.0\.0\.1:(\d+)/)?.[1]
  }
  void (async () => {
    while (!(await reader.read()).done) {}
  })()
  return { child, port: Number(port), headers: { "x-norn-dev-token": secret, "x-norn-actor": "clerk-1", "x-norn-roles": "member,clerk" } }
}
function relay(port) {
  const pairs = new Set()
  const meter = { down: 0, open: true }
  const server = createServer((near) => {
    if (!meter.open) return near.destroy()
    const far = connect(port, "127.0.0.1")
    const pair = [near, far]
    pairs.add(pair)
    near.setNoDelay(true)
    far.on("data", (chunk) => {
      meter.down += chunk.length
      if (!near.write(chunk)) far.pause()
    })
    near.on("drain", () => far.resume())
    near.on("data", (chunk) => far.write(chunk))
    for (const [side, other] of [[near, far], [far, near]]) {
      side.on("error", () => {})
      side.on("close", () => {
        pairs.delete(pair)
        other.destroy()
      })
    }
  })
  const cut = () => {
    for (const pair of pairs) for (const side of pair) side.destroy()
  }
  return new Promise((ok) => server.listen(relayPort, "127.0.0.1", () => ok({ meter, cut, close: () => (cut(), server.close()) })))
}
async function measure({ port, headers }, { meter, cut }) {
  const base = "http://127.0.0.1:" + port
  let sent = 0
  const act = async (name, bin, qty) => {
    const response = await fetch(base + "/v2/actions/inventory." + name + query, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({ ids: { bin }, input: { qty }, idempotencyKey: name + "-" + sent++ }),
    })
    const text = await response.text()
    assert.equal(response.status, 200, text.slice(0, 320))
  }
  for (let index = 0; index < records; index++) await act("receive", key(index), 1)
  const read = async () => parseExactJson(await (await fetch(base + page, { headers })).text())
  const messages = { snapshot: 0, change: 0, current: 0, access: 0, confirm: 0 }
  const connection = { tried: 0, opened: 0, closed: 0, lastCode: null, readyState: null, heardAt: null }
  const waiting = new Map()
  const delays = []
  let shown
  let shownAt
  let wroteAt
  const client = new LiveClient({
    url: () => "ws://127.0.0.1:" + relayPort + "/v1/subscribe" + query,
    maxFailures: Infinity,
    delay: () => 500,
    connect: (url) => {
      const socket = new WebSocket(url, { headers, protocols: ["norn.live.v2"] })
      connection.tried += 1
      connection.readyState = () => socket.readyState
      socket.addEventListener("open", () => (connection.opened += 1))
      socket.addEventListener("close", ({ code }) => {
        connection.closed += 1
        connection.lastCode = code
      })
      socket.addEventListener("message", ({ data }) => {
        const text = typeof data === "string" ? data : inflateRawSync(data).toString()
        messages[JSON.parse(text).type] += 1
        connection.heardAt = performance.now()
      })
      return socket
    },
  })
  let began = performance.now()
  const opened = new Promise((ok) => {
    client.subscribe(page, (snapshot) => {
      shown = snapshot
      shownAt = performance.now()
      ok()
      for (const { values } of snapshot.exact.records) {
        const written = waiting.get(values.quantity)
        if (written === undefined) continue
        delays.push(performance.now() - written)
        waiting.delete(values.quantity)
      }
    })
  })
  await opened
  const firstAnswerMs = performance.now() - began
  const firstAnswerBytes = meter.down
  let quantity = 20000
  let steady
  const writes = (seconds * 1000) / everyMs
  for (let write = 0; write < writes; write++) {
    if (write === writes / 2) {
      steady = { bytes: meter.down - firstAnswerBytes, writes: write }
      meter.open = false
      cut()
    }
    if (write === (writes * 3) / 4) meter.open = true
    quantity += 1
    wroteAt = performance.now()
    waiting.set(String(quantity), wroteAt)
    await act("count", key(write % 50), quantity)
    await Bun.sleep(everyMs)
  }
  began = performance.now()
  const expected = await read()
  const state = () => {
    const now = performance.now()
    const held = shown?.exact.records ?? []
    const records = expected.records.flatMap((record, index) => (Bun.deepEquals(record, held[index]) ? [] : [index]))
    const differs = { fields: Object.keys(expected).filter((name) => !Bun.deepEquals(expected[name], shown?.exact[name])), records }
    return JSON.stringify({
      ...{ state: client.state, ...connection, readyState: connection.readyState?.(), heardAt: undefined },
      ...{ silentMs: round(now - connection.heardAt), shownMs: round(now - shownAt), messages, differs },
    })
  }
  while (!Bun.deepEquals(shown?.exact, expected)) {
    if (performance.now() - began >= 60000) assert.fail("the slow screen never caught up " + state())
    await Bun.sleep(20)
  }
  const settledMs = shownAt - wroteAt
  client.close()
  delays.sort((a, b) => a - b)
  return {
    link,
    firstAnswerMs: round(firstAnswerMs),
    firstAnswerBytes,
    bytesPerWrite: round(steady.bytes / steady.writes),
    updateMs: { n: delays.length, p50: round(delays[Math.ceil(delays.length * 0.5) - 1]), max: round(delays.at(-1)) },
    settledMs: round(settledMs),
    messages,
  }
}
const scratch = mkdtempSync(resolve(tmpdir(), "norn-slow-link-"))
let server
let slow
try {
  server = await start(scratch)
  slow = await relay(server.port)
  if (process.argv[3] !== "--full-speed") slowDown()
  const result = await measure(server, slow)
  console.error("slowLink", JSON.stringify(result))
  console.log(JSON.stringify(result, null, 2))
} finally {
  slow?.close()
  if (process.argv[3] !== "--full-speed") Bun.spawnSync(["sudo", "-n", "tc", "qdisc", "del", "dev", "lo", "root"])
  server?.child.kill()
  await server?.child.exited
  rmSync(scratch, { recursive: true, force: true })
}
