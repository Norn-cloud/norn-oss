import { strict as assert } from "node:assert"
import { randomBytes } from "node:crypto"
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { resolve } from "node:path"
import { inflateRawSync } from "node:zlib"

const exe = resolve(process.argv[2])
const writes = Number(process.argv[3] ?? 200)
const traced = process.argv[4] === "--split"
const crowded = process.argv[4] === "--crowd"
assert.ok(Number.isInteger(writes) && writes >= 100 && writes <= 2000)
const firstRecords = 160
const largeTypes = [2000, 30000]
const maxPersonConnections = 16
const query = "?orgId=org_demo&environmentId=dev"
const now = () => performance.now()
const round = (value) => Math.round(value * 1000) / 1000
const key = (index) => "b" + String(index).padStart(5, "0")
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
function engineOf(child) {
  if (!traced) return child.pid
  const children = readFileSync("/proc/" + child.pid + "/task/" + child.pid + "/children", "utf8").trim()
  return children ? Number(children.split(" ")[0]) : undefined
}
function calls(folder) {
  const found = []
  for (const thread of readdirSync(folder))
    for (const line of readFileSync(folder + "/" + thread, "utf8").split("\n")) {
      const call = line.match(/^(\d+\.\d+) (\w+)\((.*)\)\s+= (-?\d+).*<(\d+\.\d+)>$/)
      if (!call || Number(call[4]) < 0) continue
      const began = Number(call[1]) * 1000
      found.push({ file: call[3].split(",")[0], name: call[2], text: call[3], began, ended: began + Number(call[5]) * 1000 })
    }
  return found.sort((a, b) => a.began - b.began)
}
function split(folder, seen) {
  const all = calls(folder)
  const parts = { beforeSync: [], diskSync: [], afterSync: [], syncs: [], syncedToFirstScreen: [], syncedToLastScreen: [] }
  for (const { began, first, last } of seen) {
    const asked = all.find((call) => call.ended >= began && call.text.includes("POST /v2/actions/inventory.count?"))
    const replied = asked && all.find((call) => call.began > asked.ended && call.file === asked.file && call.text.includes("HTTP/1.1 200"))
    assert.ok(replied, "the trace misses a write")
    const syncs = all.filter((call) => /^f(data)?sync$/.test(call.name) && call.began >= asked.ended && call.ended <= replied.began)
    assert.ok(syncs.length > 0, "a write was answered before its disk sync")
    const onDisk = syncs.at(-1).ended
    parts.beforeSync.push(syncs[0].began - asked.ended)
    parts.diskSync.push(syncs.reduce((sum, call) => sum + call.ended - call.began, 0))
    parts.afterSync.push(replied.ended - onDisk)
    parts.syncs.push(syncs.length)
    parts.syncedToFirstScreen.push(first - onDisk)
    parts.syncedToLastScreen.push(last - onDisk)
  }
  return Object.fromEntries(Object.entries(parts).map(([name, samples]) => [name, summary(samples)]))
}
function serverTimes(folder, path) {
  const all = calls(folder)
  const asked = all.filter((call) => call.text.includes(path))
  return summary(
    asked.map((ask) => all.find((call) => call.began > ask.ended && call.file === ask.file && call.text.includes("HTTP/1.1 200")).began - ask.ended),
  )
}
async function start(scratch) {
  const secret = randomBytes(32).toString("hex")
  writeFileSync(scratch + "/token", secret, { mode: 0o600 })
  writeFileSync(scratch + "/inventory.ts", model)
  const trace = scratch + "/trace"
  mkdirSync(trace)
  const watch = ["strace", "-f", "--seccomp-bpf", "-ff", "-ttt", "-T", "-s", "64", "-e", "trace=recvfrom,read,sendto,write,writev,fdatasync,fsync", "-o", trace + "/t"]
  const child = Bun.spawn(
    [
      ...(traced ? watch : []),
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
  const said = { last: "" }
  void (async () => {
    for (let part = await reader.read(); !part.done; part = await reader.read())
      said.last = (said.last + new TextDecoder().decode(part.value)).slice(-2000)
  })()
  const headers = { "x-norn-dev-token": secret, "x-norn-actor": "clerk-1", "x-norn-roles": "member,clerk" }
  return { child, base, headers, trace, said }
}
async function measure({ child, base, headers, trace }) {
  let sent = 0
  const act = async (name, bin, qty, verb = "") => {
    const response = await fetch(base + "/v2/actions/inventory." + name + verb + query, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({ ids: { bin }, input: { qty }, idempotencyKey: name + "-" + sent++ }),
    })
    const text = await response.text()
    assert.equal(response.status, 200, text.slice(0, 320))
  }
  let records = 0
  const grow = async (count) => {
    for (; records < count; records++) await act("receive", key(records), 1)
  }
  await grow(firstRecords)
  const page = "/v1/objects/inventory.Bin" + query + "&limit=50"
  const row = (index) => "/v1/objects/inventory.Bin/" + key(index % records) + query
  let quantity = 20000
  const fanout = async (subscriptions, path, reader, rounds = writes) => {
    const perSocket = reader ? 8 : Math.max(8, Math.ceil(subscriptions / maxPersonConnections))
    const sockets = []
    const heldBefore = heldKiB(engineOf(child))
    let waiting = 0
    let shows = (text) => text.includes('"type":"snapshot"')
    let settle
    let stop
    let from = "the first answers"
    let arrivals = []
    let answered = new Set()
    let bytes = []
    let writerSaw = 0
    const expect = (count, matches) => {
      waiting = count
      shows = matches
      arrivals = []
      bytes = []
      answered = new Set()
      return new Promise((ok, fail) => {
        stop = (why) => fail(new Error(why + ": missing " + waiting + " of " + count + " at " + from))
        const timer = setTimeout(() => {
          const silent = sockets.flatMap((socket, index) => (answered.has(index) ? [] : [index + " (state " + socket.readyState + ")"]))
          stop("No update for 30 s on sockets " + silent.slice(0, 8).join(", "))
        }, 30000)
        settle = () => {
          clearTimeout(timer)
          ok()
        }
      })
    }
    const ready = expect(subscriptions, shows)
    for (let start = 0; start < subscriptions; start += perSocket) {
      const socket = new WebSocket(base.replace("http:", "ws:") + "/v1/subscribe" + query, {
        headers: reader ? reader(start / perSocket) : headers,
        protocols: ["norn.live.v2"],
      })
      socket.binaryType = "nodebuffer"
      const index = sockets.push(socket) - 1
      socket.onclose = ({ code, reason }) => stop("Socket " + index + " closed with " + code + " " + reason)
      socket.onmessage = ({ data }) => {
        const arrived = now()
        if (data === '{"type":"confirm"}') return socket.send('{"type":"confirmed"}')
        if (!shows(typeof data === "string" ? data : inflateRawSync(data).toString())) return
        arrivals.push(arrived)
        if (index === 1) writerSaw = arrived
        answered.add(index)
        bytes.push(Buffer.byteLength(data))
        if (--waiting === 0) settle()
      }
      socket.onopen = () => {
        for (let place = start; place < Math.min(start + perSocket, subscriptions); place++)
          socket.send(JSON.stringify({ type: "subscribe", id: "s" + place, path: path(place) }))
      }
    }
    await ready
    const heldOpen = heldKiB(engineOf(child))
    let largest = 0
    const confirmed = []
    const first = []
    const last = []
    const later = []
    const writer = []
    const seen = []
    const interested = path(0) === path(1) ? subscriptions : Math.ceil(subscriptions / records)
    for (let write = 0; write < rounds; write++) {
      await Bun.sleep(5 + (write % 7))
      quantity += 1
      const wanted = quantity
      from = "write " + write
      const updated = expect(interested, (text) => text.includes('"quantity"],"value":' + wanted) || text.includes('"quantity":' + wanted))
      const began = now()
      await act("count", key(0), quantity)
      const replied = now()
      confirmed.push(replied - began)
      await updated
      largest = Math.max(largest, ...bytes)
      first.push(Math.min(...arrivals) - began)
      last.push(Math.max(...arrivals) - began)
      writer.push(writerSaw - began)
      later.push(Math.max(...arrivals) - replied)
      const wall = (moment) => performance.timeOrigin + moment
      seen.push({ began: wall(began), first: wall(Math.min(...arrivals)), last: wall(Math.max(...arrivals)) })
    }
    if (!traced) await Bun.sleep(10000)
    const heldAfter = heldKiB(engineOf(child))
    await Promise.all(sockets.map((socket) => new Promise((ok) => {
      socket.onclose = ok
      socket.close()
    })))
    await Bun.sleep(500)
    return {
      records,
      subscriptions,
      updated: interested,
      sockets: sockets.length,
      frameBytes: largest,
      heldKiB: { before: heldBefore, open: heldOpen, afterWrites: heldAfter },
      confirmedMs: summary(confirmed),
      firstUpdateMs: summary(first),
      lastUpdateMs: summary(last),
      lastUpdateAfterAnswerMs: summary(later),
      ...(interested === subscriptions && sockets.length > 1 ? { writerUpdateMs: summary(writer) } : {}),
      ...(traced ? { splitMs: split(trace, seen) } : {}),
    }
  }
  const nonstop = async (writers, seconds) => {
    const socket = new WebSocket(base.replace("http:", "ws:") + "/v1/subscribe" + query, { headers, protocols: ["norn.live.v2"] })
    socket.binaryType = "nodebuffer"
    const arrivals = []
    let frameBytes = 0
    let shown = ""
    const opened = new Promise((ok, fail) => {
      socket.onclose = ({ code, reason }) => fail(new Error("Nonstop socket closed with " + code + " " + reason))
      socket.onmessage = ({ data }) => {
        if (data === '{"type":"confirm"}') return socket.send('{"type":"confirmed"}')
        const text = typeof data === "string" ? data : inflateRawSync(data).toString()
        if (text.includes('"type":"snapshot"')) return ok()
        if (!text.includes('"type":"change"')) return
        arrivals.push(now())
        frameBytes = Math.max(frameBytes, Buffer.byteLength(data))
        shown += text
      }
    })
    socket.onopen = () => socket.send(JSON.stringify({ type: "subscribe", id: "s", path: page }))
    await opened
    const began = now()
    let saved = 0
    const last = await Promise.all(
      Array.from({ length: writers }, async (_, bin) => {
        let wanted = 0
        while (now() - began < seconds * 1000) {
          wanted = ++quantity
          await act("count", key(bin), wanted)
          saved++
        }
        return wanted
      }),
    )
    const ended = now()
    while (!last.every((value) => shown.includes('"quantity"],"value":' + value) || shown.includes('"quantity":' + value))) {
      assert.ok(now() - ended < 30000, "the last saves never arrived")
      await Bun.sleep(1)
    }
    const moments = [began, ...arrivals]
    const waits = moments.slice(1).map((moment, index) => moment - moments[index])
    socket.onclose = null
    socket.close()
    return {
      records,
      subscriptions: 1,
      writers,
      savesPerSecond: round((saved * 1000) / (ended - began)),
      updates: arrivals.length,
      frameBytes,
      longestWaitMs: round(Math.max(...waits)),
      lastSaveShownMs: round(arrivals.at(-1) - ended),
    }
  }
  const result = { samePage: [], ownRecord: [], pagePerPerson: [], largeType: [], nonstopSaves: [] }
  const report = (name, level) => {
    result[name].push(level)
    console.error(name, JSON.stringify(level))
  }
  for (const subscriptions of crowded ? [500] : [1, 50]) {
    report("ownRecord", await fanout(subscriptions, row))
    report("samePage", await fanout(subscriptions, () => page))
    report("pagePerPerson", await fanout(subscriptions, () => page, (person) => ({ ...headers, "x-norn-actor": "clerk-" + person })))
  }
  for (const count of traced || crowded ? [] : largeTypes) {
    await grow(count)
    for (const subscriptions of [1, 50]) report("largeType", await fanout(subscriptions, () => page, undefined, 100))
    for (const writers of [1, 4]) report("nonstopSaves", await nonstop(writers, 20))
  }
  if (traced) {
    for (let index = 0; index < writes; index++) {
      await act("count", key(0), quantity + 1, "/preflight")
      assert.equal((await fetch(base + "/healthz")).status, 200)
    }
    result.withoutSavingMs = {
      requestOnly: serverTimes(trace, "GET /healthz"),
      requestRulesAndAccess: serverTimes(trace, "POST /v2/actions/inventory.count/preflight"),
    }
    console.error("withoutSaving", JSON.stringify(result.withoutSavingMs))
  }
  return result
}
const scratch = mkdtempSync(resolve(tmpdir(), "norn-live-"))
let server
try {
  server = await start(scratch)
  console.log(JSON.stringify(await measure(server), null, 2))
} catch (failure) {
  console.error("The engine said:", server?.said.last)
  throw failure
} finally {
  const engine = traced && server ? engineOf(server.child) : undefined
  if (engine) process.kill(engine)
  else server?.child.kill()
  await server?.child.exited
  rmSync(scratch, { recursive: true, force: true })
}
