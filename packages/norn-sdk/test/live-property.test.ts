import { test } from "bun:test"
import assert from "node:assert/strict"
import { Effect } from "effect"
import { Arbitrary, between, checkContract, checkProperty, constantFrom, literals, matching, oneOf } from "../../../tools/norn-ts/test/property.ts"
import { LIVE_CHANGES_PROTOCOL, LiveClient, type LiveRefusal, type LiveSnapshot } from "@norn/sdk"
import { liveSubscriptionIterable } from "@norn/sdk/legacy/live"
import { parseExactJson } from "../src/exact-json.ts"
import { applyLiveChanges } from "../src/live-changes.ts"
import { FakeSocket, harness } from "./live-fixtures.ts"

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

type Row = { readonly id: string; readonly amount: number }
const rowText = (row: Row) => `{"id":"${row.id}","values":{"amount":${row.amount}.10}}`
const pageText = (rows: readonly Row[]) => `{"total":${rows.length}.0,"records":[${rows.map(rowText).join(",")}]}`

function opsBetween(before: readonly Row[], after: readonly Row[]): string {
  const ops = [`{"op":"set","at":["total"],"value":${after.length}.0}`]
  for (const row of before) if (!after.some(kept => kept.id === row.id)) ops.push(`{"op":"remove","at":["records","${row.id}"]}`)
  after.forEach((row, index) => {
    const previous = index === 0 ? "null" : `"${after[index - 1]!.id}"`
    const held = before.find(candidate => candidate.id === row.id)
    if (held === undefined) ops.push(`{"op":"insert","at":["records"],"after":${previous},"value":${rowText(row)}}`)
    else {
      ops.push(`{"op":"move","at":["records","${row.id}"],"after":${previous}}`)
      if (held.amount !== row.amount) ops.push(`{"op":"set","at":["records","${row.id}","values","amount"],"value":${row.amount}.10}`)
    }
  })
  return `[${ops.join(",")}]`
}

const step = Arbitrary.all({
  action: literals(["change", "change", "change", "snapshot", "drop", "forgotten", "silent", "unanswered", "check", "ask", "askLost"]),
  packed: literals([true, false]),
  rows: Arbitrary.map(Arbitrary.array(Arbitrary.all({ id: literals(["a", "b", "c", "d", "e"]), amount: between(0, 9) }), { maxLength: 8 }),
    rows => rows.filter((row, index) => rows.findIndex(first => first.id === row.id) === index)),
})

