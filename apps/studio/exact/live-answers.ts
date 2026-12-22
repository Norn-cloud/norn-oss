import { LiveClient, type LiveSnapshot, type SocketLike } from "@norn/sdk/legacy/live"

type Send = (path: string, init: RequestInit) => Promise<Response>
export type StreamHandle = { send(data: string): void; close(code?: number, reason?: string): void }
export type StreamSignal = { readonly type: string; readonly data?: unknown; readonly code?: number; readonly protocol?: string }
export type LiveView = { state: "off" | "connecting" | "live" | "behind"; at: number; wait: number; attempt: number }
type SocketEvent = Parameters<Parameters<SocketLike["addEventListener"]>[1]>[0]
type Line = { readonly readers: Set<string>; waiting: PromiseWithResolvers<LiveSnapshot | undefined>; last: LiveSnapshot | undefined; stop: () => void }
type Scope = { readonly key: string; readonly path: string; readonly query: string }

const host = "/api/host"
const hostRead = /^(?:\/work)?\/api\/host(\/v1\/.*)$/
const tabWorkspace = "x-norn-workspace-context"
const maxPath = 512
const maxLines = 60
const firstWait = 500
const longestWait = 15_000
const longestUnmetWait = 300_000
const sessionEnded = 4401
const unfollowedFor = 30_000
const record = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)

/** Presents a stream that belongs to one screen source as the socket the live client expects. */
class StreamSocket implements SocketLike {
  readyState = 0
  protocol = ""
  binaryType = "arraybuffer"
  #handle: StreamHandle | undefined
  readonly #unsent: string[] = []
  readonly #listeners = new Map<string, Array<(event: SocketEvent) => void>>()

  addEventListener(type: "open" | "close" | "message" | "error", listener: (event: SocketEvent) => void) {
    this.#listeners.set(type, [...this.#listeners.get(type) ?? [], listener])
  }

