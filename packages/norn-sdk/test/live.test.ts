import { expect, test } from "bun:test"
import { LIVE_UNAVAILABLE, LiveClient, liveSubscriptionIterable, type LiveClientRefusal, type LiveRefusal, type LiveSnapshot, type SocketLike } from "@norn/sdk/live"

type Listener = (event: { code?: number; data?: unknown }) => void

class FakeSocket implements SocketLike {
  readyState = 0
  readonly sent: unknown[] = []
  readonly listeners = new Map<string, Listener[]>()
  closed: number | null = null
  readonly url: string
  constructor(url: string) {
    this.url = url
  }
  send(data: string) {
    this.sent.push(JSON.parse(data))
  }
  close(code = 1000) {
    this.closed = code
  }
  addEventListener(type: string, listener: Listener) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener])
  }
  emit(type: string, event: { code?: number; data?: unknown } = {}) {
    if (type === "open") this.readyState = 1
    for (const listener of this.listeners.get(type) ?? []) listener(event)
  }
  snapshot(id: string, digest: string, body: unknown) {
    this.emit("message", { data: JSON.stringify({ type: "snapshot", id, status: 200, digest, body }) })
  }
  refused(id: string | null, code: string, message: string) {
    this.emit("message", { data: JSON.stringify({ type: "refused", id, code, message }) })
  }
}

function harness() {
  const sockets: FakeSocket[] = []
  const timers: (() => void)[] = []
  const states: string[] = []
  const refusals: LiveClientRefusal[] = []
  const client = new LiveClient({
    url: () => "wss://studio/api/host/v1/subscribe",
    connect: (url) => {
      const socket = new FakeSocket(url)
      sockets.push(socket)
      return socket
    },
    schedule: (callback) => timers.push(callback),
    maxFailures: 3,
    onState: (state) => states.push(state),
    onRefused: (refusal) => refusals.push(refusal),
  })
  const flush = () => new Promise((resolve) => setTimeout(resolve, 0))
  return { client, sockets, timers, states, refusals, flush }
}

test("one wire subscription per path; every listener gets the cell's answers, a late one the last answer at once", async () => {
  const { client, sockets, flush } = harness()
  const a: LiveSnapshot[] = []
  const b: LiveSnapshot[] = []
  client.subscribe("/v1/decisions?state=pending", (s) => a.push(s))
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  expect(socket.sent).toEqual([{ type: "subscribe", id: "s1", path: "/v1/decisions?state=pending" }])
  socket.snapshot("s1", "d1", { items: [] })
  client.subscribe("/v1/decisions?state=pending", (s) => b.push(s))
  expect(socket.sent).toHaveLength(1)
  expect(b).toEqual([{ status: 200, digest: "d1", body: { items: [] }, exact: { items: [] } }])
  socket.snapshot("s1", "d2", { items: [1] })
  expect(a.map((s) => s.digest)).toEqual(["d1", "d2"])
  expect(b.map((s) => s.digest)).toEqual(["d1", "d2"])
})

test("an expired token reconnects at once and subscribes again; other losses back off, then report unavailable", async () => {
  const { client, sockets, timers, states, flush } = harness()
  const unsubscribe = client.subscribe("/v1/runs/run_1", () => {})
  await flush()
  sockets[0]!.emit("open")
  sockets[0]!.emit("close", { code: 4401 })
  await flush()
  expect(sockets).toHaveLength(2)
  sockets[1]!.emit("open")
  expect(sockets[1]!.sent).toEqual([{ type: "subscribe", id: "s1", path: "/v1/runs/run_1" }])
  for (let attempt = 0; attempt < 3; attempt += 1) {
    sockets.at(-1)!.emit("close", { code: 1006 })
    timers.shift()?.()
    await flush()
  }
  expect(client.state).toBe("unavailable")
  expect(states).toContain("unavailable")
  unsubscribe()
  expect(client.state).toBe("idle")
})

test("the last listener leaving unsubscribes on the wire and closes the socket", async () => {
  const { client, sockets, flush } = harness()
  const first = client.subscribe("/v1/a", () => {})
  const second = client.subscribe("/v1/b", () => {})
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  first()
  expect(socket.sent.at(-1)).toEqual({ type: "unsubscribe", id: "s1" })
  second()
  expect(socket.closed).toBe(1000)
})

