import { Effect, Option, Result, Schema } from "effect"
import type { components } from "./legacy/generated/norn-api.ts"
import { routeRefusalOf, type Refusal } from "./client.ts"
import { parseExactJson, type ExactJson } from "./exact-json.ts"
import { applyLiveChanges } from "./live-changes.ts"

export const LIVE_PROTOCOL = "norn.live.v1"
export const LIVE_CHANGES_PROTOCOL = "norn.live.v2"

export type LiveClientMessage = components["schemas"]["LiveClientMessage"]
export type LiveServerMessage = components["schemas"]["LiveServerMessage"]
export type LiveChangesClientMessage =
  | LiveClientMessage
  | { readonly type: "subscribe"; readonly id: string; readonly path: string; readonly fields?: readonly string[]; readonly since?: string }
  | { readonly type: "renew"; readonly id: string; readonly token: string }
  | { readonly type: "confirmed" }

/** Required fields: `status`, `digest`, `body`, `exact`. Optional fields: `refusal`, `seq`, `at`, `keep`. */
export interface LiveSnapshot {
  readonly status: number
  readonly digest: string
  readonly body: unknown
  readonly exact: ExactJson
  readonly refusal?: Refusal
  readonly seq?: number
  readonly at?: number
  readonly keep?: "device" | "memory" | "none"
}

/** Required fields: `scope`, `model`. */
export interface LiveAccess {
  readonly scope: string
  readonly model: number | null
}

/** Required fields: `seq`, `at`. */
export interface LivePoint {
  readonly seq: number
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

/** Optional fields: `fields`, `resume`, `onStale`, `onRefused`. */
export interface LiveSubscribeOptions {
  readonly fields?: readonly string[]
  readonly resume?: LiveSnapshot
  readonly onStale?: () => void
  readonly onRefused?: (refusal: LiveRefusal) => void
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

const decodeMessage = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Record(Schema.String, Schema.Unknown)))

interface Entry {
  id: string
  readonly key: string
  readonly path: string
  readonly fields: readonly string[] | undefined
  readonly subscribers: Set<Subscriber>
  held: LiveSnapshot | undefined
  last: LiveSnapshot | undefined
  refused: LiveRefusal | undefined
}

export const LIVE_UNAVAILABLE: LiveRefusal = { code: "live.unavailable", message: "the live connection was lost; answers are no longer followed" }

const OPEN = 1
const MAX_MESSAGE = 4096
const SILENT_MS = 30_000
const utf8 = new TextEncoder()

const sortedFields = (fields: readonly string[] | undefined) => fields === undefined ? undefined : [...new Set(fields)].sort()
const entryKey = (path: string, fields: readonly string[] | undefined) => fields === undefined ? path : `${path}\n${JSON.stringify(fields)}`

