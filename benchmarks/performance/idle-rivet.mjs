import { strict as assert } from "node:assert"
import { spawnSync } from "node:child_process"
import { generateKeyPairSync, randomBytes, sign } from "node:crypto"
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { createServer } from "node:net"
import { tmpdir } from "node:os"
import { resolve } from "node:path"
import { inflateRawSync } from "node:zlib"

const [hostExe, engineExe, nornExe] = process.argv.slice(2, 5).map((path) => resolve(path))
const connections = Number(process.argv[5] ?? 10000)
const cells = Number(process.argv[6] ?? 40)
const quietSeconds = Number(process.argv[7] ?? 20)
const maxPersonConnections = 16
const maxCellConnections = 256
const openTogether = 64
const signedForSeconds = 290
assert.ok(connections <= cells * maxCellConnections, "a cell holds " + maxCellConnections + " connections")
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
const scope = (cell) => "?orgId=org_" + cell + "&environmentId=dev"
const freePort = () =>
  new Promise((ok, fail) => {
    const server = createServer()
    server.once("error", fail)
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address()
      server.close(() => ok(port))
    })
  })
async function until(name, ready) {
  const end = performance.now() + 60000
  while (!(await ready().catch(() => false))) {
    if (performance.now() > end) throw new Error(name + " did not start")
    await Bun.sleep(50)
  }
}
function used(pid) {
  const memory = readFileSync("/proc/" + pid + "/smaps_rollup", "utf8")
  const stat = readFileSync("/proc/" + pid + "/stat", "utf8").split(") ")[1].split(" ")
  return {
    privateKiB: Number(memory.match(/^Private_Dirty:\s+(\d+) kB$/m)[1]),
    threads: readdirSync("/proc/" + pid + "/task").length,
    cpuSeconds: (Number(stat[11]) + Number(stat[12])) / ticksPerSecond,
  }
}
const kernelTcpKiB = () => Number(readFileSync("/proc/net/sockstat", "utf8").match(/^TCP:.* mem (\d+)$/m)[1]) * 4
function signer() {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519")
  const encoded = (value) => Buffer.from(value).toString("base64url")
  const keys = [{ ...publicKey.export({ format: "jwk" }), alg: "EdDSA", kid: "k1" }]
  const server = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: () => Response.json({ keys }) })
  const token = (cell, person, role) => {
    const now = Math.floor(Date.now() / 1000)
    const claims = {
      ...{ iat: now, exp: now + signedForSeconds, iss: "bench", aud: "norn-cell", sub: person },
      norn: { kind: "user", org: "org_" + cell, env: "dev", role, amr: "password", domainRoles: ["clerk"], attributes: {} },
    }
    const body = encoded(JSON.stringify({ alg: "EdDSA", kid: "k1" })) + "." + encoded(JSON.stringify(claims))
    return "Bearer " + body + "." + encoded(sign(null, Buffer.from(body), privateKey))
  }
  return { token, url: "http://127.0.0.1:" + server.port + "/jwks", stop: () => server.stop(true) }
}
async function stop(children) {
  for (const child of children) {
    child?.kill()
    await child?.exited
  }
}
async function start(scratch, keys) {
  const [guard, peer, metrics, listen] = await Promise.all([freePort(), freePort(), freePort(), freePort()])
  const admin = randomBytes(16).toString("hex")
  const engineUrl = "http://127.0.0.1:" + guard
  for (const place of ["log", "objects"]) mkdirSync(scratch + "/" + place)
  const only = { datacenter_label: 1, is_leader: true, public_url: engineUrl, peer_url: "http://127.0.0.1:" + peer }
  writeFileSync(scratch + "/engine.json", JSON.stringify({ topology: { datacenter_label: 1, datacenters: { default: only } } }))
  const run = (command, name, env) =>
    Bun.spawn(command, {
      ...{ stdin: "ignore", stdout: Bun.file(scratch + "/" + name + ".out"), stderr: Bun.file(scratch + "/" + name + ".err") },
      env: { PATH: process.env.PATH, HOME: scratch, RUST_LOG: "warn", ...env },
    })
  const engine = run([engineExe, "--config", scratch + "/engine.json"], "engine", {
    ...{ RIVET__AUTH__ADMIN_TOKEN: admin, RIVET__GUARD__HOST: "127.0.0.1", RIVET__GUARD__PORT: String(guard) },
    ...{ RIVET__API_PEER__HOST: "127.0.0.1", RIVET__API_PEER__PORT: String(peer) },
    ...{ RIVET__METRICS__HOST: "127.0.0.1", RIVET__METRICS__PORT: String(metrics) },
    RIVET__STORAGE__LOG_DIRECTORY: scratch + "/log",
    RIVET__OBJECT_STORAGE__PRIMARY__FILE_SYSTEM__PATH: scratch + "/objects",
    ...{ RIVET__STORAGE__BALANCING__ENABLED: "false", RIVET__STORAGE__AUTO_PROVISION_PARTITIONS: "1" },
  })
  let host
  try {
    await until("engine", async () => (await fetch(engineUrl + "/health")).ok)
    host = run([hostExe], "host", {
      ...{ RIVET_ENDPOINT: "http://default:" + admin + "@127.0.0.1:" + guard, NORN_LISTEN: "127.0.0.1:" + listen },
      ...{ NORN_JWT_ISSUER: "bench", NORN_JWKS_URL: keys.url, NORN_LIVE_UPDATES_ENABLED: "true" },
    })
    const base = "http://127.0.0.1:" + listen
    await until("host", async () => (await fetch(base + "/readyz")).ok)
    return { engine, host, base }
  } catch (error) {
    await stop([host, engine])
    throw error
  }
}
async function install({ base }, keys, scratch, cell) {
  const compiled = scratch + "/" + cell + ".json"
  const options = ["compile", scratch + "/inventory.ts", "--org", "org_" + cell, "--env", "dev", "--out", compiled]
  const made = spawnSync(nornExe, options, { encoding: "utf8" })
  assert.equal(made.status, 0, made.stderr)
  const read = JSON.parse(readFileSync(compiled, "utf8"))
  const artifacts = Array.isArray(read) ? read : read.artifacts
  const post = async (path, body) => {
    const response = await fetch(base + path + scope(cell), {
      method: "POST",
      headers: { authorization: keys.token(cell, "user:owner", "admin"), "content-type": "application/json" },
      body: JSON.stringify(body),
    })
    const text = await response.text()
    assert.ok(response.ok, path + " " + response.status + " " + text.slice(0, 600))
    return JSON.parse(text)
  }
  const plan = await post("/v1/cell/definitions:plan", { artifacts })
  await post("/v1/cell/definitions:apply", { artifacts, expectedVersion: plan.activeVersion ?? plan.version ?? 1 })
  for (let bin = 0; bin < 50; bin++) {
    await post("/v2/actions/inventory.receive", { ids: { bin: "b" + bin }, input: { qty: 1 }, idempotencyKey: "r" + bin })
  }
}
function open({ base }, tokens, index, lost) {
  const cell = index % cells
  const person = "user:clerk-" + Math.floor(index / cells / maxPersonConnections)
  const socket = new WebSocket(base.replace("http:", "ws:") + "/v1/subscribe" + scope(cell), {
    headers: { authorization: tokens(cell, person) },
    protocols: ["norn.live.v2"],
  })
  socket.binaryType = "nodebuffer"
  const path = "/v1/objects/inventory.Bin" + scope(cell) + "&limit=50"
  const ready = new Promise((ok, fail) => {
    socket.onclose = ({ code, reason }) => {
      lost.count++
      fail(new Error("Socket " + index + " closed with " + code + " " + reason))
    }
    socket.onopen = () => socket.send(JSON.stringify({ type: "subscribe", id: "p", path }))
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
const scratch = mkdtempSync(resolve(tmpdir(), "norn-rivet-"))
const keys = signer()
let stack
try {
  writeFileSync(scratch + "/inventory.ts", model)
  stack = await start(scratch, keys)
  for (let cell = 0; cell < cells; cell++) await install(stack, keys, scratch, cell)
  await Bun.sleep(3000)
  const read = () => ({ host: used(stack.host.pid), engine: used(stack.engine.pid), kernel: kernelTcpKiB() })
  const empty = read()
  const held = new Map()
  const tokens = (cell, person) => {
    const known = cell + person
    if (!held.has(known)) held.set(known, keys.token(cell, person, "member"))
    return held.get(known)
  }
  const sockets = []
  const lost = { count: 0 }
  const opening = performance.now()
  while (sockets.length < connections) {
    const size = Math.min(openTogether, connections - sockets.length)
    const batch = Array.from({ length: size }, (_, place) => open(stack, tokens, sockets.length + place, lost))
    sockets.push(...batch.map(({ socket }) => socket))
    await Promise.all(batch.map(({ ready }) => ready))
  }
  const openedSeconds = (performance.now() - opening) / 1000
  await Bun.sleep(3000)
  const before = read()
  const began = performance.now()
  await Bun.sleep(quietSeconds * 1000)
  const after = read()
  const seconds = (performance.now() - began) / 1000
  assert.equal(lost.count, 0, "sockets closed before they were measured")
  const each = (name) => ({
    emptyKiB: empty[name].privateKiB,
    privateKiB: after[name].privateKiB,
    privateKiBEach: round((after[name].privateKiB - empty[name].privateKiB) / connections),
    threads: after[name].threads,
    idleCpuPercent: round(((after[name].cpuSeconds - before[name].cpuSeconds) / seconds) * 100),
  })
  const kernelTcpKiBEach = round((after.kernel - empty.kernel) / connections)
  console.log(JSON.stringify({ connections, cells, openedSeconds: round(openedSeconds), host: each("host"), engine: each("engine"), kernelTcpKiBEach }, null, 2))
  for (const socket of sockets) socket.close()
} catch (error) {
  for (const name of ["host.out", "host.err", "engine.err"]) {
    try {
      console.error(name + ": " + readFileSync(scratch + "/" + name, "utf8").slice(-2000))
    } catch {}
  }
  throw error
} finally {
  await stop([stack?.host, stack?.engine])
  keys.stop()
  rmSync(scratch, { recursive: true, force: true })
}