test("a screen that follows changes holds exactly what the server holds, once and in order, across drops", () => Effect.runPromise(checkProperty(
  "every answer arrives once, in order, equal to the server's own document, however it was packed or resumed",
  Arbitrary.array(step, { minLength: 1, maxLength: 12 }),
  steps => Effect.gen(function* () {
    const sockets: FakeSocket[] = []
    const timers: (() => void)[] = []
    const client = new LiveClient({
      url: () => "wss://studio/api/host/v1/subscribe",
      connect: (target) => {
        const socket = Object.assign(new FakeSocket(target), { protocol: LIVE_CHANGES_PROTOCOL })
        sockets.push(socket)
        return socket
      },
      schedule: (callback) => timers.push(callback),
    })
    const settle = () => Effect.promise(() => new Promise(done => { setTimeout(done, 2) }))
    const received: LiveSnapshot[] = []
    const stop = client.subscribe("/page", snapshot => received.push(snapshot))
    yield* settle()
    let version = 0
    let rows: readonly Row[] = []
    const sent: string[] = []
    const texts: string[] = []
    const deliver = (text: string, packed: boolean) => {
      const socket = sockets.at(-1)!
      sent.push(`d${version}`)
      texts.push(pageText(rows))
      socket.emit("message", { data: packed ? Bun.deflateSync(Buffer.from(text)) : text })
    }
    const asked = () => sockets.at(-1)!.sent.findLast(message => (message as { readonly type: string }).type === "subscribe") as { readonly id: string; readonly since?: string }
    const caughtUp: { readonly asked: number; readonly held: string | undefined; readonly known: boolean }[] = []
    let waiting = 0
    const ask = () => {
      const at = version
      waiting += 1
      void client.caughtUp().then(known => caughtUp.push({ asked: at, held: received.at(-1)?.digest, known }))
    }
    const catchUp = () => {
      const { id } = sockets.at(-1)!.sent.at(-1) as { readonly id: string }
      sockets.at(-1)!.emit("message", { data: `{"type":"caughtUp","id":"${id}"}` })
    }
    const catchUpAll = () => {
      for (const message of sockets.at(-1)!.sent as { readonly type: string; readonly id: string }[])
        if (message.type === "catchUp") sockets.at(-1)!.emit("message", { data: `{"type":"caughtUp","id":"${message.id}"}` })
    }
    const snapshot = () => `{"type":"snapshot","id":"${asked().id}","status":200,"digest":"d${version}","at":${version},"body":${pageText(rows)}}`
    const change = (from: number, ops: string) => `{"type":"change","id":"${asked().id}","from":"d${from}","digest":"d${version}","at":${version},"ops":${ops}}`
    sockets[0]!.emit("open")
    deliver(snapshot(), false)
    for (const { action, packed, rows: next } of steps) {
      const before = rows
      const from = version
      if (action === "ask" || action === "askLost") {
        ask()
        if (action === "ask") catchUp()
        continue
      }
      if (action === "check") {
        yield* settle()
        const held = sockets.length
        client.check()
        catchUp()
        timers.splice(0).forEach(run => run())
        yield* settle()
        assert.equal(sockets.length, held)
        continue
      }
      if (action === "drop" || action === "forgotten" || action === "silent" || action === "unanswered") {
        yield* settle()
        if (action === "silent") {
          client.check()
          timers.splice(0).forEach(run => run())
          assert.equal(sockets.at(-1)!.closed, 4000)
        } else sockets.at(-1)!.emit("close", { code: 1006 })
        timers.splice(0).forEach(run => run())
        yield* settle()
        if (action === "unanswered") {
          timers.splice(0).forEach(run => run())
          assert.equal(sockets.at(-1)!.closed, 4000)
          timers.splice(0).forEach(run => run())
          yield* settle()
        }
        rows = next
        version += 1
        sockets.at(-1)!.emit("open")
        assert.equal(asked().since, `d${from}`)
        deliver(action !== "forgotten" ? change(from, opsBetween(before, rows)) : snapshot(), packed)
        catchUpAll()
      } else {
        rows = next
        version += 1
        deliver(action === "change" ? change(from, opsBetween(before, rows)) : snapshot(), packed)
      }
    }
    catchUpAll()
    yield* settle()
    assert.equal(caughtUp.length, waiting)
    for (const { asked: at, held, known } of caughtUp) assert(known && held !== undefined && Number(held.slice(1)) >= at)
    assert.deepEqual(received.map(held => held.digest), sent)
    assert.deepEqual(received.map(held => held.exact), texts.map(parseExactJson))
    assert.deepEqual(received.map(held => held.body), texts.map(text => JSON.parse(text)))
    stop()
  }),
)))

