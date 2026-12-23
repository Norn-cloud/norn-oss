import { generateKeyPairSync, randomBytes, sign } from "node:crypto"
import { mkdirSync, mkdtempSync, openSync, readFileSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

const [engine, oldRunner, newRunner, cli] = process.argv.slice(2)
const root = mkdtempSync(join(tmpdir(), "rivet-cell-")), admin = randomBytes(16).toString("hex")
const { publicKey, privateKey } = generateKeyPairSync("ed25519")
const b64 = (value) => Buffer.from(value).toString("base64url")
const keys = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: () => Response.json({ keys: [{ ...publicKey.export({ format: "jwk" }), alg: "EdDSA", kid: "k" }] }) })
const bearer = (env) => {
  const now = Math.floor(Date.now() / 1000)
  const body = b64(JSON.stringify({ alg: "EdDSA", kid: "k" })) + "." + b64(JSON.stringify({ iat: now, exp: now + 120, iss: "check", aud: "norn-cell", sub: "alice", norn: { kind: "user", org: "org_check", env, role: "admin", amr: "password" } }))
  return "Bearer " + body + "." + b64(sign(null, Buffer.from(body), privateKey))
}
const endpoint = "http://127.0.0.1:6420"
mkdirSync(root + "/log"); mkdirSync(root + "/objects")
writeFileSync(root + "/engine.json", JSON.stringify({ topology: { datacenter_label: 1, datacenters: { default: { datacenter_label: 1, is_leader: true, public_url: endpoint, peer_url: "http://127.0.0.1:6421" } } } }))
const engineLog = openSync(root + "/engine.log", "a")
const host = Bun.spawn([engine, "--config", root + "/engine.json"], { stdout: engineLog, stderr: engineLog, env: { ...process.env,
  RIVET__AUTH__ADMIN_TOKEN: admin, RIVET__GUARD__HOST: "127.0.0.1", RIVET__GUARD__PORT: "6420", RIVET__API_PEER__HOST: "127.0.0.1", RIVET__API_PEER__PORT: "6421", RIVET__METRICS__HOST: "127.0.0.1", RIVET__METRICS__PORT: "6430",
  RIVET__STORAGE__LOG_DIRECTORY: root + "/log", RIVET__OBJECT_STORAGE__PRIMARY__FILE_SYSTEM__PATH: root + "/objects", RIVET__STORAGE__BALANCING__ENABLED: "false", RIVET__STORAGE__AUTO_PROVISION_PARTITIONS: "1", RIVET__STORAGE__COLD_STORE__DISK_CACHE_BYTES: "0", RIVET__PEGBOARD__NODE_LOST_THRESHOLD: "7000" } })
