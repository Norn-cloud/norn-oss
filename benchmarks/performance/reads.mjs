import { strict as assert } from "node:assert"
import { randomBytes } from "node:crypto"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { Database } from "bun:sqlite"
import { tmpdir } from "node:os"
import { resolve } from "node:path"

const exe = resolve(process.argv[2])
const sizes = (process.argv[3] ?? "2000,30000").split(",").map(Number)
const profile = process.argv[4]
const profiled = Number(process.argv[5] ?? sizes.at(-1))
const BATCH = 25
const REGIONS = ["north", "south", "east", "west", "centre"]
const query = "?orgId=org_demo&environmentId=dev"
const now = () => performance.now()
const round = (value) => Math.round(value * 1000) / 1000
const slots = Array.from({ length: BATCH }, (_, at) => "r" + at)
const shared = ["party", "amount", "day", "lines", "source", "reader", "offer", "reason"]
const row = (region) =>
  `{ number: ctx.input.party, region: "${region}", ${shared.map((name) => `${name}: ctx.input.${name}`).join(", ")} }`
const action = (id, names) => `export const ${id} = Norn.action(ledger, {
  id: "${id}",
  produces: { ${names.map((name) => `${name}: Entry`).join(", ")} },
  input: { ${shared.map((name) => `${name}: Entry.properties.${name}`).join(", ")} },
  decide: (ctx) => ({ write: { ${names.map((name, at) => `${name}: ${row(REGIONS[at % REGIONS.length])}`).join(", ")} } }),
})`
const source = (extra) => `import { Agg, Norn, T, marking } from "@norn/authoring/v2"
export const ledger = Norn.domain({ namespace: "ledger", version: "1.0.0", scope: ["org", "environment"], access: "ledger.desk" })
export const Entry = Norn.object(ledger, {
  name: "Entry",
  implements: ["commerce.Order"],
  properties: {
    number: T.text({ maxBytes: 128 }),
    party: T.text({ maxBytes: 128 }),
    amount: T.decimal({ scale: 2, lo: "0", hi: "1000000.00" }),
    day: T.date(),
    lines: T.int({ lo: 0, hi: 1000 }),
    region: T.enum(${JSON.stringify(REGIONS)}),
    source: marking("ledger.review", T.text({ maxBytes: 64 })),
    reader: marking("ledger.review", T.text({ maxBytes: 64 })),
    offer: marking("ledger.review", T.text({ maxBytes: 64 })),
    reason: marking("ledger.review", T.text({ maxBytes: 64 })),${extra}
  },
})
${action("add", ["entry"])}
${action("add_many", slots)}
export const desk = Norn.access(ledger, {
  id: "desk",
  grants: { clerk: [add, add_many] },
  roles: ["clerk"],
  reveal: { reviewer: ["ledger.review"] },
})
export const by_region = Norn.view(ledger, {
  id: "by_region",
  from: Entry,
  groupBy: ["region"],
  select: { region: (entry) => entry.region, total: Agg.sum("amount"), entries: Agg.count() },
  orderBy: [{ column: "region" }],
  limit: { default: 20, max: 200 },
})
export const by_review = Norn.view(ledger, {
  id: "by_review",
  from: Entry,
  groupBy: ["source", "reader", "offer", "reason"],
  select: {
    source: (entry) => entry.source,
    reader: (entry) => entry.reader,
    offer: (entry) => entry.offer,
    reason: (entry) => entry.reason,
    entries: Agg.count(),
  },
  limit: { default: 500, max: 500 },
})
`

const input = (at) => ({
  party: "party " + (at % 97),
  amount: (at % 9973) + "." + String(at % 100).padStart(2, "0"),
  day: "2026-" + String(1 + (at % 12)).padStart(2, "0") + "-" + String(1 + (at % 28)).padStart(2, "0"),
  lines: at % 40,
  source: "source-" + (at % 8),
  reader: "reader-" + (at % 5),
  offer: "offer-" + (at % 3),
  reason: "reason-" + (at % 4),
})

function summary(samples) {
  const sorted = [...samples].sort((a, b) => a - b)
  const at = (part) => round(sorted[Math.max(0, Math.ceil(sorted.length * part) - 1)])
  return { n: sorted.length, p50: at(0.5), p95: at(0.95), max: at(1) }
}

function cpuMs(pid) {
  const fields = readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1].split(" ")
  return (Number(fields[11]) + Number(fields[12])) * 10
}

