import { Database } from "bun:sqlite"
import { strict as assert } from "node:assert"
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { resolve } from "node:path"
import { gzipSync, inflateRawSync } from "node:zlib"
import { randomBytes, createHash } from "node:crypto"

const exe = resolve(process.argv[2])
const scratch = mkdtempSync(resolve(tmpdir(), "norn-meter-"))
const scope = ["--org", "org_demo", "--env", "dev"]
const query = "?orgId=org_demo&environmentId=dev"
const now = () => performance.now()
const bytes = (path) => statSync(path, { throwIfNoEntry: false })?.size ?? 0
const hash = (data) => createHash("sha256").update(data).digest("hex")
const round = (value) => Math.round(value * 1000) / 1000
function summary(samples) {
  const values = [...samples].sort((a, b) => a - b)
  const q = (p) => round(values[Math.ceil(values.length * p) - 1])
  return {
    n: values.length,
    p50: q(0.5),
    max: q(1),
    ...(values.length >= 100 ? { p95: q(0.95), p99: q(0.99) } : {}),
    samples: samples.map(round),
  }
}
const PUBLICATIONS = 10
const SETTLE_MS = 10000
const PEAK_SAMPLE_MS = 5
const company = `import { Norn, T } from "@norn/authoring/v2"
export const depot = Norn.domain({ namespace:"depot", version:"1.0.0", scope:["org","environment"], access:"depot.floor" })
${Array.from(
  { length: 16 },
  (_, i) => `export const Bin${i} = Norn.object(depot, { name:"Bin${i}", implements:["inventory.Location"], properties:{ label${i}:T.text({maxBytes:64}), on_hand:T.int({lo:0,hi:1000000}), reserved:T.int({lo:0,hi:1000000}), level${i}:T.int({lo:0,hi:1000000}), blocked:T.bool() }, invariants:{ reserved_within_on_hand:(bin)=>bin.reserved <= bin.on_hand } })
