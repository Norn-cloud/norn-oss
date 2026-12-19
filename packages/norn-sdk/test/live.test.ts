import { test } from "bun:test"
import assert from "node:assert/strict"
import { Arbitrary, Effect, between, checkProperty, literals, matching, oneOf } from "../../../tools/norn-ts/test/property.ts"
import { createHttpTransport, createNornClient, objectDecoder, objectIdOf } from "../../../tools/norn-ts/src/client/index.ts"
import { LiveClient, liveSubscriptionIterable, type LiveClientRefusal, type LiveRefusal, type SocketLike } from "@norn/sdk/live"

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

test("generated object reads share the scoped live channel and clear stale values", async () => {
  const { client: live, sockets, flush } = harness()
  const transport = createHttpTransport({ baseUrl: "https://example.test", orgId: "o", environmentId: "e", live })
  const client = createNornClient(transport)
  const Note = objectDecoder<{ title: string }, "sample.Note">("sample.Note", { title: { kind: "text", maxBytes: 64 } })
  const id = objectIdOf(Note.objectType).parse("n")
  assert(id)
  const read = () => client.useNornObject(Note, id)
  const stop = client.watchObject(Note, id)
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  assert.deepEqual(socket.sent, [{ type: "subscribe", id: "s1", path: "/v1/objects/sample.Note/n?orgId=o&environmentId=e" }])
  socket.snapshot("s1", "one", { objectType: Note.objectType, id, version: 1, withheld: false, values: { title: "First" } })
  const state = read()
  assert(state.status === "ready" && state.row.title === "First")
  socket.emit("close", { code: 1006 })
  assert.equal(read().status, "withheld")
  stop()
})

test("stale callbacks cannot read another subscription's cached snapshot", async () => {
  const { client, sockets, flush } = harness()
  const firstPath = "/v1/objects/sample.Note/first"
  const secondPath = "/v1/objects/sample.Note/second"
  const exposed: Array<string | undefined> = []
  client.subscribe(firstPath, () => {}, { onStale: () => { exposed.push(client.snapshot(secondPath)?.digest) } })
  client.subscribe(secondPath, () => {})
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  socket.snapshot("s1", "private-first", {})
  socket.snapshot("s2", "private-second", {})
  assert.equal(client.snapshot(secondPath)?.digest, "private-second")
  socket.emit("close", { code: 1006 })
  assert.deepEqual(exposed, [undefined])
  assert.equal(client.snapshot(firstPath), undefined)
  assert.equal(client.snapshot(secondPath), undefined)
  client.close()
})

test("a listener joining an open subscription waits for a fresh authorization check", async () => {
  const { client, sockets, flush } = harness()
  const path = "/v1/objects/sample.Note/n"
  const original: string[] = []
  const stale: string[] = []
  const stop = client.subscribe(path, snapshot => original.push(snapshot.digest), { onStale: () => stale.push("stale") })
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  socket.snapshot("s1", "authorized", { title: "private" })
  const newSubscriber: string[] = []
  const refusals: string[] = []
  const unsubscribe = client.subscribe(path, snapshot => newSubscriber.push(snapshot.digest), {
    onStale: () => stale.push("joined-stale"),
    onRefused: refusal => refusals.push(refusal.code),
  })
  assert.equal(client.snapshot(path), undefined)
  assert.deepEqual(newSubscriber, [])
  assert.deepEqual(socket.sent, [
    { type: "subscribe", id: "s1", path },
    { type: "unsubscribe", id: "s1" },
    { type: "subscribe", id: "s2", path },
  ])
  socket.snapshot("s1", "in-flight", { title: "private" })
  socket.refused("s1", "live.denied", "old subscription")
  socket.refused("s2", "live.denied", "access changed")
  assert.deepEqual(newSubscriber, [])
  assert.deepEqual(refusals, ["live.denied"])
  assert.equal(client.snapshot(path), undefined)
  assert.deepEqual(original, ["authorized"])
  assert.deepEqual(stale, ["stale"])
  unsubscribe()
  stop()
})

test("repeating an unsubscribe cannot remove a new subscription at the same path", async () => {
  const { client, sockets, flush } = harness()
  const path = "/v1/objects/sample.Note/n"
  const received: string[] = []
  const old = client.subscribe(path, () => {})
  await flush()
  sockets[0]!.emit("open")
  old()
  const stop = client.subscribe(path, snapshot => received.push(snapshot.digest))
  await flush()
  sockets[1]!.emit("open")
  old()
  sockets[1]!.snapshot("s2", "fresh", {})
  assert.deepEqual(received, ["fresh"])
  assert.equal(client.snapshot(path)?.digest, "fresh")
  stop()
})

test("a joining listener receives the refreshed snapshot after the server rechecks access", async () => {
  const { client, sockets, flush } = harness()
  const path = "/v1/objects/sample.Note/n"
  const first: string[] = []
  const second: string[] = []
  const stop = client.subscribe(path, snapshot => first.push(snapshot.digest))
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  socket.snapshot("s1", "same", { title: "current" })
  const unsubscribe = client.subscribe(path, snapshot => second.push(snapshot.digest))
  socket.snapshot("s1", "old", { title: "in-flight" })
  assert.deepEqual(second, [])
  socket.snapshot("s2", "same", { title: "current" })
  assert.deepEqual(first, ["same", "same"])
  assert.deepEqual(second, ["same"])
  unsubscribe()
  stop()
})

test("lost authorization and disconnect discard cached snapshots before any new subscription", async () => {
  const { client, sockets, flush, timers } = harness()
  const path = "/v1/objects/sample.Note/n"
  const observed: string[] = []
  const stop = client.subscribe(path, snapshot => observed.push(snapshot.digest), { onStale: () => observed.push("stale") })
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  socket.snapshot("s1", "one", {})
  socket.refused("s1", "live.denied", "unavailable")
  assert.equal(client.snapshot(path), undefined)
  const other = client.subscribe(path, () => assert.fail("stale snapshot"))
  other()
  socket.snapshot("s1", "late", {})
  socket.snapshot("s2", "not-subscribed", {})
  assert.deepEqual(observed, ["one", "stale"])
  assert.equal(client.snapshot(path), undefined)
  socket.emit("close", { code: 1006 })
  timers[0]!()
  await flush()
  const reconnected = sockets[1]!
  reconnected.emit("open")
  assert.deepEqual(reconnected.sent, [{ type: "subscribe", id: "s2", path }])
  socket.snapshot("s1", "still-late", {})
  assert.equal(client.snapshot(path), undefined)
  reconnected.snapshot("s2", "two", {})
  assert.equal(client.snapshot(path)?.digest, "two")
  assert.deepEqual(observed, ["one", "stale", "two"])
  stop()
})

test("stream readers cannot drain queued private data after refusal or cancellation", async () => {
  const { client, sockets, flush } = harness()
  const path = "/v1/objects/sample.Note/n"
  const stream = liveSubscriptionIterable(client, path)[Symbol.asyncIterator]()
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  socket.snapshot("s1", "old", { title: "private" })
  socket.refused("s1", "live.denied", "access changed")
  const item = await stream.next()
  assert(!item.done && item.value.kind === "refused")
  socket.snapshot("s1", "late", { title: "private after refusal" })
  socket.refused("s1", "live.denied", "late refusal")
  assert.equal(client.snapshot(path), undefined)
  const pending = stream.next()
  await stream.return?.()
  assert.equal((await pending).done, true)
  assert.equal((await stream.next()).done, true)
})