test("a page counts as caught up only when none of its answers was refused", () => Effect.runPromise(checkProperty(
  "caught up is true exactly when every followed answer was given",
  Arbitrary.array(literals([true, false]), { minLength: 1, maxLength: 5 }),
  refusals => Effect.gen(function* () {
    const sockets: FakeSocket[] = []
    const client = new LiveClient({
      url: () => "wss://studio/api/host/v1/subscribe",
      connect: (target) => {
        const socket = Object.assign(new FakeSocket(target), { protocol: LIVE_CHANGES_PROTOCOL })
        sockets.push(socket)
        return socket
      },
      schedule: () => 0,
    })
    const stops = refusals.map((_, index) => client.subscribe(`/page/${index}`, () => {}))
    yield* Effect.promise(() => new Promise(done => { setTimeout(done, 2) }))
    const socket = sockets[0]!
    socket.emit("open")
    const asked = socket.sent as { readonly type: string; readonly id: string }[]
    asked.filter(message => message.type === "subscribe").forEach(({ id }, index) => {
      socket.emit("message", { data: refusals[index]
        ? `{"type":"refused","id":"${id}","code":"live.not_subscribable","message":"no"}`
        : `{"type":"snapshot","id":"${id}","status":200,"digest":"d","at":1,"body":{}}` })
    })
    const known = client.caughtUp()
    socket.emit("message", { data: `{"type":"caughtUp","id":"${asked.at(-1)!.id}"}` })
    assert.equal(yield* Effect.promise(() => known), refusals.every(refused => !refused))
    for (const stop of stops) stop()
  }),
)))

test("a page knows since when its answer is waiting until the next answer, refusal or drop", () => Effect.runPromise(checkProperty(
  "the page holds the last time it was told, and every change of it is reported once",
  Arbitrary.array(Arbitrary.all({ action: literals(["behind", "behind", "same", "snapshot", "refused", "drop"]), since: between(1, 3) }), { minLength: 1, maxLength: 12 }),
  steps => Effect.gen(function* () {
    const sockets: FakeSocket[] = []
    const timers: (() => void)[] = []
    const client = new LiveClient({
      url: () => "wss://studio/api/host/v1/subscribe",
      connect: (target) => {
        const socket = Object.assign(new FakeSocket(target), { protocol: LIVE_CHANGES_PROTOCOL })
        sockets.push(socket)
        return socket
      },
      schedule: (callback) => timers.push(callback),
    })
    const settle = () => Effect.promise(() => new Promise(done => { setTimeout(done, 2) }))
    const told: (number | null)[] = []
    const answers: string[] = []
    const stop = client.subscribe("/page", answer => answers.push(answer.digest), { onBehind: since => told.push(since) })
    yield* settle()
    sockets[0]!.emit("open")
    const asked = () => (sockets.at(-1)!.sent.findLast(message => (message as { readonly type: string }).type === "subscribe") as { readonly id: string }).id
    const deliver = (message: object) => sockets.at(-1)!.emit("message", { data: JSON.stringify(message) })
    const snapshot = (digest: string) => deliver({ type: "snapshot", id: asked(), status: 200, digest, at: 1, body: {} })
    const expected: (number | null)[] = []
    const sent = ["d0"]
    let behind: number | null = null
    let refused = false
    const becomes = (since: number | null) => {
      if (since !== behind) expected.push(since)
      behind = since
    }
    snapshot("d0")
    for (const [index, { action, since }] of steps.entries()) {
      if (refused || action === "drop") {
        sockets.at(-1)!.emit("close", { code: 1006 })
        becomes(null)
        timers.splice(0).forEach(run => run())
        yield* settle()
        sockets.at(-1)!.emit("open")
        refused = false
        snapshot(`d${index}-again`)
        sent.push(`d${index}-again`)
      } else if (action === "behind") {
        deliver({ type: "behind", id: asked(), since })
        becomes(since)
      } else if (action === "refused") {
        deliver({ type: "refused", id: asked(), code: "live.invalid_id", message: "no" })
        becomes(null)
        refused = true
      } else {
        const digest = action === "same" ? sent.at(-1)! : `d${index}`
        if (action === "same") deliver({ type: "change", id: asked(), from: digest, digest, at: 1, ops: [] })
        else snapshot(digest)
        sent.push(digest)
        becomes(null)
      }
      assert.equal(client.behind("/page"), behind)
    }
    assert.deepEqual(told, expected)
    assert.deepEqual(answers, sent)
    stop()
  }),
)))