export const receive${i} = Norn.action(depot, { id:"receive${i}", produces:{bin:Bin${i}}, input:{qty:T.int({lo:1,hi:1000})}, decide:(ctx)=>({write:{bin:{label${i}:"new",on_hand:ctx.input.qty,reserved:0,level${i}:ctx.input.qty,blocked:false}}}) })
export const count${i} = Norn.action(depot, { id:"count${i}", pins:{bin:Bin${i}}, input:{qty:T.int({lo:1,hi:1000})}, decide:(ctx)=>({write:{bin:{on_hand:ctx.input.qty,reserved:0}}}) })
`,
).join("")}export const floor = Norn.access(depot, { id:"floor", roles:["clerk"] })
`
function resident(pid) {
  const status = readFileSync(`/proc/${pid}/status`, "utf8")
  const kib = (k) => Number(status.match(new RegExp(`^${k}:\\s+(\\d+) kB`, "m"))[1])
  return { rssKiB: kib("VmRSS"), privateKiB: kib("RssAnon") }
}
async function publishing() {
  const secret = randomBytes(32).toString("hex")
  const home = mkdtempSync(resolve(scratch, "publish-"))
  const token = home + "/token",
    source = home + "/depot.ts",
    compiled = home + "/depot.json"
  writeFileSync(token, secret, { mode: 0o600 })
  writeFileSync(source, company)
  const compile = Bun.spawnSync([exe, "compile", source, ...scope, "--no-cache", "--out", compiled], {
    stdout: "pipe",
    stderr: "pipe",
    timeout: 30000,
  })
  assert.equal(compile.exitCode, 0, (compile.stdout.toString() + compile.stderr.toString()).slice(-500))
  const artifacts = JSON.parse(readFileSync(compiled, "utf8"))
  const edited = artifacts.find((artifact) => artifact.payload.objectType)
  assert.ok(edited)
  const args = ["serve", ...scope, "--base", "foundation", "--source", source, "--data-dir", home]
  const child = Bun.spawn([exe, ...args, "--token-file", token, "--bind", "127.0.0.1:0", "--no-cache"], {
    stdout: "ignore",
    stderr: "pipe",
  })
  const stop = setTimeout(() => child.kill(9), 180000)
  let watch
  try {
    let banner = "",
      base
    const reader = child.stderr.getReader()
    while (!base) {
      const { done, value } = await reader.read()
      if (done) throw new Error("No listener: " + banner.slice(-650))
      banner += new TextDecoder().decode(value)
      base = banner.match(/listening on (http:\/\/127\.0\.0\.1:\d+)/)?.[1]
    }
    const drain = (async () => {
      const decoder = new TextDecoder()
      let text = ""
      for (;;) {
        const { done, value } = await reader.read()
        if (done) break
        text += decoder.decode(value, { stream: true })
      }
      return text.split("\n").filter(line => /^POOL [0-9 ]+$|^Allocated: |^active: |^resident: |^mapped: |^retained: |^tcache_bytes: /.test(line))
    })()
    const tick = () => Number(process.hrtime.bigint() / 1000n)
    const requests = []
    const pressure = process.env.PRESSURE === "1"
    const probes = []
    const headers = {
      "x-norn-dev-token": secret,
      "x-norn-actor": "owner-1",
      "x-norn-roles": "member,owner,clerk",
      "content-type": "application/json",
    }
    const send = async (path, body) => {
      const encoded = JSON.stringify(body)
      const before = resident(child.pid)
      const start = tick()
      const response = await fetch(base + path + query, {
        headers,
        method: "POST",
        body: encoded,
        signal: AbortSignal.timeout(60000),
      })
      const data = await response.text()
      assert.equal(response.status, 200, path + " " + data.slice(0, 320))
      const end = tick()
      requests.push({ path, start, end, ms: (end - start) / 1000, request: Buffer.byteLength(encoded),
        response: Buffer.byteLength(data), before, after: resident(child.pid) })
      return JSON.parse(data)
    }
    const idle = resident(child.pid)
    let peakPrivateKiB = idle.privateKiB,
      peakSamples = 0
    watch = setInterval(() => {
      peakPrivateKiB = Math.max(peakPrivateKiB, resident(child.pid).privateKiB)
      peakSamples++
    }, PEAK_SAMPLE_MS)
    const times = []
    let finish = false
    const probing = async () => {
      while (pressure && !finish) {
        const start = tick()
        const response = await fetch(base + "/v1/definitions" + query, {
          headers,
          signal: AbortSignal.timeout(60000),
        })
        await response.arrayBuffer()
        const end = tick()
        probes.push({ start, end, ms: (end - start) / 1000, status: response.status })
        await Bun.sleep(5)
      }
    }
    const reading = probing()
    for (let i = 0; i < PUBLICATIONS; i++) {
      edited.payload.objectType.description = "Revision " + i
      const start = now()
      const plan = await send("/v1/cell/definitions:plan", { artifacts })
      const applied = await send("/v1/cell/definitions:apply", {
        artifacts,
        expectedVersion: plan.baseVersion,
      })
      times.push(now() - start)
      assert.equal(applied.outcome, "installed")
      const written = await send("/v2/actions/depot.receive0", {
        ids: { bin: "b" + i },
        input: { qty: i + 1 },
        idempotencyKey: "receive-" + i,
      })
      assert.equal(written.ok, true)
    }
    finish = true
    await reading
    assert.ok(!pressure || probes.length > 0 && probes.every(p => p.status === 200))
    clearInterval(watch)
    assert.ok(peakSamples >= PUBLICATIONS * 10, "only " + peakSamples + " memory samples while publishing")
    await Bun.sleep(SETTLE_MS)
    const { privateKiB: settledPrivateKiB, rssKiB: settledRssKiB } = resident(child.pid)
    child.kill("SIGTERM")
    assert.equal(await child.exited, 0)
    const diagnostics = await drain
    return {
      diagnostics,
      publications: PUBLICATIONS,
      pid: child.pid,
      requests,
      probes,
      planMs: summary(requests.filter(x => x.path.endsWith(":plan")).map(x => x.ms)),
      applyMs: summary(requests.filter(x => x.path.endsWith(":apply")).map(x => x.ms)),
      artifacts: artifacts.length,
      modelSha256: hash(company),
      idlePrivateKiB: idle.privateKiB,
      peakPrivateKiB,
      peakSamples,
      settledPrivateKiB,
      settledRssKiB,
      publishMs: summary(times),
    }
  } finally {
    clearInterval(watch)
    if (child.exitCode === null && !child.signalCode) child.kill(9)
    await child.exited
    clearTimeout(stop)
  }
}
try {
  console.log(JSON.stringify(await publishing()))
} finally {
  rmSync(scratch, { recursive: true, force: true })
}
