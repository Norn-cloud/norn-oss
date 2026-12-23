import type { Marked } from "./kept-reads.ts"

export type Send = (path: string, init: RequestInit) => Promise<Response>
type Channel = { postMessage(message: unknown): void; onmessage: ((event: never) => unknown) | null }
type Answer = { ok: boolean; status: number; tag: string; response(): Response }
type Account = { answer: Answer; at: number; order: number; done: number; same: string; tag: string }
type Entry = { value: unknown; at: number; order: number; versions?: Record<string, number> | undefined; overdue?: boolean; closed?: boolean; behind?: { since: number; wait: number } }
type Pulse = { at: number }
type Reply = Answer & { body: string }
type Asking = { answer: Promise<Reply>; pulses: Set<Pulse>; started: number }
type Run = { pulse: Pulse; next?: Run; started: number; order: number; promise: Promise<unknown>; mark: string; shown: number; painted?: Entry; settled?: number; value?: unknown }
export type Ask<T> = {
  key: readonly unknown[]
  owner: string
  load: () => Promise<T>
  mark: (value: T, held: boolean, away: boolean, behind: number) => Marked<T>
  unsettled?: (error: unknown) => boolean
  keeps?: (value: T) => boolean
  versions?: (value: T) => Record<string, number>
}
export type StoreOptions = {
  account?: (path: string) => boolean
  leaves?: (path: string) => boolean
  harmless?: (path: string, init: RequestInit) => boolean
  channel?: Channel | undefined
  dropped?: () => void
  refusedAs?: (path: string) => string
  now?: () => number
  wait?: (ms: number) => Promise<unknown>
}

const lifetime = 300_000
const accountLifetime = 60_000
const vouching = 20_000
const patience = 5_000
const surrender = 30_000
const claimable = 2_000
const limit = 48
const attempts = 5
const suspicion = 2
const pauses = [2_000, 4_000, 8_000, 15_000]
const bearable = 60_000
const grace = 2_000
export const accountTag = "x-norn-account"
const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const reading = (init: RequestInit) => (init.method ?? "GET").toUpperCase() === "GET"

function parsed(body: string) {
  try {
    const value: unknown = JSON.parse(body)
    return record(value) ? value : {}
  } catch { return {} }
}

const conflictOf = async (response: Response) => parsed(await response.clone().text().catch(() => ""))

export const looks = new Set(["validate", "try", "past", "trace", "published"])

function commandOf(body: unknown) {
  const { input } = typeof body === "string" ? parsed(body) : {}
  return record(input) && typeof input.command === "string" ? input.command : ""
}

function comparable(body: string) {
  const value = parsed(body)
  return JSON.stringify(record(value.clock) ? { ...value, clock: { ...value.clock, asOf: "" } } : value)
}

async function answerOf(response: Response, beat: () => void): Promise<Reply> {
  const { ok, status, statusText } = response
  const headers = [...response.headers]
  let body = ""
  beat()
  if (response.body) {
    const decoder = new TextDecoder(), reader = response.body.getReader()
    for (let part = await reader.read(); !part.done; part = await reader.read()) {
      beat()
      body += decoder.decode(part.value, { stream: true })
    }
    body += decoder.decode()
  }
  return { ok, status, body, tag: response.headers.get(accountTag) ?? "",
    response: () => new Response([204, 205, 304].includes(status) ? null : body, { status, statusText, headers }) }
}

export function openChannel(name: string): Channel | undefined {
  const Kind = (globalThis as { BroadcastChannel?: new (name: string) => Channel & { unref?: () => void } }).BroadcastChannel
  if (!Kind) return undefined
  try {
    const channel = new Kind(name)
    channel.unref?.()
    return channel
  } catch { return undefined }
}

