import { Effect, Option, Result, Schema } from "effect"
import type { components } from "./generated/norn-api.ts"
import { routeRefusalOf, type Refusal } from "./client.ts"
import { parseExactJson, type ExactJson } from "./exact-json.ts"

export const LIVE_PROTOCOL = "norn.live.v1"

/** A frame a client sends: `subscribe` or `unsubscribe`. */
export type LiveClientMessage = components["schemas"]["LiveClientMessage"]
/** A frame the cell sends: `snapshot` or `refused`. */
export type LiveServerMessage = components["schemas"]["LiveServerMessage"]

export interface LiveSnapshot {
  readonly status: number
  readonly digest: string
  readonly body: unknown
  /** `body` with every number as its JSON source text, as `parseExactJson` reads it. */
  readonly exact: ExactJson
  /** When `status` is no success and `body` is the route's Refusal@2: that refusal, checked as a route's HTTP answer is (`routeRefusalOf`). */
  readonly refusal?: Refusal
}

export interface LiveRefusal {
  readonly code: string
  readonly message: string
}

export interface LiveClientRefusal extends LiveRefusal {
  readonly id: string | null
  readonly path: string | null
}

export type LiveState = "idle" | "connecting" | "open" | "unavailable"

export type LiveListener = (snapshot: LiveSnapshot) => void

export interface LiveSubscribeOptions {
  /** Called when the cell refuses this subscription (`{"type":"refused",...}`). */
  readonly onRefused?: (refusal: LiveRefusal) => void
}

/** The slice of the browser WebSocket the client uses (tests pass their own). */
export interface SocketLike {
  readonly readyState: number
  send(data: string): void
  close(code?: number, reason?: string): void
  addEventListener(type: "open" | "close" | "message" | "error", listener: (event: { readonly code?: number; readonly data?: unknown }) => void): void
}

export interface LiveOptions {
  /** The socket URL, read at every (re)connect. */
  readonly url: () => string | Promise<string>
  readonly connect?: (url: string) => SocketLike
  readonly maxFailures?: number
  readonly delay?: (attempt: number) => number
  readonly schedule?: (callback: () => void, ms: number) => unknown
  readonly onState?: (state: LiveState) => void
  /** Called on any protocol `refused` frame, including frames with `id: null`. */
  readonly onRefused?: (refusal: LiveClientRefusal) => void
}

interface Subscriber {
  readonly listener: LiveListener
  readonly onRefused?: (refusal: LiveRefusal) => void
}

const decodeMessage = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Record(Schema.String, Schema.Unknown)))

interface Entry {
  readonly id: string
  readonly path: string
  readonly subscribers: Set<Subscriber>
  last: LiveSnapshot | undefined
  refused: LiveRefusal | undefined
}

/**
 * Told to every subscriber once the client gives up reconnecting (and to any that subscribes after):
 * the cell's answers are no longer followed, so a view must say its numbers are the last read and
 * offer to read again, never keep showing them as live.
 */
export const LIVE_UNAVAILABLE: LiveRefusal = { code: "live.unavailable", message: "the live connection was lost; answers are no longer followed" }

