import { randomBytes } from "node:crypto"
import { mkdtempSync, readFileSync, rmSync, statSync, readdirSync, writeFileSync } from "node:fs"
import { cpus, tmpdir } from "node:os"
import { resolve } from "node:path"
import { inflateRawSync } from "node:zlib"

const [label, binary, size, length] = process.argv.slice(2)
const exe = resolve(binary)
const records = Number(size)
const seconds = Number(length)
const query = "?orgId=org_demo&environmentId=dev"
const page = "/v1/objects/inventory.Bin" + query + "&limit=50"
const now = () => performance.now()
const round = (value) => Math.round(value * 10) / 10
const key = (index) => "b" + String(index).padStart(5, "0")
const at = (sorted, p) => (sorted.length ? round(sorted[Math.ceil(sorted.length * p) - 1]) : null)
const model = `import { Norn, T } from "@norn/authoring/v2"
export const inventory = Norn.domain({ namespace:"inventory", version:"1.0.0", scope:["org","environment"], access:"inventory.floor" })
export const Bin = Norn.object(inventory, { name:"Bin", implements:["inventory.Location"], properties:{ quantity:T.int({lo:0,hi:100000}) } })
export const receive = Norn.action(inventory, { id:"receive", produces:{bin:Bin}, input:{qty:T.int({lo:1,hi:1000})}, decide:ctx=>({write:{bin:{quantity:ctx.input.qty}}}) })
export const count = Norn.action(inventory, { id:"count", pins:{bin:Bin}, input:{qty:T.int({lo:0,hi:100000})}, decide:ctx=>({write:{bin:{quantity:ctx.input.qty}}}) })
export const floor = Norn.access(inventory, { id:"floor", roles:["clerk"] })
`
const scratch = mkdtempSync(resolve(tmpdir(), "norn-nonstop-"))
const secret = randomBytes(32).toString("hex")
writeFileSync(scratch + "/token", secret, { mode: 0o600 })
writeFileSync(scratch + "/inventory.ts", model)
const child = Bun.spawn(
  [exe, "serve", "--org", "org_demo", "--env", "dev", "--source", scratch + "/inventory.ts", "--data-dir", scratch, "--token-file", scratch + "/token", "--bind", "127.0.0.1:0", "--no-cache"],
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
  while (!(await reader.read()).done);
})()
const headers = { "x-norn-dev-token": secret, "x-norn-actor": "clerk-1", "x-norn-roles": "member,clerk" }
const memory = () => {
  const text = readFileSync("/proc/" + child.pid + "/status", "utf8")
  const field = (name) => Number(text.match(new RegExp("^" + name + ":\\s+(\\d+) kB$", "m"))[1])
  return { residentKiB: field("VmRSS"), anonymousKiB: field("RssAnon") }
}
const walKiB = () =>
  Math.round(readdirSync(scratch, { recursive: true }).filter((name) => String(name).endsWith("-wal")).reduce((sum, name) => sum + statSync(scratch + "/" + name).size, 0) / 1024)