test("a client drops an attempt that is never answered, and a closed client stays closed", () => Effect.runPromise(checkProperty(
  "only the newest attempt can be used, and nothing connects after closing",
  Arbitrary.all({
    attempts: Arbitrary.array(literals(["addressSilent", "addressLate", "socketSilent", "refused"]), { maxLength: 6 }),
    ending: literals(["connecting", "open", "lost", "signedOut", "insideFirst", "insideRetry", "insideLost", "insideSignedOut", "insideStale"]),
  }),
  ({ attempts, ending }) => Effect.gen(function* () {
    const sockets: FakeSocket[] = []
    const timers: (() => void)[] = []
    const late: (() => void)[] = []
    let asked = 0
    let closing = ending === "insideFirst"
    const received: string[] = []
    const client: LiveClient = new LiveClient({
      url: () => {
        const kind = attempts[asked]
        asked += 1
        if (kind === "addressSilent") return new Promise<string>(() => {})
        if (kind === "addressLate") return new Promise<string>(done => late.push(() => done("wss://late")))
        return "wss://studio/api/host/v1/subscribe"
      },
      connect: (target) => {
        const socket = Object.assign(new FakeSocket(target), { protocol: LIVE_CHANGES_PROTOCOL })
        sockets.push(socket)
        return socket
      },
      schedule: (callback) => timers.push(callback),
      maxFailures: ending === "insideRetry" ? attempts.length + 1 : Infinity,
      onState: (state) => {
        if (!closing || state !== "connecting") return
        closing = false
        client.close()
      },
    })
    const settle = () => Effect.promise(() => new Promise(done => { setTimeout(done, 1) }))
    const run = () => timers.splice(0).forEach(callback => callback())
    const quiet = function* () {
      const held = sockets.length
      for (let turn = 0; turn < 3; turn += 1) {
        run()
        late.splice(0).forEach(answer => answer())
        yield* settle()
      }
      assert.equal(sockets.length, held)
      assert.equal(client.state, "idle")
    }
    const stop = client.subscribe("/page", snapshot => received.push(snapshot.digest), {
      onStale: () => { if (ending === "insideStale") client.close() },
    })
    yield* settle()
    if (ending === "insideFirst") return yield* quiet()
    for (const kind of attempts) {
      const held = sockets.length
      if (kind === "refused") sockets.at(-1)!.emit("close", { code: 1006 })
      else run()
      if (kind === "socketSilent") assert.equal(sockets.at(-1)!.closed, 4000)
      late.splice(0).forEach(answer => answer())
      yield* settle()
      assert.equal(sockets.length, held)
      run()
      yield* settle()
    }
    assert.equal(asked, attempts.length + 1)
    assert.equal(sockets.filter(socket => socket.url === "wss://late").length, 0)
    const socket = sockets.at(-1)!
    for (const old of sockets.slice(0, -1)) old.emit("open")
    assert.equal(client.state, "connecting")
    if (ending === "connecting") {
      client.close()
      return yield* quiet()
    }
    if (ending === "insideRetry") {
      socket.emit("close", { code: 1006 })
      assert.equal(client.state, "unavailable")
      closing = true
      client.retry()
      return yield* quiet()
    }
    socket.emit("open")
    const { id } = socket.sent.find(message => (message as { readonly type: string }).type === "subscribe") as { readonly id: string }
    socket.emit("message", { data: `{"type":"snapshot","id":"${id}","status":200,"digest":"d","at":1,"body":{}}` })
    assert.deepEqual(received, ["d"])
    closing = ending === "insideLost" || ending === "insideSignedOut"
    if (ending !== "open") socket.emit("close", { code: ending === "signedOut" || ending === "insideSignedOut" ? 4401 : 1006 })
    if (ending === "open" || ending === "lost" || ending === "signedOut") client.close()
    yield* quiet()
    stop()
  }),
)))