test("a resubscribed path is unsubscribed before its recovery snapshot arrives", async () => {
  const { client, sockets, flush } = harness()
  const stop = client.subscribe("/v1/a", () => {})
  const keep = client.subscribe("/v1/b", () => {})
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  socket.refused("s1", "live.too_many_subscriptions", "this socket's subscriptions are full")
  socket.emit("close", { code: 4401 })
  await flush()
  const reconnected = sockets[1]!
  reconnected.emit("open")
  expect(reconnected.sent).toContainEqual({ type: "subscribe", id: "s1", path: "/v1/a" })
  stop()
  expect(reconnected.sent.at(-1)).toEqual({ type: "unsubscribe", id: "s1" })
  expect(reconnected.closed).toBeNull()
  keep()
})

test("refused frames notify per-subscription and client-level listeners, late subscribers, and skip permanently unsubscribable paths on reconnect", async () => {
  const { client, sockets, refusals, flush } = harness()
  const subA: LiveRefusal[] = []
  const subLate: LiveRefusal[] = []
  const unsubA = client.subscribe("/v1/objects/bad", () => {}, { onRefused: (r) => subA.push(r) })
  const unsubGood = client.subscribe("/v1/objects/good", () => {})
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  socket.refused("s1", "live.not_subscribable", "a subscription names one of this cell's GET routes")
  expect(subA).toEqual([{ code: "live.not_subscribable", message: "a subscription names one of this cell's GET routes" }])
  expect(client.refusal("/v1/objects/bad")).toEqual(subA[0])
  expect(refusals).toEqual([{ id: "s1", path: "/v1/objects/bad", code: "live.not_subscribable", message: "a subscription names one of this cell's GET routes" }])

  // A late subscriber to an already-refused path learns of the refusal immediately.
  const unsubLate = client.subscribe("/v1/objects/bad", () => {}, { onRefused: (r) => subLate.push(r) })
  expect(subLate).toEqual(subA)

  // Protocol refusals with id: null still reach the client-level onRefused callback.
  socket.refused(null, "live.invalid_id", "a subscription id is 1 to 64 letters, digits or _.:-")
  expect(refusals.at(-1)).toEqual({ id: null, path: null, code: "live.invalid_id", message: "a subscription id is 1 to 64 letters, digits or _.:-" })

  // On reconnect (4401), permanently unsubscribable paths are not re-sent while valid paths re-subscribe.
  socket.emit("close", { code: 4401 })
  await flush()
  const reconnected = sockets[1]!
  reconnected.emit("open")
  expect(reconnected.sent).toEqual([{ type: "subscribe", id: "s2", path: "/v1/objects/good" }])

  // Unsubscribing a refused entry does not send a spurious wire unsubscribe.
  const sentBefore = reconnected.sent.length
  unsubA()
  unsubLate()
  expect(reconnected.sent).toHaveLength(sentBefore)
  unsubGood()
})

test("LiveClient guards against frames larger than 4096 bytes so an oversize subscription cannot close the shared socket with 1009", async () => {
  const { client, sockets, flush } = harness()
  const refused: LiveRefusal[] = []
  const hugePath = `/v1/objects/commerce.PurchaseOrder:facets?filter=${"a".repeat(4200)}`
  const unsub = client.subscribe(hugePath, () => {}, { onRefused: (r) => refused.push(r) })
  await flush()
  sockets[0]!.emit("open")
  await flush()
  expect(sockets[0]!.sent).toEqual([])
  expect(refused).toHaveLength(1)
  expect(refused[0]?.code).toBe("live.not_subscribable")
  unsub()
})

test("a multibyte filter over the wire limit is refused without disrupting a healthy subscription", async () => {
  const { client, sockets, flush } = harness()
  const healthyPath = "/v1/objects/good"
  const healthy: LiveSnapshot[] = []
  const refused: LiveRefusal[] = []
  const badPath = `/v1/objects/commerce.PurchaseOrder:facets?filter=${"é".repeat(2050)}`
  const wire = JSON.stringify({ type: "subscribe", id: "s2", path: badPath })
  expect(wire.length).toBeLessThan(4096)
  expect(new TextEncoder().encode(wire).byteLength).toBeGreaterThan(4096)

  const stopHealthy = client.subscribe(healthyPath, (snapshot) => healthy.push(snapshot))
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  socket.snapshot("s1", "before", {})
  const stopBad = client.subscribe(badPath, () => {}, { onRefused: (refusal) => refused.push(refusal) })
  await flush()
  expect(socket.sent).toEqual([{ type: "subscribe", id: "s1", path: healthyPath }])
  expect(refused).toEqual([{ code: "live.not_subscribable", message: "subscription exceeds the live protocol frame limit" }])
  socket.snapshot("s1", "after", {})
  expect(healthy.map((snapshot) => snapshot.digest)).toEqual(["before", "after"])

  socket.emit("close", { code: 4401 })
  await flush()
  const reconnected = sockets[1]!
  reconnected.emit("open")
  expect(reconnected.sent).toEqual([{ type: "subscribe", id: "s1", path: healthyPath }])
  stopBad()
  stopHealthy()
})