let sent = 0
let quantity = 1000
const act = async (name, bin, qty) => {
  const response = await fetch(base + "/v2/actions/inventory." + name + query, {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ ids: { bin }, input: { qty }, idempotencyKey: name + "-" + sent++ }),
  })
  const text = await response.text()
  if (response.status !== 200) throw new Error(response.status + " " + text.slice(0, 320))
}
async function live() {
  const socket = new WebSocket(base.replace("http:", "ws:") + "/v1/subscribe" + query, { headers, protocols: ["norn.live.v2"] })
  socket.binaryType = "nodebuffer"
  const arrivals = []
  let closed
  await new Promise((ok) => {
    socket.onclose = ({ code }) => {
      closed = code
      ok()
    }
    socket.onmessage = ({ data }) => {
      if (data === '{"type":"confirm"}') return socket.send('{"type":"confirmed"}')
      const text = typeof data === "string" ? data : inflateRawSync(data).toString()
      if (text.includes('"type":"snapshot"')) ok()
      if (text.includes('"type":"change"')) arrivals.push(now())
    }
    socket.onopen = () => socket.send(JSON.stringify({ type: "subscribe", id: "s", path: page }))
  })
  return { arrivals, end: () => (socket.close(), closed) }
}
async function run({ writers, readers, pause = 0, open = false }) {
  const screen = open ? await live() : undefined
  const began = now()
  const until = began + seconds * 1000
  const answers = {}
  const codes = {}
  const times = []
  const saves = []
  let gap = 0
  let short = 0
  const peak = { residentKiB: 0, anonymousKiB: 0, walKiB: 0 }
  const watch = setInterval(() => {
    for (const [name, value] of Object.entries({ ...memory(), walKiB: walKiB() })) peak[name] = Math.max(peak[name], value)
  }, 100)
  await Promise.all([
    ...Array.from({ length: writers }, async (_, bin) => {
      while (now() < until) {
        const start = now()
        await act("count", key(bin), 1000 + (++quantity % 90000))
        saves.push(now() - start)
      }
    }),
    ...Array.from({ length: readers }, async () => {
      let good = began
      while (now() < until) {
        const start = now()
        const answer = await fetch(base + page, { headers })
        const text = await answer.text()
        const end = now()
        answers[answer.status] = (answers[answer.status] ?? 0) + 1
        if (answer.ok) {
          times.push(end - start)
          if (JSON.parse(text).records?.length !== 50) short++
          gap = Math.max(gap, end - good)
          good = end
        } else {
          const code = JSON.parse(text).code ?? JSON.parse(text).error?.code ?? text.slice(0, 80)
          codes[code] = (codes[code] ?? 0) + 1
        }
        if (pause) await Bun.sleep(pause)
      }
      gap = Math.max(gap, now() - good)
    }),
  ])
  const ended = now()
  clearInterval(watch)
  times.sort((a, b) => a - b)
  saves.sort((a, b) => a - b)
  const elapsed = (ended - began) / 1000
  const moments = screen && [began, ...screen.arrivals, ended]
  const result = {
    label,
    records,
    writers,
    readers,
    pause,
    ...(writers ? { savesPerSecond: round(saves.length / elapsed), saveMs: { p50: at(saves, 0.5), p95: at(saves, 0.95), max: at(saves, 1) } } : {}),
    ...(readers ? { answers, codes, notFifty: short, readsPerSecond: round(times.length / elapsed), readMs: { p50: at(times, 0.5), p95: at(times, 0.95), max: at(times, 1) }, longestGapMs: round(gap) } : {}),
    ...(screen ? { live: { updates: screen.arrivals.length, longestWaitMs: round(Math.max(...moments.slice(1).map((moment, index) => moment - moments[index]))) } } : {}),
    peak,
  }
  const closed = screen?.end()
  if (closed) result.live.closed = closed
  await Bun.sleep(12000)
  result.after12s = { ...memory(), walKiB: walKiB() }
  console.log(JSON.stringify(result))
}
try {
  console.log(JSON.stringify({ label, cpus: cpus().length, model: cpus()[0].model, atStart: memory() }))
  for (let index = 0; index < records; index++) await act("receive", key(index), 1)
  await Bun.sleep(12000)
  console.log(JSON.stringify({ label, records, filled: { ...memory(), walKiB: walKiB() } }))
  for (const writers of [1, 4])
    for (const reading of [{ readers: 0 }, { readers: 1, pause: 250 }, { readers: 8 }]) await run({ writers, ...reading })
  for (const readers of [1, 8]) await run({ writers: 0, readers })
  for (const writers of [1, 4]) await run({ writers, readers: 1, pause: 250, open: true })
} finally {
  child.kill()
  await child.exited
  rmSync(scratch, { recursive: true, force: true })
}