test("snapshot retention applies without at, drops keep none immediately, and clears held payloads on 4401 or unavailable", () => Effect.runPromise(checkProperty(
  "retention never upgrades or leaks held state across keep changes, resume none, 4401, or unavailable",
  Arbitrary.all({
    withAt: literals([true, false]),
    nextKeep: constantFrom(["memory", "none", "unknown-mode", null, 0, false, undefined] as const),
    dropKind: literals(["auth", "unavailable"] as const),
  }),
  ({ withAt, nextKeep, dropKind }) => Effect.gen(function* () {
    const sockets: FakeSocket[] = []
    const timers: (() => void)[] = []
    const client = new LiveClient({
      url: () => "wss://studio/api/host/v1/subscribe",
      connect: (target) => {
        const socket = Object.assign(new FakeSocket(target), { protocol: LIVE_CHANGES_PROTOCOL })
        sockets.push(socket)
        return socket
      },
      schedule: (callback) => timers.push(callback),
      maxFailures: 1,
    })
    const settle = () => Effect.promise(() => new Promise(done => { setTimeout(done, 2) }))
    const observed: Array<{ readonly keep: LiveSnapshot["keep"]; readonly cachedDuringCallback: boolean }> = []
    const resumeNone: LiveSnapshot = { status: 200, digest: "d-never", body: { secret: 1 }, exact: { secret: "1" }, keep: "none" }
    const stop = client.subscribe("/page", snapshot => {
      observed.push({ keep: snapshot.keep, cachedDuringCallback: client.snapshot("/page") !== undefined })
    }, { resume: resumeNone })
    yield* settle()
    const first = sockets[0]!
    first.emit("open")
    const firstSub = first.sent.find(m => (m as { readonly type: string }).type === "subscribe") as { readonly id: string; readonly since?: string }
    assert.equal(firstSub.since, undefined)

    first.emit("message", { data: JSON.stringify({ type: "snapshot", id: firstSub.id, status: 200, digest: "d1", at: 1, keep: "device", body: { a: 1 } }) })
    assert.equal(client.snapshot("/page")?.keep, "device")

    const changeMsg: Record<string, unknown> = { type: "change", id: firstSub.id, from: "d1", digest: "d2", ops: [] }
    if (withAt) changeMsg["at"] = 2
    if (nextKeep !== undefined) changeMsg["keep"] = nextKeep
    first.emit("message", { data: JSON.stringify(changeMsg) })

    const expectedKeep = nextKeep === undefined || nextKeep === "memory" ? "memory" : "none"
    const latest = observed.at(-1)!
    assert.equal(latest.keep, expectedKeep)
    if (expectedKeep === "none") {
      assert.equal(latest.cachedDuringCallback, false)
      assert.equal(client.snapshot("/page"), undefined)
    } else {
      assert.equal(latest.cachedDuringCallback, true)
      assert.equal(client.snapshot("/page")?.keep, "memory")
    }

    first.emit("message", { data: JSON.stringify({ type: "snapshot", id: firstSub.id, status: 200, digest: "d3", at: 3, keep: "device", body: { a: 3 } }) })
    assert.equal(client.snapshot("/page")?.digest, "d3")

    if (dropKind === "auth") {
      first.emit("close", { code: 4401 })
      yield* settle()
      const retried = sockets[1]!
      retried.emit("open")
      const subAfter4401 = retried.sent.find(m => (m as { readonly type: string }).type === "subscribe") as { readonly since?: string }
      assert.equal(subAfter4401.since, undefined)
    } else {
      first.emit("close", { code: 1006 })
      assert.equal(client.state, "unavailable")
      client.retry()
      yield* settle()
      const retried = sockets[1]!
      retried.emit("open")
      const subAfterUnavailable = retried.sent.find(m => (m as { readonly type: string }).type === "subscribe") as { readonly since?: string }
      assert.equal(subAfterUnavailable.since, undefined)
    }
    stop()
  }),
  { runs: 28 },
)))

