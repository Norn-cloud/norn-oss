import { strict as assert } from "node:assert"
import { randomBytes } from "node:crypto"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { resolve } from "node:path"
import { inflateRawSync } from "node:zlib"

const exe = resolve(process.argv[2])
const writes = Number(process.argv[3] ?? 200)
assert.ok(Number.isInteger(writes) && writes >= 100 && writes <= 2000)
const records = 128
const perSocket = 8
const query = "?orgId=org_demo&environmentId=dev"
const now = () => performance.now()
const round = (value) => Math.round(value * 1000) / 1000
const key = (index) => "b" + String(index).padStart(4, "0")
const model = `import { Norn, T } from "@norn/authoring/v2"
export const inventory = Norn.domain({ namespace:"inventory", version:"1.0.0", scope:["org","environment"], access:"inventory.floor" })
export const Bin = Norn.object(inventory, { name:"Bin", implements:["inventory.Location"], properties:{ quantity:T.int({lo:0,hi:100000}) } })
export const receive = Norn.action(inventory, { id:"receive", produces:{bin:Bin}, input:{qty:T.int({lo:1,hi:1000})}, decide:ctx=>({write:{bin:{quantity:ctx.input.qty}}}) })
export const count = Norn.action(inventory, { id:"count", pins:{bin:Bin}, input:{qty:T.int({lo:0,hi:100000})}, decide:ctx=>({write:{bin:{quantity:ctx.input.qty}}}) })
export const floor = Norn.access(inventory, { id:"floor", roles:["clerk"] })
`
function summary(samples) {
  const values = [...samples].sort((a, b) => a - b)
  const q = (p) => round(values[Math.ceil(values.length * p) - 1])
  return { n: values.length, p50: q(0.5), p95: q(0.95), p99: q(0.99), max: q(1) }
}
function heldKiB(pid) {
  const held = readFileSync("/proc/" + pid + "/smaps_rollup", "utf8").match(/^Private_Dirty:\s+(\d+) kB$/m)
  return Number(held[1])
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
    while (!(await reader.read()).done) {}
  })()
  const headers = { "x-norn-dev-token": secret, "x-norn-actor": "clerk-1", "x-norn-roles": "member,clerk" }
  return { child, base, headers }
}
async function measure({ child, base, headers }) {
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
  const page = "/v1/objects/inventory.Bin" + query + "&limit=50"
  const row = (index) => "/v1/objects/inventory.Bin/" + key(index % records) + query
  let quantity = 20000
  const fanout = async (subscriptions, path, reader = () => headers) => {
    const sockets = []
    const heldBefore = heldKiB(child.pid)
    let waiting = 0
    let shows = (text) => text.includes('"type":"snapshot"')
    let settle
    let arrivals = []
    let bytes = []
    const expect = (count, matches) => {
      waiting = count
      shows = matches
      arrivals = []
      bytes = []
      return new Promise((ok, fail) => {
        const timer = setTimeout(() => fail(new Error("Missing " + waiting + " of " + count + " updates")), 30000)
        settle = () => {
          clearTimeout(timer)
          ok()
        }
      })
    }
    const ready = expect(subscriptions, shows)
    for (let from = 0; from < subscriptions; from += perSocket) {
      const socket = new WebSocket(base.replace("http:", "ws:") + "/v1/subscribe" + query, {
        headers: reader(from / perSocket),
        protocols: ["norn.live.v2"],
      })
      socket.binaryType = "nodebuffer"
      sockets.push(socket)
      socket.onmessage = ({ data }) => {
        const arrived = now()
        if (data === '{"type":"confirm"}') return socket.send('{"type":"confirmed"}')
        if (!shows(typeof data === "string" ? data : inflateRawSync(data).toString())) return
        arrivals.push(arrived)
        bytes.push(Buffer.byteLength(data))
        if (--waiting === 0) settle()
      }
      socket.onopen = () => {
        for (let index = from; index < Math.min(from + perSocket, subscriptions); index++)
          socket.send(JSON.stringify({ type: "subscribe", id: "s" + index, path: path(index) }))
      }
    }
    await ready
    const heldOpen = heldKiB(child.pid)
    const confirmed = []
    const first = []
    const last = []
    const later = []
    const interested = path(0) === path(1) ? subscriptions : Math.ceil(subscriptions / records)
    for (let write = 0; write < writes; write++) {
      await Bun.sleep(5 + (write % 7))
      quantity += 1
      const wanted = quantity
      const updated = expect(interested, (text) => text.includes('"quantity"],"value":' + wanted) || text.includes('"quantity":' + wanted))
      const began = now()
      await act("count", key(0), quantity)
      const answered = now()
      confirmed.push(answered - began)
      await updated
      first.push(Math.min(...arrivals) - began)
      last.push(Math.max(...arrivals) - began)
      later.push(Math.max(...arrivals) - answered)
    }
    await Bun.sleep(10000)
    const heldAfter = heldKiB(child.pid)
    await Promise.all(sockets.map((socket) => new Promise((ok) => {
      socket.onclose = ok
      socket.close()
    })))
    await Bun.sleep(500)
    return {
      subscriptions,
      updated: interested,
      sockets: sockets.length,
      frameBytes: Math.max(...bytes),
      heldKiB: { before: heldBefore, open: heldOpen, afterWrites: heldAfter },
      confirmedMs: summary(confirmed),
      firstUpdateMs: summary(first),
      lastUpdateMs: summary(last),
      lastUpdateAfterAnswerMs: summary(later),
    }
  }
  const result = { records, samePage: [], ownRecord: [], pagePerPerson: [] }
  const report = (name, level) => {
    result[name].push(level)
    console.error(name, JSON.stringify(level))
  }
  for (const subscriptions of [1, 50, 500]) {
    report("ownRecord", await fanout(subscriptions, row))
    report("samePage", await fanout(subscriptions, () => page))
    report("pagePerPerson", await fanout(subscriptions, () => page, (person) => ({ ...headers, "x-norn-actor": "clerk-" + person })))
  }
  return result
}
const scratch = mkdtempSync(resolve(tmpdir(), "norn-live-"))
let server
try {
  server = await start(scratch)
  console.log(JSON.stringify(await measure(server), null, 2))
} finally {
  server?.child.kill()
  await server?.child.exited
  rmSync(scratch, { recursive: true, force: true })
}
