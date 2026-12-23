import { createHash, randomBytes } from "node:crypto"

type Followed = { tabs: number; person: string; session: string; key: string; origin: string; scope: string; types: () => Promise<readonly string[]>; bearer: () => string }
type Follower = {
  target: Followed
  mark: () => string
  apart: () => string[]
  known: () => boolean
  downFor: (now: number) => number
  closed: () => boolean
  brake: (since: string) => number
  waiting: () => number
  asked: () => number
  sockets: () => number
  ask: (wake: () => void) => (() => void) | null
  close: () => void
}

const settleMs = 30, idleMs = 60_000, holdMs = 20_000, lookMs = 500, graceMs = 5_000, restMs = 5_000, brakeMs = 1_000
const tabsPerPerson = 16, followersPerPerson = 2, socketsPerEngine = 56, marksKept = 32, pageSize = 200, backoff = [50, 250, 1_000, 5_000]
const passing = new Set([408, 409, 425, 429, 500, 502, 503, 504])
const record = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const freshMark = () => randomBytes(12).toString("base64url")

function follower(target: Followed, room: () => boolean): Follower {
  const seen = new Map<string, string>(), long = new Set<string>(), left = new Set<string>(), failing = new Set<string>(), unanswered = new Set<string>()
  const waiting = new Set<() => void>(), sockets = new Set<WebSocket>()
  const issued = new Map<string, number>()
  let mark = freshMark(), asked = Date.now(), down = Date.now(), up = false, known = false, closed = false, tries = 0
  let settling: ReturnType<typeof setTimeout> | undefined, again: ReturnType<typeof setTimeout> | undefined
  const renew = () => {
    issued.set(mark, 0)
    for (const old of [...issued.keys()].slice(0, -marksKept)) issued.delete(old)
    mark = freshMark()
  }
  const wake = () => { for (const tell of [...waiting]) tell() }
  const moved = () => { settling ??= setTimeout(() => { settling = undefined; renew(); wake() }, settleMs) }
  const settle = () => {
    if (up || closed || unanswered.size) return
    up = known = true
    tries = 0
    wake()
  }
  const restart = () => {
    for (const live of sockets) { live.onclose = null; live.close() }
    sockets.clear()
    if (up) down = Date.now()
    up = false
    clearTimeout(again)
    if (!closed) again = setTimeout(() => void connect(), backoff[Math.min(tries++, backoff.length - 1)])
  }
  const note = (type: string, digest: string) => {
    const before = seen.get(type)
    seen.set(type, digest)
    if (before !== undefined && before !== digest) moved()
  }
  const read = (type: string, status: unknown, body: unknown) => {
    if (passing.has(Number(status))) failing.add(type)
    else failing.delete(type)
    if (status === 200 && record(body) && Array.isArray(body.records)) {
      if ((body.next === null || body.next === undefined) && body.records.length < pageSize) long.delete(type)
      else long.add(type)
      note(type, createHash("sha256").update(JSON.stringify(body.records)).digest("base64url"))
    } else if (!passing.has(Number(status))) note(type, "status " + String(status))
    else if (!seen.has(type)) seen.set(type, "unread")
  }
  function dial(types: readonly string[]) {
    const over: string[] = [], pending = new Set(types)
    const live = new WebSocket(target.origin.replace(/^http/, "ws") + "/v1/subscribe?" + target.scope,
      { protocols: ["norn.live.v1"], headers: { authorization: "Bearer " + target.bearer() } } as unknown as string[])
    sockets.add(live)
    live.onopen = () => types.forEach((type, at) => live.send(JSON.stringify({ type: "subscribe", id: "t" + at, path: "/v1/objects/" + encodeURIComponent(type) + "?limit=" + pageSize + "&" + target.scope })))
    live.onclose = restart
    live.onmessage = event => {
      if (!sockets.has(live)) return
      try {
        const message: unknown = JSON.parse(String(event.data))
        const type = record(message) && typeof message.id === "string" ? types[Number(/^t(\d+)$/.exec(message.id)?.[1] ?? -1)] : undefined
        if (!record(message) || type === undefined) return restart()
        if (message.type === "snapshot") read(type, message.status, message.body)
        else if (message.type !== "refused") return
        else if (message.code === "live.too_many_subscriptions" && over.length + 1 < types.length) over.push(type)
        else left.add(type)
        if (!over.includes(type)) unanswered.delete(type)
        if (!pending.delete(type) || pending.size) return
        if (over.length && room()) dial(over)
        else for (const type of over) { left.add(type); unanswered.delete(type) }
        settle()
      } catch { restart() }
    }
  }
  async function connect() {
    try {
      const types = [...new Set(await target.types())]
      if (closed) return
      left.clear()
      failing.clear()
      unanswered.clear()
      for (const type of types) unanswered.add(type)
      if (types.length) dial(types)
      settle()
    } catch { restart() }
  }
  void connect()
  return {
    target,
    mark: () => mark,
    apart: () => [...new Set([...long, ...left, ...failing])],
    known: () => known,
    downFor: now => up ? 0 : now - down,
    closed: () => closed,
    brake(since) {
      if (since === "" || since === mark) return 0
      const times = issued.get(since)
      if (times === undefined || times >= tabsPerPerson) return brakeMs
      issued.set(since, times + 1)
      return 0
    },
    waiting: () => waiting.size,
    asked: () => asked,
    sockets: () => Math.max(1, sockets.size),
    ask(tell) {
      asked = Date.now()
      if (waiting.size >= Math.min(target.tabs, tabsPerPerson)) return null
      waiting.add(tell)
      return () => { waiting.delete(tell); asked = Date.now() }
    },
    close() {
      closed = true
      clearTimeout(settling)
      restart()
      wake()
    },
  }
}

