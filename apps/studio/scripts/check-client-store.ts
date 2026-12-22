import { readFileSync } from "node:fs"
import { join } from "node:path"
import { accountTag, createClientStore, type Send } from "../exact/client-store.ts"
import { joinedReads, keptReads, serverReads } from "../exact/kept-reads.ts"
import { hostBindings } from "./binding-admission.ts"

const faults: string[] = []
const fault = (say: string) => { if (faults.length < 12) faults.push(say) }

function checkReads() {
  const named = [...Object.keys(keptReads), ...joinedReads, ...serverReads]
  for (const name of new Set(named)) {
    if (named.filter(other => other === name).length > 1) fault(`${name} is in two read lists`)
    if (!hostBindings.some(binding => binding.name === name)) fault(`${name} is no Studio read`)
  }
  for (const binding of hostBindings) {
    if (binding.effect === "read" && !named.includes(binding.name)) fault(`${binding.name}: say whether its answer is kept, shared or always read from the server`)
    if (binding.effect !== "read" && named.includes(binding.name)) fault(`${binding.name} is ${binding.effect}, not a read`)
  }
  for (const [name, { owner, purpose }] of Object.entries(keptReads)) for (const binding of hostBindings.filter(item => item.name === name)) {
    if (binding.arguments[owner] !== "text") fault(`${binding.id}: argument ${owner} is not the account its answer belongs to`)
    if (purpose && (binding.arguments.at(-1) !== "text" || binding.arity !== binding.min_arity)) fault(`${binding.id}: the last argument is not the reason for the read`)
  }
}

