import { test } from "bun:test"
import assert from "node:assert/strict"
import { Effect } from "effect"
import { Arbitrary, between, checkProperty, literals, matching, oneOf } from "../../../tools/norn-ts/test/property.ts"
import { liveSubscriptionIterable, type LiveRefusal } from "@norn/sdk/legacy/live"
import { createHttpTransport, createNornClient, objectDecoder, objectIdOf } from "../../../tools/norn-ts/src/client/index.ts"
import { harness, type FakeSocket } from "./live-fixtures.ts"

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
)), 60_000)

const PATHS = ["/v1/objects/sample.Note/a", "/v1/objects/sample.Note/b"] as const
const step = Arbitrary.all({
  act: literals(["join", "join", "leave", "open", "open", "frame", "frame", "frame", "refuse", "late-frame", "late-refusal", "drop", "timer", "close"]),
  path: between(0, 1), pick: between(0, 30), settle: literals([true, true, true, false]),
})
interface Held { readonly path: string; readonly heard: string[]; readonly due: string[]; readonly stop: () => void; live: boolean }

const active = (socket: FakeSocket | undefined) => {
  const ids = new Map<string, string>()
  for (const raw of socket?.sent ?? []) {
    const frame = raw as { readonly type: string; readonly id: string; readonly path: string }
    if (frame.type === "subscribe") ids.set(frame.id, frame.path)
    else ids.delete(frame.id)
  }
  return ids
}

test("private data is readable only while an open connection still authorizes it", () => Effect.runPromise(checkProperty(
  "any order of joining, leaving, refusing, dropping and closing exposes only the latest authorized frame",
  Arbitrary.array(step, { minLength: 14, maxLength: 40 }),
  steps => Effect.promise(async () => {
    const { client, sockets, timers, flush } = harness()
    const held: Held[] = []
    const shown = new Map<string, string>()
    const refused = new Set<string>()
    const retired: Array<{ readonly socket: FakeSocket; readonly id: string }> = []
    const down = new Set<FakeSocket>()
    let frames = 0
    let closed = true
    const settled = () => { for (const path of PATHS) assert.equal(client.snapshot(path)?.digest, shown.get(path), path) }
    const lose = (gone: Iterable<string>) => { for (const path of [...gone]) shown.delete(path) }
    const present = () => sockets.findLast(socket => socket.closed === null && !down.has(socket))
    const live = () => [...active(present())].filter(([id]) => !refused.has(id))
    for (const { act, path: index, pick, settle } of steps) {
      const path = PATHS[index] ?? PATHS[0]
      const socket = present()
      const before = live()
      if (act === "join") {
        const heard: string[] = []
        if (socket?.readyState === 1) lose([path])
        const joined: Held = {
          path, heard, due: [], live: true,
          stop: client.subscribe(path, frame => { heard.push(frame.digest) }, { onStale: settled }),
        }
        held.push(joined)
        closed = false
      } else if (act === "leave" && held.length) {
        const leaving = held[pick % held.length]
        if (leaving?.live) {
          leaving.live = false
          if (!held.some(other => other.live && other.path === leaving.path)) lose([leaving.path])
        }
        leaving?.stop()
      } else if (act === "open" && socket?.readyState === 0) socket.emit("open")
      else if ((act === "frame" || act === "refuse") && socket && before.length) {
        const [id, target] = before[pick % before.length] ?? ["", ""]
        if (act === "frame") {
          const digest = `f${++frames}`
          shown.set(target, digest)
          for (const reader of held) if (reader.live && reader.path === target) reader.due.push(digest)
          socket.snapshot(id, digest, {})
        } else {
          lose([target])
          refused.add(id)
          retired.push({ socket, id })
          socket.refused(id, "live.denied", "access changed")
        }
      } else if (act.startsWith("late") && retired.length) {
        const old = retired[pick % retired.length]
        if (act === "late-frame") old?.socket.snapshot(old.id, "late", { title: "private" })
        else old?.socket.refused(old.id, "live.denied", "late")
      } else if (act === "drop" && socket) {
        lose(PATHS)
        down.add(socket)
        socket.emit("close", { code: 1006 })
      } else if (act === "timer" && timers.length) timers[pick % timers.length]?.()
      else if (act === "close") {
        lose(PATHS)
        closed = true
        client.close()
      }
      if (settle) await flush()
      const now = new Map(live())
      if (socket) for (const [id] of before) if (socket !== present() || !now.has(id)) retired.push({ socket, id })
      settled()
      for (const reader of held) assert.deepEqual(reader.heard, reader.due)
      assert(sockets.filter(each => each.closed === null && !down.has(each)).length <= 1)
      const idle = closed || !held.some(reader => reader.live)
      if (idle) assert.deepEqual([present(), client.state], [undefined, "idle"])
    }
    lose(PATHS)
    client.close()
    const opened = sockets.length
    for (const timer of timers) timer()
    await flush()
    assert.equal(sockets.length, opened)
  }),
  { runs: 300 },
)), 60_000)

