import { readFileSync, readdirSync } from "node:fs"
import { basename, join } from "node:path"
import ts from "typescript"
import { accountTag, createClientStore, looks, type Send } from "../exact/client-store.ts"
import { decisions, joinedReads, keptReads, plainSends, serverReads } from "../exact/kept-reads.ts"
import { form } from "./studio-form.ts"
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

function checkReach() {
  const folder = join(import.meta.dir, "../exact"), given = "(globalThis as { BroadcastChannel?:"
  const inside = new Set("undefined NaN Infinity Object Array String Number Boolean BigInt Math Date JSON Intl RegExp Map Set WeakMap WeakSet Promise Reflect Error TypeError RangeError Uint8Array Int32Array encodeURIComponent decodeURIComponent TextEncoder TextDecoder URL Headers Response AbortSignal fetch setTimeout crypto exactHost".split(" "))
  const files = readdirSync(folder).filter(name => name.endsWith(".ts") && !name.includes(".test.")).map(name => join(folder, name))
  const program = ts.createProgram(files, { noLib: true, types: [], allowImportingTsExtensions: true, noEmit: true, module: ts.ModuleKind.ESNext, moduleResolution: ts.ModuleResolutionKind.Bundler }), names = program.getTypeChecker()
  for (const file of files) {
    const source = program.getSourceFile(file)!
    const look = (node: ts.Node): void => {
      if (ts.isInterfaceDeclaration(node) || ts.isTypeAliasDeclaration(node) || (ts.isTypeNode(node) && !ts.isExpressionWithTypeArguments(node))) return
      const named = (node.parent as { name?: ts.Node } | undefined)?.name === node || (node.parent as { propertyName?: ts.Node } | undefined)?.propertyName === node
      if (ts.isIdentifier(node) && !inside.has(node.text) && (!named || ts.isShorthandPropertyAssignment(node.parent))
        && !names.getSymbolAtLocation(node)?.declarations?.length && !source.text.startsWith(given, node.getStart(source) - 1))
        fault(`${basename(file)}:${source.getLineAndCharacterOfPosition(node.pos).line + 1}: ${node.text} is out of reach of this code in the app`)
      ts.forEachChild(node, look)
    }
    look(source)
  }
}

type Fact = { pin: string; record: string; version: number; sent: number; usable: boolean; landed: number; era: number; held?: boolean; away?: boolean; behind?: number }