function checkDecisions() {
  const lines = readFileSync(join(import.meta.dir, "../exact/work.contract"), "utf8").split("\n")
  const first = lines.indexOf("component WorkSteps"), last = lines.findIndex((text, at) => at > first && text.startsWith("component "))
  const decisions = lines.flatMap((text, at) => at > first && at < last && /^\s+send \w+ = (?:checkStep|submitStep|showProtected)\(/.test(text) ? [at] : [])
  if (decisions.length < 3) fault("work.contract: a step is no longer checked, submitted and revealed in WorkSteps")
  for (const at of decisions) {
    let guard = at
    while (guard > 0 && !/^\s+(?:else )?if |^ {2}action /.test(lines[guard]!)) guard--
    if (!/\bif fresh and /.test(lines[guard]!)) fault(`work.contract:${at + 1}: a decision waits until the record was read again`)
  }
  for (const [at, text] of lines.entries()) if (/^\s+WorkSteps\(/.test(text)) {
    const stamp = /\bstamp=(\w+)\.stamp\b/.exec(text)?.[1]
    if (!stamp || !text.includes(`fresh=!${stamp}.held,`)) fault(`work.contract:${at + 1}: a step is fresh only when its record is not a kept answer`)
  }
}

type Fact = { pin: string; record: string; version: number; sent: number; usable: boolean; landed: number; held?: boolean }

function random(seed: number) {
  let state = seed >>> 0
  return (below: number) => {
    state = Math.imul(state ^ (state >>> 15), 2246822519) + 0x9e3779b9 >>> 0
    return (Math.imul(state ^ (state >>> 13), 3266489917) >>> 0) % below
  }
}

async function run(seed: number, steps: number) {
  const pick = random(seed), waiting: (() => void)[] = []
  const tagged = pick(4) !== 0, guarded = pick(3) === 0
  let clock = 1_000_000, tick = 0, person = 0, release = 0, session = 0, mode: 200 | 401 | 403 | 409 = 200, usable = true
  let cleared = 0, required = 0, wrote = 0, asked = 0, requests = 0, confirmed = 0, account = 0, known = { pin: "", age: -1 }, past = "", held = 0, landed = 0, drops = 0
  const versions = [1, 1, 1], seen = new Map<string, { version: number; since: number; landed: number }>()
  const pin = () => `${person}:${release}:${session}`
  const say = (text: string) => fault(`run ${seed}, step ${tick}: ${text}`)
  const pause = () => new Promise<void>(resolve => { waiting.push(resolve) })
  const channel = { postMessage() {}, onmessage: null as ((event: never) => unknown) | null }
  const store = createClientStore({ now: () => clock, channel, dropped: () => { drops++; cleared = tick } })
  const transport: Send = async (path, init) => {
    if (++requests > steps * 40) throw Error("Too many requests")
    if (path.endsWith("/lineage")) return Response.json({}, { status: 403 })
    const early = pick(2) === 0
    if (!early) await pause()
    const status = mode, headers: Record<string, string> = tagged && path !== "/api/me" ? { [accountTag]: pin() } : {}, sent = tick
    const body = path === "/api/me" ? { pin: pin(), ...tagged ? { accountTag: pin() } : {} }
      : { pin: pin(), record: path.slice(6), version: versions[Number(path.slice(6))]! - (pick(6) === 0 ? 1 : 0), sent, usable }
    if ((init.method ?? "GET") !== "GET" && status === 200) versions[Number(path.slice(6))]!++
    if (early) await pause()
    return Response.json(status === 200 ? body : {}, { status, headers })
  }
  const ageOf = (tag: string) => {
    const [, release = 0, session = 0] = tag.split(":").map(Number)
    return session * 1000 + release
  }
  const learn = (tag: string | null) => {
    if (!tag || ageOf(tag) <= known.age) return
    past = known.pin
    known = { pin: tag, age: ageOf(tag) }
  }
  const watched = store.watch(transport), last = new Map<string, number>()
  const send: Send = async (path, init) => {
    const reading = (init.method ?? "GET") === "GET", me = path === "/api/me"
    if (me) asked++
    if (!reading) wrote = tick
    const response = await watched(path, init)
    if (!reading) wrote = tick
    if (!path.endsWith("/lineage") && (response.status === 401 || (response.status === 403 && last.get(path) !== 403) || (response.status === 409 && reading))) required = tick
    last.set(path, response.status)
    learn(me && response.ok ? (await response.clone().json() as { accountTag?: string }).accountTag ?? null : response.headers.get(accountTag))
    if (me && response.ok) confirmed = clock
    return response
  }
  const load = (owner: string, record: number) => async (): Promise<Fact> => {
    const read = store.reader(send), confirm = async (first: boolean) => {
      const newest = known, before = asked, due = first && clock - confirmed >= 60_000 && account === 0
      account++
      const response = await read("/api/me", {}).finally(() => { account-- })
      if (due && asked === before) say("an account older than a minute was not read again")
      const given = response.ok ? (await response.json() as { pin: string }).pin : ""
      if (given && ageOf(given) < newest.age) say(`the account ${given} was given after ${newest.pin} was known`)
      if (given !== owner) throw Error("Workspace changed")
    }
    await confirm(true)
    const response = await read("/data/" + record, {})
    if (!response.ok) throw Error("Read unavailable")
    const fact = await response.json() as Fact
    if (guarded) await read(`/api/host/v1/objects/sample.Order/${record}/lineage`, {})
    await confirm(false)
    if (fact.pin !== owner) say(`an answer for ${fact.pin} was confirmed for ${owner}`)
    if (!fact.usable) seen.delete(owner + "/" + record)
    return { ...fact, landed: clock }
  }
  const ask = (owner: string, record: number) => ({ key: [record], owner, load: () => load(owner, record)().catch(error => {
    seen.delete(owner + "/" + record)
    throw error
  }), mark: (value: Fact, kept: boolean) => ({ ...value, held: kept }),
    keeps: (value: Fact) => value.usable, versions: (value: Fact) => ({ [value.record]: value.version }) })
  const inspect = (owner: string, record: number, from: number, value: Fact) => {
    if (value.pin !== owner) say(`${owner} was shown an answer for ${value.pin}`)
    if (value.record !== String(record)) say(`record ${record} was shown record ${value.record}`)
    const bound = Math.max(cleared, required)
    if (value.sent < bound && (value.held || bound < tick)) say(`an answer from step ${value.sent} outlived the clearing at step ${bound}`)
    if (value.held) {
      held++
      if (value.sent < wrote) say(`an answer from step ${value.sent} was kept over the change at step ${wrote}`)
      if (clock - value.landed >= 300_000) say("an answer was kept for more than five minutes")
      if (ageOf(value.pin) < known.age) say(`an answer for ${value.pin} was kept after ${known.pin} was known`)
      if (!value.usable) say("an unusable answer was kept")
    } else landed++
    const key = owner + "/" + record, since = Math.max(cleared, required, wrote), before = seen.get(key)
    if (from !== since || !value.usable) return void seen.delete(key)
    if (before?.since === since && clock - before.landed < 300_000 && value.version < before.version) say(`version ${value.version} replaced version ${before.version}`)
    seen.set(key, { version: value.version, since, landed: value.landed })
  }
  const settle = async () => { for (let turn = 0; turn < 24; turn++) await Promise.resolve() }
  const all: Promise<unknown>[] = []
  for (tick = 1; tick <= steps; tick++) {
    clock += pick(5) === 0 ? pick(90_000) : pick(40)
    const event = pick(100), record = pick(versions.length), old = pick(6), owner = old === 0 && known.pin ? known.pin : old === 1 && past ? past : pin(), from = Math.max(cleared, required, wrote)
    if (event < 34) {
      const shown = store.show(ask(owner, record))
      if (shown instanceof Promise) all.push(shown.then(value => inspect(owner, record, from, value), () => {}))
      else inspect(owner, record, from, shown)
    } else if (event < 38) all.push(store.ahead(ask(owner, record)).then(value => inspect(owner, record, from, value), () => {}))
    else if (event < 42) versions[record]!++
    else if (event === 42) all.push(send("/data/" + record, { method: "POST" }).catch(() => {}))
    else if (event === 43) { person = 1 - person; session++; store.drop() }
    else if (event === 44) release++
    else if (event === 45) { person = 1 - person; session++; required = tick; channel.onmessage?.(undefined as never) }
    else if (event === 46) mode = ([401, 403, 409] as const)[pick(3)]!
    else if (event < 56) mode = 200
    else if (event === 56) usable = !usable
    else if (event < 60) all.push(store.reader(send, true)("/api/me", { headers: { "x-norn-session-projection": "1" } }).catch(() => {}))
    else if (waiting.length) waiting.splice(pick(waiting.length), 1)[0]!()
    await settle()
  }
  for (mode = 200; waiting.length;) {
    waiting.shift()!()
    await settle()
  }
  await Promise.all(all)
  if (requests > steps * 40) say("the same answers were read again without end")
  if (store.size > 60) say(`${store.size} answers are kept`)
  return { held, landed, drops }
}

checkReads()
checkDecisions()
const total = { held: 0, landed: 0, drops: 0 }, runs = 1000
for (let seed = 1; seed <= runs && !faults.length; seed++) {
  const seen = await run(seed, 160)
  total.held += seen.held
  total.landed += seen.landed
  total.drops += seen.drops
}
if (!faults.length && (total.held < runs || total.landed < runs || total.drops < runs)) fault("the runs did not reach enough kept answers and clearings")
for (const text of faults) console.error("client store: " + text)
if (faults.length) process.exit(1)
console.log(`client store: ${runs} random runs, ${total.held} kept and ${total.landed} fresh answers, ${total.drops} clearings; ${hostBindings.length} bindings sorted`)