const OPEN = 1
/** The cell closes a socket with 1009 on any client frame larger than 4096 bytes. */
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
  #next = 0
  #pending = false
  #generation = 0
  #timer: unknown = null

  constructor(options: LiveOptions) {
    this.#options = options
  }

  get state(): LiveState {
    return this.#state
  }

  /** The cell's last answer for `path`, if one arrived. */
  snapshot(path: string): LiveSnapshot | undefined {
    return this.#entries.get(path)?.last
  }

  /** The cell's refusal for `path`, if this subscription was refused. */
  refusal(path: string): LiveRefusal | undefined {
    return this.#entries.get(path)?.refused
  }

  /** Listen to `path`; the last answer or refusal, if any, is delivered at once. Returns the unsubscribe. */
  subscribe(path: string, listener: LiveListener, options?: LiveSubscribeOptions): () => void {
    let entry = this.#entries.get(path)
    const isNew = entry === undefined
    if (!entry) {
      entry = { id: `s${++this.#next}`, path, subscribers: new Set(), last: undefined, refused: undefined }
      this.#entries.set(path, entry)
      this.#byId.set(entry.id, entry)
    }
    const subscriber: Subscriber = options?.onRefused ? { listener, onRefused: options.onRefused } : { listener }
    entry.subscribers.add(subscriber)
    if (entry.last) listener(entry.last)
    if (entry.refused) subscriber.onRefused?.(entry.refused)
    else if (this.#state === "unavailable") queueMicrotask(() => { if (entry.subscribers.has(subscriber)) subscriber.onRefused?.(LIVE_UNAVAILABLE) })
    if (isNew) this.#sendSubscribe(entry)
    this.#ensure()
    const held = entry
    return () => {
      held.subscribers.delete(subscriber)
      if (held.subscribers.size > 0) return
      this.#entries.delete(held.path)
      this.#byId.delete(held.id)
      if (held.refused?.code !== "live.not_subscribable") this.#send({ type: "unsubscribe", id: held.id })
      if (this.#entries.size === 0) this.close()
    }
  }

  close(): void {
    this.#generation += 1
    this.#pending = false
    this.#failures = 0
    this.#authRetries = 0
    if (this.#timer !== null) {
      if (this.#options.schedule === undefined) clearTimeout(this.#timer as ReturnType<typeof setTimeout>)
      this.#timer = null
    }
    const socket = this.#socket
    this.#socket = null
    socket?.close(1000, "done")
    this.#setState("idle")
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

  #sendSubscribe(entry: Entry) {
    if (entry.refused?.code === "live.not_subscribable") return
    const wire = JSON.stringify({ type: "subscribe", id: entry.id, path: entry.path } satisfies LiveClientMessage)
    if (utf8.encode(wire).byteLength > MAX_MESSAGE) {
      // Never send a frame larger than MAX_MESSAGE: the cell closes the shared socket with 1009.
      const refusal: LiveRefusal = { code: "live.not_subscribable", message: "subscription exceeds the live protocol frame limit" }
      entry.refused = refusal
      const subscribers = [...entry.subscribers]
      queueMicrotask(() => {
        if (this.#byId.get(entry.id) !== entry) return
        for (const subscriber of subscribers) {
          if (entry.subscribers.has(subscriber)) subscriber.onRefused?.(refusal)
        }
        this.#options.onRefused?.({ ...refusal, id: entry.id, path: entry.path })
      })
      return
    }
    if (this.#socket?.readyState === OPEN) this.#socket.send(wire)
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
    // A failed open is any loss before the cell has sent a frame on this socket, an accept included:
    // a cell shedding excess readers accepts, then closes with 1013. Only a frame from the cell
    // proves the connection usable and restores the retry budget, so open/close cycles still end
    // in `unavailable` (and the view's Refresh) instead of retrying forever.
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
        const refusal: LiveRefusal = { code: message.code, message: message.message }
        if (entry) {
          entry.refused = refusal
          for (const subscriber of entry.subscribers) subscriber.onRefused?.(refusal)
        }
        this.#options.onRefused?.({ ...refusal, id, path: entry?.path ?? null })
        return
      }
      const entry = typeof message.id === "string" ? this.#byId.get(message.id) : undefined
      if (!entry || message.type !== "snapshot" || typeof message.status !== "number" || typeof message.digest !== "string") return
      // The body exactly: the cell sends the GET's own bytes, so a decimal keeps every digit.
      const frame = parseExactJson(event.data) as { readonly body?: ExactJson } | undefined
      if (frame === undefined) return
      const exact = frame.body ?? null
      const { status, digest, body } = message
      const refusal = status >= 200 && status < 300 ? null : routeRefusalOf(status, body, () => exact)
      entry.refused = undefined
      entry.last = { status, digest, body, exact, ...refusal === null ? {} : { refusal } }
      for (const subscriber of entry.subscribers) subscriber.listener(entry.last)
    })
    socket.addEventListener("close", (event) => {
      if (this.#socket !== socket) return
      this.#socket = null
      this.#lost(event.code ?? 1006)
    })
  }

  #lost(code: number) {
    if (this.#entries.size === 0) return this.#setState("idle")
    // A single expired token is routine: reconnect at once with a fresh one. Repeated 4401 closes
    // without any server frame (e.g. revoked membership or broken token minting) fall through to
    // bounded backoff and `unavailable` instead of spinning an infinite zero-delay loop.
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

/**
 * Turns a `LiveClient` subscription into an `AsyncIterable<LiveStreamItem>` with
 * clean unsubscribe on `return()` / abort — directly consumable by `for await`
 * or `Stream.fromAsyncIterable(...)` in Effect v4.
 */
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
        unsub()
        options?.signal?.removeEventListener("abort", close)
        while (waiters.length > 0) {
          const waiter = waiters.shift()
          if (waiter) waiter({ value: undefined, done: true })
        }
      }

      const unsub = live.subscribe(
        path,
        (snapshot) => push({ kind: "snapshot", snapshot }),
        { onRefused: (refusal) => push({ kind: "refused", refusal }) },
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