async function boot(scratch, extra) {
  const secret = randomBytes(32).toString("hex")
  writeFileSync(scratch + "/token", secret, { mode: 0o600 })
  writeFileSync(scratch + "/ledger.ts", source(extra))
  const child = Bun.spawn(
    [
      exe,
      "serve",
      "--org",
      "org_demo",
      "--env",
      "dev",
      "--source",
      scratch + "/ledger.ts",
      "--data-dir",
      scratch,
      "--token-file",
      scratch + "/token",
      "--bind",
      "127.0.0.1:0",
      "--no-cache",
    ],
    { stdout: Bun.file(scratch + "/said"), stderr: "pipe" },
  )
  const reader = child.stderr.getReader()
  let banner = "",
    base
  while (!base) {
    const { done, value } = await reader.read()
    if (done) {
      await child.exited
      const used = child.resourceUsage()
      const ending = { exit: child.exitCode, signal: child.signalCode, peakBytes: used?.maxRSS }
      throw new Error("No listener: " + JSON.stringify(ending) + " " + readFileSync(scratch + "/said", "utf8").slice(0, 1500) + banner.slice(-1500))
    }
    banner += new TextDecoder().decode(value)
    base = banner.match(/listening on (http:\/\/127\.0\.0\.1:\d+)/)?.[1]
  }
  void (async () => {
    while (!(await reader.read()).done) {}
  })()
  const headers = {
    "x-norn-dev-token": secret,
    "x-norn-actor": "clerk-1",
    "x-norn-roles": "member,clerk,reviewer",
    "content-type": "application/json",
  }
  const request = async (path, body) => {
    const start = now()
    const response = await fetch(base + path, {
      headers,
      method: body ? "POST" : "GET",
      body,
      signal: AbortSignal.timeout(300000),
    })
    const text = await response.text()
    const wall = now() - start
    return { wall, status: response.status, text }
  }
  const good = async (path, body) => {
    const answer = await request(path, body)
    assert.equal(answer.status, 200, path + " " + answer.text.slice(0, 600))
    return { wall: answer.wall, value: JSON.parse(answer.text) }
  }
  const write = (id, names, at) =>
    good(
      "/v2/actions/ledger." + id + query,
      JSON.stringify({
        ids: Object.fromEntries(
          names.map((name, slot) => [name, "e" + String(at * BATCH + slot).padStart(9, "0")]),
        ),
        input: input(at),
        idempotencyKey: id + "-" + at,
      }),
    )
  return { child, request, good, write }
}

async function settle(pid) {
  const [began, start] = [now(), cpuMs(pid)]
  let [last, quiet, spent] = [start, 0, 0]
  while (quiet < 3 && now() - began < 300_000) {
    await Bun.sleep(1000)
    const next = cpuMs(pid)
    quiet = next - last < 20 ? quiet + 1 : 0
    if (quiet === 0) spent = now() - began
    last = next
  }
  return { cpuMs: round(last - start), wallMs: round(spent) }
}

async function stop(child) {
  child.kill("SIGTERM")
  await child.exited
}

function differences(left, right, at = "") {
  if (Bun.deepEquals(left, right)) return []
  if (typeof left !== "object" || typeof right !== "object" || !left || !right) return [at]
  return [...new Set([...Object.keys(left), ...Object.keys(right)])].flatMap((key) =>
    differences(left[key], right[key], at + "/" + key),
  )
}

function stored(scratch) {
  const store = new Database(scratch + "/cell.db", { readonly: true })
  try {
    const check = store.query("PRAGMA integrity_check").all().map((found) => found.integrity_check)
    const tables = store.query("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").all()
    const rows = {}
    for (const { name } of tables) rows[name] = store.query(`SELECT count(*) AS n FROM "${name}"`).get().n
    return { check, rows }
  } finally {
    store.close()
  }
}