test("same-tick subscribers to a locally refused path each receive the refusal once", async () => {
  const { client, refusals, flush } = harness()
  const path = `/v1/objects/bad?filter=${"a".repeat(4096)}`
  const first: LiveRefusal[] = []
  const second: LiveRefusal[] = []
  const stopFirst = client.subscribe(path, () => {}, { onRefused: (refusal) => first.push(refusal) })
  const stopSecond = client.subscribe(path, () => {}, { onRefused: (refusal) => second.push(refusal) })

  expect(first).toHaveLength(0)
  expect(second).toHaveLength(1)
  await flush()
  expect(first).toEqual(second)
  expect(second).toHaveLength(1)
  expect(refusals).toHaveLength(1)
  stopFirst()
  stopSecond()
})

test("losing the live connection for good tells each subscriber, so a view can offer to read again", async () => {
  const { client, sockets, timers, flush } = harness()
  const told: LiveRefusal[] = []
  const stop = client.subscribe("/v1/objects/a:facets", () => {}, { onRefused: (refusal) => told.push(refusal) })
  await flush()
  sockets[0]!.emit("open")
  for (let attempt = 0; attempt < 3; attempt += 1) {
    sockets.at(-1)!.emit("close", { code: 1006 })
    timers.shift()?.()
    await flush()
  }
  expect(client.state).toBe("unavailable")
  expect(told).toEqual([LIVE_UNAVAILABLE])
  const later: LiveRefusal[] = []
  const stopLater = client.subscribe("/v1/objects/b:facets", () => {}, { onRefused: (refusal) => later.push(refusal) })
  await flush()
  expect(later).toEqual([LIVE_UNAVAILABLE])
  stopLater()
  stop()
})

test("repeated opens closed with 1013 before the first answer exhaust the retry budget", async () => {
  const { client, sockets, timers, flush } = harness()
  const told: LiveRefusal[] = []
  const stop = client.subscribe("/v1/objects/a:facets", () => {}, { onRefused: (refusal) => told.push(refusal) })
  await flush()
  for (let attempt = 0; attempt < 3; attempt += 1) {
    const socket = sockets.at(-1)!
    socket.emit("open")
    expect(socket.sent).toEqual([{ type: "subscribe", id: "s1", path: "/v1/objects/a:facets" }])
    socket.emit("close", { code: 1013 })
    timers.shift()?.()
    await flush()
  }
  expect(client.state).toBe("unavailable")
  expect(told).toEqual([LIVE_UNAVAILABLE])
  stop()
})

test("an answer on a connection restores the full retry budget", async () => {
  const { client, sockets, timers, flush } = harness()
  const stop = client.subscribe("/v1/objects/a:facets", () => {})
  await flush()
  // Two shed accepts use two of three attempts...
  for (let attempt = 0; attempt < 2; attempt += 1) {
    sockets.at(-1)!.emit("open")
    sockets.at(-1)!.emit("close", { code: 1013 })
    timers.shift()?.()
    await flush()
  }
  // ...then the cell answers: the connection was usable, so the next losses start a fresh budget.
  sockets.at(-1)!.emit("open")
  sockets.at(-1)!.snapshot("s1", "d1", { rows: 1 })
  for (let attempt = 0; attempt < 2; attempt += 1) {
    sockets.at(-1)!.emit("close", { code: 1013 })
    timers.shift()?.()
    await flush()
  }
  expect(client.state).toBe("connecting")
  stop()
})

