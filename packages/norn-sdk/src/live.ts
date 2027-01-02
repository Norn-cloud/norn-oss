import type { components } from "./legacy/generated/norn-api.ts"
import type { Refusal } from "./client.ts"
import { parseDualJson, type ExactJson } from "./exact-json-scanner.ts"
import { applyLiveChanges } from "./live-changes.ts"
import { routeRefusalOf } from "./refusals.ts"

export const LIVE_PROTOCOL = "norn.live.v1"
export const LIVE_CHANGES_PROTOCOL = "norn.live.v2"

export type LiveClientMessage = components["schemas"]["LiveClientMessage"]
export type LiveServerMessage = components["schemas"]["LiveServerMessage"]
export type LiveChangesClientMessage =
  | LiveClientMessage
  | { readonly type: "subscribe"; readonly id: string; readonly path: string; readonly fields?: readonly string[]; readonly since?: string }
  | { readonly type: "renew"; readonly id: string; readonly token: string }
  | { readonly type: "catchUp"; readonly id: string }
  | { readonly type: "confirmed" }

/** Required fields: `status`, `digest`, `body`, `exact`. Optional fields: `refusal`, `at`, `keep`. */
export interface LiveSnapshot {
  readonly status: number
  readonly digest: string
  readonly body: unknown
  readonly exact: ExactJson
  readonly refusal?: Refusal
  readonly at?: number
  readonly keep?: "device" | "memory" | "none"
}

/** Required fields: `scope`, `model`. */
export interface LiveAccess {
  readonly scope: string
  readonly model: number | null
}

/** Required fields: `at`. */
export interface LivePoint {
  readonly at: number
}

/** Required fields: `code`, `message`. */
export interface LiveRefusal {
  readonly code: string
  readonly message: string
}

/** Required fields: `id`, `path`. */
export interface LiveClientRefusal extends LiveRefusal {
  readonly id: string | null
  readonly path: string | null
}

export type LiveState = "idle" | "connecting" | "open" | "unavailable"

export type LiveListener = (snapshot: LiveSnapshot) => void

/** Optional fields: `fields`, `resume`, `onStale`, `onRefused`, `onBehind`. */
export interface LiveSubscribeOptions {
  readonly fields?: readonly string[]
  readonly resume?: LiveSnapshot
  readonly onStale?: () => void
  readonly onRefused?: (refusal: LiveRefusal) => void
  readonly onBehind?: (since: number | null) => void
}

/** Required fields: `readyState`. Optional fields: `protocol`, `binaryType`. */
export interface SocketLike {
  readonly readyState: number
  readonly protocol?: string
  binaryType?: string
  send(data: string): void
  close(code?: number, reason?: string): void
  addEventListener(type: "open" | "close" | "message" | "error", listener: (event: { readonly code?: number; readonly data?: unknown }) => void): void
}

/** Required fields: `url`. Optional fields: `connect`, `maxFailures`, `delay`, `schedule`, `onState`, `onRefused`, `onCurrent`, `onAccess`. */
export interface LiveOptions {
  readonly url: () => string | Promise<string>
  readonly connect?: (url: string) => SocketLike
  readonly maxFailures?: number
  readonly delay?: (attempt: number) => number
  readonly schedule?: (callback: () => void, ms: number) => unknown
  readonly onState?: (state: LiveState) => void
  readonly onRefused?: (refusal: LiveClientRefusal) => void
  readonly onCurrent?: (point: LivePoint) => void
  readonly onAccess?: (access: LiveAccess) => void
}

interface Subscriber extends LiveSubscribeOptions {
  readonly listener: LiveListener
}

interface Entry {
  id: string
  readonly key: string
  readonly path: string
  readonly fields: readonly string[] | undefined
  readonly subscribers: Set<Subscriber>
  held: LiveSnapshot | undefined
  last: LiveSnapshot | undefined
  refused: LiveRefusal | undefined
  behind: number | null; published: number
}

export const LIVE_UNAVAILABLE: LiveRefusal = { code: "live.unavailable", message: "the live connection was lost; answers are no longer followed" }

const OPEN = 1
const MAX_MESSAGE = 4096
const SILENT_MS = 30_000
const CHECK_MS = 5_000
const CONNECT_MS = 20_000
const QUIET_MS = 12_000
const utf8 = new TextEncoder()

