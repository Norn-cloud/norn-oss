import { spawn, spawnSync } from "node:child_process"
import { createHash, randomBytes } from "node:crypto"
import { createWriteStream, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { setTimeout as sleep } from "node:timers/promises"

const [, , engine, bin] = process.argv
if (!engine || !bin) throw new Error("usage: node scripts/ci/hosted-forks.mjs RIVET_ENGINE BIN_DIR")
const engineSha = "9bf4bbf2103451abc21985bc897e47c9145901b469034ecdd1332dd7ba7ab9cf"
const found = createHash("sha256").update(readFileSync(engine)).digest("hex")
if (found !== engineSha) throw new Error(`the engine is not the pinned one: ${found}`)

const dir = mkdtempSync(join(tmpdir(), "hosted-forks-"))
const port = 26000 + Math.floor(Math.random() * 3000)
const api = `http://127.0.0.1:${port}`
const web = `http://127.0.0.1:${port + 1000}`
const cell = "org_demo/dev"
const query = "orgId=org_demo&environmentId=dev"
const admin = randomBytes(16).toString("hex")
const token = randomBytes(16).toString("hex")
const settings = join(dir, "homes.json")
writeFileSync(settings, JSON.stringify({
  endpoint: api,
  namespace: "default",
  token: admin,
  deployment: "conformance",
  signingKey: randomBytes(32).toString("base64"),
}), { mode: 0o600 })
for (const name of ["logs", "objects"]) mkdirSync(join(dir, name))

const engineEnv = {
  RIVET__AUTH__ADMIN_TOKEN: admin,
  RIVET__GUARD__HOST: "127.0.0.1",
  RIVET__GUARD__PORT: `${port}`,
  RIVET__API_PEER__HOST: "127.0.0.1",
  RIVET__API_PEER__PORT: `${port + 1}`,
  RIVET__METRICS__HOST: "127.0.0.1",
  RIVET__METRICS__PORT: `${port + 10}`,
  RIVET__STORAGE__LOG_DIRECTORY: join(dir, "logs"),
  RIVET__OBJECT_STORAGE__PRIMARY__FILE_SYSTEM__PATH: join(dir, "objects"),
  RIVET__STORAGE__BALANCING__ENABLED: "false",
  RIVET__STORAGE__AUTO_PROVISION_PARTITIONS: "1",
  RIVET__STORAGE__LOG_SHARD__MAX_DISK_BYTES: "4294967296",
  RIVET__STORAGE__COLD_STORE__DISK_CACHE_BYTES: "0",
  RIVET__STORAGE__WRITE_TO_COLD_AFTER_MS: "5000",
  RIVET__STORAGE__STOP_TIMEOUT_MS: "6000",
  RIVET__STORAGE__STOP_TEARDOWN_MS: "2000",
  RIVET__PEGBOARD__NODE_LOST_THRESHOLD: "7000",
}
const host = {
  ...process.env,
  RIVET_ENDPOINT: api,
  RIVET_TOKEN: admin,
  RIVET_NAMESPACE: "default",
  NORN_HOME_DEPLOYMENT: "conformance",
}
const homesBin = resolve(bin, "norn-homes")
const children = new Set()
let checks = 0

const start = (name, file, env) => {
  const child = spawn(file, [], { env, stdio: ["ignore", "pipe", "pipe"] })
  const log = createWriteStream(join(dir, `${name}.log`), { flags: "a" })
  child.stdout.pipe(log)
  child.stderr.pipe(log)
  children.add(child)
  child.on("exit", () => children.delete(child))
  return child
}
const ok = (what, held, shown) => {
  if (!held) throw new Error(`FAILED ${what}: ${JSON.stringify(shown)}`)
  checks += 1
  console.log(`ok: ${what}`)
}
const until = async (what, ask, seconds = 30) => {
  const end = Date.now() + seconds * 1000
  let last
  while (Date.now() < end) {
    try {
      last = await ask()
      if (last) return last
    } catch (error) {
      last = error
    }
    await sleep(200)
  }
  throw new Error(`FAILED waiting for ${what}: ${last}`)
}
const homes = (...words) => spawnSync(homesBin, [settings, ...words], { encoding: "utf8", timeout: 120_000 })
const told = (...words) => {
  const ran = homes(...words)
  if (ran.status !== 0) throw new Error(`FAILED norn-homes ${words.join(" ")}: ${ran.stdout}${ran.stderr}`)
  return ran.stdout.trim()
}
const call = async (base, path, init = {}) => {
  const answered = await fetch(`${base}${path}`, { ...init, signal: AbortSignal.timeout(20_000) })
  const text = await answered.text()
  let body = text
  try {
    body = JSON.parse(text)
  } catch {}
  return { status: answered.status, body }
}
const rivet = (method, path, body) =>
  call(api, `${path}${path.includes("?") ? "&" : "?"}namespace=default`, {
    method,
    headers: { "x-rivet-token": admin, "content-type": "application/json" },
    ...(body ? { body: JSON.stringify(body) } : {}),
  })
const actors = async () => {
  const listed = await rivet("GET", "/actors?name=cell&limit=100")
  return listed.body.actors ?? []
}
const person = {
  authorization: `Bearer ${token}`,
  "content-type": "application/json",
  "x-norn-actor": "ana",
  "x-norn-roles": "clerk,member,admin",
}
const main = (path, body) =>
  call(web, `${path}?${query}`, {
    method: body ? "POST" : "GET",
    headers: person,
    ...(body ? { body: JSON.stringify(body) } : {}),
  })
const act = (action, order, input = {}) =>
  main(`/v2/actions/bench.${action}`, { ids: { order }, input, idempotencyKey: `${action}-${order}` })
const inside = (actor, path, init = {}) =>
  call(api, `/gateway/${actor}@${admin}/request${path}`, init)
const probe = async (actor) => {
  const answered = await inside(actor, "/_norn/home")
  if (answered.status !== 200) throw new Error(JSON.stringify(answered))
  return answered.body
}
const world = () => randomBytes(16).toString("hex")
const keyOf = (fork) => `org_demo\\/dev/fork/${fork}`
const median = (values) => values.toSorted((a, b) => a - b)[Math.floor(values.length / 2)]

const scenario = async () => {
  start("engine", resolve(engine), { PATH: process.env.PATH, HOME: dir, ...engineEnv })
  await until("the engine", async () => (await rivet("GET", "/actors?name=cell")).status === 200)
  const key = told("key")
  const runnerEnv = {
    ...host,
    NORN_LISTEN: web.slice(7),
    NORN_DEV_TOKEN: token,
    NORN_HOME_KEYS: key,
    NORN_HOME_ENFORCED: "true",
  }
  const runner = () => start("runner", resolve(bin, "norn-cell-rivet"), runnerEnv)
  let running = runner()
  await until("the runner", async () => (await call(web, "/readyz")).status === 200)

  const early = await main("/v1/objects/bench.Order/o1")
  ok("a cell without a certificate serves nobody", early.status === 503, early)
  ok("an outsider cannot reach the host's paths", (await main("/_norn/home")).status === 404 && (await main("/_norn/forks")).status === 404)
  ok("the sweep certifies the cell", told("sweep").includes("certified: org_demo"))
  ok("a second sweep finds nothing to do", told("sweep") === "")

  const base = (await main("/v1/cell:provision", { baseSha256: "0".repeat(64), artifacts: [] })).body
  const baseSha256 = /sha256 ([0-9a-f]{64})/.exec(base.explanation)?.[1]
  const artifacts = JSON.parse(readFileSync(new URL("../../crates/norn-cell-rivet/tests/fixtures/hosted_fork.json", import.meta.url)))
  const provisioned = await main("/v1/cell:provision", { baseSha256, artifacts })
  ok("the cell is provisioned", provisioned.status === 200, provisioned)
  for (const order of ["o1", "o2"]) {
    const opened = await act("open", order, { note: order })
    ok(`order ${order} is saved`, opened.status === 200, opened)
  }
  const waiting = await act("wait", "o1")
  const due = Date.now() + 20_000
  ok("a timer is set in main", waiting.status === 200, waiting)

  const source = (await actors()).find((actor) => !actor.forked_from)
  const atFork = (await probe(source.actor_id)).commits
  const first = world()
  const made = JSON.parse(told("fork", cell, first, "ana"))
  ok("a fork becomes ready", made.stage === "ready" && made.forkActorId, made)
  const again = JSON.parse(told("fork", cell, first, "ana"))
  ok("asking again returns the same fork", again.forkActorId === made.forkActorId, again)
  const standing = await probe(made.forkActorId)
  ok("the fork stands as a preview at main's head", standing.standing === "preview" && standing.commits === atFork, standing)
  const entered = await inside(made.forkActorId, `/v1/objects/bench.Order/o1?${query}`, { headers: { ...person, "x-norn-cell": cell } })
  ok("nobody enters a fork yet", entered.status === 403, entered)

  const wild = world()
  const copied = await rivet("POST", `/actors/${source.actor_id}/fork`, { key: keyOf(wild) })
  const stray = await until("the stray copy", async () => {
    const seen = await probe(copied.body.actor.actor_id)
    return seen.quarantined && seen
  })
  ok("a copy main never asked for is set aside", stray.standing === "refused" && !stray.certified, stray)
  const twin = await rivet("POST", `/actors/${source.actor_id}/fork`, { key: "org_other\\/dev" })
  const other = await until("the twin", () => probe(twin.body.actor.actor_id))
  ok("a copy under another organisation's key is refused", other.standing === "refused", other)
  const taken = await rivet("POST", `/actors/${source.actor_id}/fork`, { key: keyOf(first) })
  ok("one key never holds two forks", taken.status >= 400 && taken.body.code === "duplicate_key", taken)
  ok("the sweep reports the stray copy", told("sweep").includes("nobody asked for"))

  const times = []
  const many = []
  for (let n = 0; n < 7; n += 1) {
    const next = world()
    const begun = performance.now()
    many.push(JSON.parse(told("fork", cell, next, "ana")))
    times.push(performance.now() - begun)
  }
  ok("seven more forks are ready", many.every((fork) => fork.stage === "ready"), many)

  const broken = []
  for (const delay of [15, 40, 80, 130]) {
    const next = world()
    broken.push(next)
    const asking = spawn(homesBin, [settings, "fork", cell, next, "ana"], { stdio: "ignore" })
    await sleep(delay)
    asking.kill("SIGKILL")
  }
  await sleep(300)
  told("sweep")
  const listed = JSON.parse(told("list", cell))
  const half = listed.filter((fork) => fork.stage !== "ready")
  ok("forks cut off half way are finished by the sweep", half.length === 0, half)
  console.log(`cut-off forks that main had recorded: ${broken.filter((name) => listed.some((fork) => fork.world === name)).length} of ${broken.length}`)

  await sleep(Math.max(0, due - Date.now()))
  const fired = await until("main's timer", async () => {
    const order = await main("/v1/objects/bench.Order/o1")
    return order.body.values?.status === "expired" && order
  })
  ok("main's timer fires", fired.status === 200)
  await sleep(4000)
  const quiet = await probe(made.forkActorId)
  ok("the same timer never fires in the fork", quiet.commits === atFork, quiet)

  running.kill("SIGKILL")
  await sleep(500)
  running = runner()
  const back = await until("the fork after a crash", async () => {
    const seen = await probe(made.forkActorId)
    return seen.standing === "preview" && seen
  }, 60)
  ok("a fork survives a killed runner unchanged", back.commits === atFork, back)
  const mainBack = await until("main after a crash", async () => {
    const order = await main("/v1/objects/bench.Order/o2")
    return order.status === 200 && order
  }, 60)
  ok("main survives a killed runner", mainBack.body.values.note === "o2", mainBack)

  const gone = JSON.parse(told("discard", cell, first))
  ok("a fork can be discarded", gone.stage === "discarded", gone)
  ok("its actor is gone", !(await actors()).some((actor) => actor.actor_id === made.forkActorId))
  ok("discarding again changes nothing", JSON.parse(told("discard", cell, first)).stage === "discarded")
  ok("a discarded fork cannot come back", homes("fork", cell, first, "ana").status !== 0)
  const late = await rivet("POST", `/actors/${source.actor_id}/fork`, { key: keyOf(first) })
  ok("a copy that lands after its discard is made", late.status === 200, late)
  told("sweep")
  ok("the sweep removes the late copy", !(await actors()).some((actor) => actor.key === keyOf(first)))
  const brief = world()
  told("fork", cell, brief, "ana", `${Date.now() + 1500}`)
  await sleep(1600)
  told("sweep")
  ok("a fork past its keeping time is discarded", JSON.parse(told("list", cell)).find((fork) => fork.world === brief).stage === "discarded")

  const child = many[0].forkActorId
  await rivet("DELETE", `/actors/${source.actor_id}`)
  await until("main's removal", async () => !(await actors()).some((actor) => actor.actor_id === source.actor_id))
  running.kill("SIGKILL")
  await sleep(500)
  running = runner()
  const orphan = await until("the fork of a removed main", async () => {
    const seen = await probe(child)
    return seen.standing === "preview" && seen
  }, 60)
  ok("a fork stays whole after its source is removed", orphan.commits >= atFork, orphan)
  console.log(`fork to ready, whole command: median ${median(times).toFixed(0)} ms, slowest ${Math.max(...times).toFixed(0)} ms, 7 forks, small cell`)
  console.log(`${checks} checks passed`)
}

let failed = false
try {
  await scenario()
} catch (error) {
  failed = true
  console.error(error)
  for (const name of ["runner", "engine"]) {
    try {
      console.error(`--- ${name}\n${readFileSync(join(dir, `${name}.log`), "utf8").split("\n").slice(-40).join("\n")}`)
    } catch {}
  }
}
for (const child of children) child.kill("SIGKILL")
await sleep(300)
rmSync(dir, { recursive: true, force: true })
process.exit(failed ? 1 : 0)
