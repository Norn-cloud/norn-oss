import { test } from "bun:test"
import assert from "node:assert/strict"
import { Arbitrary, Effect, between, checkProperty, literals, matching, oneOf } from "../../../tools/norn-ts/test/property.ts"
import { LiveClient, type LiveClientRefusal, type LiveRefusal, type SocketLike } from "@norn/sdk/live"

type Listener = (event: { code?: number; data?: unknown }) => void

class FakeSocket implements SocketLike {
  readyState = 0
  readonly sent: unknown[] = []
  readonly listeners = new Map<string, Listener[]>()
  closed: number | null = null
  readonly url: string
  constructor(url: string) { this.url = url }
  send(data: string) { this.sent.push(JSON.parse(data)) }
  close(code = 1000) { this.closed = code }
  addEventListener(type: string, listener: Listener) { this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener]) }
  emit(type: string, event: { code?: number; data?: unknown } = {}) {
    if (type === "open") this.readyState = 1
    for (const listener of this.listeners.get(type) ?? []) listener(event)
  }
  snapshot(id: string, digest: string, body: unknown) { this.emit("message", { data: JSON.stringify({ type: "snapshot", id, status: 200, digest, body }) }) }
  refused(id: string | null, code: string, message: string) { this.emit("message", { data: JSON.stringify({ type: "refused", id, code, message }) }) }
}

function harness() {
  const sockets: FakeSocket[] = []
  const timers: (() => void)[] = []
  const states: string[] = []
  const refusals: LiveClientRefusal[] = []
  const client = new LiveClient({
    url: () => "wss://studio/api/host/v1/subscribe",
    connect: (url) => { const s = new FakeSocket(url); sockets.push(s); return s },
    schedule: (callback) => timers.push(callback),
    maxFailures: 3,
    onState: (state) => states.push(state),
    onRefused: (refusal) => refusals.push(refusal),
  })
  const flush = () => Effect.runPromise(Effect.sleep(1))
  return { client, sockets, timers, states, refusals, flush }
}


test("the encoded frame limit isolates oversize subscriptions from healthy ones", () => Effect.runPromise(checkProperty(
  "a subscribe frame up to 4096 encoded bytes is sent and a larger one is refused without disturbing others",
  Arbitrary.all({ symbol: oneOf(literals(["a", "é", "🚀"]), matching(/^[a-zA-Z0-9\u00e0-\u00ff\u4e00-\u4e10]$/)), delta: between(-8, 8) }),
  ({ symbol, delta }) => Effect.gen(function* () {
    const { client, sockets, flush } = harness()
    const received: string[] = []
    const refused: LiveRefusal[] = []
    const stop = client.subscribe("/good", frame => received.push(frame.digest))
    yield* Effect.promise(() => flush())
    const socket = sockets[0]!
    socket.emit("open")
    const frame = (path: string) => ({ type: "subscribe", id: "s2", path })
    const size = 4096 + delta - Buffer.byteLength(JSON.stringify(frame("/")))
    const width = Buffer.byteLength(symbol)
    const path = "/" + symbol.repeat(Math.floor(size / width)) + "x".repeat(size % width)
    const unsubscribe = client.subscribe(path, () => {}, { onRefused: r => refused.push(r) })
    yield* Effect.promise(() => flush())
    assert(socket.sent.length === (delta > 0 ? 1 : 2))
    if (delta > 0) assert.deepEqual(refused.map(r => r.code), ["live.not_subscribable"])
    else assert.deepEqual(socket.sent[1], frame(path))
    socket.snapshot("s1", "after", {})
    assert.deepEqual(received, ["after"])
    unsubscribe()
    stop()
  }),
)))