interface Signals {
  addEventListener(type: string, listener: () => void, options?: { readonly passive: boolean; readonly capture: boolean }): void
  removeEventListener(type: string, listener: () => void, options?: { readonly capture: boolean }): void
}

function pageSignals(): readonly (readonly [Signals, string, boolean])[] {
  const page = globalThis as { readonly document?: Signals; readonly navigator?: { readonly connection?: Partial<Signals> } } & Partial<Signals>
  if (page.document === undefined || page.addEventListener === undefined) return []
  const target = page as Signals
  const network = page.navigator?.connection
  return [
    [page.document, "visibilitychange", true],
    [target, "online", true],
    [target, "offline", true],
    ...network?.addEventListener === undefined ? [] : [[network as Signals, "change", true] as const],
    [target, "pointerdown", false],
    [target, "keydown", false],
  ]
}
const isFrame = (frame: ExactJson | undefined): frame is { readonly [key: string]: ExactJson } => typeof frame === "object" && frame !== null && !Array.isArray(frame)

const sortedFields = (fields: readonly string[] | undefined) => fields === undefined ? undefined : [...new Set(fields)].sort()
const entryKey = (path: string, fields: readonly string[] | undefined) => fields === undefined ? path : `${path}\n${JSON.stringify(fields)}`

const MAX_UNPACKED_BYTES = 16 * 1024 * 1024
const MAX_PENDING_FRAMES = 256
const isPlainFrame = (frame: unknown): frame is Readonly<Record<string, unknown>> =>
  typeof frame === "object" && frame !== null && !Array.isArray(frame)


export class LiveClient {
  readonly #options: LiveOptions
  readonly #entries = new Map<string, Entry>()
  readonly #byId = new Map<string, Entry>()
  #socket: SocketLike | null = null
  #state: LiveState = "idle"
  #failures = 0
  #authRetries = 0
  #next = 0n
  #pending = false
  #generation = 0n
  #attempt = 0n
  #timer: unknown = null
  #watch: unknown = null
  #heard = 0
  #sequence = 0
  #point: LivePoint | undefined
  #access: LiveAccess | undefined
  #reading: Promise<void> | null = null
  #pendingReads = 0
  #checking: SocketLike | null = null
  #unhook: (() => void) | null = null
  readonly #waiting = new Map<string, (caughtUp: boolean) => void>()

  constructor(options: LiveOptions) {
    this.#options = options
  }

  get state(): LiveState {
    return this.#state
  }

  get current(): LivePoint | undefined {
    return this.#point
  }

  get access(): LiveAccess | undefined {
    return this.#access
  }

  snapshot(path: string, fields?: readonly string[]): LiveSnapshot | undefined {
    return this.#entries.get(entryKey(path, sortedFields(fields)))?.last
  }

  refusal(path: string, fields?: readonly string[]): LiveRefusal | undefined {
    return this.#entries.get(entryKey(path, sortedFields(fields)))?.refused
  }

  behind(path: string, fields?: readonly string[]): number | null {
    return this.#entries.get(entryKey(path, sortedFields(fields)))?.behind ?? null
  }

