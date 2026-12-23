import { readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import { accountTag, createClientStore, type Send } from "../exact/client-store.ts"
import { decisions, joinedReads, keptReads, plainSends, serverReads } from "../exact/kept-reads.ts"
import { guardReturn } from "../exact/page-return.ts"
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

function checkSends() {
  const sends = [...decisions, ...plainSends] as readonly string[], used = new Set<string>()
  for (const binding of hostBindings) if (binding.effect === "action" && !sends.includes(binding.name)) fault(`${binding.name}: say whether it acts on what the page shows`)
  for (const name of sends) if (!hostBindings.some(binding => binding.name === name)) fault(`${name} is no Studio request`)
  const folder = join(import.meta.dir, "../exact"), files = readdirSync(folder).filter(name => name.endsWith(".contract"))
  const texts = files.map(name => ({ name, lines: readFileSync(join(folder, name), "utf8").split("\n") })), given = new Set<string>()
  const depth = (line: string) => line.length - line.trimStart().length
  for (const { name, lines } of texts) for (let at = 0; at < lines.length; at++) {
    const start = at, title = /^(?:component|app) (\w+)/.exec(lines[at]!)?.[1]
    if (!title) continue
    while (at + 1 < lines.length && !/^\w/.test(lines[at + 1]!)) at++
    const own = lines.slice(start, at + 1)
    const kept = own.flatMap(line => { const found = /^\s+resource (\w+) = (\w+)\(/.exec(line); return found && Object.hasOwn(keptReads, found[2]!) ? [found[1]!] : [] })
    let decides = false
    for (const [offset, line] of own.entries()) {
      const target = /^\s+send \w+ = (\w+)\((.*)$/.exec(line), place = `${name}:${start + offset + 1}`
      if (!target) continue
      const [, request, given] = target as unknown as [string, string, string]
      used.add(request)
      if (!sends.includes(request)) fault(`${place}: say whether ${request} acts on what the page shows`)
      if (!(decisions as readonly string[]).includes(request)) {
        if (kept.some(read => new RegExp(`\\b${read}\\.`).test(given))) fault(`${place}: ${request} acts on a kept answer`)
        continue
      }
      decides = true
      let guarded = false, inner = depth(line)
      for (let up = offset - 1; up > 0 && !guarded && !/^ {2}action /.test(own[up]!); up--) if (own[up]!.trim() && depth(own[up]!) < inner) {
        inner = depth(own[up]!)
        guarded = /\bif fresh(?: and |$)/.test(own[up]!) && !/ or /.test(own[up]!.replace(/\([^()]*\)/g, ""))
      }
      if (!guarded) fault(`${place}: ${request} waits until the page was read again`)
    }
    if (!decides) continue
    const derived = own.map(line => /^ {2}derive fresh = current\((\w+)\) and !(\w+)\.held$/.exec(line)).find(Boolean)
    if (own.includes("    fresh: bool")) given.add(title)
    else if (!derived || derived[1] !== derived[2]) fault(`${name}: ${title} must say when its page was read again`)
  }
  for (const name of decisions) if (!used.has(name)) fault(`${name} is no longer sent by a page`)
  for (const { name, lines } of texts) for (const [at, line] of lines.entries()) for (const title of given) if (new RegExp(`^\\s+${title}\\(`).test(line)) {
    const source = /\b(?:stamp|pin)=(\w+)\.(?:stamp|pin)\b/.exec(line)?.[1]
    if (!source || !line.includes(`fresh=!${source}.held,`)) fault(`${name}:${at + 1}: ${title} is fresh only when what it shows is not a kept answer`)
  }
}

async function checkReturn() {
  for (const same of [true, false, null]) {
    const heard = new Map<string, (event: { persisted?: boolean }) => void>(), root = { away: false }
    let reloads = 0, asked = 0
    guardReturn(async () => {
      asked++
      if (!root.away) fault("a page put away was painted before its account was checked")
      if (same === null) throw Error("No answer")
      return same
    }, { document: { documentElement: { toggleAttribute: (_, force) => root.away = force }, adoptedStyleSheets: [] },
      CSSStyleSheet: class { replaceSync() {} }, addEventListener: (name, act) => { heard.set(name, act) }, location: { reload: () => { reloads++ } } })
    heard.get("pageshow")?.({ persisted: false })
    if (asked || root.away) fault("a page opened for the first time was treated as put away")
    heard.get("pagehide")?.({ persisted: true })
    if (!root.away) fault("a page put away stays readable")
    heard.get("pageshow")?.({ persisted: true })
    for (let turn = 0; turn < 12; turn++) await Promise.resolve()
    if (asked !== 1 || root.away === (same === true) || reloads !== (same === true ? 0 : 1)) fault("a page put away came back without the same account")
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
  type End = { postMessage(message: unknown): void; onmessage: ((event: never) => unknown) | null }
  const end = (other: () => End): End => ({ postMessage: message => { other().onmessage?.({ data: message } as never) }, onmessage: null })
  const channel: End = end(() => far), far: End = end(() => channel), storm = pick(5) === 0
  const alarms: { at: number; ring: () => void }[] = [], owing: { from: number; done: boolean }[] = [], overdue = new Set<string>()
  let vouched = -Infinity
  const store = createClientStore({ now: () => clock, channel, dropped: () => { drops++; cleared = tick },
    wait: ms => new Promise<void>(ring => { alarms.push({ at: clock + ms, ring }) }) })
  const peer = createClientStore({ now: () => clock, channel: far, wait: () => new Promise(() => {}) })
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
  const fromPeer = peer.watch(transport), peerLast = new Map<string, number>()
  const other = async (path: string, init: RequestInit) => {
    const reading = init.method === undefined
    if (!reading) wrote = tick
    const { status } = await fromPeer(path, init)
    if (!reading) wrote = tick
    if (status === 401 || (status === 403 && peerLast.get(path) !== 403) || (status === 409 && reading)) required = tick
    peerLast.set(path, status)
  }
  const send: Send = async (path, init) => {
    const began = clock
    const reading = (init.method ?? "GET") === "GET", me = path === "/api/me"
    if (me) asked++
    if (!reading) wrote = tick
    const response = await watched(path, init)
    if (!reading) wrote = tick
    if (!path.endsWith("/lineage") && (response.status === 401 || (response.status === 403 && last.get(path) !== 403) || (response.status === 409 && reading))) required = tick
    last.set(path, response.status)
    learn(me && response.ok ? (await response.clone().json() as { accountTag?: string }).accountTag ?? null : response.headers.get(accountTag))
    if (me && response.ok) {
      confirmed = clock
      vouched = Math.max(vouched, began)
    }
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
      if (clock - vouched >= 20_000) say("a kept answer was shown without a recent account answer")
    } else landed++
    const key = owner + "/" + record, since = Math.max(cleared, required, wrote), before = seen.get(key)
    if (from !== since || !value.usable) return void seen.delete(key)
    if (before?.since === since && clock - before.landed < 300_000 && value.version < before.version) say(`version ${value.version} replaced version ${before.version}`)
    seen.set(key, { version: value.version, since, landed: value.landed })
  }
  const settle = async () => { for (let turn = 0; turn < 24; turn++) await Promise.resolve() }
  const all: Promise<unknown>[] = []
  for (tick = 1; tick <= steps; tick++) {
    clock += 1 + (pick(12) === 0 ? pick(pick(4) === 0 ? 90_000 : 8_000) : pick(40))
    for (const alarm of alarms.splice(0).filter(item => item.at > clock || void item.ring())) alarms.push(alarm)
    const event = storm && tick > 20 ? [42, 99, 60, 60][pick(4)]! : pick(100), record = pick(versions.length), old = pick(6), owner = old === 0 && known.pin ? known.pin : old === 1 && past ? past : pin(), from = Math.max(cleared, required, wrote)
    if (event < 34) {
      const shown = store.show(ask(owner, record))
      if (shown instanceof Promise) all.push(shown.then(value => inspect(owner, record, from, value), () => {}))
      else {
        inspect(owner, record, from, shown)
        if (shown.held && overdue.has(JSON.stringify([owner, record, shown.landed]))) say("a kept answer was shown again after it was taken away")
        if (shown.held) {
          const owe = { from: clock, done: false }, again = store.show(ask(owner, record))
          owing.push(owe)
          if (again instanceof Promise) all.push(again.then(value => { owe.done = true; if (value.held || value.landed === shown.landed) say("a kept answer came back as a fresh one"); inspect(owner, record, from, value) }, () => {
            owe.done = true
            if (clock - owe.from >= 5_000) overdue.add(JSON.stringify([owner, record, shown.landed]))
          }))
          else if (again.held) say("a kept answer was shown twice")
          else owe.done = true
        }
      }
    } else if (event < 38) all.push(store.ahead(ask(owner, record)).then(value => inspect(owner, record, from, value), () => {}))
    else if (event < 42) versions[record]!++
    else if (event === 42) all.push(send("/data/" + record, { method: "POST" }).catch(() => {}))
    else if (event === 43) { person = 1 - person; session++; store.drop() }
    else if (event === 44) release++
    else if (event === 45) { person = 1 - person; session++; required = tick; far.postMessage("drop") }
    else if (event === 46) mode = ([401, 403, 409] as const)[pick(3)]!
    else if (event < 52) mode = 200
    else if (event === 56) usable = !usable
    else if (event === 52) all.push(other("/data/" + record, { method: "POST" }).catch(() => {}))
    else if (event === 57 || event === 53) all.push(other("/data/" + record, {}).catch(() => {}))
    else if (event === 99) store.drop()
    else if (event < 60) all.push(store.reader(send, true)("/api/me", { headers: { "x-norn-session-projection": "1" } }).catch(() => {}))
    else if (waiting.length) waiting.splice(pick(waiting.length), 1)[0]!()
    await settle()
    for (const owe of owing.splice(0)) if (!owe.done) {
      if (clock - owe.from >= 5_000) say("a kept answer stayed for more than five seconds without a fresh one")
      else owing.push(owe)
    }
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
checkSends()
await checkReturn()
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