export function createClientStore(options: StoreOptions = {}) {
  const now = options.now ?? Date.now
  const wait = options.wait ?? (ms => new Promise(resolve => setTimeout(resolve, ms)))
  const isAccount = options.account ?? (path => path === "/api/me" || path === "/work/api/me")
  const leaves = options.leaves ?? (path => /^\/api\/(?:auth\/|demo\/actors\/|workspaces\/[^/]+\/activate$)/.test(path))
  const harmless = options.harmless ?? ((path, init) => /\/preflight(?:\?|$)|\/questions:evaluate(?:\?|$)/.test(path) || (/\/api\/studio(?:\?|$)/.test(path) && looks.has(commandOf(init.body))))
  const refusedAs = options.refusedAs ?? (path => path.replace(/\?.*$/, "").replace(/(\/v1\/objects\/[^/]+)\/[^/]+(?=\/lineage$)/, "$1"))
  const refused = new Set<string>()
  const accounts = new Map<string, Account>()
  const asking = new Map<string, Asking>()
  const flying = new Map<string, Asking>()
  const entries = new Map<string, Entry>()
  const running = new Map<string, Run>()
  const owed = new Map<string, Run>()
  let generation = 0, epoch = 0, order = 0, newest = "", vouched = -Infinity, confirmed = 0, parted = 0, doubted = 0, proven = 0, paused = 0
  const unproven = new Set<string>()
  let loading: Pulse | undefined

  function clear() {
    unproven.clear()
    accounts.clear()
    asking.clear()
    flying.clear()
    entries.clear()
    running.clear()
    owed.clear()
  }
  function forget() {
    generation++
    vouched = -Infinity
    clear()
    options.dropped?.()
  }
  function drop(everywhere = false) {
    refused.clear()
    forget()
    if (everywhere) options.channel?.postMessage("drop")
  }
  function lost() {
    forget()
    options.channel?.postMessage("lost")
  }
  function outdate() {
    epoch++
    clear()
  }
  function wrote() {
    outdate()
    options.channel?.postMessage("wrote")
  }
  if (options.channel) options.channel.onmessage = ({ data }: { data?: unknown }) => data === "wrote" ? outdate() : data === "lost" ? forget() : drop()
  function doubt() {
    doubted = ++order
    for (const [key, { at, order, versions, behind }] of entries) if (!behind) entries.set(key, { value: undefined, at, order, versions, closed: true })
  }
  function pause() {
    if (!accounts.size && !unproven.size) return outdate()
    for (const key of accounts.keys()) unproven.add(key)
    paused = doubted = confirmed = ++order
    vouched = -Infinity
  }
  const barred = (entry: Entry) => unproven.size > 0 && entry.order <= paused
  function returned() {
    parted = ++order
  }
  const vouches = () => now() >= vouched && now() - vouched < vouching
  const doubtful = () => doubted > proven
  const mark = () => generation + ":" + epoch

  function watch(transport: Send): Send {
    return async (path, init) => {
      const write = !reading(init) && !harmless(path, init), leaving = write && leaves(path)
      const settle = () => leaving ? drop(true) : write ? wrote() : undefined
      settle()
      const asked = now(), begun = ++order
      try {
        const response = await transport(path, init)
        heard(response.headers.get(accountTag) ?? "")
        if (response.status === 401) drop(true)
        else if (response.status === 403 && !refused.has(refusedAs(path))) {
          if (refused.size >= 500) refused.clear()
          refused.add(refusedAs(path))
          lost()
        }
        else if (response.status === 409 && reading(init)) {
          const { code, status } = await conflictOf(response)
          if (code === "object.snapshot_moved") doubt()
          else if (status === "stale") pause()
          else lost()
        }
        else if (response.status === 409) accounts.clear()
        else if (response.ok && isAccount(path) && begun > confirmed) {
          vouched = asked
          confirmed = begun
        }
        if (response.ok) refused.delete(refusedAs(path))
        return response
      } finally { settle() }
    }
  }

  function heard(tag: string) {
    if (!tag || tag === newest) return
    if (newest) drop(true)
    newest = tag
  }

  function noted(key: string, started: number, at: string, answer: Reply) {
    if (!answer.ok) return answer
    const named = parsed(answer.body).accountTag, tag = typeof named === "string" ? named : ""
    heard(tag)
    const prior = accounts.get(key), same = comparable(answer.body), late = at !== mark() || (!!prior && prior.order > started)
    if (prior && prior.same !== same) drop(true)
    else if (prior && started > paused) unproven.delete(key)
    proven = Math.max(proven, started)
    if (late) return answer
    accounts.set(key, { answer, at: now(), order: started, done: ++order, same, tag })
    return answer
  }

  function beating() {
    const pulses = new Set<Pulse>()
    return { pulses, beat: () => { for (const pulse of pulses) pulse.at = now() } }
  }

  function followed(asked: Asking, pulse: Pulse | undefined) {
    if (pulse) asked.pulses.add(pulse)
    return asked.answer
  }

  function account(send: Send, key: string, path: string, init: RequestInit, pulse: Pulse | undefined) {
    const pending = asking.get(key)
    if (pending) return followed(pending, pulse)
    const { pulses, beat } = beating(), own: Asking = { pulses, started: 0, answer: Promise.resolve().then(async () => {
      if (asking.get(key) === own) asking.delete(key)
      const started = ++order, at = mark()
      return noted(key, started, at, await answerOf(await send(path, init), beat))
    }) }
    asking.set(key, own)
    return followed(own, pulse)
  }

  function joined(send: Send, key: string, path: string, init: RequestInit, since: number, pulse: Pulse | undefined) {
    const pending = flying.get(key)
    if (pending && pending.started > since) return followed(pending, pulse)
    const { pulses, beat } = beating(), own: Asking = { pulses, started: ++order,
      answer: send(path, init).then(response => answerOf(response, beat)).finally(() => { if (flying.get(key) === own) flying.delete(key) }) }
    flying.set(key, own)
    return followed(own, pulse)
  }

  function reader(send: Send, fresh = false): Send {
    const leads = new Map<string, { answer: Answer; tag: string; at: number }>()
    let answers = 0, since = ++order
    const tags = new Set<string>(), pulse = loading
    return async (path, init) => {
      if (!reading(init) || "exactStream" in init) {
        const response = await send(path, init)
        if (pulse) pulse.at = now()
        answers++
        tags.add(response.headers.get(accountTag) ?? "")
        return response
      }
      const key = JSON.stringify([path, [...new Headers(init.headers)]])
      if (!isAccount(path)) {
        const answer = await joined(send, key, path, init, since, pulse)
        answers++
        tags.add(answer.tag)
        return answer.response()
      }
      const lead = leads.get(key), held = accounts.get(key), asks = fresh || doubtful() || unproven.has(key)
      if (lead && !asks && lead.at === generation && lead.tag && answers && tags.size === 1 && tags.has(lead.tag)) return lead.answer.response()
      if (!lead && !asks && held && now() - held.at < accountLifetime) {
        leads.set(key, { answer: held.answer, tag: held.tag, at: generation })
        since = held.done
        return held.answer.response()
      }
      const answer = await account(send, key, path, init, pulse)
      if (!lead) {
        const noted = accounts.get(key)
        since = ++order
        leads.set(key, { answer, tag: noted?.answer === answer ? noted.tag : "", at: generation })
      }
      return answer.response()
    }
  }

  function alive(key: string) {
    for (const [name, entry] of entries) if (now() - entry.at >= lifetime) entries.delete(name)
    const entry = entries.get(key)
    return entry?.closed ? undefined : entry
  }

  function older<T>(ask: Ask<T>, value: T, before?: Record<string, number>) {
    if (!ask.versions || !before) return false
    const after = ask.versions(value)
    return Object.keys(after).some(id => Object.hasOwn(before, id) && after[id]! < before[id]!)
  }

  const beatOf = (run: Run): number => run.next ? beatOf(run.next) : run.pulse.at

  function begin<T>(key: string, ask: Ask<T>, left = attempts, doubts = suspicion): Run {
    const active = running.get(key)
    if (active?.mark === mark() && now() - Math.max(active.started, beatOf(active)) < 2 * patience) return active
    const run: Run = { pulse: { at: -Infinity }, started: now(), order: ++order, mark: mark(), shown: 0, promise: Promise.resolve() }
    const outer = loading
    loading = run.pulse
    let answer: Promise<T>
    try { answer = ask.load() } finally { loading = outer }
    run.promise = answer.then(value => {
      const again = (doubted: number) => {
        if (left <= 1) throw Error("The records kept changing")
        if (running.get(key) === run) running.delete(key)
        const next = begin(key, ask, left - 1, doubted)
        next.pulse.at = Math.max(next.pulse.at, run.pulse.at)
        run.next = next
        return next.promise as Promise<T>
      }
      if (run.mark !== mark()) return again(suspicion)
      const prior = entries.get(key)
      if (prior && prior.order > run.order) return again(suspicion)
      if (prior && doubts > 0 && older(ask, value, prior.versions)) return again(doubts - 1)
      if (!ask.keeps || ask.keeps(value)) {
        entries.delete(key)
        entries.set(key, { value, at: now(), order: run.order, versions: ask.versions?.(value) })
        if (entries.size > limit) entries.delete(entries.keys().next().value!)
      } else entries.delete(key)
      return value
    }, error => {
      if (run.mark === mark() && !ask.unsettled?.(error)) entries.delete(key)
      throw error
    }).then(value => {
      run.value = value
      return value
    }).finally(() => {
      run.settled = now()
      const due = owed.get(key)
      if (due && due.order < run.order) owed.set(key, run)
      if (running.get(key) === run) running.delete(key)
    })
    run.promise.catch(() => {})
    running.set(key, run)
    return run
  }

  function pendingRun(key: string) {
    const due = owed.get(key)
    if (!due) return undefined
    if (due.mark === mark() && (due.settled === undefined || now() - due.settled <= claimable)) return due
    owed.delete(key)
    return undefined
  }

  async function inTime(key: string, run: Run, shown: number): Promise<boolean> {
    while (run.settled === undefined) {
      const left = Math.min(Math.max(beatOf(run), shown) + patience, vouched + vouching, (run.painted?.behind?.since ?? Infinity) + bearable) - now()
      if (left <= 0) {
        for (const entry of [entries.get(key), run.painted]) if (entry) entry.overdue = true
        return false
      }
      await Promise.race([run.promise, wait(left)])
    }
    return true
  }

  async function answered(key: string, run: Run): Promise<unknown> {
    while (run.settled === undefined) {
      const left = Math.max(beatOf(run), run.started) + surrender - now()
      if (left <= 0) {
        if (running.get(key) === run) running.delete(key)
        if (owed.get(key) === run) owed.delete(key)
        throw Error("The server stopped answering")
      }
      await Promise.race([run.promise, wait(left)])
    }
    return run.promise
  }

  function show<T>(ask: Ask<T>): Marked<T> | Promise<Marked<T>> {
    if (!ask.owner) return ask.load().then(value => ask.mark(value, false, false, 0))
    const key = JSON.stringify([ask.owner, ask.key]), held = alive(key), due = pendingRun(key)
    const old = held?.behind ? now() - held.behind.since - bearable : -1
    const kept = vouches() && confirmed > parted && held && !held.overdue && !barred(held) && old < 0 ? held : undefined
    const landed = async (run: Run) => {
      const { shown, painted } = run, at = mark()
      try {
        if (shown && painted && !await inTime(key, run, shown)) return ask.mark(painted.value as T, true, true, 0)
        return ask.mark(await answered(key, run) as T, false, false, 0)
      } catch (error) {
        const known = entries.get(key), latest = known && !known.closed ? known : painted
        if (!latest || latest.overdue || barred(latest) || (!painted && confirmed < parted) || (known && known.order > latest.order) || !ask.unsettled?.(error) || at !== mark() || doubtful() || !vouches() || now() - latest.at >= lifetime) throw error
        const since = latest.behind?.since ?? (shown || now()), left = since + bearable - now()
        if (left <= 0) throw error
        const wait = Math.min(pauses.find(pause => pause > (latest.behind?.wait ?? 0)) ?? pauses.at(-1)!, left)
        latest.behind = { since, wait }
        entries.set(key, latest)
        return ask.mark(latest.value as T, true, false, wait)
      }
    }
    if (held && !held.overdue && !due && old >= 0 && old < grace) {
      held.overdue = true
      owed.set(key, begin(key, ask))
      return ask.mark(held.value as T, true, true, 0)
    }
    if (due && (due.settled !== undefined || due.shown || !kept)) {
      owed.delete(key)
      return due.settled !== undefined && "value" in due ? ask.mark(due.value as T, false, false, 0) : landed(due)
    }
    const run = due ?? begin(key, ask)
    if (!kept) return answered(key, run).then(value => ask.mark(value as T, false, false, 0))
    run.shown = now()
    run.painted = kept
    if (kept.behind && doubtful()) return landed(run)
    owed.set(key, run)
    return ask.mark(kept.value as T, true, false, kept.behind ? 1 : 0)
  }

  function ahead<T>(ask: Ask<T>): Promise<Marked<T>> {
    if (!ask.owner) return Promise.reject(Error("Missing owner"))
    const key = JSON.stringify([ask.owner, ask.key])
    alive(key)
    let run = pendingRun(key)
    if (!run) owed.set(key, run = begin(key, ask))
    return (run.promise as Promise<T>).then(value => ask.mark(value, false, false, 0))
  }

  return { watch, reader, show, ahead, drop, returned, get account() { return newest }, get size() { return entries.size + accounts.size } }
}
