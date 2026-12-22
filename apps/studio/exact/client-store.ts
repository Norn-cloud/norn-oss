export type Send = (path: string, init: RequestInit) => Promise<Response>
type Channel = { postMessage(message: unknown): void; onmessage: ((event: never) => unknown) | null }
type Answer = { ok: boolean; status: number; tag: string; response(): Response }
type Account = { answer: Answer; at: number; order: number; done: number; same: string; tag: string }
type Entry = { value: unknown; at: number }
type Run = { promise: Promise<unknown>; mark: string; shown: boolean; settled: number; value?: unknown }
export type Ask<T> = {
  key: readonly unknown[]
  owner: string
  load: () => Promise<T>
  mark: (value: T, held: boolean) => T
  keeps?: (value: T) => boolean
  versions?: (value: T) => Record<string, number>
}
export type StoreOptions = {
  account?: (path: string) => boolean
  leaves?: (path: string) => boolean
  harmless?: (path: string) => boolean
  channel?: Channel | undefined
  dropped?: () => void
  refusedAs?: (path: string) => string
  now?: () => number
}

const lifetime = 300_000
const accountLifetime = 60_000
const claimable = 2_000
const limit = 48
const attempts = 5
export const accountTag = "x-norn-account"
const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const reading = (init: RequestInit) => (init.method ?? "GET").toUpperCase() === "GET"

function parsed(body: string) {
  try {
    const value: unknown = JSON.parse(body)
    return record(value) ? value : {}
  } catch { return {} }
}

function comparable(body: string) {
  const value = parsed(body)
  return JSON.stringify(record(value.clock) ? { ...value, clock: { ...value.clock, asOf: "" } } : value)
}