test("a snapshot's body is also read exactly, and a failing one carries its refusal only when it is the route's Refusal@2", async () => {
  const { client, sockets, flush } = harness()
  const seen: LiveSnapshot[] = []
  client.subscribe("/v1/objects/demo.Item/i1", (s) => seen.push(s))
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  const frame = (status: number, body: string) => socket.emit("message", { data: `{"type":"snapshot","id":"s1","status":${status},"digest":"d${seen.length}","body":${body}}` })
  // The cell sends the GET's own bytes: 28 significant digits and a decimal's scale survive in `exact`.
  frame(200, '{"version":2,"values":{"amount":1234567890123456.789012345678,"rate":100.000}}')
  expect(seen[0]!.exact).toEqual({ version: "2", values: { amount: "1234567890123456.789012345678", rate: "100.000" } })
  expect(seen[0]!.body).toEqual({ version: 2, values: { amount: 1234567890123456.789012345678, rate: 100 } })
  expect(seen[0]!.refusal).toBeUndefined()
  // A failing answer that is the route's Refusal@2 carries it, a disclosed reason's values exact.
  const refusal = '{"format":"norn/refusal@2","retryable":false,"code":"core.laws.violated","category":"precondition","message":"m","explanation":"e","reason":{"law":"L1","subject":"demo.Item/i1","values":{"total":9007199254740993}}}'
  frame(422, refusal)
  expect(seen[1]!.refusal).toMatchObject({ status: 422, code: "core.laws.violated", category: "precondition", reason: { values: { total: "9007199254740993" } } })
  // Anything less is no refusal, and so is the cell's `route.not_found`: the read's client says the route is not served.
  for (const [status, body] of [
    [403, '{"code":"authz.denied"}'],
    [403, '{"format":"norn/refusal@2","retryable":false,"reason":{},"code":"authz.denied","category":"permission","message":"m","explanation":"e"}'],
    [404, '{"format":"norn/refusal@2","retryable":false,"reason":null,"code":"route.not_found","category":"visibility","message":"m","explanation":"e"}'],
    [502, "null"],
  ] as const) {
    frame(status, body)
    expect([status, body, seen.at(-1)!.status, seen.at(-1)!.refusal]).toEqual([status, body, status, undefined])
  }
})

test("repeated 4401 closes without a frame back off and cap at unavailable instead of spinning forever", async () => {
  const { client, sockets, timers, flush } = harness()
  const told: LiveRefusal[] = []
  const stop = client.subscribe("/v1/objects/a:facets", () => {}, { onRefused: (refusal) => told.push(refusal) })
  await flush()
  // First 4401 retries immediately (routine token expiry).
  sockets[0]!.emit("open")
  sockets[0]!.emit("close", { code: 4401 })
  await flush()
  expect(sockets).toHaveLength(2)
  expect(timers).toHaveLength(0)
  // Subsequent consecutive 4401s without any server frame consume the failure budget with backoff.
  for (let attempt = 0; attempt < 3; attempt += 1) {
    sockets.at(-1)!.emit("open")
    sockets.at(-1)!.emit("close", { code: 4401 })
    if (attempt < 2) {
      expect(timers).toHaveLength(1)
      timers.shift()?.()
      await flush()
    }
  }
  expect(client.state).toBe("unavailable")
  expect(told).toEqual([LIVE_UNAVAILABLE])
  stop()
})

test("close cancels pending reconnect timers and ignores in-flight async url resolutions", async () => {
  const sockets: FakeSocket[] = []
  const timers: (() => void)[] = []
  let resolveUrl!: (url: string) => void
  let urlCalls = 0
  const client = new LiveClient({
    url: () => {
      urlCalls += 1
      return new Promise<string>((resolve) => { resolveUrl = resolve })
    },
    connect: (url) => {
      const socket = new FakeSocket(url)
      sockets.push(socket)
      return socket
    },
    schedule: (callback) => timers.push(callback),
    maxFailures: 3,
  })
  const flush = () => new Promise((resolve) => setTimeout(resolve, 0))

  // 1. close() while url() is in flight ignores the late resolution and opens no socket.
  const unsub1 = client.subscribe("/v1/a", () => {})
  expect(urlCalls).toBe(1)
  client.close()
  resolveUrl("wss://studio/api/host/v1/subscribe")
  await flush()
  expect(sockets).toHaveLength(0)
  expect(client.state).toBe("idle")
  unsub1()

  // 2. close() while a reconnect timer is queued makes firing that stale timer a no-op.
  const unsub2 = client.subscribe("/v1/b", () => {})
  resolveUrl("wss://studio/api/host/v1/subscribe")
  await flush()
  expect(sockets).toHaveLength(1)
  sockets[0]!.emit("close", { code: 1006 })
  expect(timers).toHaveLength(1)
  client.close()
  timers.shift()?.()
  await flush()
  expect(sockets).toHaveLength(1)
  expect(client.state).toBe("idle")
  unsub2()
})

test("breaking out of a live iterator unsubscribes", async () => {
  const { client, sockets, flush } = harness()
  const items = liveSubscriptionIterable(client, "/v1/decisions")
  const reading = (async () => {
    for await (const item of items) return item
  })()
  await flush()
  const socket = sockets[0]!
  socket.emit("open")
  socket.snapshot("s1", "d1", { items: [] })
  expect(await reading).toMatchObject({ kind: "snapshot", snapshot: { digest: "d1" } })
  expect(socket.sent.at(-1)).toEqual({ type: "unsubscribe", id: "s1" })
  expect(socket.closed).toBe(1000)
})