test("live client bounds decompressed payloads, pending frames, reconnect since overflow, and iterable queues", () => Effect.runPromise(checkContract(
  "oversize deflate frames, pending frame bursts, subscriber errors, scope moves, and slow iterable consumers stay bounded",
  ["bomb", "pending", "readerThrow", "keepNoneScopeMove", "iterable", "sinceOverflow"] as const,
  scenario => Effect.gen(function* () {
    const settle = (ms = 2) => Effect.promise(() => new Promise(done => { setTimeout(done, ms) }))
    if (scenario === "bomb") {
      const sockets: FakeSocket[] = []
      const timers: Array<{ readonly run: () => void; readonly ms: number }> = []
      const client = new LiveClient({
        url: () => "wss://studio/api/host/v1/subscribe",
        connect: (target) => {
          const socket = Object.assign(new FakeSocket(target), { protocol: LIVE_CHANGES_PROTOCOL })
          sockets.push(socket)
          return socket
        },
        schedule: (run, ms) => timers.push({ run, ms }),
        maxFailures: 3,
      })
      const received: LiveSnapshot[] = []
      const stop = client.subscribe("/bomb", s => received.push(s))
      const bomb = Bun.deflateSync(Buffer.alloc(16 * 1024 * 1024 + 64, 0x20))
      const backoffMs: number[] = []
      const closed: Array<number | null> = []
      for (let attempt = 0; attempt < 3; attempt++) {
        yield* settle()
        const socket = sockets.at(-1)!
        socket.emit("open")
        timers.length = 0
        socket.emit("message", { data: bomb })
        yield* settle(150)
        closed.push(socket.closed)
        if (attempt < 2) {
          const retry = timers.pop()!
          backoffMs.push(retry.ms)
          retry.run()
        }
      }
      const out = { closed, backoffMs, sockets: sockets.length, received: received.length, state: client.state }
      stop()
      return out
    }
    if (scenario === "pending") {
      const sockets: FakeSocket[] = []
      const timers: Array<{ readonly run: () => void; readonly ms: number }> = []
      const client = new LiveClient({
        url: () => "wss://studio/api/host/v1/subscribe",
        connect: (target) => {
          const socket = Object.assign(new FakeSocket(target), { protocol: LIVE_CHANGES_PROTOCOL })
          sockets.push(socket)
          return socket
        },
        schedule: (run, ms) => timers.push({ run, ms }),
        maxFailures: 3,
      })
      const stop = client.subscribe("/burst", () => {})
      const tiny = Bun.deflateSync(Buffer.from('{"type":"confirm"}'))
      const backoffMs: number[] = []
      const closed: Array<number | null> = []
      for (let attempt = 0; attempt < 3; attempt++) {
        yield* settle()
        const socket = sockets.at(-1)!
        socket.emit("open")
        timers.length = 0
        for (let i = 0; i < 260; i++) socket.emit("message", { data: tiny })
        closed.push(socket.closed)
        if (attempt < 2) {
          const retry = timers.pop()!
          backoffMs.push(retry.ms)
          retry.run()
        }
      }
      const out = { closed, backoffMs, sockets: sockets.length, state: client.state }
      stop()
      return out
    }
    if (scenario === "readerThrow") {
      const sockets: FakeSocket[] = []
      const unhandled: unknown[] = []
      const onUnhandled = (reason: unknown) => { unhandled.push(reason) }
      process.on("unhandledRejection", onUnhandled)
      const client = new LiveClient({
        url: () => "wss://studio/api/host/v1/subscribe",
        connect: (target) => {
          const socket = Object.assign(new FakeSocket(target), { protocol: LIVE_CHANGES_PROTOCOL })
          sockets.push(socket)
          return socket
        },
        schedule: () => 0,
      })
      const received: string[] = []
      let shouldThrowOnPacked = false
      const stop = client.subscribe("/throw", snapshot => {
        received.push(snapshot.digest)
        if (snapshot.digest === "d1" || shouldThrowOnPacked) throw new Error("subscriber failed")
      })
      yield* settle()
      const socket = sockets[0]!
      socket.emit("open")
      const pack = (digest: string) => Bun.deflateSync(Buffer.from(JSON.stringify({
        type: "snapshot", id: "s1", status: 200, digest, at: 1, keep: "memory", body: { digest },
      })))
      socket.emit("message", { data: pack("d1") })
      socket.emit("message", { data: pack("d2") })
      yield* settle(30)
      socket.emit("message", { data: JSON.stringify({ type: "snapshot", id: "s1", status: 200, digest: "d3", at: 2, keep: "memory", body: { digest: "d3" } }) })
      shouldThrowOnPacked = true
      for (let i = 0; i < 260; i++) {
        socket.emit("message", { data: pack(`err-${i}`) })
        yield* settle(1)
      }
      shouldThrowOnPacked = false
      socket.emit("message", { data: pack("d-final") })
      yield* settle(30)
      const out = {
        head: received.slice(0, 3),
        tail: received.at(-1),
        closed: socket.closed,
        unhandled: unhandled.length,
      }
      stop()
      process.off("unhandledRejection", onUnhandled)
      return out
    }
    if (scenario === "keepNoneScopeMove") {
      const sockets: FakeSocket[] = []
      const client = new LiveClient({
        url: () => "wss://studio/api/host/v1/subscribe",
        connect: (target) => {
          const socket = Object.assign(new FakeSocket(target), { protocol: LIVE_CHANGES_PROTOCOL })
          sockets.push(socket)
          return socket
        },
        schedule: () => 0,
      })
      const firstSeen: string[] = []
      const secondSeen: string[] = []
      let socket!: FakeSocket
      const stop1 = client.subscribe("/secret", snapshot => {
        firstSeen.push(snapshot.digest)
        socket.emit("message", { data: JSON.stringify({ type: "access", scope: "scope-2", model: 2 }) })
      })
      const stop2 = client.subscribe("/secret", snapshot => {
        secondSeen.push(snapshot.digest)
      })
      yield* settle()
      socket = sockets[0]!
      socket.emit("open")
      socket.emit("message", { data: JSON.stringify({ type: "access", scope: "scope-1", model: 1 }) })
      socket.emit("message", { data: JSON.stringify({ type: "snapshot", id: "s1", status: 200, digest: "d-secret", at: 1, keep: "none", body: { s: 1 } }) })
      const out = { firstSeen, secondSeen, cached: client.snapshot("/secret") }
      stop2()
      stop1()
      return out
    }
    if (scenario === "iterable") {
      const sockets: FakeSocket[] = []
      const timers: (() => void)[] = []
      let urlCalls = 0
      const client = new LiveClient({
        url: () => { urlCalls += 1; return "wss://studio/api/host/v1/subscribe" },
        connect: (target) => {
          const socket = new FakeSocket(target)
          sockets.push(socket)
          return socket
        },
        schedule: (cb) => timers.push(cb),
      })
      const aborted = new AbortController()
      aborted.abort()
      const deadIter = liveSubscriptionIterable(client, "/aborted", { signal: aborted.signal })[Symbol.asyncIterator]()
      const deadFirst = yield* Effect.promise(() => deadIter.next())
      const preAbortedOpened = sockets.length + timers.length + urlCalls

      const iter = liveSubscriptionIterable(client, "/flood")[Symbol.asyncIterator]()
      yield* settle()
      const socket = sockets[0]!
      socket.emit("open")
      for (let i = 0; i < 320; i++) socket.snapshot("s1", `d${i}`, { n: i })
      const drained: string[] = []
      for (let i = 0; i < 256; i++) {
        const item = yield* Effect.promise(() => iter.next())
        assert(!item.done && item.value.kind === "snapshot")
        drained.push(item.value.snapshot.digest)
      }
      yield* Effect.promise(() => iter.return!())
      return {
        deadDone: deadFirst.done === true,
        preAbortedOpened,
        drainedCount: drained.length,
        firstDigest: drained[0],
        lastDigest: drained.at(-1),
      }
    }
    const sockets: FakeSocket[] = []
    const timers: (() => void)[] = []
    const refused: LiveRefusal[] = []
    const client = new LiveClient({
      url: () => "wss://studio/api/host/v1/subscribe",
      connect: (target) => {
        const socket = Object.assign(new FakeSocket(target), { protocol: LIVE_CHANGES_PROTOCOL })
        sockets.push(socket)
        return socket
      },
      schedule: (cb) => timers.push(cb),
    })
    const baseFrame = JSON.stringify({ type: "subscribe", id: "s1", path: "/" })
    const path = "/" + "a".repeat(4096 - Buffer.byteLength(baseFrame))
    const stop = client.subscribe(path, () => {}, { onRefused: r => refused.push(r) })
    yield* settle()
    sockets[0]!.emit("open")
    sockets[0]!.emit("message", { data: JSON.stringify({ type: "snapshot", id: "s1", status: 200, digest: "0123456789abcdef01234567", at: 1, keep: "memory", body: {} }) })
    sockets[0]!.emit("close", { code: 1006 })
    timers.splice(0).forEach(run => run())
    yield* settle()
    sockets[1]!.emit("open")
    const reSub = sockets[1]!.sent.find(m => (m as { readonly type: string }).type === "subscribe") as { readonly path?: string; readonly since?: string } | undefined
    stop()
    return { refusedCount: refused.length, resubPath: reSub?.path === path, resubSince: reSub?.since }
  }),
  (scenario, result) => Effect.sync(() => {
    if (scenario === "bomb") assert.deepEqual(result, { closed: [4000, 4000, 4000], backoffMs: [1000, 2000], sockets: 3, received: 0, state: "unavailable" })
    else if (scenario === "pending") assert.deepEqual(result, { closed: [4008, 4008, 4008], backoffMs: [1000, 2000], sockets: 3, state: "unavailable" })
    else if (scenario === "readerThrow") assert.deepEqual(result, { head: ["d1", "d2", "d3"], tail: "d-final", closed: null, unhandled: 0 })
    else if (scenario === "keepNoneScopeMove") assert.deepEqual(result, { firstSeen: ["d-secret"], secondSeen: [], cached: undefined })
    else if (scenario === "iterable") assert.deepEqual(result, { deadDone: true, preAbortedOpened: 0, drainedCount: 256, firstDigest: "d64", lastDigest: "d319" })
    else assert.deepEqual(result, { refusedCount: 0, resubPath: true, resubSince: undefined })
  }),
)))

