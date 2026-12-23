import { randomBytes } from "node:crypto"

type Followed = { key: string; origin: string; scope: string; types: () => Promise<readonly string[]>; bearer: () => string }
type Follower = { mark: (since: string) => string; ready: () => boolean; lost: () => boolean; idle: (now: number) => boolean; ask: (wake: () => void) => (() => void) | null; close: () => void }

const settleMs = 30, recentMs = 10_000, idleMs = 60_000, holdMs = 20_000, lookMs = 500, startMs = 5_000
const tabsPerPerson = 16, followersPerHost = 48, pageSize = 200, backoff = [50, 250, 1_000, 5_000]
const record = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)

function follower(target: Followed): Follower {
  const nonce = randomBytes(9).toString("base64url"), seen = new Map<string, string>(), waiting = new Set<() => void>()
  let count = 1, changed = Date.now(), asked = Date.now(), socket: WebSocket | null = null, up = false, refused = false, closed = false, tries = 0
  let settling: ReturnType<typeof setTimeout> | undefined, again: ReturnType<typeof setTimeout> | undefined
  const mark = (at: number) => nonce + "." + at
  const wake = () => { for (const tell of [...waiting]) tell() }
  const moved = () => {
    settling ??= setTimeout(() => { settling = undefined; count++; changed = Date.now(); wake() }, settleMs)
  }
  const retry = () => {
    up = false
    if (closed || refused) return wake()
    again = setTimeout(() => void connect(), backoff[Math.min(tries++, backoff.length - 1)])
  }
  async function connect() {
    let types: readonly string[]
    try { types = [...new Set(await target.types())] } catch { return retry() }
    if (closed) return
    const missing = new Set(types.keys())
    const live = new WebSocket(target.origin.replace(/^http/, "ws") + "/v1/subscribe?" + target.scope,
      { protocols: ["norn.live.v1"], headers: { authorization: "Bearer " + target.bearer() } } as unknown as string[])
    socket = live
    live.onopen = () => types.forEach((type, at) => live.send(JSON.stringify({ type: "subscribe", id: "t" + at, path: "/v1/objects/" + encodeURIComponent(type) + "?limit=" + pageSize + "&" + target.scope })))
    live.onmessage = event => {
      let message: unknown
      try { message = JSON.parse(String(event.data)) } catch { return live.close() }
      if (!record(message)) return live.close()
      if (message.type === "refused") { refused = true; return live.close() }
      const at = typeof message.id === "string" && /^t\d+$/.test(message.id) ? Number(message.id.slice(1)) : -1, type = types[at]
      if (message.type !== "snapshot" || type === undefined || typeof message.digest !== "string") return
      const before = seen.get(type)
      seen.set(type, message.digest)
      if (before !== undefined && before !== message.digest) moved()
      missing.delete(at)
      if (!missing.size && !up) { up = true; tries = 0; wake() }
    }
    live.onclose = () => { if (socket === live) { socket = null; retry() } }
  }
  void connect()
  return {
    mark: since => since || Date.now() - changed >= recentMs ? mark(count) : mark(count - 1),
    ready: () => up,
    lost: () => refused || closed,
    idle: now => !waiting.size && now - asked >= idleMs,
    ask(tell) {
      asked = Date.now()
      if (waiting.size >= tabsPerPerson) return null
      waiting.add(tell)
      return () => { waiting.delete(tell); asked = Date.now() }
    },
    close() {
      closed = true; up = false
      clearTimeout(settling); clearTimeout(again)
      socket?.close(); socket = null
      wake()
    },
  }
}

export type ChangeAnswer = { status: 200; mark: string } | { status: 409 | 429 | 503 }

export function changeSignals() {
  const followers = new Map<string, Follower>()
  const tidy = setInterval(() => {
    const now = Date.now()
    for (const [key, held] of followers) if (held.lost() || held.idle(now)) { held.close(); followers.delete(key) }
  }, 5_000)
  tidy.unref()
  return {
    async wait(target: Followed, since: string, gone: AbortSignal, current: () => boolean, confirm: () => Promise<boolean>): Promise<ChangeAnswer> {
      let held = followers.get(target.key)
      if (held?.lost()) { followers.delete(target.key); held = undefined }
      if (!held) {
        if (followers.size >= followersPerHost) return { status: 503 }
        followers.set(target.key, held = follower(target))
      }
      const one = held, started = Date.now()
      let wake = () => {}
      const leave = one.ask(() => wake())
      if (!leave) return { status: 429 }
      const stop = () => wake()
      gone.addEventListener("abort", stop)
      try {
        while (!gone.aborted && current() && !one.lost()) {
          const passed = Date.now() - started
          if (one.ready() ? one.mark(since) !== since || passed >= holdMs : passed >= startMs) break
          await new Promise<void>(done => {
            const timer = setTimeout(done, lookMs)
            wake = () => { clearTimeout(timer); done() }
          })
          wake = () => {}
        }
        if (!current() || !await confirm() || !current()) return { status: 409 }
        return one.ready() ? { status: 200, mark: one.mark(since) } : { status: 503 }
      } finally { gone.removeEventListener("abort", stop); leave() }
    },
    close() {
      clearInterval(tidy)
      for (const held of followers.values()) held.close()
      followers.clear()
    },
  }
}
