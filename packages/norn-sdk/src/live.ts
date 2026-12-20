import { Effect, Option, Result, Schema } from "effect"
import type { components } from "./legacy/generated/norn-api.ts"
import { routeRefusalOf, type Refusal } from "./client.ts"
import { parseExactJson, type ExactJson } from "./exact-json.ts"

export const LIVE_PROTOCOL = "norn.live.v1"

export type LiveClientMessage = components["schemas"]["LiveClientMessage"]
export type LiveServerMessage = components["schemas"]["LiveServerMessage"]

/** Required fields: `status`, `digest`, `body`, `exact`. Optional fields: `refusal`. */
export interface LiveSnapshot {
  readonly status: number
  readonly digest: string
  readonly body: unknown
  readonly exact: ExactJson
  readonly refusal?: Refusal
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

/** Optional fields: `onStale`, `onRefused`. */
export interface LiveSubscribeOptions {
  readonly onStale?: () => void
  readonly onRefused?: (refusal: LiveRefusal) => void
}

/** Required fields: `readyState`. */
export interface SocketLike {
  readonly readyState: number
  send(data: string): void
  close(code?: number, reason?: string): void
  addEventListener(type: "open" | "close" | "message" | "error", listener: (event: { readonly code?: number; readonly data?: unknown }) => void): void
}

/** Required fields: `url`. Optional fields: `connect`, `maxFailures`, `delay`, `schedule`, `onState`, `onRefused`. */
export interface LiveOptions {
  readonly url: () => string | Promise<string>
  readonly connect?: (url: string) => SocketLike
  readonly maxFailures?: number
  readonly delay?: (attempt: number) => number
  readonly schedule?: (callback: () => void, ms: number) => unknown
  readonly onState?: (state: LiveState) => void
  readonly onRefused?: (refusal: LiveClientRefusal) => void
}

interface Subscriber extends LiveSubscribeOptions {
  readonly listener: LiveListener
}

const decodeMessage = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Record(Schema.String, Schema.Unknown)))

interface Entry {
  id: string
  readonly path: string
  readonly subscribers: Set<Subscriber>
  last: LiveSnapshot | undefined
  refused: LiveRefusal | undefined
}

export const LIVE_UNAVAILABLE: LiveRefusal = { code: "live.unavailable", message: "the live connection was lost; answers are no longer followed" }

const OPEN = 1
const MAX_MESSAGE = 4096
const utf8 = new TextEncoder()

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

  constructor(options: LiveOptions) {
    this.#options = options
  }

  get state(): LiveState {
    return this.#state
  }

  snapshot(path: string): LiveSnapshot | undefined {
    return this.#entries.get(path)?.last
  }

  refusal(path: string): LiveRefusal | undefined {
    return this.#entries.get(path)?.refused
  }

  subscribe(path: string, listener: LiveListener, options?: LiveSubscribeOptions): () => void {
    let entry = this.#entries.get(path)
    const isNew = entry === undefined
    if (!entry) {
      entry = { id: `s${++this.#next}`, path, subscribers: new Set(), last: undefined, refused: undefined }
      this.#entries.set(path, entry)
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
      if (this.#entries.get(held.path) === held) this.#entries.delete(held.path)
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
    if (this.#timer !== null) {
      if (this.#options.schedule === undefined) clearTimeout(this.#timer as ReturnType<typeof setTimeout>)
      this.#timer = null
    }
    const socket = this.#socket
    this.#socket = null
    this.#byId.clear()
    socket?.close(1000, "done")
    this.#forgetSnapshots()
    this.#setState("idle")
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

  #send(message: LiveClientMessage) {
    if (this.#socket?.readyState === OPEN) this.#socket.send(JSON.stringify(message))
  }

  #rotateSubscription(entry: Entry) {
    this.#byId.delete(entry.id)
    entry.id = `s${++this.#next}`
  }

  #sendSubscribe(entry: Entry) {
    if (entry.refused?.code === "live.not_subscribable") return
    const wire = JSON.stringify({ type: "subscribe", id: entry.id, path: entry.path } satisfies LiveClientMessage)
    if (utf8.encode(wire).byteLength > MAX_MESSAGE) {
      const refusal: LiveRefusal = { code: "live.not_subscribable", message: "subscription exceeds the live protocol frame limit" }
      entry.refused = refusal
      const subscribers = [...entry.subscribers]
      queueMicrotask(() => {
        if (this.#entries.get(entry.path) !== entry || entry.refused !== refusal) return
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
    const connect = this.#options.connect ?? ((target: string) => new WebSocket(target, LIVE_PROTOCOL) as unknown as SocketLike)
    const opened = Result.try(() => connect(url))
    if (Result.isFailure(opened)) {
      this.#lost(1006)
      return
    }
    const socket = opened.success
    this.#socket = socket
    socket.addEventListener("open", () => {
      if (this.#socket !== socket) return
      this.#setState("open")
      for (const entry of this.#entries.values()) this.#sendSubscribe(entry)
    })
    socket.addEventListener("message", () => {
      if (this.#socket === socket) {
        this.#failures = 0
        this.#authRetries = 0
      }
    })
    socket.addEventListener("message", (event) => {
      if (this.#socket !== socket || typeof event.data !== "string") return
      const decoded = decodeMessage(event.data)
      if (Option.isNone(decoded)) return
      const message = decoded.value
      if (message.type === "refused" && typeof message.code === "string" && typeof message.message === "string") {
        const id = typeof message.id === "string" ? message.id : null
        const entry = id !== null ? this.#byId.get(id) : undefined
        if (id !== null && !entry) return
        const refusal: LiveRefusal = { code: message.code, message: message.message }
        if (entry) {
          const stale = entry.last !== undefined
          entry.last = undefined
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
      if (!entry || message.type !== "snapshot" || typeof message.status !== "number" || typeof message.digest !== "string") return
      const frame = parseExactJson(event.data) as { readonly body?: ExactJson } | undefined
      if (frame === undefined) return
      const exact = frame.body ?? null
      const { status, digest, body } = message
      const refusal = status >= 200 && status < 300 ? null : routeRefusalOf(status, body, () => exact)
      entry.refused = undefined
      const snapshot = { status, digest, body, exact, ...refusal === null ? {} : { refusal } }
      entry.last = snapshot
      for (const subscriber of [...entry.subscribers]) {
        if (entry.last !== snapshot || entry.id !== message.id || this.#socket !== socket) break
        if (entry.subscribers.has(subscriber)) subscriber.listener(snapshot)
      }
    })
    socket.addEventListener("close", (event) => {
      if (this.#socket !== socket) return
      this.#socket = null
      this.#lost(event.code ?? 1006)
    })
  }

  #lost(code: number) {
    this.#byId.clear()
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
    const schedule = this.#options.schedule ?? ((callback: () => void, ms: number) => setTimeout(callback, ms))
    const generation = this.#generation
    this.#timer = schedule(() => {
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