function unpacked(data: unknown): Promise<string | undefined> {
  const bytes = data instanceof ArrayBuffer || data instanceof Blob || ArrayBuffer.isView(data) ? new Response(data as BodyInit).body : null
  if (bytes === null) return Promise.resolve(undefined)
  return new Response(bytes.pipeThrough(new DecompressionStream("deflate-raw"))).text().catch(() => undefined)
}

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
  #timer: unknown = null
  #watch: unknown = null
  #heard = 0
  #point: LivePoint | undefined
  #access: LiveAccess | undefined
  #reading: Promise<void> | null = null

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

  renew(token: string): void {
    if (this.#speaksChanges()) this.#send({ type: "renew", id: "renew", token })
  }

  retry(): void {
    if (this.#socket !== null || this.#pending || this.#entries.size === 0) return
    this.#stopTimer()
    this.#failures = 0
    this.#authRetries = 0
    this.#setState("connecting")
    this.#ensure()
  }

  subscribe(path: string, listener: LiveListener, options?: LiveSubscribeOptions): () => void {
    const fields = sortedFields(options?.fields)
    const key = entryKey(path, fields)
    let entry = this.#entries.get(key)
    const isNew = entry === undefined
    if (!entry) {
      entry = { id: `s${++this.#next}`, key, path, fields, subscribers: new Set(), held: options?.resume, last: undefined, refused: undefined }
      this.#entries.set(key, entry)
    }
    const subscriber: Subscriber = { ...options, listener }
    entry.subscribers.add(subscriber)
    if (entry.refused) subscriber.onRefused?.(entry.refused)
    else if (this.#state === "unavailable") queueMicrotask(() => { if (entry.subscribers.has(subscriber)) subscriber.onRefused?.(LIVE_UNAVAILABLE) })
    else if (isNew) this.#sendSubscribe(entry)
    else if (this.#state === "open" && this.#socket?.readyState === OPEN) {
      const previous = entry.id
      const cached = entry.last !== undefined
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
    this.#byId.clear()
    socket?.close(1000, "done")
    this.#forgetSnapshots()
    for (const entry of this.#entries.values()) entry.held = undefined
    this.#setState("idle")
  }

  #stopTimer() {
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

  #forgetSnapshots() {
    const stale: Array<{ readonly entry: Entry; readonly subscriber: Subscriber }> = []
    for (const entry of this.#entries.values()) {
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
    const wire = JSON.stringify({
      type: "subscribe",
      id: entry.id,
      path: entry.path,
      ...changes && entry.fields !== undefined ? { fields: entry.fields } : {},
      ...changes && entry.held !== undefined ? { since: entry.held.digest } : {},
    } satisfies LiveChangesClientMessage)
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
    this.#setState("connecting")
    void Promise.resolve(this.#options.url()).then(
      (url) => {
        if (generation !== this.#generation) return
        this.#pending = false
        if (this.#entries.size === 0) return this.#setState("idle")
        this.#open(url)
      },
      () => {
        if (generation !== this.#generation) return
        this.#pending = false
        this.#lost(1006)
      },
    )
  }

  #open(url: string) {
    const connect = this.#options.connect ?? ((target: string) => new WebSocket(target, [LIVE_CHANGES_PROTOCOL, LIVE_PROTOCOL]) as unknown as SocketLike)
    const opened = Result.try(() => connect(url))
    if (Result.isFailure(opened)) {
      this.#lost(1006)
      return
    }
    const socket = opened.success
    this.#socket = socket
    this.#reading = null
    socket.binaryType = "arraybuffer"
    socket.addEventListener("open", () => {
      if (this.#socket !== socket) return
      this.#heard = Date.now()
      if (this.#speaksChanges()) this.#watchSilence(socket)
      this.#setState("open")
      for (const entry of this.#entries.values()) this.#sendSubscribe(entry)
    })
    socket.addEventListener("message", () => {
      if (this.#socket === socket) {
        this.#failures = 0
        this.#authRetries = 0
        this.#heard = Date.now()
      }
    })
    socket.addEventListener("message", (event) => {
      if (this.#socket !== socket) return
      const { data } = event
      if (typeof data === "string" && this.#reading === null) return this.#read(socket, data)
      const text = typeof data === "string" ? Promise.resolve(data) : unpacked(data)
      const reading = Promise.all([text, this.#reading]).then(([message]) => {
        if (this.#reading === reading) this.#reading = null
        if (this.#socket !== socket) return
        if (message !== undefined) return this.#read(socket, message)
        this.#socket = null
        socket.close(4000, "unreadable")
        this.#lost(1006)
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
    const decoded = decodeMessage(text)
    if (Option.isNone(decoded)) return
    const message = decoded.value
    const seq = typeof message.seq === "number" ? message.seq : undefined
    const at = typeof message.at === "number" ? message.at : undefined
    const point = seq === undefined || at === undefined ? undefined : { seq, at }
    const keep: NonNullable<LiveSnapshot["keep"]> = message.keep === "device" || message.keep === "none" ? message.keep : "memory"
    const version = point === undefined ? undefined : { ...point, keep }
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
        const stale = entry.last !== undefined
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
    if (!entry || typeof message.digest !== "string") return
    const frame = parseExactJson(text) as { readonly body?: ExactJson; readonly ops?: ExactJson } | undefined
    if (message.type === "change") {
      const held = entry.held
      const changed = held === undefined || message.from !== held.digest ? undefined : applyLiveChanges(held, message.ops, frame?.ops)
      if (held === undefined || changed === undefined) return this.#startAgain(entry)
      this.#publish(socket, entry, { ...held, ...version, digest: message.digest, body: changed.body, exact: changed.exact })
      return
    }
    if (message.type !== "snapshot" || typeof message.status !== "number") return
    if (frame === undefined) return
    const exact = frame.body ?? null
    const { status, digest, body } = message
    const refusal = status >= 200 && status < 300 ? null : routeRefusalOf(status, body, () => exact)
    this.#publish(socket, entry, { status, digest, body, exact, ...version, ...refusal === null ? {} : { refusal } })
  }

  #publish(socket: SocketLike, entry: Entry, snapshot: LiveSnapshot) {
    const { id } = entry
    entry.refused = undefined
    entry.held = snapshot
    entry.last = snapshot
    for (const subscriber of [...entry.subscribers]) {
      if (entry.last !== snapshot || entry.id !== id || this.#socket !== socket) break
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
    this.#byId.clear()
    this.#stopTimer()
    this.#point = undefined
    this.#forgetSnapshots()
    if (this.#entries.size === 0) return this.#setState("idle")
    if (code === 4401) {
      this.#authRetries += 1
      if (this.#authRetries === 1) {
        this.#setState("connecting")
        this.#ensure()
        return
      }
    }
    this.#failures += 1
    if (this.#failures >= (this.#options.maxFailures ?? 5)) return this.#setState("unavailable")
    this.#setState("connecting")
    const wait = (this.#options.delay ?? ((attempt: number) => Math.min(30_000, 1000 * 2 ** (attempt - 1))))(this.#failures)
    const generation = this.#generation
    this.#timer = this.#later(() => {
      if (generation !== this.#generation) return
      this.#timer = null
      this.#ensure()
    }, wait)
  }
}

export type LiveStreamItem =
  | { readonly kind: "snapshot"; readonly snapshot: LiveSnapshot }
  | { readonly kind: "refused"; readonly refusal: LiveRefusal }

export function liveSubscriptionIterable(
  live: LiveClient,
  path: string,
  options?: { readonly signal?: AbortSignal },
): AsyncIterable<LiveStreamItem> {
  return {
    [Symbol.asyncIterator](): AsyncIterator<LiveStreamItem> {
      const queue: LiveStreamItem[] = []
      const waiters: Array<(result: IteratorResult<LiveStreamItem>) => void> = []
      let closed = false

      const push = (item: LiveStreamItem) => {
        if (closed) return
        const waiter = waiters.shift()
        if (waiter) waiter({ value: item, done: false })
        else queue.push(item)
      }

      const close = () => {
        if (closed) return
        closed = true
        queue.length = 0
        unsub()
        options?.signal?.removeEventListener("abort", close)
        while (waiters.length > 0) {
          const waiter = waiters.shift()
          if (waiter) waiter({ value: undefined, done: true })
        }
      }

      const unsub = live.subscribe(
        path,
        (snapshot) => {
          if (snapshot.status < 200 || snapshot.status >= 300) queue.length = 0
          push({ kind: "snapshot", snapshot })
        },
        {
          onStale: () => { queue.length = 0 },
          onRefused: (refusal) => {
            queue.length = 0
            push({ kind: "refused", refusal })
          },
        },
      )
      if (options?.signal?.aborted) {
        close()
      } else {
        options?.signal?.addEventListener("abort", close, { once: true })
      }

      return {
        next(): Promise<IteratorResult<LiveStreamItem>> {
          const item = queue.shift()
          if (item !== undefined) return Promise.resolve({ value: item, done: false })
          if (closed) return Promise.resolve({ value: undefined, done: true })
          return Effect.runPromise(Effect.callback<IteratorResult<LiveStreamItem>>(resume => {
            waiters.push(item => resume(Effect.succeed(item)))
          }))
        },
        return(): Promise<IteratorResult<LiveStreamItem>> {
          close()
          return Promise.resolve({ value: undefined, done: true })
        },
      }
    },
  }
}
