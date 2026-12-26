import { test } from "bun:test"
import assert from "node:assert/strict"
import { createHttpTransport, createNornClient, objectDecoder, objectIdOf } from "../../../tools/norn-ts/src/client/index.ts"
import { liveSubscriptionIterable } from "@norn/sdk/legacy/live"
import { harness } from "./live-fixtures.ts"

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

test("closing while the URL lookup is pending prevents a late socket", async () => {
  let resolveUrl!: (url: string) => void
  const pendingUrl = new Promise<string>(resolve => { resolveUrl = resolve })
  const { client, sockets, flush } = harness(() => pendingUrl)
  const stop = client.subscribe("/v1/objects/sample.Note/n", () => {})
  client.close()
  resolveUrl("wss://studio/api/host/v1/subscribe")
  await flush()
  assert.equal(sockets.length, 0)
  assert.equal(client.state, "idle")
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


test("a retry scheduled before close cannot reconnect afterward", async () => {
  const { client, sockets, timers, flush } = harness()
  const stop = client.subscribe("/v1/objects/sample.Note/n", () => {})
  await flush()
  sockets[0]!.emit("open")
  sockets[0]!.emit("close", { code: 1006 })
  assert.equal(timers.length, 2)
  client.close()
  timers[1]!()
  await flush()
  assert.equal(sockets.length, 1)
  assert.equal(client.state, "idle")
  stop()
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
  timers[1]!()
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