async function measure(count) {
  const scratch = mkdtempSync(resolve(tmpdir(), "norn-reads-"))
  const out = { count, seedMs: 0, fresh: {}, revised: {} }
  let running
  try {
    running = await boot(scratch, "")
    let { child, request, good, write } = running
    const seedStart = now()
    const commits = count / BATCH
    for (let at = 0; at < commits; at++) assert.equal((await write("add_many", slots, at)).value.ok, true)
    out.seedMs = round(now() - seedStart)
    let extra = 1000000
    const add = () => write("add", ["entry"], extra++)
    const list = "/v1/objects/ledger.Entry" + query + "&limit=50"
    const reads = {
      region: "/v1/views/ledger.by_region" + query,
      review: "/v1/views/ledger.by_review" + query + "&limit=500",
      page: list,
      page100: list.replace("limit=50", "limit=100"),
      page200: list.replace("limit=50", "limit=200"),
      page500: list.replace("limit=50", "limit=500"),
      filtered:
        list +
        "&filter=" +
        encodeURIComponent(JSON.stringify({ all: [{ property: "region", op: "eq", value: "east" }] })),
      sorted: list + "&sort=party:asc",
    }
    const phase = async (label) => {
      const kept = out[label]
      for (const [name, path] of Object.entries(reads)) {
        const probe = await request(path)
        if (probe.status !== 200) {
          kept[name] = { refused: probe.status, detail: probe.text.slice(0, 300) }
          continue
        }
        const repeats = Math.max(5, Math.min(100, Math.ceil(3000 / probe.wall)))
        let trace
        if (profile && count === profiled) {
          trace = Bun.spawn(
            ["perf", "record", "-F", "499", "-g", "-o", `${profile}/${label}-${name}.data`, "-p", String(child.pid)],
            {
              stdout: "ignore",
              stderr: "ignore",
            },
          )
          await Bun.sleep(500)
        }
        const before = cpuMs(child.pid)
        const warm = []
        for (let turn = 0; turn < repeats; turn++) warm.push((await good(path)).wall)
        const cpu = (cpuMs(child.pid) - before) / repeats
        if (trace) {
          trace.kill("SIGINT")
          await trace.exited
        }
        const after = []
        for (let turn = 0; turn < Math.min(repeats, 20); turn++) {
          await add()
          after.push((await good(path)).wall)
        }
        const together = []
        if (["page", "region"].includes(name)) {
          await Promise.all(
            Array.from({ length: 8 }, async () => {
              for (let turn = 0; turn < Math.ceil(repeats / 4); turn++) together.push((await good(path)).wall)
            }),
          )
        }
        kept[name] = {
          firstMs: round(probe.wall),
          warmMs: summary(warm),
          afterCommitMs: summary(after),
          ...(together.length && { eightReadersMs: summary(together) }),
          cpuMs: round(cpu),
          cpuUsPerRecord: round((cpu * 1000) / count),
        }
      }
    }
    out.firstPageWhileCounting = await good(reads.page + "&totalPending=true").then(
      ({ wall, value }) => ({ ms: round(wall), pending: value.totalPending === true }),
      (error) => ({ refused: String(error).slice(0, 200) }),
    )
    out.caughtUp = await settle(child.pid)
    await phase("fresh")
    const page = (await good("/v1/objects/ledger.Entry" + query + "&limit=200")).value
    await stop(child)
    const kept = stored(scratch)
    const reopened = now()
    try {
      running = await boot(scratch, "\n    memo: T.option(T.text({ maxBytes: 64 })),")
    } catch (error) {
      out.refusedChange = String(error)
      out.afterRefusal = stored(scratch)
      running = await boot(scratch, "")
      const again = (await running.good("/v1/objects/ledger.Entry" + query + "&limit=200")).value
      out.opensAgain = {
        sameRows: Bun.deepEquals(kept, out.afterRefusal),
        pageDifferences: differences(page, again).slice(0, 40),
        writes: (await running.write("add", ["entry"], extra++)).value.ok,
      }
      return out
    }
    out.reopenMs = round(now() - reopened)
    ;({ child, request, good, write } = running)
    out.reopenedPending = await good(reads.page + "&totalPending=true").then(
      ({ wall, value }) => ({ ms: round(wall), pending: value.totalPending === true }),
      (error) => ({ refused: String(error).slice(0, 200) }),
    )
    out.reopenedReadMs = round((await good(reads.page)).wall)
    out.settled = await settle(child.pid)
    await phase("revised")
    const writes = []
    for (let turn = 0; turn < 200; turn++) writes.push((await add()).wall)
    out.writeMs = summary(writes)
    const many = []
    for (let turn = 0; turn < 40; turn++) many.push((await write("add_many", slots, commits + 1000 + turn)).wall)
    out.write25Ms = summary(many)
    for (const [label, id, names] of [["eightWriters", "add", ["entry"]], ["eightWriters25", "add_many", slots]]) {
      const waits = []
      const began = now()
      await Promise.all(
        Array.from({ length: 8 }, async (_, writer) => {
          for (let turn = 0; turn < 25; turn++)
            waits.push((await write(id, names, 5000000 + (id === "add" ? 0 : 100000) + writer * 1000 + turn)).wall)
        }),
      )
      out[label] = { waitMs: summary(waits), msPerWrite: round((now() - began) / waits.length) }
    }
    return out
  } catch (error) {
    return { ...out, stopped: String(error) }
  } finally {
    if (running) await stop(running.child)
    rmSync(scratch, { recursive: true, force: true })
  }
}

const results = []
for (const count of sizes) {
  const found = await measure(count)
  console.error(JSON.stringify(found))
  results.push(found)
}
console.log(JSON.stringify({ schema: "norn.reads/1", evidence: "sampled", sizes: results }))
if (results.some((found) => found.stopped)) process.exit(1)