test("applyLiveChanges handles large splices without call-stack overflow", () => Effect.runPromise(checkContract(
  "splicing large arrays preserves all elements in both body and exact trees",
  [150_000] as const,
  count => Effect.sync(() => {
    const added = Array.from({ length: count }, (_, i) => i)
    const exactAdded = Array.from({ length: count }, (_, i) => String(i))
    const result = applyLiveChanges(
      { body: { items: [-1, 999, -2] }, exact: { items: ["-1", "999", "-2"] } },
      [{ op: "splice", at: ["items"], start: 1, remove: 1, insert: added }],
      [{ op: "splice", at: ["items"], start: "1", remove: "1", insert: exactAdded }],
    )
    assert(result !== undefined)
    const bodyItems = (result.body as { readonly items: readonly number[] }).items
    const exactItems = (result.exact as { readonly items: readonly string[] }).items
    return {
      bodyLen: bodyItems.length,
      exactLen: exactItems.length,
      ends: [bodyItems[0], bodyItems[1], bodyItems[count], bodyItems[count + 1]],
      exactEnds: [exactItems[0], exactItems[1], exactItems[count], exactItems[count + 1]],
    }
  }),
  (count, out) => Effect.sync(() => {
    assert.deepEqual(out, {
      bodyLen: count + 2,
      exactLen: count + 2,
      ends: [-1, 0, count - 1, -2],
      exactEnds: ["-1", "0", String(count - 1), "-2"],
    })
  }),
)))