export type ChangeAnswer = { status: 200; mark: string; whole: boolean; apart: string[]; changed: boolean } | { status: 409 | 429 | 499 | 503 }
type Rights = { steady: () => boolean; confirm: () => Promise<boolean> }

export function changeSignals() {
  const followers = new Map<string, Follower>()
  const drop = (held: Follower) => { followers.delete(held.target.key); held.close() }
  const used = (origin: string) => [...followers.values()].reduce((sum, held) => sum + (held.target.origin === origin ? held.sockets() : 0), 0)
  const tidy = setInterval(() => {
    const now = Date.now()
    for (const held of [...followers.values()]) if (!held.waiting() && now - held.asked() >= idleMs) drop(held)
  }, 5_000)
  tidy.unref()
  function follow(target: Followed) {
    const { person, session, key, origin } = target, held = followers.get(key)
    if (held) return held
    for (const old of [...followers.values()]) if (old.target.person === person && old.target.session === session) drop(old)
    const now = Date.now()
    const resting = (all: Follower[]) => all.filter(one => !one.waiting() && now - one.asked() >= restMs).sort((a, b) => a.asked() - b.asked())[0]
    const own = [...followers.values()].filter(one => one.target.person === person)
    if (own.length >= followersPerPerson) {
      const spare = resting(own)
      if (!spare) return null
      drop(spare)
    }
    while (used(origin) >= socketsPerEngine) {
      const spare = resting([...followers.values()].filter(one => one.target.origin === origin))
      if (!spare) return null
      drop(spare)
    }
    const made = follower(target, () => used(origin) < socketsPerEngine)
    followers.set(key, made)
    return made
  }
  return {
    async wait(target: Followed, since: string, gone: AbortSignal, { steady, confirm }: Rights): Promise<ChangeAnswer> {
      const one = follow(target)
      if (!one) return { status: 503 }
      const started = Date.now()
      let wake = () => {}
      const leave = one.ask(() => wake())
      if (!leave) return { status: 429 }
      const stop = () => wake(), due = started + one.brake(since)
      gone.addEventListener("abort", stop)
      try {
        for (;;) {
          const now = Date.now()
          if (gone.aborted) return { status: 499 }
          if (!steady()) return { status: 409 }
          if (one.closed()) return { status: 409 }
          if (one.downFor(now) >= graceMs) return { status: 503 }
          if (one.known() && (one.mark() !== since && now >= due || now - started >= holdMs)) break
          await new Promise<void>(done => {
            const timer = setTimeout(done, lookMs)
            wake = () => { clearTimeout(timer); done() }
          })
          wake = () => {}
        }
        const apart = one.apart()
        const answer = { status: 200, mark: one.mark(), whole: !apart.length, apart, changed: one.mark() !== since } as const
        return await confirm() ? answer : { status: 409 }
      } finally { gone.removeEventListener("abort", stop); leave() }
    },
    close() {
      clearInterval(tidy)
      for (const held of [...followers.values()]) drop(held)
    },
  }
}