  renew(token: string): void {
    if (this.#speaksChanges()) this.#send({ type: "renew", id: "renew", token })
  }

  caughtUp(): Promise<boolean> {
    if (this.#entries.size === 0) return Promise.resolve(true)
    const open = this.#state === "open"
    if (this.#state === "unavailable" || open && !this.#speaksChanges()) return Promise.resolve(false)
    const id = `c${++this.#next}`
    return new Promise((resolve) => {
      this.#waiting.set(id, resolve)
      if (open) this.#send({ type: "catchUp", id })
    })
  }

  check(): void {
    if (this.#entries.size === 0) return
    if (this.#state === "unavailable") return this.retry()
    const socket = this.#socket
    if (socket === null) {
      if (this.#timer === null || this.#pending) return
      this.#stopTimer()
      return this.#ensure()
    }
    if (this.#state !== "open" || !this.#speaksChanges() || this.#checking === socket) return
    this.#checking = socket
    const asked = this.#sequence
    this.#send({ type: "catchUp", id: `k${++this.#next}` })
    this.#later(() => {
      if (this.#checking === socket) this.#checking = null
      if (this.#socket !== socket || this.#sequence !== asked) return
      this.#socket = null
      socket.close(4000, "silent")
      this.#lost(1006)
    }, CHECK_MS)
  }

  #hook() {
    if (this.#unhook !== null) return
    const signals = pageSignals().map(([target, type, always]) => {
      const listener = () => {
        if (always || Date.now() - this.#heard > QUIET_MS) this.check()
      }
      target.addEventListener(type, listener, { passive: true, capture: true })
      return () => target.removeEventListener(type, listener, { capture: true })
    })
    this.#unhook = () => { for (const release of signals) release() }
  }

  #stopWaiting() {
    const waiting = [...this.#waiting.values()]
    this.#waiting.clear()
    for (const resolve of waiting) resolve(false)
  }

  retry(): void {
    if (this.#socket !== null || this.#pending || this.#entries.size === 0) return
    this.#stopTimer()
    this.#failures = 0
    this.#authRetries = 0
    const generation = this.#generation
    this.#setState("connecting")
    if (generation === this.#generation) this.#ensure()
  }

  subscribe(path: string, listener: LiveListener, options?: LiveSubscribeOptions): () => void {
    const fields = sortedFields(options?.fields)
    const key = entryKey(path, fields)
    let entry = this.#entries.get(key)
    const isNew = entry === undefined
    if (!entry) {
      const held = options?.resume?.keep === "none" ? undefined : options?.resume
      entry = { id: `s${++this.#next}`, key, path, fields, subscribers: new Set(), held, last: undefined, refused: undefined, behind: null, published: 0 }
      this.#entries.set(key, entry)
    }
    const subscriber: Subscriber = { ...options, listener }
    entry.subscribers.add(subscriber)
    if (entry.behind !== null) subscriber.onBehind?.(entry.behind)
    if (entry.refused) subscriber.onRefused?.(entry.refused)
    else if (this.#state === "unavailable") queueMicrotask(() => { if (entry.subscribers.has(subscriber)) subscriber.onRefused?.(LIVE_UNAVAILABLE) })
    else if (isNew) this.#sendSubscribe(entry)
    else if (this.#state === "open" && this.#socket?.readyState === OPEN) {
      const previous = entry.id
      const cached = entry.last !== undefined
      entry.published += 1
      entry.last = undefined
      this.#rotateSubscription(entry)
      this.#send({ type: "unsubscribe", id: previous })
      this.#sendSubscribe(entry)
      if (cached) {
        for (const held of [...entry.subscribers]) {
          if (held !== subscriber && entry.subscribers.has(held)) held.onStale?.()
        }
      }
    }
    this.#ensure()
    const held = entry
    let subscribed = true
    return () => {
      if (!subscribed) return
      subscribed = false
      held.subscribers.delete(subscriber)
      if (held.subscribers.size > 0) return
      if (this.#entries.get(held.key) === held) this.#entries.delete(held.key)
      if (this.#byId.get(held.id) === held && this.#byId.delete(held.id)) {
        this.#send({ type: "unsubscribe", id: held.id })
      }
      if (this.#entries.size === 0) this.close()
    }
  }

  close(): void {
    this.#generation += 1n
    this.#pending = false
    this.#failures = 0
    this.#authRetries = 0
    this.#stopTimer()
    const socket = this.#socket
    this.#socket = null
    this.#reading = null
    this.#pendingReads = 0
    this.#byId.clear()
    socket?.close(1000, "done")
    this.#forgetSnapshots()
    for (const entry of this.#entries.values()) entry.held = undefined
    this.#stopWaiting()
    this.#unhook?.()
    this.#unhook = null
    this.#setState("idle")
  }

  #stopTimer() {
    this.#attempt += 1n
    for (const timer of [this.#timer, this.#watch]) {
      if (timer !== null && this.#options.schedule === undefined) clearTimeout(timer as ReturnType<typeof setTimeout>)
    }
    this.#timer = null
    this.#watch = null
  }

  #later(callback: () => void, ms: number): unknown {
    return (this.#options.schedule ?? ((run: () => void, wait: number) => setTimeout(run, wait)))(callback, ms)
  }

  #speaksChanges(): boolean {
    return this.#socket?.protocol === LIVE_CHANGES_PROTOCOL
  }

  #watchSilence(socket: SocketLike) {
    this.#watch = this.#later(() => {
      if (this.#socket !== socket) return
      if (Date.now() - this.#heard < SILENT_MS) return this.#watchSilence(socket)
      this.#socket = null
      this.#watch = null
      socket.close(4000, "silent")
      this.#lost(1006)
    }, SILENT_MS / 3)
  }

  #watchConnecting() {
    const attempt = ++this.#attempt
    this.#watch = this.#later(() => {
      if (attempt !== this.#attempt) return
      const socket = this.#socket
      this.#generation += 1n
      this.#pending = false
      this.#socket = null
      this.#watch = null
      socket?.close(4000, "silent")
      this.#lost(1006)
    }, CONNECT_MS)
  }

  #setBehind(entry: Entry, since: number | null) {
    if (entry.behind === since) return
    entry.behind = since
    for (const subscriber of [...entry.subscribers]) {
      if (entry.behind === since && entry.subscribers.has(subscriber)) subscriber.onBehind?.(since)
    }
  }

  #forgetSnapshots() {
    for (const entry of this.#entries.values()) this.#setBehind(entry, null)
    const stale: Array<{ readonly entry: Entry; readonly subscriber: Subscriber }> = []
    for (const entry of this.#entries.values()) {
      entry.published += 1
      if (!entry.last) continue
      entry.last = undefined
      for (const subscriber of entry.subscribers) stale.push({ entry, subscriber })
    }
    for (const { entry, subscriber } of stale) {
      if (entry.subscribers.has(subscriber)) subscriber.onStale?.()
    }
  }

  #setState(state: LiveState) {
    if (this.#state === state) return
    this.#state = state
    this.#options.onState?.(state)
    if (state !== "unavailable") return
    this.#stopWaiting()
    for (const entry of this.#entries.values()) {
      if (entry.refused !== undefined) continue
      for (const subscriber of entry.subscribers) subscriber.onRefused?.(LIVE_UNAVAILABLE)
    }
  }

  #send(message: LiveChangesClientMessage) {
    if (this.#socket?.readyState === OPEN) this.#socket.send(JSON.stringify(message))
  }

  #rotateSubscription(entry: Entry) {
    this.#byId.delete(entry.id)
    entry.id = `s${++this.#next}`
  }

  #sendSubscribe(entry: Entry) {
    if (entry.refused?.code === "live.not_subscribable") return
    const changes = this.#speaksChanges()
    const encodeSubscribe = (includeSince: boolean) => JSON.stringify({
      type: "subscribe",
      id: entry.id,
      path: entry.path,
      ...changes && entry.fields !== undefined ? { fields: entry.fields } : {},
      ...includeSince && changes && entry.held !== undefined ? { since: entry.held.digest } : {},
    } satisfies LiveChangesClientMessage)
    let wire = encodeSubscribe(true)
    if (utf8.encode(wire).byteLength > MAX_MESSAGE && changes && entry.held !== undefined) {
      wire = encodeSubscribe(false)
    }
    if (utf8.encode(wire).byteLength > MAX_MESSAGE) {
      const refusal: LiveRefusal = { code: "live.not_subscribable", message: "subscription exceeds the live protocol frame limit" }
      entry.refused = refusal
      const subscribers = [...entry.subscribers]
      queueMicrotask(() => {
        if (this.#entries.get(entry.key) !== entry || entry.refused !== refusal) return
        for (const subscriber of subscribers) {
          if (entry.subscribers.has(subscriber)) subscriber.onRefused?.(refusal)
        }
        this.#options.onRefused?.({ ...refusal, id: entry.id, path: entry.path })
      })
      return
    }
    if (this.#socket?.readyState === OPEN) {
      this.#byId.set(entry.id, entry)
      this.#socket.send(wire)
    }
  }

  #ensure() {
    if (this.#socket !== null || this.#pending || this.#entries.size === 0 || this.#state === "unavailable") return
    const generation = this.#generation
    this.#pending = true
    this.#hook()
    this.#watchConnecting()
    this.#setState("connecting")
    if (generation !== this.#generation) return
    const connect = this.#options.connect ?? ((target: string) => new WebSocket(target, [LIVE_CHANGES_PROTOCOL, LIVE_PROTOCOL]) as unknown as SocketLike)
    void Promise.resolve(this.#options.url()).then(url => generation === this.#generation ? connect(url) : undefined).then(
      (socket) => {
        if (generation !== this.#generation) return socket?.close(1000, "done")
        this.#pending = false
        if (socket !== undefined) this.#open(socket)
      },
      () => {
        if (generation !== this.#generation) return
        this.#pending = false
        this.#lost(1006)
      },
    )
  }

  #open(socket: SocketLike) {
    this.#socket = socket
    this.#reading = null
    this.#pendingReads = 0
    socket.binaryType = "arraybuffer"
    socket.addEventListener("open", () => {
      if (this.#socket !== socket) return
      this.#heard = Date.now()
      this.#stopTimer()
      if (this.#speaksChanges()) this.#watchSilence(socket)
      this.#setState("open")
      for (const entry of this.#entries.values()) this.#sendSubscribe(entry)
      if (!this.#speaksChanges()) return this.#stopWaiting()
      for (const id of this.#waiting.keys()) this.#send({ type: "catchUp", id })
    })
    socket.addEventListener("message", (event) => {
      if (this.#socket !== socket) return
      const { data } = event
      if (typeof data === "string" && this.#reading === null) return this.#read(socket, data)
      if (this.#pendingReads >= MAX_PENDING_FRAMES) {
        this.#socket = null
        this.#reading = null
        this.#pendingReads = 0
        socket.close(4008, "too many pending frames")
        this.#lost(1006)
        return
      }
      const previous = this.#reading
      const text = typeof data === "string" ? Promise.resolve(data) : unpacked(data)
      this.#pendingReads += 1
      const reading = Promise.all([text, previous?.catch(() => undefined)])
        .then(([message]) => {
          if (this.#socket !== socket) return
          this.#pendingReads = Math.max(0, this.#pendingReads - 1)
          if (this.#reading === reading) this.#reading = null
          if (message !== undefined) {
            this.#read(socket, message)
            return
          }
          this.#socket = null
          this.#reading = null
          this.#pendingReads = 0
          socket.close(4000, "unreadable")
          this.#lost(1006)
        })
        .catch(() => {
          if (this.#socket === socket && this.#reading === reading) this.#reading = null
        })
      this.#reading = reading
    })
    socket.addEventListener("close", (event) => {
      if (this.#socket !== socket) return
      this.#socket = null
      this.#lost(event.code ?? 1006)
    })
  }

  #read(socket: SocketLike, text: string) {
    const parsed = parseDualJson(text)
    if (parsed === undefined || !isFrame(parsed.exact) || !isPlainFrame(parsed.value)) return
    this.#failures = 0
    this.#authRetries = 0
    this.#heard = Date.now()
    this.#sequence += 1
    const frame = parsed.exact
    const message = parsed.value
    const at = typeof message.at === "number" ? message.at : undefined
    const point = at === undefined ? undefined : { at }
    const explicitKeep: LiveSnapshot["keep"] =
      message.keep === "device" || message.keep === "memory" || message.keep === "none"
        ? message.keep
        : message.keep !== undefined
          ? "none"
          : undefined
    if (message.type === "confirm") return this.#send({ type: "confirmed" })
    if (message.type === "access" && typeof message.scope === "string") {
      const access = { scope: message.scope, model: typeof message.model === "number" ? message.model : null }
      const moved = this.#access !== undefined && this.#access.scope !== access.scope
      this.#access = access
      if (moved) {
        for (const entry of this.#entries.values()) entry.held = undefined
        this.#forgetSnapshots()
      }
      this.#options.onAccess?.(access)
      return
    }
    const waiting = typeof message.id === "string" ? this.#waiting.get(message.id) : undefined
    if (waiting !== undefined && typeof message.id === "string") {
      this.#waiting.delete(message.id)
      return waiting(message.type === "caughtUp" && [...this.#entries.values()].every(entry => entry.refused === undefined))
    }
    if (message.type === "current") {
      this.#point = point
      if (point !== undefined) this.#options.onCurrent?.(point)
      return
    }
    if (message.type === "refused" && typeof message.code === "string" && typeof message.message === "string") {
      const id = typeof message.id === "string" ? message.id : null
      const entry = id !== null ? this.#byId.get(id) : undefined
      if (id !== null && !entry) return
      const refusal: LiveRefusal = { code: message.code, message: message.message }
      if (entry) {
        this.#setBehind(entry, null)
        const stale = entry.last !== undefined
        entry.published += 1
        entry.last = undefined
        entry.held = undefined
        entry.refused = refusal
        this.#rotateSubscription(entry)
        for (const subscriber of [...entry.subscribers]) {
          if (stale && entry.subscribers.has(subscriber)) subscriber.onStale?.()
          if (entry.subscribers.has(subscriber)) subscriber.onRefused?.(refusal)
        }
      }
      this.#options.onRefused?.({ ...refusal, id, path: entry?.path ?? null })
      return
    }
    const entry = typeof message.id === "string" ? this.#byId.get(message.id) : undefined
    if (entry && message.type === "behind" && typeof message.since === "number") return this.#setBehind(entry, message.since)
    if (!entry || typeof message.digest !== "string") return
    if (message.type === "change") {
      const held = entry.held
      const changed = held === undefined || message.from !== held.digest ? undefined : applyLiveChanges(held, message.ops, frame["ops"])
      if (held === undefined || changed === undefined) return this.#startAgain(entry)
      const nextKeep = explicitKeep ?? (held.keep === "device" ? "memory" : held.keep ?? (point !== undefined ? "memory" : undefined))
      const version = { ...point, ...nextKeep === undefined ? {} : { keep: nextKeep } }
      this.#publish(socket, entry, { ...held, ...version, digest: message.digest, body: changed.body, exact: changed.exact })
      return
    }
    if (message.type !== "snapshot" || typeof message.status !== "number") return
    const exact = frame["body"] ?? null
    const { status, digest, body } = message
    const refusal = status >= 200 && status < 300 ? null : routeRefusalOf(status, body, () => exact)
    const nextKeep = explicitKeep ?? (point !== undefined ? "memory" : undefined)
    const version = { ...point, ...nextKeep === undefined ? {} : { keep: nextKeep } }
    this.#publish(socket, entry, { status, digest, body, exact, ...version, ...refusal === null ? {} : { refusal } })
  }

  #publish(socket: SocketLike, entry: Entry, snapshot: LiveSnapshot) {
    const { id } = entry
    const publication = ++entry.published
    entry.refused = undefined
    if (snapshot.keep === "none") {
      entry.held = undefined
      entry.last = undefined
    } else {
      entry.held = snapshot
      entry.last = snapshot
    }
    this.#setBehind(entry, null)
    for (const subscriber of [...entry.subscribers]) {
      if (entry.published !== publication || entry.id !== id || this.#socket !== socket) break
      if (entry.subscribers.has(subscriber)) subscriber.listener(snapshot)
    }
  }

  #startAgain(entry: Entry) {
    const previous = entry.id
    entry.held = undefined
    this.#rotateSubscription(entry)
    this.#send({ type: "unsubscribe", id: previous })
    this.#sendSubscribe(entry)
  }

  #lost(code: number) {
    const generation = this.#generation
    this.#reading = null
    this.#pendingReads = 0
    this.#byId.clear()
    this.#stopTimer()
    this.#point = undefined
    if (code === 4401) {
      for (const entry of this.#entries.values()) entry.held = undefined
    }
    this.#forgetSnapshots()
    if (generation !== this.#generation) return
    if (this.#entries.size === 0) return this.#setState("idle")
    if (code === 4401) {
      this.#authRetries += 1
      if (this.#authRetries === 1) {
        this.#setState("connecting")
        if (generation === this.#generation) this.#ensure()
        return
      }
    }
    this.#failures += 1
    if (this.#failures >= (this.#options.maxFailures ?? 5)) {
      for (const entry of this.#entries.values()) entry.held = undefined
      return this.#setState("unavailable")
    }
    this.#setState("connecting")
    if (generation !== this.#generation) return
    const wait = (this.#options.delay ?? ((attempt: number) => Math.min(30_000, 1000 * 2 ** (attempt - 1))))(this.#failures)
    this.#timer = this.#later(() => {
      if (generation !== this.#generation) return
      this.#timer = null
      this.#ensure()
    }, wait)
  }
}

function unpacked(data: unknown): Promise<string | undefined> {
  if (!(data instanceof ArrayBuffer || data instanceof Blob || ArrayBuffer.isView(data))) return Promise.resolve(undefined)
  return Promise.resolve().then(() => {
    const bytes = new Response(data as BodyInit).body
    if (bytes === null) return undefined
    const reader = bytes.pipeThrough(new DecompressionStream("deflate-raw")).getReader()
    const decoder = new TextDecoder("utf-8", { fatal: true })
    let total = 0
    let text = ""
    const read = (): Promise<string | undefined> =>
      reader.read().then(({ done, value }) => {
        if (done) return text + decoder.decode()
        total += value.byteLength
        if (total > MAX_UNPACKED_BYTES) {
          return reader.cancel().catch(() => undefined).then(() => undefined)
        }
        text += decoder.decode(value, { stream: true })
        return read()
      })
    return read().catch(() => reader.cancel().catch(() => undefined).then(() => undefined))
  }).catch(() => undefined)
}