  send(data: string) {
    try {
      if (!this.#handle) throw Error("Not open")
      this.#handle.send(data)
    } catch { this.#unsent.push(data) }
  }

  close(code?: number, reason?: string) {
    if (this.readyState >= 2) return
    this.readyState = 3
    this.#handle?.close(code, reason)
  }

  take(signal: StreamSignal, handle: StreamHandle | undefined) {
    if (this.readyState === 3) return
    this.#handle = handle
    for (const data of this.#unsent.splice(0)) this.send(data)
    if (signal.type === "open") {
      this.readyState = 1
      this.protocol = signal.protocol ?? ""
    } else if (signal.type !== "message") this.readyState = 3
    const type = signal.type === "open" || signal.type === "message" ? signal.type : "close"
    for (const listener of this.#listeners.get(type) ?? []) listener({ data: signal.data, code: signal.code ?? 1006 })
  }
}

function exactText(value: unknown, exact: unknown): string {
  if (typeof value === "number") return String(exact)
  if (Array.isArray(value)) return "[" + value.map((item, index) => exactText(item, (exact as readonly unknown[])[index])).join(",") + "]"
  if (record(value)) return "{" + Object.entries(value).map(([key, item]) => JSON.stringify(key) + ":" + exactText(item, (exact as Record<string, unknown>)[key])).join(",") + "}"
  return JSON.stringify(value)
}

async function unpacked(data: unknown) {
  const bytes = new Response(data as BodyInit).body
  if (!bytes) throw Error("Unreadable live message")
  return new Response(bytes.pipeThrough(new DecompressionStream("deflate-raw"))).text()
}

/** Answers a screen's reads from one connection that follows them, and says which screens to ask again when an answer moves. */
export function liveAnswers() {
  const lines = new Map<string, Line>()
  const loose = new Map<string, number>()
  let moved = new Set<string>()
  let scope: Scope | undefined
  let client: LiveClient | undefined
  let socket: StreamSocket | undefined
  let later: (() => void) | undefined
  let retrying = false
  let wait = 0
  let attempt = 0
  let at = 0
  let ready = false

  function clear() {
    const former = client
    client = undefined
    for (const line of lines.values()) line.stop()
    former?.close()
    lines.clear()
    loose.clear()
    moved = new Set()
    later = undefined
    socket = undefined
    ready = false
    wait = at = 0
  }

  function follow(path: string) {
    const known = lines.get(path)
    if (known) {
      lines.delete(path)
      lines.set(path, known)
      return known
    }
    const line: Line = { readers: new Set(), waiting: Promise.withResolvers(), last: undefined, stop: () => {} }
    lines.set(path, line)
    line.stop = client!.subscribe(path, snapshot => {
      const changed = line.last !== undefined && line.last.digest !== snapshot.digest
      line.last = snapshot
      at = Math.max(at, snapshot.at ?? 0)
      line.waiting.resolve(snapshot)
      if (changed) for (const reader of line.readers) moved.add(reader)
    }, { onRefused: () => {
      for (const reader of line.readers) loose.set(reader, at)
      lines.delete(path)
      line.stop()
      line.waiting.resolve(undefined)
    }, onStale: () => {
      if (client?.state !== "open") return
      line.last = undefined
      line.waiting.resolve(undefined)
      line.waiting = Promise.withResolvers()
    } })
    for (const [oldest, { stop }] of lines) {
      if (lines.size <= maxLines) break
      if (oldest === scope?.path) continue
      lines.delete(oldest)
      stop()
    }
    return line
  }

  function start(next: Scope) {
    clear()
    scope = next
    const owner = client = new LiveClient({
      url: () => "",
      connect() {
        if (!socket || socket.readyState !== 0) throw Error("No stream yet")
        return socket
      },
      maxFailures: Infinity,
      delay(failures) {
        retrying = true
        attempt++
        wait = Math.min(at ? longestWait : longestUnmetWait, firstWait * 2 ** (failures - 1))
        return wait
      },
      schedule(callback) {
        if (retrying) later = callback
        retrying = false
      },
      onState(state) {
        ready = false
        if (state === "open") return void owner.caughtUp().then(caughtUp => { if (client === owner) ready = caughtUp })
        for (const line of lines.values()) {
          if (line.last) continue
          line.waiting.resolve(undefined)
          line.waiting = Promise.withResolvers()
        }
      },
      onCurrent(point) {
        at = point.at
        for (const [reader, asked] of loose) {
          if (at - asked < unfollowedFor) continue
          loose.set(reader, at)
          moved.add(reader)
        }
      },
      onAccess() {
        for (const line of lines.values()) for (const reader of line.readers) moved.add(reader)
        for (const reader of loose.keys()) moved.add(reader)
      },
    })
  }

  function admit(profile: unknown) {
    const { user, roles, organization, accessMode, environmentId: env, sessionPin: session, revision } = record(profile) ? profile : {}
    const org = record(organization) ? organization.id : undefined
    if (typeof org !== "string" || typeof env !== "string" || typeof session !== "string" || typeof revision !== "string") {
      clear()
      scope = undefined
      return
    }
    const query = new URLSearchParams({ orgId: org, environmentId: env })
    const path = "/v1/labels?" + query + "&locale=en"
    query.set("session", session)
    query.set("revision", revision)
    const key = JSON.stringify([user, roles, organization, accessMode, env, session, revision])
    if (scope?.key !== key) start({ key, path, query: String(query) })
  }

  return {
    /** Sees every profile answer. Another person, role, workspace or session, and any refusal, drops everything held. */
    watch(transport: Send): Send {
      return async (path, init) => {
        const response = await transport(path, init)
        if (!path.endsWith("/api/me")) return response
        if (new Headers(init.headers).has(tabWorkspace) || response.status === 401 || response.status === 403) admit(undefined)
        else if (response.status === 200) admit(await response.clone().json().catch(() => undefined))
        return response
      }
    },
    view(): LiveView {
      const open = client?.state === "open"
      const state = !scope ? "off" : open && ready ? "live" : !open && at ? "behind" : "connecting"
      return { state, at, attempt, wait: open || !scope ? 0 : wait || (socket?.readyState === 3 ? firstWait : 0) }
    },
    /** Must run before the source's first pause: the caller opens the stream with the address and the mapper it gets back. */
    open(tell: (reader: string) => void) {
      if (!scope || !client) return
      const feed = new StreamSocket()
      const owner = client
      socket = feed
      const callback = later
      later = undefined
      if (callback) callback()
      else follow(scope.path)
      return {
        path: host + "/v1/subscribe?" + scope.query,
        take: async (signal: StreamSignal, handle?: StreamHandle) => {
          const data = signal.type !== "message" ? undefined : typeof signal.data === "string" ? signal.data : await unpacked(signal.data)
          if (client !== owner || socket !== feed) return this.view()
          feed.take({ ...signal, data }, handle)
          if (signal.code === sessionEnded) moved.add("profile")
          for (const reader of moved) tell(reader)
          moved.clear()
          await Promise.resolve()
          return this.view()
        },
      }
    },
    send(reader: string, base: Send): Send {
      loose.delete(reader)
      return async (path, init) => {
        const target = hostRead.exec(path)?.[1]
        if (!target) return base(path, init)
        if ((init.method ?? "GET") !== "GET" || client?.state !== "open" || new TextEncoder().encode(target).byteLength > maxPath) {
          loose.set(reader, at)
          return base(path, init)
        }
        const line = follow(target)
        line.readers.add(reader)
        const held = line.last ?? await line.waiting.promise
        if (!held) return base(path, init)
        return new Response(exactText(held.body, held.exact), { status: held.status, headers: { "content-type": "application/json" } })
      }
    },
  }
}