class Moved extends Error {}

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
  let clock = 1_000_000, tick = 0, person = 0, release = 0, session = 0, mode: 200 | 401 | 403 | 409 = 200, moving = 0, target = "", calm = 0, usable = true, stale = false, pausedAt = 0, pausedTick = 0, comparedAt = 0
  let cleared = 0, sends = 0, required = 0, wrote = 0, asked = 0, requests = 0, confirmed = 0, account = 0, known = { pin: "", age: -1 }, past = "", held = 0, landed = 0, drops = 0
  const versions = [1, 1, 1], seen = new Map<string, { version: number; era: number; since: number; landed: number }>()
  const pin = () => `${person}:${release}:${session}`
  const say = (text: string) => fault(`run ${seed}, step ${tick}: ${text}`)
  const pause = () => new Promise<void>(resolve => { waiting.push(resolve) })
  type End = { postMessage(message: unknown): void; onmessage: ((event: never) => unknown) | null }
  const end = (other: () => End): End => ({ postMessage: message => { other().onmessage?.({ data: message } as never) }, onmessage: null })
  const channel: End = end(() => far), far: End = end(() => channel), storm = pick(5) === 0
  const alarms: { at: number; ring: () => void }[] = [], owing: { from: number; done: boolean; first?: number | undefined }[] = [], replies = new Map<string, number>(), newestLoad = new Map<string, symbol>(), overdue = new Set<string>()
  let vouched = -Infinity, vouchedBy = 0, back = 0, replied = -Infinity, movedAge = -1, movedAt = 0, provenAt = 0, behinds = 0
  const store = createClientStore({ now: () => clock, channel, dropped: () => { drops++; cleared = tick },
    wait: ms => new Promise<void>(ring => { alarms.push({ at: clock + ms, ring }) }) })
  const peer = createClientStore({ now: () => clock, channel: far, wait: () => new Promise(() => {}) })
  const marked = new Map<string, number>()
  const eras = [0, 0, 0], lags = [2, 2, 2], carried = [0, 0, 0]
  const versionOf = (record: number) => versions[record]! - (lags[record]! > 0 && pick(4) === 0 && lags[record]!-- ? 1 : 0)
  const change = (record: number, version: number) => {
    versions[record] = version
    lags[record] = Math.max(0, 2 - carried[record]!)
  }
  const transport: Send = async (path, init) => {
    if (++requests > steps * 40) throw Error("Too many requests")
    if (path.endsWith("/lineage")) return Response.json({}, { status: 403 })
    const early = pick(2) === 0
    if (!early) await pause()
    if (moving && mode === 200 && init.method === undefined && path !== "/api/me" && path.startsWith(target)) {
      moving--
      const refused = Response.json({ code: "object.snapshot_moved", pin: pin() }, { status: 409, headers: tagged ? { [accountTag]: pin() } : {} })
      if (early) await pause()
      return refused
    }
    const status = mode, headers: Record<string, string> = tagged && path !== "/api/me" ? { [accountTag]: pin() } : {}, sent = tick
    const body = path === "/api/me" ? { pin: pin(), ...tagged ? { accountTag: pin() } : {} }
      : { pin: pin(), record: path.slice(6), version: versionOf(Number(path.slice(6))), era: eras[Number(path.slice(6))]!, sent, usable }
    if ((init.method ?? "GET") !== "GET" && status === 200) change(Number(path.slice(6)), versions[Number(path.slice(6))]! + 1)
    if (early) {
      const reads = path === "/api/me" ? undefined : Number(path.slice(6))
      if (reads !== undefined) carried[reads]!++
      await pause()
      if (reads !== undefined) carried[reads]!--
    }
    return Response.json(status === 200 ? body : status === 409 && stale ? { status: "stale" } : {}, { status, headers })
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
    const response = await fromPeer(path, init), { status } = response
    const soft = status === 409 && Object.keys(await response.clone().json() as object).length > 0
    if (!reading) wrote = tick
    if (status === 401 || (status === 403 && peerLast.get(path) !== 403) || (status === 409 && reading && !soft)) required = tick
    peerLast.set(path, status)
  }
  const send: Send = (path, init) => sent(path, init, true)
  const sent = async (path: string, init: RequestInit, compared: boolean) => {
    const began = clock
    const reading = (init.method ?? "GET") === "GET", me = path === "/api/me"
    if (me) asked++
    if (!reading) wrote = tick
    const order = ++sends, response = await watched(path, init)
    if (!reading) wrote = tick
    const refusal = reading && response.status === 409 ? await response.clone().json() as { code?: string; status?: string; pin: string } : {}, moved = "code" in refusal, paused = "status" in refusal
    if (paused) {
      pausedAt = ++sends
      pausedTick = tick
    }
    if (moved) {
      movedAt = ++sends
      movedAge = Math.max(movedAge, ageOf(refusal.pin!))
    }
    if (me && response.ok && compared) comparedAt = Math.max(comparedAt, order)
    if (me && response.ok) provenAt = Math.max(provenAt, order)
    if (!path.endsWith("/lineage") && (response.status === 401 || (response.status === 403 && last.get(path) !== 403) || (response.status === 409 && reading && !moved && !paused))) required = tick
    last.set(path, response.status)
    replied = clock
    if (compared) learn(me && response.ok ? (await response.clone().json() as { accountTag?: string }).accountTag ?? null : response.headers.get(accountTag))
    if (me && response.ok) {
      confirmed = clock
      vouched = Math.max(vouched, began)
      vouchedBy = Math.max(vouchedBy, order)
    }
    return response
  }
  const load = (owner: string, record: number) => async (): Promise<Fact> => {
    const key = JSON.stringify([owner, record]), own = Symbol(key)
    newestLoad.set(key, own)
    const noted: Send = async (path, init) => {
      const response = await read(path, init)
      if (newestLoad.get(key) === own) replies.set(key, clock)
      return response
    }
    const read = store.reader(send), confirm = async (first: boolean) => {
      const newest = known, before = asked, due = first && clock - confirmed >= 60_000 && account === 0
      account++
      const response = await noted("/api/me", {}).finally(() => { account-- })
      if (due && asked === before) say("an account older than a minute was not read again")
      const given = response.ok ? (await response.json() as { pin: string }).pin : ""
      if (given && ageOf(given) < newest.age) say(`the account ${given} was given after ${newest.pin} was known`)
      if (given !== owner) throw Error("Workspace changed")
    }
    await confirm(true)
    const response = await noted("/data/" + record, {})
    if (response.status === 409 && "code" in await response.clone().json()) {
      await confirm(false)
      throw new Moved()
    }
    if (!response.ok) throw Error("Read unavailable")
    const fact = await response.json() as Fact
    if (guarded) await noted(`/api/host/v1/objects/sample.Order/${record}/lineage`, {})
    await confirm(false)
    if (fact.pin !== owner) say(`an answer for ${fact.pin} was confirmed for ${owner}`)
    if (!fact.usable) seen.delete(owner + "/" + record)
    return { ...fact, landed: clock }
  }
  const ask = (owner: string, record: number) => ({ key: [record], owner, load: () => load(owner, record)().catch(error => {
    if (!(error instanceof Moved)) seen.delete(owner + "/" + record)
    throw error
  }), unsettled: (error: unknown) => error instanceof Moved, mark: (value: Fact, kept: boolean, away: boolean, behind: number) => ({ ...value, held: kept, away, behind }),
    keeps: (value: Fact) => value.usable, versions: (value: Fact) => ({ [value.record]: value.version }) })
  const inspect = (owner: string, record: number, from: number, value: Fact) => {
    if (value.away) return
    if (value.pin !== owner) say(`${owner} was shown an answer for ${value.pin}`)
    if (value.record !== String(record)) say(`record ${record} was shown record ${value.record}`)
    const bound = Math.max(cleared, required)
    if (value.sent < bound && (value.held || bound < tick)) say(`an answer from step ${value.sent} outlived the clearing at step ${bound}`)
    if (value.held) {
      held++
      if (ageOf(value.pin) < movedAge) say(`an answer for ${value.pin} was kept after the rights or definitions changed`)
      if (pausedAt > vouchedBy || (value.sent < pausedTick && pausedAt > comparedAt)) say("a kept answer from before a release was shown before the account was compared")
      if (value.behind && movedAt > provenAt) say("an old answer stayed before the account answered again")
      const place = JSON.stringify([owner, record]), first = value.behind ? marked.get(place) ?? clock : undefined
      if (first === undefined) marked.delete(place)
      else {
        behinds++
        marked.set(place, first)
        if (clock - first >= 60_000) say("an old answer was shown for more than a minute")
      }
      if (value.sent < wrote) say(`an answer from step ${value.sent} was kept over the change at step ${wrote}`)
      if (clock - value.landed >= 300_000) say("an answer was kept for more than five minutes")
      if (ageOf(value.pin) < known.age) say(`an answer for ${value.pin} was kept after ${known.pin} was known`)
      if (!value.usable) say("an unusable answer was kept")
      if (clock - vouched >= 20_000) say("a kept answer was shown without a recent account answer")
    } else {
      landed++
      marked.delete(JSON.stringify([owner, record]))
    }
    const key = owner + "/" + record, since = Math.max(cleared, required, wrote), before = seen.get(key)
    if (from !== since || !value.usable) return void seen.delete(key)
    if (before?.since === since && before.era === value.era && clock - before.landed < 300_000 && value.version < before.version) say(`version ${value.version} replaced version ${before.version}`)
    seen.set(key, { version: value.version, era: value.era, since, landed: value.landed })
  }
  const settle = async () => { for (let turn = 0; turn < 24; turn++) await Promise.resolve() }
  const all: Promise<unknown>[] = []
  for (tick = 1; tick <= steps; tick++) {
    clock += 1 + (pick(12) === 0 ? pick(pick(4) === 0 ? 90_000 : 8_000) : pick(40))
    for (const alarm of alarms.splice(0).filter(item => item.at > clock || void item.ring())) alarms.push(alarm)
    const event = calm > 0 ? 60 + (calm-- & 1) : storm && tick > 20 ? [42, 99, 60, 60][pick(4)]! : pick(100), record = pick(versions.length), old = pick(6), owner = old === 0 && known.pin ? known.pin : old === 1 && past ? past : pin(), from = Math.max(cleared, required, wrote)
    if (event < 34) {
      const shown = store.show(ask(owner, record))
      if (shown instanceof Promise) all.push(shown.then(value => inspect(owner, record, from, value), () => {}))
      else {
        inspect(owner, record, from, shown)
        if (shown.held && !shown.away && overdue.has(JSON.stringify([owner, record, shown.landed]))) say("a kept answer was shown again after it was taken away")
        if (shown.held && !shown.away) {
          if (vouchedBy < back) say("a kept answer was shown after a return, before the account answered")
          if (pick(2)) {
            moving = 1
            target = "/data/" + record
            calm = pick(2) * 20
          }
          const owe = { from: clock, done: false, first: shown.behind ? marked.get(JSON.stringify([owner, record])) : undefined }, again = store.show(ask(owner, record)), reading = newestLoad.get(JSON.stringify([owner, record]))
          owing.push(owe)
          if (again instanceof Promise) all.push(again.then(value => {
            owe.done = true
            if (!value.away) {
              if (value.behind ? !value.held || value.landed < shown.landed : value.held || value.landed === shown.landed) say("a kept answer came back as a fresh one")
              return inspect(owner, record, from, value)
            }
            overdue.add(JSON.stringify([owner, record, shown.landed]))
            if (!shown.behind && from === Math.max(cleared, required, wrote) && reading === newestLoad.get(JSON.stringify([owner, record])) && clock - Math.max(owe.from, replies.get(JSON.stringify([owner, record])) ?? 0) < 5_000 && clock - vouched < 20_000)
              say("a page was taken away while the server was still answering")
          }, () => { owe.done = true }))
          else if (again.held) say("a kept answer was shown twice")
          else owe.done = true
        }
      }
    } else if (event < 38) all.push(store.ahead(ask(owner, record)).then(value => inspect(owner, record, from, value), () => {}))
    else if (event < 41) change(record, versions[record]! + 1)
    else if (event === 41) {
      change(record, 1)
      eras[record]!++
    }
    else if (event === 42) all.push(send("/data/" + record, { method: "POST" }).catch(() => {}))
    else if (event === 43) { person = 1 - person; session++; store.drop() }
    else if (event === 44) release++
    else if (event === 45) { person = 1 - person; session++; required = tick; far.postMessage("drop") }
    else if (event === 46) {
      mode = ([401, 403, 409] as const)[pick(3)]!
      stale = pick(2) === 0
    }
    else if (event === 47) {
      moving = 1 + pick(4)
      target = ""
      if (pick(2)) release++
    }
    else if (event < 52) mode = 200
    else if (event === 56) usable = !usable
    else if (event === 52) all.push(other("/data/" + record, { method: "POST" }).catch(() => {}))
    else if (event === 57 || event === 53) all.push(other("/data/" + record, {}).catch(() => {}))
    else if (event === 99) store.drop()
    else if (event === 54) { back = ++sends; store.returned() }
    else if (event === 55) all.push(sent("/api/me", {}, false).catch(() => {}))
    else if (event < 60) all.push(store.reader(send, true)("/api/me", { headers: { "x-norn-session-projection": "1" } }).catch(() => {}))
    else if (waiting.length) waiting.splice(pick(waiting.length), 1)[0]!()
    await settle()
    for (const owe of owing.splice(0)) if (!owe.done) {
      if (clock - Math.max(owe.from, replied) >= 5_000) say("a kept answer stayed for more than five seconds after the last reply")
      else if (owe.first !== undefined && clock - owe.first >= 60_000) say("an old answer stayed for more than a minute")
      else if (clock - vouched >= 20_000) say("a kept answer stayed for more than twenty seconds after the last account answer")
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
  return { held, landed, drops, behinds }
}

type Slow = { reply: number; stops: number; stage: number; account: boolean; behind?: number; away: number; fresh: number }

async function checkSlow(slowness: Slow) {
  for (const twin of [false, true]) await checkPage(slowness, twin)
}

async function checkPage({ reply, stops, stage, account, behind = 0, away, fresh }: Slow, twin: boolean) {
  const timers: { at: number; ring: () => void }[] = [], say = (text: string) => fault(`${reply} ms per reply, ${stops} replies${twin ? ", second page" : ""}: ${text}`)
  let clock = 0, answered = 0, slow = false, loads = 0, gone = 0, landed = 0, failed = 0, retried = 0
  const wait = (ms: number) => new Promise<void>(ring => { timers.push({ at: clock + ms, ring }) })
  const store = createClientStore({ now: () => clock, wait })
  const send = store.watch(async path => {
    if (slow) await wait(reply)
    if (slow && answered >= stops) await new Promise(() => {})
    if (slow) answered++
    return Response.json(path === "/api/me" ? { accountTag: "a" } : {}, { headers: path === "/api/me" ? {} : { [accountTag]: "a" } })
  })
  const load = async () => {
    const version = slow && loads++ < behind ? 0 : 1
    const read = store.reader(send, account), again = store.reader(send, account)
    await Promise.all([read("/api/me", {}), again("/api/me", {})])
    for (let part = 0; part < stage; part++) await Promise.all([read("/data/" + part, {}), again("/data/" + part, {})])
    return { version, held: false, away: false }
  }
  type Page = { version: number; held: boolean; away: boolean }
  const ask = { key: ["page"], owner: "a", load, mark: ({ version }: Page, held: boolean, away: boolean) => ({ version, held, away }), versions: ({ version }: Page) => ({ row: version }) }
  const first = { ...ask, key: ["first"], load: () => {
    const read = store.reader(send, account)
    return read("/api/me", {}).then(async () => {
      for (let part = 0; part < stage; part++) await read("/data/" + part, {})
      return { version: 1, held: false, away: false }
    })
  } }
  await store.show(ask)
  if (twin) await store.show(first)
  slow = true
  clock = 1_000
  if (twin) store.show(first)
  const kept = store.show(ask), start = clock
  if (kept instanceof Promise || !kept.held || kept.away) return say("nothing was kept")
  const follow = async () => {
    let next = await store.show(ask)
    if (next.away) {
      gone = clock - start
      const waiting = store.show(ask)
      if (!(waiting instanceof Promise)) return say("a page taken away was shown again")
      next = await waiting
    }
    if (next.held || next.away) return say("a page taken away was shown again")
    landed = clock - start
  }
  void follow().catch(() => {
    failed = clock - start
    const before = loads
    void Promise.resolve(store.show(ask)).catch(() => {})
    retried = 1 + loads - before
  })
  for (let turn = 0; turn < 2_000 && !landed && !failed; turn++) {
    for (let settle = 0; settle < 60; settle++) await Promise.resolve()
    if (landed || failed) break
    const next = timers.splice(0).toSorted((a, b) => a.at - b.at), first = next.shift()
    if (!first) break
    timers.push(...next)
    clock = first.at
    first.ring()
  }
  if (!fresh && (failed !== away - 5_000 + 30_000 || retried !== 2)) say(`expected a failure after 30 s without a reply, got ${failed} ms and ${retried} reads`)
  if (gone !== away || landed !== fresh) say(`expected loading at ${away} ms and fresh at ${fresh} ms, got ${gone} and ${landed}`)
  if (loads !== behind + Math.max(retried, 1)) say(`a late answer was read again: ${loads} loads`)
}

async function checkReset() {
  let version = 5, clock = 0
  const store = createClientStore({ now: () => clock, wait: () => new Promise(() => {}) }), send = store.watch(async () => Response.json({}))
  const ask = { key: ["page"], owner: "a", load: async () => { await store.reader(send, true)("/api/me", {}); return { version, held: false } },
    mark: (value: { version: number; held: boolean }, held: boolean, away: boolean) => ({ ...value, held, away }), versions: (value: { version: number }) => ({ row: value.version }) }
  await store.show(ask)
  version = 1
  clock = 10
  store.show(ask)
  const after = await store.show(ask), next = store.show(ask)
  if (after.version !== 1 || after.held) fault("records that were reset stay unreadable")
  if (next instanceof Promise || next.version !== 1) fault("a value from before a reset is still kept")
  for (const command of ["validate", "try", "past", "trace", "published", "save", "publish"]) {
    store.drop()
    await store.show(ask)
    const kept = store.size
    await send("/api/studio?app=a", { method: "POST", body: JSON.stringify({ stamp: "", input: { command, values: [], digest: "" } }) })
    if ((store.size === kept) !== !["save", "publish"].includes(command)) fault(`${command} ${store.size === kept ? "keeps what it may have changed" : "clears what it only read"}`)
  }
}

async function checkMoved() {
  for (const change of ["none", "roles", "revision", "unanswered", "changed", "broken"]) for (const tagged of [true, false]) {
    let moving = false, clock = 1, version = 1, asked: string[] = []
    const say = (text: string) => fault(`records moved, ${change}${tagged ? ", tagged" : ""}: ${text}`), given = () => ({ roles: moving && change === "roles" ? ["clerk"] : ["owner"], revision: moving && change === "revision" ? 2 : 1, ...(tagged ? { accountTag: "a" } : {}) })
    const store = createClientStore({ now: () => clock, wait: () => new Promise(() => {}) }), send = store.watch(async path => {
      asked.push(path)
      if (path === "/api/me") return moving && change === "unanswered" ? Response.json({}, { status: 503 }) : Response.json(given())
      return Response.json({ code: change === "changed" ? "definitions.changed" : "object.snapshot_moved" }, { status: !moving ? 200 : change === "broken" ? 500 : 409, headers: tagged ? { [accountTag]: "a" } : {} })
    })
    type Page = { version: number; held: boolean; behind: number }
    const ask = (name: string) => ({ key: [name], owner: "a", load: async () => {
      const read = store.reader(send)
      await read("/api/me", {})
      const { ok, status } = await read("/data/" + name, {})
      await read("/api/me", {})
      if (!ok) throw Error(status === 409 ? "moved" : "broken")
      return { version, held: false, behind: 0 }
    }, mark: ({ version }: Page, held: boolean, away: boolean, behind: number) => ({ version, held, away, behind }), unsettled: (error: unknown) => error instanceof Error && error.message === "moved" })
    await store.show(ask("page"))
    await store.show(ask("other"))
    moving = true
    version = 2
    const kept = store.show(ask("page"))
    if (kept instanceof Promise || !kept.held || kept.behind) say("nothing was kept")
    for (let turn = 0; turn < 3; turn++) {
      await new Promise(resolve => setTimeout(resolve, 0))
      clock += 1_000
      const next = await Promise.resolve(store.show(ask("page"))).catch(() => undefined)
      if (change !== "none") {
        if (next) say("an old answer stayed without the same rights and definitions")
        break
      }
      if (!next?.held || !next.behind || next.version !== 1) say("the old answer was not marked as behind")
      const again = store.show(ask("page"))
      if (again instanceof Promise || !again.held) say("the old answer was not read again")
      else if (!again.behind) say("the old answer lost its mark while it was read again")
    }
    const other = store.show(ask("other"))
    if (!(other instanceof Promise)) { if (change !== "broken") say("another page kept its answer") }
    else await other.catch(() => {})
    moving = false
    if (change !== "none") continue
    for (let turn = 0; turn < 2; turn++) await store.show(ask("page"))
    const last = await store.show(ask("page"))
    if (last.version !== 2 || last.behind) say("the new answer did not replace the old one")
    moving = true
    await send("/data/page", {})
    moving = false
    asked = []
    await store.show(ask("next"))
    if (asked[0] !== "/api/me") say("a new page trusted the account from before")
  }
}

async function checkPublishing() {
  for (const outcome of ["same", "changed"]) for (const step of ["unread", "uncompared", "partly", "compared"]) for (const tagged of [true, false]) {
    let publishing = false, release = 1
    const told: unknown[] = [], say = (text: string) => fault(`publishing, ${outcome}, ${step}${tagged ? ", tagged" : ""}: ${text}`)
    const store = createClientStore({ now: () => 1, wait: () => new Promise(() => {}), channel: { postMessage: message => { told.push(message) }, onmessage: null } })
    const send = store.watch(async path => path === "/api/me" ? Response.json({ person: "a" })
      : publishing ? Response.json({ status: "stale" }, { status: 409 }) : Response.json({ release, ...tagged ? { accountTag: String(release) } : {} }))
    const ask = { key: ["page"], owner: "a", load: async () => {
      const read = store.reader(send)
      await read("/api/me", {})
      await read("/work/api/me", {})
      return { held: false }
    }, mark: (_: { held: boolean }, held: boolean) => ({ held }) }
    await store.show(ask)
    const kept = store.size
    publishing = true
    for (let turn = 0; turn < 3; turn++) for (const path of ["/api/me", "/work/api/me"]) await send(path, {})
    if (store.size !== kept || told.length) say("the kept answers were cleared")
    publishing = false
    if (outcome === "changed") release++
    if (step !== "unread") for (const path of ["/api/me", "/work/api/me"]) await send(path, {})
    if (step === "partly" || step === "compared") await store.reader(send, true)("/api/me", {})
    if (step === "compared") await store.reader(send, true)("/work/api/me", {})
    const next = store.show(ask), shown = !(next instanceof Promise)
    if (shown !== (outcome === "same" && step === "compared")) say(shown ? "a kept answer was shown before the account was compared" : "the kept answer did not come back")
    await next
    const last = store.show(ask)
    if (!shown && last instanceof Promise) say("the answer read after publishing was not kept")
    await last
  }
}

async function checkPausedPage() {
  for (const compared of [false, true]) {
    let publishing = false, settled = () => {}
    const store = createClientStore({ now: () => 1, wait: () => new Promise(() => {}) })
    const send = store.watch(async () => publishing ? Response.json({ status: "stale" }, { status: 409 }) : Response.json({}))
    const account = (path: string) => store.reader(send, true)(path, {}), paths = ["/api/me", "/work/api/me"]
    const ask = { key: ["page"], owner: "a", load: async () => ({ held: false }), mark: (_: { held: boolean }, held: boolean) => ({ held }), unsettled: () => true }
    for (const path of paths) await account(path)
    await store.show(ask)
    const failing = { ...ask, load: () => new Promise<{ held: boolean }>((_, refuse) => { settled = () => refuse(new Moved()) }) }
    store.show(failing)
    publishing = true
    await send("/work/api/me", {})
    publishing = false
    for (const path of compared ? paths : ["/api/me"]) await account(path)
    settled()
    const stayed = await Promise.resolve(store.show(failing)).then(page => page.held, () => false)
    if (stayed !== compared) fault(stayed ? "a page stayed before the account was compared" : "a page went although the account is the same")
  }
}

async function checkPauses() {
  for (const calm of [99, 0, 1, 2, 3]) {
    let clock = 1, moving = false, reads = 0, version = 1
    const alarms: { at: number; ring: () => void }[] = [], rounds: number[] = [], say = (text: string) => fault(`constant changes, ${calm} rounds: ${text}`)
    const wait = (ms: number) => new Promise<void>(ring => { alarms.push({ at: clock + ms, ring }) })
    const store = createClientStore({ now: () => clock, wait }), send = store.watch(async path => path === "/api/me" ? Response.json({}) : Response.json({ code: "object.snapshot_moved" }, { status: moving ? 409 : 200 }))
    type Page = { version: number; held: boolean; away: boolean; behind: number }
    const ask = { key: ["page"], owner: "a", load: async () => {
      const read = store.reader(send), until = clock + 5_000
      reads++
      await read("/api/me", {})
      for (;;) {
        if ((await read("/data/page", {})).ok) return { version, held: false, away: false, behind: 0 }
        await read("/api/me", {})
        if (clock >= until) throw Error("moved")
        await wait(200)
      }
    }, mark: ({ version }: Page, held: boolean, away: boolean, behind: number) => ({ version, held, away, behind }), unsettled: () => true }
    const pass = async (until: () => boolean) => {
      for (let turn = 0; turn < 2_000; turn++) {
        await new Promise(resolve => setTimeout(resolve, 0))
        if (until()) return
        const next = alarms.toSorted((a, b) => a.at - b.at)[0]
        if (!next) return say("nothing more happened")
        alarms.splice(alarms.indexOf(next), 1)
        clock = Math.max(clock, next.at)
        next.ring()
      }
    }
    const landed = async (found: Page | Promise<Page>) => {
      let done = false, value: Page | undefined
      void Promise.resolve(found).then(answer => { value = answer }, () => {}).finally(() => { done = true })
      await pass(() => done)
      return value
    }
    await store.show(ask)
    moving = true
    version = 2
    const start = clock, first = reads
    let page = await landed(store.show(ask)), gone = 0
    while (page && !gone) {
      if (page.away) gone = clock - start
      else if (page.behind > 1) {
        if (rounds.push(page.behind) > calm) moving = false
        const counted = reads, other = store.show({ ...ask, key: ["other", rounds.length] })
        reads = counted
        void Promise.resolve(other).catch(() => {})
        await landed(wait(page.behind).then(() => page!))
        page = await landed(store.show(ask))
        if (page?.held && !page.away && page.behind !== 1 && moving) say("the mark was gone while the answer was read again")
      } else if (page.held) page = await landed(store.show(ask))
      else break
    }
    if (calm === 99) {
      if (gone < 55_000 || gone > 60_000) say(`the old answer went after ${gone} ms`)
      if (rounds.slice(0, 4).join() !== "2000,4000,8000,15000") say(`the pauses were ${rounds}`)
      if (reads - first > 6) say(`${reads - first} rounds of reading`)
      const last = await landed(store.show(ask))
      if (last) say("an old answer came back after a minute")
    } else if (page?.version !== 2 || page.held || page.behind) say("the last change did not show after the pause")
    else {
      moving = true
      version = 3
      page = await landed(store.show(ask))
      page = await landed(store.show(ask))
      if (page?.behind !== 2_000) say(`the first pause after a fresh answer was ${page?.behind}`)
    }
  }
}

async function checkLooks() {
  for (const command of looks) for (const readOnly of [true, false]) {
    const editor = form({ fields: [], terms: [], controls: [] } as unknown as Parameters<typeof form>[0])
    editor.action(command, "Look", () => ({ readOnly }))
    const passed = await editor.submit({ command, values: [], digest: "" }).then(() => true, () => false)
    if (passed !== readOnly) fault(readOnly ? `${command} is refused` : `${command} may change the draft without clearing kept answers`)
  }
}

checkReads()
checkSends()
checkReach()
await checkLooks()
await checkMoved()
await checkPublishing()
await checkPausedPage()
await checkPauses()
await checkReset()
for (const reply of [800, 2_000, 4_000]) await checkSlow({ reply, stops: 99, stage: 2, account: true, away: 0, fresh: reply * 3 })
await checkSlow({ reply: 6_000, stops: 99, stage: 2, account: true, away: 5_000, fresh: 18_000 })
for (const stops of [0, 1, 2]) await checkSlow({ reply: 2_000, stops, stage: 2, account: true, away: stops * 2_000 + 5_000, fresh: 0 })
await checkSlow({ reply: 2_000, stops: 99, stage: 12, account: false, away: 19_000, fresh: 24_000 })
await checkSlow({ reply: 2_000, stops: 99, stage: 2, account: true, behind: 2, away: 0, fresh: 18_000 })
const total = { held: 0, landed: 0, drops: 0, behinds: 0 }, runs = 1000
for (let seed = 1; seed <= runs && !faults.length; seed++) {
  const seen = await run(seed, 160)
  total.held += seen.held
  total.landed += seen.landed
  total.drops += seen.drops
  total.behinds += seen.behinds
}
if (!faults.length && (total.held < runs || total.landed < runs || total.drops < runs || total.behinds < runs / 20)) fault(`the runs did not reach enough kept answers and clearings: ${JSON.stringify(total)}`)
for (const text of faults) console.error("client store: " + text)
if (faults.length) process.exit(1)
console.log(`client store: ${runs} random runs, ${total.held} kept and ${total.landed} fresh answers, ${total.behinds} behind, ${total.drops} clearings; ${hostBindings.length} bindings sorted`)