async function answerOf(response: Response): Promise<Answer & { body: string }> {
  const { ok, status, statusText } = response
  const headers = [...response.headers]
  const body = await response.text()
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
  const isAccount = options.account ?? (path => path === "/api/me" || path === "/work/api/me")
  const leaves = options.leaves ?? (path => /^\/api\/(?:auth\/|demo\/actors\/|workspaces\/[^/]+\/activate$)/.test(path))
  const harmless = options.harmless ?? (path => /\/preflight(?:\?|$)|\/questions:evaluate(?:\?|$)/.test(path))
  const refusedAs = options.refusedAs ?? (path => path.replace(/\?.*$/, "").replace(/(\/v1\/objects\/[^/]+)\/[^/]+(?=\/lineage$)/, "$1"))
  const refused = new Set<string>()
  const accounts = new Map<string, Account>()
  const asking = new Map<string, Promise<Answer>>()
  const flying = new Map<string, { answer: Promise<Answer>; started: number }>()
  const entries = new Map<string, Entry>()
  const running = new Map<string, Run>()
  const owed = new Map<string, Run>()
  let generation = 0, epoch = 0, order = 0, newest = ""

  function clear() {
    accounts.clear()
    asking.clear()
    flying.clear()
    entries.clear()
    running.clear()
    owed.clear()
  }
  function drop(everywhere = false) {
    generation++
    refused.clear()
    clear()
    options.dropped?.()
    if (everywhere) options.channel?.postMessage("drop")
  }
  function wrote() {
    epoch++
    clear()
  }
  if (options.channel) options.channel.onmessage = () => drop()
  const mark = () => generation + ":" + epoch

  function watch(transport: Send): Send {
    return async (path, init) => {
      const write = !reading(init) && !harmless(path), leaving = write && leaves(path)
      const settle = () => leaving ? drop(true) : write ? wrote() : undefined
      settle()
      try {
        const response = await transport(path, init)
        heard(response.headers.get(accountTag) ?? "")
        if (response.status === 401) drop(true)
        else if (response.status === 403 && !refused.has(refusedAs(path))) {
          const before = refused.size < 500 ? [...refused] : []
          drop()
          for (const known of [...before, refusedAs(path)]) refused.add(known)
        }
        else if (response.status === 409 && reading(init)) drop()
        else if (response.status === 409) accounts.clear()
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

  function noted(key: string, started: number, at: string, answer: Answer & { body: string }) {
    if (!answer.ok) return answer
    const named = parsed(answer.body).accountTag, tag = typeof named === "string" ? named : ""
    heard(tag)
    const prior = accounts.get(key), same = comparable(answer.body), late = at !== mark() || (!!prior && prior.order > started)
    if (prior && prior.same !== same) drop(true)
    if (late) return answer
    accounts.set(key, { answer, at: now(), order: started, done: ++order, same, tag })
    return answer
  }

  function account(send: Send, key: string, path: string, init: RequestInit) {
    let pending = asking.get(key)
    if (!pending) {
      pending = Promise.resolve().then(async () => {
        if (asking.get(key) === pending) asking.delete(key)
        const started = ++order, at = mark()
        return noted(key, started, at, await answerOf(await send(path, init)))
      })
      asking.set(key, pending)
    }
    return pending
  }

  function joined(send: Send, key: string, path: string, init: RequestInit, since: number) {
    const pending = flying.get(key)
    if (pending && pending.started > since) return pending.answer
    const own = { started: ++order, answer: send(path, init).then(answerOf).finally(() => { if (flying.get(key) === own) flying.delete(key) }) }
    flying.set(key, own)
    return own.answer
  }

  function reader(send: Send, fresh = false): Send {
    const leads = new Map<string, { answer: Answer; tag: string; at: number }>()
    let answers = 0, since = ++order
    const tags = new Set<string>()
    return async (path, init) => {
      if (!reading(init) || "exactStream" in init) {
        const response = await send(path, init)
        answers++
        tags.add(response.headers.get(accountTag) ?? "")
        return response
      }
      const key = JSON.stringify([path, [...new Headers(init.headers)]])
      if (!isAccount(path)) {
        const answer = await joined(send, key, path, init, since)
        answers++
        tags.add(answer.tag)
        return answer.response()
      }
      const lead = leads.get(key), held = accounts.get(key)
      if (lead && !fresh && lead.at === generation && lead.tag && answers && tags.size === 1 && tags.has(lead.tag)) return lead.answer.response()
      if (!lead && !fresh && held && now() - held.at < accountLifetime) {
        leads.set(key, { answer: held.answer, tag: held.tag, at: generation })
        since = held.done
        return held.answer.response()
      }
      const answer = await account(send, key, path, init)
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
    return entries.get(key)
  }

  function older<T>(ask: Ask<T>, value: T, kept: T) {
    if (!ask.versions) return false
    const before = ask.versions(kept), after = ask.versions(value)
    return Object.keys(after).some(id => Object.hasOwn(before, id) && after[id]! < before[id]!)
  }

  function begin<T>(key: string, ask: Ask<T>, left = attempts): Run {
    const active = running.get(key)
    if (active?.mark === mark()) return active
    const run: Run = { mark: mark(), shown: false, settled: 0, promise: Promise.resolve() }
    run.promise = ask.load().then(value => {
      if (run.mark !== mark()) return left > 1 ? begin(key, ask, left - 1).promise as Promise<T> : value
      const prior = entries.get(key)
      if (prior && older(ask, value, prior.value as T)) return prior.value
      if (!ask.keeps || ask.keeps(value)) {
        entries.delete(key)
        entries.set(key, { value, at: now() })
        if (entries.size > limit) entries.delete(entries.keys().next().value!)
      } else entries.delete(key)
      return value
    }, error => {
      if (run.mark === mark()) entries.delete(key)
      throw error
    }).then(value => {
      run.value = value
      return value
    }).finally(() => {
      run.settled = now()
      if (running.get(key) === run) running.delete(key)
    })
    run.promise.catch(() => {})
    running.set(key, run)
    return run
  }

  function pendingRun(key: string) {
    const due = owed.get(key)
    if (!due) return undefined
    if (due.mark === mark() && (!due.settled || now() - due.settled <= claimable)) return due
    owed.delete(key)
    return undefined
  }

  function show<T>(ask: Ask<T>): T | Promise<T> {
    if (!ask.owner) return ask.load().then(value => ask.mark(value, false))
    const key = JSON.stringify([ask.owner, ask.key]), kept = alive(key), due = pendingRun(key)
    const landed = (run: Run) => (run.promise as Promise<T>).then(value => ask.mark(value, false))
    if (due && (due.settled || due.shown || !kept)) {
      owed.delete(key)
      return due.settled && "value" in due ? ask.mark(due.value as T, false) : landed(due)
    }
    const run = due ?? begin(key, ask)
    if (!kept) return landed(run)
    run.shown = true
    owed.set(key, run)
    return ask.mark(kept.value as T, true)
  }

  function ahead<T>(ask: Ask<T>): Promise<T> {
    if (!ask.owner) return Promise.reject(Error("Missing owner"))
    const key = JSON.stringify([ask.owner, ask.key])
    alive(key)
    let run = pendingRun(key)
    if (!run) owed.set(key, run = begin(key, ask))
    return (run.promise as Promise<T>).then(value => ask.mark(value, false))
  }

  return { watch, reader, show, ahead, drop, get size() { return entries.size + accounts.size } }
}
