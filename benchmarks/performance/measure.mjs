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
function mem(pid) {
  const smaps = readFileSync(`/proc/${pid}/smaps_rollup`, "utf8")
  const kib = (k) => Number(smaps.match(new RegExp(`^${k}: +([0-9]+) kB`, "m"))[1])
  return { rssKiB: kib("Rss"), pssKiB: kib("Pss"), privateKiB: kib("Private_Clean") + kib("Private_Dirty") }
}
function io(pid) {
  return Object.fromEntries(
    [...readFileSync(`/proc/${pid}/io`, "utf8").matchAll(/^(\w+): (\d+)/gm)].map(([, k, v]) => [
      k,
      Number(v),
    ]),
  )
}
function delta(a, b) {
  return Object.fromEntries(Object.keys(b).map((k) => [k, b[k] - a[k]]))
}
function sample(args, count) {
  const times = [],
    rss = [],
    cpu = [],
    phases = {}
  let output
  for (let i = 0; i < count; i++) {
    const start = now()
    const run = Bun.spawnSync([exe, ...args], { stdout: "pipe", stderr: "pipe", timeout: 30000 })
    times.push(now() - start)
    assert.equal(run.exitCode, 0, run.stderr.toString().slice(-500))
    const digest = hash(run.stdout)
    assert.equal(digest, output ?? digest, "non-repeatable output")
    output = digest
    const usage = run.resourceUsage
    rss.push(Number(usage.maxRSS) / 1024)
    cpu.push(Number(usage.cpuTime.user + usage.cpuTime.system) / 1000)
    for (const [, key, value] of run.stderr.toString().matchAll(/^timings (\w+): ([\d.]+)ms/gm)) {
      ;(phases[key] ??= []).push(Number(value))
    }
  }
  return {
    wallMs: summary(times),
    spawnHighWaterKiB: summary(rss),
    cpuMs: summary(cpu),
    stdoutSha256: output,
    phasesMs: Object.fromEntries(Object.entries(phases).map(([k, v]) => [k, summary(v)])),
  }
}
const model = `import { Norn, T } from "@norn/authoring/v2"
export const inventory = Norn.domain({ namespace:"inventory", version:"1.0.0", scope:["org","environment"], access:"inventory.floor" })
export const Bin = Norn.object(inventory, { name:"Bin", implements:["inventory.Location"], properties:{ quantity:T.int({lo:0,hi:100000}) } })
export const receive = Norn.action(inventory, { id:"receive", produces:{bin:Bin}, input:{qty:T.int({lo:1,hi:1000})}, decide:ctx=>({write:{bin:{quantity:ctx.input.qty}}}) })
export const floor = Norn.access(inventory, { id:"floor", roles:["clerk"] })
`
const db = `${scratch}/cell.db`
function footprint() {
  const reader = new Database(db, { readonly: true })
  try {
    const size = reader.query("PRAGMA page_size").get().page_size
    const pages = reader.query("PRAGMA page_count").get().page_count
    const free = reader.query("PRAGMA freelist_count").get().freelist_count
    const byTable = Object.fromEntries(
      reader
        .query("SELECT name,sum(pgsize) AS size FROM dbstat GROUP BY name")
        .all()
        .map((row) => [row.name, row.size]),
    )
    return {
      byTable,
      pageBytes: size,
      logicalBytes: size * pages,
      usedBytes: size * (pages - free),
      fileBytes: bytes(db),
      walBytes: bytes(db + "-wal"),
    }
  } finally {
    reader.close()
  }
}
async function live(n) {
  const secret = randomBytes(32).toString("hex")
  const token = scratch + "/token",
    source = scratch + "/inventory.ts"
  writeFileSync(token, secret, { mode: 0o600 })
  writeFileSync(source, model)
  const headers = { "x-norn-dev-token": secret, "x-norn-actor": "clerk-1", "x-norn-roles": "member,clerk" }
  const start = now()
  const child = Bun.spawn(
    [
      exe,
      "serve",
      ...scope,
      "--source",
      source,
      "--data-dir",
      scratch,
      "--token-file",
      token,
      "--bind",
      "127.0.0.1:0",
      "--no-cache",
    ],
    { stdout: "ignore", stderr: "pipe" },
  )
  let socket
  const stop = setTimeout(() => child.kill(9), 60000)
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
      while (!(await reader.read()).done) {}
    })()
    const request = async (path, body) => {
      const t = now()
      const response = await fetch(base + path, {
        headers: { ...headers, "content-type": "application/json" },
        method: body ? "POST" : "GET",
        body,
        redirect: "error",
        signal: AbortSignal.timeout(6000),
      })
      const firstHeadersMs = round(now() - t)
      const data = await response.text()
      const elapsedMs = now() - t
      assert.equal(response.status, 200, path + " " + data.slice(0, 320))
      return {
        elapsedMs,
        firstHeadersMs,
        bodyBytes: Buffer.byteLength(data),
        gzipBytes: gzipSync(data).length,
        value: JSON.parse(data),
      }
    }
    await request("/readyz")
    const readyMs = round(now() - start)
    const idle = mem(child.pid),
      before = footprint()
    const definitions = await request("/v1/definitions" + query)
    const firstDefinitionsMs = round(now() - start)
    const commit = (id) =>
      request(
        "/v2/actions/inventory.receive" + query,
        JSON.stringify({
          ids: { bin: id < n ? "b" + id : id === n ? "a-new" : "a-" + (900 + n - id) },
          input: { qty: id + 1 },
          idempotencyKey: "receive-" + id,
        }),
      )
    const path = (id) => "/v1/objects/inventory.Bin/b" + id + query
    const first = await commit(0)
    assert.equal(first.value.ok, true)
    assert.ok(first.value.receiptHash)
    const firstCommitMs = round(now() - start)
    const row = await request(path(0))
    assert.equal(row.value.values.quantity, 1)
    const firstReadMs = round(now() - start)
    const replay = await commit(0)
    assert.equal(replay.value.receiptHash, first.value.receiptHash)
    const writes = [],
      reads = []
    const beforeWrite = io(child.pid)
    const writeStart = now()
    for (let i = 1; i < n; i++) {
      const result = await commit(i)
      assert.equal(result.value.ok, true)
      assert.ok(result.value.receiptHash)
      writes.push(result.elapsedMs)
    }
    const writesPerSecond = round((1000 * writes.length) / (now() - writeStart))
    const beforeRead = io(child.pid)
    const readStart = now()
    for (let i = 0; i < n; i++) {
      const result = await request(path(i))
      assert.equal(result.value.values.quantity, i + 1)
      reads.push(result.elapsedMs)
    }
    const readsPerSecond = round((1000 * reads.length) / (now() - readStart))
    const afterRead = io(child.pid)
    const after = footprint(),
      active = mem(child.pid)
    const listPath = "/v1/objects/inventory.Bin" + query + "&limit=50"
    const list = await request(listPath)
    assert.equal(list.value.records.length, Math.min(n, 50))
    const wsStart = now()
    socket = new WebSocket(base.replace("http:", "ws:") + "/v1/subscribe" + query, {
      headers,
      protocols: ["norn.live.v1"],
    })
    const frames = []
    const pending = new Map()
    const next = (id) =>
      new Promise((ok, fail) => {
        const timer = setTimeout(() => fail(new Error("Missing snapshot")), 5000)
        pending.set(id, (v) => {
          pending.delete(id)
          clearTimeout(timer)
          ok(v)
        })
      })
    const initial = next("inventory")
    socket.onopen = () => socket.send(JSON.stringify({ type: "subscribe", id: "inventory", path: listPath }))
    socket.onmessage = ({ data }) => {
      const frame = { at: now(), body: JSON.parse(data), bytes: Buffer.byteLength(data) }
      frames.push(frame)
      pending.get(frame.body.id)?.(frame)
    }
    const snapshot = await initial
    assert.equal(snapshot.body.status, 200, JSON.stringify(snapshot.body).slice(0, 200))
    const missing = next("bin")
    socket.send(
      JSON.stringify({ type: "subscribe", id: "bin", path: "/v1/objects/inventory.Bin/a-new" + query }),
    )
    assert.equal((await missing).body.status, 404)
    let inserted = Promise.withResolvers()
    const opened = Promise.withResolvers()
    const changes = new WebSocket(base.replace("http:", "ws:") + "/v1/subscribe" + query, {
      headers,
      protocols: ["norn.live.v2"],
    })
    changes.binaryType = "nodebuffer"
    changes.onclose = ({ code }) => [opened, inserted].forEach(({ reject }) => reject(new Error("Changes closed with " + code)))
    changes.onopen = () => changes.send(JSON.stringify({ type: "subscribe", id: "inventory", path: listPath }))
    changes.onmessage = ({ data }) => {
      const text = typeof data === "string" ? data : inflateRawSync(data).toString()
      if (text.includes('"type":"snapshot"')) opened.resolve()
      if (text.includes('"op":"insert"')) inserted.resolve(Buffer.byteLength(data))
    }
    await opened.promise
    const changed = Promise.all([next("inventory"), next("bin"), inserted.promise]),
      changeStart = now()
    const final = await commit(n)
    assert.equal(final.value.ok, true)
    const [update, single, firstInsert] = await changed
    assert.equal(single.body.status, 200)
    assert.equal(update.body.status, 200)
    assert.notEqual(update.body.digest, snapshot.body.digest)
    socket.close()
    const inserts = [firstInsert]
    for (let more = 1; more < 15; more++) {
      inserted = Promise.withResolvers()
      await commit(n + more)
      inserts.push(await inserted.promise)
    }
    changes.onclose = null
    changes.close()
    child.kill("SIGTERM")
    assert.equal(await child.exited, 0)
    await drain
    const growth = Object.fromEntries(
      Object.entries(after.byTable)
        .map(([k, v]) => [k, v - (before.byTable[k] ?? 0)])
        .filter(([, v]) => v !== 0),
    )
    delete before.byTable
    delete after.byTable
    const cpu = child.resourceUsage().cpuTime
    const perCommit = round((after.usedBytes - before.usedBytes) / n)
    return {
      n,
      modelSha256: hash(model),
      readyMs,
      firstDefinitionsMs,
      firstCommitMs,
      firstReadMs,
      idle,
      active,
      peakRssKiB: Number(child.resourceUsage().maxRSS) / 1024,
      before,
      after,
      tableGrowthBytes: growth,
      processCpuMs: round(Number(cpu.user + cpu.system) / 1000),
      writePhaseIO: delta(beforeWrite, beforeRead),
      readPhaseIO: delta(beforeRead, afterRead),
      usedBytesPerCommit: perCommit,
      firstPostMs: round(first.elapsedMs),
      replayMs: round(replay.elapsedMs),
      writesPerSecond,
      readsPerSecond,
      postMs: summary(writes),
      getMs: summary(reads),
      firstGetHeadersMs: row.firstHeadersMs,
      payloadBytes: {
        definitions: definitions.bodyBytes,
        definitionsGzip: definitions.gzipBytes,
        post: first.bodyBytes,
        get: row.bodyBytes,
        list: list.bodyBytes,
        listGzip: list.gzipBytes,
        wsInitial: snapshot.bytes,
        wsChange: update.bytes,
        wsSingle: single.bytes,
        wsInsert: summary(inserts).p50,
      },
      wsFirstSnapshotMs: round(snapshot.at - wsStart),
      wsWriteToUpdateMs: round(update.at - changeStart),
      wsSingleUpdateMs: round(single.at - changeStart),
      wsFrames: frames.length,
    }
  } finally {
    socket?.close()
    if (child.exitCode === null && !child.signalCode) child.kill(9)
    await child.exited
    clearTimeout(stop)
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
      while (!(await reader.read()).done) {}
    })()
    const send = async (path, body) => {
      const response = await fetch(base + path + query, {
        headers: {
          "x-norn-dev-token": secret,
          "x-norn-actor": "owner-1",
          "x-norn-roles": "member,owner,clerk",
          "content-type": "application/json",
        },
        method: "POST",
        body: JSON.stringify(body),
        signal: AbortSignal.timeout(60000),
      })
      const data = await response.text()
      assert.equal(response.status, 200, path + " " + data.slice(0, 320))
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
    clearInterval(watch)
    assert.ok(peakSamples >= PUBLICATIONS * 10, "only " + peakSamples + " memory samples while publishing")
    await Bun.sleep(SETTLE_MS)
    const { privateKiB: settledPrivateKiB, rssKiB: settledRssKiB } = resident(child.pid)
    child.kill("SIGTERM")
    assert.equal(await child.exited, 0)
    await drain
    return {
      publications: PUBLICATIONS,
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
  const count = Number(process.argv[3] ?? 128)
  assert.ok(Number.isInteger(count) && count >= 8 && count <= 999)
  const args = [
    "check",
    "--source",
    "fixtures/authoring_v2/stock/stock.ts",
    ...scope,
    "--timings",
    "--cache-dir",
    scratch + "/cache",
  ]
  const cold = sample([...args, "--no-cache"], 9)
  sample(args, 1)
  const warm = sample(args, 9)
  assert.equal(warm.stdoutSha256, cold.stdoutSha256)
  const cli = { bytes: bytes(exe), start: sample(["--version"], 9), cold, warm }
  console.log(JSON.stringify({ cli, live: await live(count), publish: await publishing() }))
} finally {
  rmSync(scratch, { recursive: true, force: true })
}