const until = async (what, ready, seconds = 120) => {
  const end = Date.now() + seconds * 1000
  for (;;) { const got = await ready().catch(() => undefined); if (got) return got; if (Date.now() > end) throw new Error("no " + what + " after " + seconds + " s"); await Bun.sleep(500) }
}
let runner, runs = 0
const start = async (exe) => {
  const path = root + "/runner-" + ++runs + ".log", log = openSync(path, "a")
  const child = Bun.spawn([exe], { stdout: log, stderr: log, env: { PATH: process.env.PATH, HOME: root, RIVET_ENDPOINT: "http://default:" + admin + "@127.0.0.1:6420", NORN_LISTEN: "127.0.0.1:8787", NORN_JWT_ISSUER: "check", NORN_JWKS_URL: "http://127.0.0.1:" + keys.port + "/jwks" } })
  runner = { child, path }
  await until("runner", async () => (await fetch("http://127.0.0.1:8787/health").then(() => true)))
}
const stop = async (signal = "SIGTERM") => { runner.child.kill(signal); await runner.child.exited; await Bun.sleep(signal === "SIGKILL" ? 9000 : 1000) }
const once = async (env, method, path, body) => {
  const response = await fetch("http://127.0.0.1:8787" + path + "?orgId=org_check&environmentId=" + env, { method, headers: { authorization: bearer(env), "content-type": "application/json" }, body: body && JSON.stringify(body), signal: AbortSignal.timeout(60000) })
  const text = await response.text()
  let said; try { said = JSON.parse(text) } catch { said = { explanation: text } }
  return { status: response.status, said }
}
const call = (env, method, path, body) => until("answer from " + env + path, async () => {
  const got = await once(env, method, path, body)
  return got.status >= 502 || (got.said.code ?? "").startsWith("host.unavailable") ? undefined : got
})
const TEXT = "T.text({ maxBytes: 64 })", INT = "T.int({ lo: 0, hi: 9 })", OPT = "T.option(T.text({ maxBytes: 64 }))"
const source = (code, unique = false) => `import { Norn, T } from "@norn/authoring/v2"
export const ledger = Norn.domain({ namespace: "ledger", version: "1.0.0", scope: ["org", "environment"], access: "ledger.desk" })
export const Shelf = Norn.object(ledger, { name: "Shelf", implements: ["inventory.Item"], properties: { title: T.text({ maxBytes: 64 }) } })
export const Entry = Norn.object(ledger, { name: "Entry", implements: ["inventory.Tag"], properties: { number: T.text({ maxBytes: 64 })${code ? ", code: " + code : ""} }, links: { shelf: T.link(Shelf, "one") }${unique ? ', unique: [["code"]]' : ""} })
export const shelve = Norn.action(ledger, { id: "shelve", produces: { shelf: Shelf }, decide: (_ctx) => ({ write: { shelf: { title: "top" } } }) })
export const add = Norn.action(ledger, { id: "add", pins: { shelf: Shelf }, produces: { entry: Entry }, input: { number: Entry.properties.number${code ? ", code: Entry.properties.code" : ""} }, decide: (ctx) => ({ write: { entry: { shelf: ctx.shelf, number: ctx.input.number${code ? ", code: ctx.input.code" : ""} } } }) })
export const desk = Norn.access(ledger, { id: "desk", grants: { admin: [shelve, add] }, roles: ["admin"] })
`
const compiled = new Map()
const artifacts = async (env, text) => {
  const at = env + "\n" + text
  if (!compiled.has(at)) {
    writeFileSync(root + "/app.ts", text)
    const out = await Bun.$`${cli} compile ${root}/app.ts --org org_check --env ${env}`.quiet().nothrow()
    if (out.exitCode) throw new Error("compile: " + out.stdout.toString().slice(0, 1500) + out.stderr.toString().slice(0, 1500))
    const parsed = JSON.parse(out.stdout.toString()); compiled.set(at, Array.isArray(parsed) ? parsed : parsed.artifacts)
  }
  return compiled.get(at)
}
if (process.env.ONLY_COMPILE) { for (const code of [TEXT, INT, OPT, ""]) await artifacts("dev", source(code)); await artifacts("dev", source(TEXT, true)); console.log("sources compile"); host.kill(); process.exit(0) }
const publish = async (env, text) => {
  const list = await artifacts(env, text), plan = await call(env, "POST", "/v1/cell/definitions:plan", { artifacts: list })
  if (plan.status !== 200) return "plan " + plan.status + " " + JSON.stringify(plan.said).slice(0, 900)
  const got = await call(env, "POST", "/v1/cell/definitions:apply", { artifacts: list, expectedVersion: plan.said.baseVersion })
  return got.status === 200 ? "published" : "apply " + got.status + " " + (got.said.explanation ?? JSON.stringify(got.said)).slice(0, 300)
}
let n = 0
const save = async (env, code) => {
  const id = "e" + ++n
  const got = await call(env, "POST", "/v2/actions/ledger.add", { ids: { shelf: "s1", entry: id }, input: { number: id, ...(code === undefined ? {} : { code }) }, idempotencyKey: "k-" + id })
  return got.status === 200 ? "saved" : got.status + " " + (got.said.explanation ?? JSON.stringify(got.said)).slice(0, 300)
}
const wrong = []
const see = (what, got, wanted) => { const good = wanted(got); if (!good) wrong.push(what + ": " + got); console.log(good ? "ok   " : "WRONG", what + ":", got) }
const yes = (got) => got === "saved" || got === "published", no = (got) => !yes(got)
const plain = (got) => no(got) && !/ 5\d\d /.test(" " + got)
const begin = async (env, text) => { const first = await publish(env, text); see(env + " first publish", first, yes); if (!yes(first)) throw new Error(first); const got = await call(env, "POST", "/v2/actions/ledger.shelve", { ids: { shelf: "s1" }, input: {}, idempotencyKey: "shelf" }); see(env + " shelf", got.status === 200 ? "saved" : JSON.stringify(got), yes) }
const repairs = () => readFileSync(runner.path, "utf8").split("\n").filter((line) => /table rule/i.test(line)).map((line) => line.replace(/\x1b\[[0-9;]*m/g, ""))
let failed
try {
  await until("engine", async () => (await fetch(endpoint + "/health")).ok)
  console.log("# earlier runner")
  await start(oldRunner)
  await begin("removed", source(TEXT)); await publish("removed", source("")); see("removed: earlier runner refuses", await save("removed"), no)
  await begin("optional", source(TEXT)); for (const code of ["a", "b", "c"]) see("optional fill", await save("optional", code), yes); await publish("optional", source(OPT)); see("optional: earlier runner refuses", await save("optional", null), no)
  await begin("unique", source(TEXT, true)); see("unique fill", await save("unique", "a"), yes); await publish("unique", source(TEXT)); see("unique: earlier runner refuses", await save("unique", "a"), no)
  await begin("held", source(TEXT)); for (const code of ["a", "b"]) see("held fill", await save("held", code), yes)
  await stop()
  console.log("# new runner opens the same cells")
  await start(newRunner)
  see("removed: saves after opening", await save("removed"), yes); see("optional: saves after opening", await save("optional", null), yes); see("unique: saves after opening", await save("unique", "a"), yes); see("held: saves after opening", await save("held", "c"), yes)
  console.log(repairs().join("\n") || "no repair line")
  await stop(); await start(newRunner)
  see("optional: saves after a second opening", await save("optional", null), yes)
  see("second opening repairs nothing", String(repairs().length), (got) => got === "0")
  console.log("# publishes on the new runner")
  await begin("series", source(TEXT))
  see("series other type is refused plainly", await publish("series", source(INT)), plain); see("series still saves", await save("series", "a"), yes)
  see("series field with values removed", await publish("series", source("")), yes); see("series saves without it", await save("series"), yes)
  see("series other type again", await publish("series", source(INT)), (got) => yes(got) || plain(got)); see("series first type again", await publish("series", source(OPT)), (got) => yes(got) || plain(got)); see("series saves after that", await save("series", null), yes)
  await begin("empty", source(TEXT, true))
  for (const [name, code, unique, value] of [["removed", "", false, undefined]]) { see("empty " + name, await publish("empty", source(code, unique)), yes); see("empty " + name + " saves", await save("empty", value), yes) }
  see("held to optional", await publish("held", source(OPT)), yes); see("held saves without a value", await save("held", null), yes)
  see("held back to required is refused plainly", await publish("held", source(TEXT)), plain); see("held still saves", await save("held", null), yes)
  see("unique again over repeats is refused plainly", await publish("unique", source(TEXT, true)), plain)
  await stop(); await start(newRunner)
  for (const [env, value] of [["removed"], ["optional", null], ["unique", "a"], ["held", null], ["empty"]]) see(env + " after a restart", await save(env, value), yes)
  console.log("# killed while publishing")
  await begin("killed", source(TEXT)); for (let i = 0; i < 200; i += 20) await Promise.all(Array.from({ length: 20 }, (_, j) => save("killed", "c" + (i + j))))
  for (const wait of [0, 10, 25, 50, 100, 200, 400]) {
    const next = source(OPT), back = source(TEXT), list = await artifacts("killed", next)
    const plan = await call("killed", "POST", "/v1/cell/definitions:plan", { artifacts: list })
    const sent = once("killed", "POST", "/v1/cell/definitions:apply", { artifacts: list, expectedVersion: plan.said.baseVersion }).then((got) => String(got.status), () => "cut")
    await Bun.sleep(wait); await stop("SIGKILL"); const answer = await sent; await start(newRunner)
    const after = await call("killed", "POST", "/v1/cell/definitions:plan", { artifacts: list }), done = after.said.baseVersion !== plan.said.baseVersion
    see("killed after " + wait + " ms, answer " + answer + ", " + (done ? "new" : "old") + " definitions, saves", await save("killed", "x"), yes)
    if (done) see("back again", await publish("killed", back), yes)
  }
  await stop()
  console.log("# earlier runner opens them again")
  await start(oldRunner)
  for (const [env, value] of [["removed"], ["optional", null], ["unique", "a"], ["held", null], ["empty"], ["killed", "y"]]) see(env + " on the earlier runner", await save(env, value), yes)
  await stop()
} catch (error) { failed = error; console.log("FAILED", error.stack); if (runner) console.log(readFileSync(runner.path, "utf8").slice(-4000)); console.log(readFileSync(root + "/engine.log", "utf8").slice(-3000)) }
finally { runner?.child.kill("SIGKILL"); host.kill(); keys.stop(true) }
console.log(wrong.length + " wrong"); for (const line of wrong) console.log(" ", line)
process.exit(failed || wrong.length ? 1 : 0)