test("a stream never yields data queued before access was lost", () => Effect.runPromise(checkProperty(
  "refusal, refresh, disconnect and cancellation each empty the queue",
  Arbitrary.array(literals(["frame", "frame", "refuse", "join", "drop", "read", "read", "return"]), { minLength: 6, maxLength: 24 }),
  acts => Effect.promise(async () => {
    const { client, sockets, flush } = harness()
    const [path] = PATHS
    const stream = liveSubscriptionIterable(client, path)[Symbol.asyncIterator]()
    await flush()
    const socket = sockets[0]
    assert(socket)
    socket.emit("open")
    let queue: string[] = []
    const waiting: Array<{ readonly answer: Promise<IteratorResult<{ readonly kind: string }>>; seen: string | undefined }> = []
    let done = false
    let frames = 0
    const label = (item: { readonly kind: string; readonly snapshot?: { readonly digest: string } }) => item.snapshot?.digest ?? item.kind
    const push = (item: string) => {
      if (done) return
      const reader = waiting.find(each => each.seen === undefined)
      if (reader) reader.seen = item
      else queue.push(item)
    }
    const stops: Array<() => void> = []
    for (const act of acts) {
      const id = [...active(socket).keys()].at(-1) ?? "none"
      const authorized = client.refusal(path) === undefined && socket.closed === null
      if (act === "frame") {
        if (authorized && active(socket).size) push(`f${++frames}`)
        socket.snapshot(id, `f${frames}`, {})
      } else if (act === "refuse") {
        if (authorized && active(socket).size) { queue = []; push("refused") }
        socket.refused(id, "live.denied", "access changed")
      } else if (act === "join") {
        if (authorized && client.snapshot(path)) queue = []
        stops.push(client.subscribe(path, () => {}))
      } else if (act === "drop") {
        if (client.snapshot(path)) queue = []
        socket.emit("close", { code: 1006 })
        break
      } else if (act === "read") {
        const next = queue.shift()
        const answer = stream.next()
        if (done) assert.equal((await answer).done, true)
        else if (next === undefined) waiting.push({ answer, seen: undefined })
        else {
          const item = await answer
          assert(!item.done)
          assert.equal(label(item.value), next)
        }
      } else {
        done = true
        queue = []
        await stream.return?.()
      }
    }
    await stream.return?.()
    for (const reader of waiting) {
      const item = await reader.answer
      assert.equal(item.done ? undefined : label(item.value), reader.seen)
    }
    assert.equal((await stream.next()).done, true)
    for (const stop of stops) stop()
  }),
  { runs: 200 },
)), 60_000)

const Note = objectDecoder<{ title: string }, "sample.Note">("sample.Note", { title: { kind: "text", maxBytes: 64 } })
test("a watched object is ready only with its own latest authorized row", () => Effect.runPromise(checkProperty(
  "another object, a refusal or a lost connection withholds the row and nothing changes it after an unwatch",
  Arbitrary.array(Arbitrary.all({ act: literals(["row", "row", "other", "refuse", "drop", "stop"]), title: matching(/^[a-z]{1,8}$/) }), { minLength: 1, maxLength: 12 }),
  acts => Effect.promise(async () => {
    const { client: live, sockets, flush } = harness()
    const client = createNornClient(createHttpTransport({ baseUrl: "https://example.test", orgId: "o", environmentId: "e", live }))
    const id = objectIdOf(Note.objectType).parse("n")
    assert(id)
    const stop = client.watchObject(Note, id)
    await flush()
    const socket = sockets[0]
    assert(socket)
    socket.emit("open")
    assert.deepEqual(socket.sent, [{ type: "subscribe", id: "s1", path: "/v1/objects/sample.Note/n?orgId=o&environmentId=e" }])
    const read = (): string | undefined => {
      const state = client.useNornObject(Note, id)
      return state.status === "ready" ? state.row.title : undefined
    }
    let open = true
    let shown: string | undefined
    for (const { act, title } of acts) {
      if (act === "row" || act === "other")
        socket.snapshot("s1", title, { objectType: Note.objectType, id: act === "row" ? id : "m", version: 1, withheld: false, values: { title } })
      else if (act === "refuse") socket.refused("s1", "live.denied", "access changed")
      else if (act === "drop") socket.emit("close", { code: 1006 })
      else stop()
      if (open && act !== "stop") shown = act === "row" ? title : undefined
      if (act !== "row" && act !== "other") open = false
      assert.equal(read(), shown)
    }
    stop()
  }),
  { runs: 100 },
)), 60_000)
