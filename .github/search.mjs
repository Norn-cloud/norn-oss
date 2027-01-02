import { execFileSync, spawn } from "node:child_process"
import { generateKeyPairSync, randomBytes, sign } from "node:crypto"
import { mkdirSync, mkdtempSync, openSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { createServer } from "node:http"
import { connect } from "node:net"
import { createServer as secure } from "node:tls"
import { tmpdir } from "node:os"
import { join } from "node:path"

const [engine, runner, artifacts] = process.argv.slice(2)
const root = mkdtempSync(join(tmpdir(), "hosted-"))
const limit = setTimeout(() => finish("time limit"), 900_000)
const startedAt = Date.now()
const step = what => console.log(Math.round((Date.now() - startedAt) / 100) / 10 + " s", what)
const port = { guard: 28420, peer: 28421, metrics: 28422, runner: 28423, keys: 28424, tls: 28425 }
const admin = randomBytes(24).toString("hex")
const { publicKey, privateKey } = generateKeyPairSync("ed25519")
const keys = createServer((_, res) =>
  res.writeHead(200, { "content-type": "application/json" }).end(
    JSON.stringify({ keys: [{ ...publicKey.export({ format: "jwk" }), kid: "trial", alg: "EdDSA", use: "sig" }] }))).listen(port.keys, "127.0.0.1")
const children = []
let done = false
async function finish(why) {
  if (done) return
  done = true
  clearTimeout(limit)
  for (const child of children.reverse()) {
    if (child.exitCode !== null) continue
    const gone = new Promise(ok => child.once("exit", ok))
    child.kill("SIGTERM")
    await Promise.race([gone, Bun.sleep(15_000)])
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL")
  }
  keys.close()
  if (why) for (const log of ["engine", "runner"]) console.error(log, readFileSync(join(root, log + ".log"), "utf8").replaceAll(admin, "").slice(-1500))
  rmSync(root, { recursive: true, force: true })
  if (why) console.error(why)
  process.exit(why ? 1 : 0)
}
function start(label, bin, env) {
  const log = openSync(join(root, label + ".log"), "a")
  const child = spawn(bin, [], { cwd: root, stdio: ["ignore", log, log], env: { HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", RUST_LOG: "warn", ...env } })
  children.push(child)
  child.on("exit", code => child.expected || finish(`${label} ended early (${code})`))
  return child
}
const b64 = value => Buffer.from(JSON.stringify(value)).toString("base64url")
function bearer(org = "org_a") {
  const now = Math.floor(Date.now() / 1000)
  const data = `${b64({ alg: "EdDSA", typ: "JWT", kid: "trial" })}.${b64({ iss: "https://trial.invalid", aud: "norn-cell", sub: "ada", iat: now - 2, exp: now + 200, norn: { kind: "user", org, env: "dev", role: "owner", domainRoles: ["clerk"], amr: "password", accountablePerson: "ada" } })}`
  return `Bearer ${data}.${sign(null, Buffer.from(data), privateKey).toString("base64url")}`
}
async function ready(at, path) {
  for (let n = 0; n < 240; n++) {
    if (await fetch(`http://127.0.0.1:${at}${path}`, { signal: AbortSignal.timeout(2000) }).then(r => r.ok, () => false)) return
    await Bun.sleep(250)
  }
  throw Error(path + " not ready")
}
async function ask(path, body, org = "org_a") {
  const began = performance.now()
  const response = await fetch(`http://127.0.0.1:${port.runner}${path}${path.includes("?") ? "&" : "?"}orgId=${org}&environmentId=dev`, {
    method: body ? "POST" : "GET", body: body && JSON.stringify(body),
    headers: { authorization: bearer(org), "content-type": "application/json" }, signal: AbortSignal.timeout(20_000),
  })
  const text = await response.text()
  const ms = performance.now() - began
  if (!response.ok) throw Error(`${path} ${response.status} ${text.slice(0, 500)}`)
  return { ms, value: JSON.parse(text) }
}
const check = (fine, what, value) => { if (!fine) throw Error(`${what}: ${JSON.stringify(value).slice(0, 600)}`) }
let reasons = {}
const find = async (mode, words, more = {}) => {
  const query = { mode, text: null, vector: null, substring: null, filters: [], top_k: 50, include_snippets: true, ...more }
  query[mode === "trigram" ? "substring" : "text"] = words
  const told = await ask("/v2/search/query", { query }).catch(error => { const why = /search\.(catching_up|snapshot_moved)/.exec(String(error))?.[1]; if (!why) throw error; reasons[why] = (reasons[why] ?? 0) + 1; return null })
  return told && { ...told, ids: told.value.hits.map(hit => hit.object_id).sort() }
}
const caughtUp = async (...query) => {
  const began = performance.now()
  for (let n = 1; performance.now() - began < 240_000; n++) {
    const told = await find(...query)
    if (!told && n % 20 === 0) step(`still waiting after ${n} queries ${JSON.stringify(reasons)}`)
    if (told) return { ...told, queries: n, ms: performance.now() - began }
  }
  throw Error("the index never caught up")
}
const same = (told, ids, what) => check(JSON.stringify(told.ids) === JSON.stringify([...ids].sort()), what, told.value)
const median = all => Math.round([...all].sort((a, b) => a - b)[all.length >> 1] * 10) / 10
const write = (id, title, body, salary = "9999 hidden") => ask("/v2/actions/desk.write", { ids: { note: id }, input: { title, body, salary }, idempotencyKey: "write-" + id }).then(told => check(told.value.ok === true, "write", told.value))
const retitle = (id, title, key) => ask("/v2/actions/desk.retitle", { ids: { note: id }, input: { title }, idempotencyKey: key }).then(told => check(told.value.ok === true, "retitle", told.value))
try {
  for (const dir of ["objects", "log", "lake"]) mkdirSync(join(root, dir))
  const ssl = (...args) => execFileSync("openssl", args, { cwd: root, stdio: "ignore" })
  ssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-keyout", "ca.key", "-out", "ca.pem", "-days", "2", "-subj", "/CN=trial root", "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign")
  ssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-keyout", "leaf.key", "-out", "leaf.csr", "-subj", "/CN=localhost")
  writeFileSync(join(root, "leaf.ext"), "subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n")
  ssl("x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-out", "leaf.pem", "-days", "2", "-extfile", "leaf.ext")
  secure({ key: readFileSync(join(root, "leaf.key")), cert: readFileSync(join(root, "leaf.pem")) }, client => {
    const inner = connect(port.guard, "127.0.0.1")
    client.pipe(inner).pipe(client)
    for (const [one, other] of [[client, inner], [inner, client]]) one.on("error", () => other.destroy()).on("close", () => other.destroy())
  }).listen(port.tls, "127.0.0.1")
  start("engine", engine, {
    RIVET__STORAGE__AUTO_PROVISION_PARTITIONS: "1", RIVET__STORAGE__BALANCING__ENABLED: "false", RIVET__TELEMETRY__ENABLED: "false",
    RIVET__METRICS__HARDWARE__DISK_PROBE: "false", RIVET__OBJECT_STORAGE__PRIMARY__FILE_SYSTEM__PATH: join(root, "objects"),
    RIVET__STORAGE__LOG_SHARD__MAX_DISK_BYTES: "536870912", RIVET__STORAGE__COLD_STORE__DISK_CACHE_BYTES: "134217728",
    RIVET__STORAGE__LOG_DIRECTORY: join(root, "log"), RIVET__AUTH__ADMIN_TOKEN: admin,
    RIVET__GUARD__HOST: "127.0.0.1", RIVET__GUARD__PORT: String(port.guard), RIVET__API_PEER__HOST: "127.0.0.1", RIVET__API_PEER__PORT: String(port.peer),
    RIVET__METRICS__HOST: "127.0.0.1", RIVET__METRICS__PORT: String(port.metrics),
  })
  await ready(port.guard, "/ready")
  const pool = await fetch(`http://127.0.0.1:${port.guard}/pools/default?namespace=default`, { method: "PUT", body: "{}", headers: { authorization: `Bearer ${admin}`, "content-type": "application/json" } })
  if (!pool.ok) throw Error("pool " + pool.status)
  const serve = () => start("runner", runner, {
    RIVET_ENDPOINT: `https://default:${admin}@localhost:${port.tls}`, SSL_CERT_FILE: join(root, "ca.pem"), NORN_LISTEN: `127.0.0.1:${port.runner}`,
    NORN_JWT_ISSUER: "https://trial.invalid", NORN_JWKS_URL: `http://127.0.0.1:${port.keys}/jwks`, NORN_JWT_AUDIENCE: "norn-cell",
    NORN_SEARCH_ENABLED: "true", NORN_LAKE_DIR: join(root, "lake"),
  })
  let host = serve()
  await ready(port.runner, "/healthz")
  const change = { artifacts: JSON.parse(readFileSync(artifacts, "utf8")) }
  const plan = await ask("/v1/cell/definitions:plan", change)
  await ask("/v1/cell/definitions:apply", { ...change, expectedVersion: plan.value.baseVersion })
  same(await caughtUp("bm25_wand", "anything"), [], "an empty workspace")
  await write("cafe", "Café menu", "espresso and water")
  await write("school", "المَدْرَسَة الكبيرة", "term dates")
  await write("plain", "Quarterly plan", "numbers for the board")
  same(await caughtUp("bm25_wand", "CAFE"), ["cafe"], "a word without its accent")
  same(await caughtUp("bm25_wand", "مدرسه"), ["school"], "an Arabic word without article and vowels")
  same(await caughtUp("trigram", "uarterl"), ["plain"], "part of a word")
  const withheld = (await ask("/v1/objects/desk.Note/plain")).value
  check(!JSON.stringify(withheld.values).includes("9999"), "the salary is withheld", withheld)
  for (const mode of ["bm25_wand", "bm25_exhaustive", "trigram"]) {
    const told = await caughtUp(mode, "9999")
    same(told, [], "a withheld value")
    check(told.value.total_hits === 0, "a withheld value is not counted", told.value)
  }
  await retitle("plain", "Yearly outlook", "title-1")
  same(await caughtUp("bm25_wand", "quarterly"), [], "the old title")
  same(await caughtUp("bm25_wand", "outlook"), ["plain"], "the new title")
  host.expected = true
  const gone = new Promise(ok => host.once("exit", ok))
  host.kill("SIGKILL")
  await gone
  host = serve()
  await ready(port.runner, "/healthz")
  let restarted
  for (let n = 0; n < 60 && !restarted; n++) restarted = await write("after", "Written after a restart", "harbour").then(() => true, () => Bun.sleep(1000))
  check(restarted, "a save after the restart", {})
  same(await caughtUp("bm25_wand", "harbour outlook"), ["after", "plain"], "both sides of a restart")
  const removed = await fetch(`http://127.0.0.1:${port.runner}/v2/search/index?orgId=org_a&environmentId=dev`, { method: "POST", body: "{}", headers: { authorization: bearer(), "content-type": "application/json" } })
  check(process.env.OLDER ? removed.status >= 400 : removed.status === 400, "an index request with documents", removed.status)
  const stranger = await fetch(`http://127.0.0.1:${port.runner}/v2/search/query?orgId=org_a&environmentId=dev`, { method: "POST", body: "{}", headers: { "content-type": "application/json" } })
  check([401, 403].includes(stranger.status), "a caller without a token", stranger.status)
  const refresh = body => fetch(`http://127.0.0.1:${port.runner}/v2/search/index?orgId=org_a&environmentId=dev`, { method: "POST", body, headers: { authorization: bearer(), "content-type": "application/json" } })
  step("small checks done")
  const bulk = Number(process.env.NORN_TRIAL)
  let next = 0
  await Promise.all(Array.from({ length: 8 }, async () => { for (let n = next++; n < bulk; n = next++) { await write("bulk" + n, `Ticket ${n} ${n % 100 === 0 ? "rare" : "usual"}`, "pump valve gasket seal ".repeat(8)); if (n % 500 === 0) step(`bulk ${n}`) } }))
  step("bulk saved")
  const first = await caughtUp("bm25_wand", "rare")
  check(first.ids.length === Math.min(50, bulk / 100), "the rare word", first.ids.length)
  step(`caught up after ${Math.round(first.ms)} ms`)
  const quiet = [], saved = [], rounds = Number(process.env.ROUNDS ?? 20)
  for (let n = 0; n < rounds; n++) { quiet.push((await find("bm25_wand", "rare")).ms); if (n % 5 === 0) step(`quiet search ${n}: ${Math.round(quiet.at(-1))} ms`) }
  step(`quiet searches: median ${median(quiet)} ms`)
  for (let n = 0; n < rounds; n++) {
    await retitle("bulk" + n, `Moved ${n} unique${n}`, "move-" + n)
    const told = await find("bm25_wand", "unique" + n)
    check(told, "an answer right after a save", n)
    same(told, ["bulk" + n], "a change just saved")
    saved.push(told.ms)
    if (n % 5 === 0) step(`search after save ${n}: ${Math.round(told.ms)} ms`)
  }
  step(`searches after a save: median ${median(saved)} ms`)
  const fresh = process.env.OLDER ? undefined : await refresh(undefined)
  if (fresh) check(fresh.status === 200 && (await fresh.json()).manifest, "an index request without a body", fresh.status)
  const alone = [], during = [], busy = { answered: [], refused: 0, savesMs: [] }
  const busyFrom = performance.now()
  reasons = {}
  const saving = (async () => { for (let n = 0; performance.now() - busyFrom < 20_000; n++) busy.savesMs.push((await ask("/v2/actions/desk.retitle", { ids: { note: "bulk" + (100 + n % 800) }, input: { title: `Busy ${n} ${(100 + n % 800) % 100 === 0 ? "rare" : ""}` }, idempotencyKey: "busy-" + n })).ms) })()
  while (performance.now() - busyFrom < 20_000) { const told = await find("bm25_wand", "rare"); if (told) busy.answered.push(told.ms); else busy.refused++ }
  await saving
  console.log(JSON.stringify(["whole index, nonstop saves", { answered: busy.answered.length, refused: busy.refused, reasons, medianMs: busy.answered.length ? median(busy.answered) : null, saves: busy.savesMs.length, saveMedianMs: median(busy.savesMs), saveMostMs: Math.max(...busy.savesMs) }]))
  for (let n = 0; n < 40; n++) alone.push((await ask("/v2/actions/desk.retitle", { ids: { note: "bulk" + n }, input: { title: `Alone ${n}` }, idempotencyKey: "alone-" + n })).ms)
  const index = readdirSync(join(root, "lake"), { recursive: true }).filter(name => name.includes("search") && name.endsWith("manifest.json"))
  check(index.length === 1, "one stored index", index)
  rmSync(join(root, "lake", index[0], ".."), { recursive: true })
  let rebuilding = true
  const savesFrom = performance.now()
  const again = caughtUp("bm25_wand", "rare").finally(() => { rebuilding = false })
  for (let n = 0; rebuilding && performance.now() - savesFrom < 90_000; n++) during.push((await ask("/v2/actions/desk.retitle", { ids: { note: "bulk" + (100 + n % 800) }, input: { title: `During ${n} ${(100 + n % 800) % 100 === 0 ? "rare" : ""}` }, idempotencyKey: "during-" + n })).ms)
  step(`saves stopped after ${during.length}, rebuilt ${!rebuilding}`)
  const rebuilt = await again
  check(rebuilt.ids.length === Math.min(50, bulk / 100 - 1), "the rare word after a rebuild", rebuilt.ids.length)
  const most = all => Math.round(Math.max(...all) * 10) / 10
  console.log(JSON.stringify(["saves", { aloneMs: median(alone), aloneMostMs: most(alone), duringMs: median(during), duringMostMs: most(during), during: during.length, rebuildMs: Math.round(rebuilt.ms) }]))
  console.log(JSON.stringify(["search", { records: bulk + 4, catchUpMs: Math.round(first.ms), catchUpQueries: first.queries, queryMs: median(quiet), queryAfterSaveMs: median(saved) }]))
  await finish()
} catch (error) { await finish(String(error?.stack ?? error)) }
