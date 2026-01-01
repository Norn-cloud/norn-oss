import { describe, expect, test } from "bun:test"
import served from "./fixtures/action-call.json"
import {
  createEffectNornClient,
  createNornClient,
  LiveClient,
  liveSubscriptionIterable,
  NornPendingError,
  NornRefusalError,
  type EffectLike,
  type Fetch,
  type SocketLike,
} from "../src/index.ts"

type MiniEffect<A, E> = EffectLike<A, E, never> & {
  readonly run: () => Promise<{ readonly ok: true; readonly value: A } | { readonly ok: false; readonly error: E }>
}

const MiniEffectApi = {
  tryPromise<A, E>(opts: {
    readonly try: (signal: AbortSignal) => Promise<A>
    readonly catch: (error: unknown) => E
  }): MiniEffect<A, E> {
    return {
      run: async () => {
        try {
          return { ok: true, value: await opts.try(new AbortController().signal) }
        } catch (err) {
          return { ok: false, error: opts.catch(err) }
        }
      },
    }
  },
  fail<E>(error: E): MiniEffect<never, E> {
    return { run: async () => ({ ok: false, error }) }
  },
  succeed<A>(value: A): MiniEffect<A, never> {
    return { run: async () => ({ ok: true, value }) }
  },
  flatMap<A, E1, B, E2>(
    self: EffectLike<A, E1, never>,
    f: (a: A) => EffectLike<B, E2, never>,
  ): MiniEffect<B, E1 | E2> {
    return {
      run: async () => {
        const res = await (self as MiniEffect<A, E1>).run()
        if (!res.ok) return res
        return (f(res.value) as MiniEffect<B, E2>).run()
      },
    }
  },
}

describe("Effect client & live-stream bridge", () => {
  test("EFFECT-BRIDGE-1: maps receipt, pending, and Refusal@2 into typed Effect channels", async () => {
    let mode: "receipt" | "pending" | "refused" = "receipt"
    const fetchStub: Fetch = async () => {
      if (mode === "receipt") return Response.json(served.committed)
      if (mode === "pending") return Response.json(served.pending, { status: 202 })
      return Response.json(served.conflict, { status: served.status.conflict })
    }

    const raw = createNornClient({
      baseUrl: "https://cell.test",
      scope: { orgId: "org_a", environmentId: "dev" },
      fetch: fetchStub,
    })
    const client = createEffectNornClient(raw, MiniEffectApi)

    const key = { idempotencyKey: "k-intent-1" }
    const r1 = await (client.call("tracking.scan.record", { scan_id: "s-1" }, key) as MiniEffect<any, any>).run()
    expect(r1.ok).toBe(true)
    if (r1.ok) expect(r1.value.kind).toBe("receipt")

    const r1Receipt = await (client.callReceipt("tracking.scan.record", { scan_id: "s-1" }, key) as MiniEffect<any, any>).run()
    expect(r1Receipt.ok).toBe(true)
    if (r1Receipt.ok) expect(r1Receipt.value.objectId).toBe(served.committed.objectId)

    mode = "pending"
    const r2 = await (client.call("tracking.scan.record", { scan_id: "s-1" }, key) as MiniEffect<any, any>).run()
    expect(r2.ok).toBe(true)
    if (r2.ok) expect(r2.value.kind).toBe("pending")

    const r2Receipt = await (client.callReceipt("tracking.scan.record", { scan_id: "s-1" }, key) as MiniEffect<any, any>).run()
    expect(r2Receipt.ok).toBe(false)
    if (!r2Receipt.ok) {
      expect(r2Receipt.error).toBeInstanceOf(NornPendingError)
      expect(r2Receipt.error._tag).toBe("NornPending")
      expect(r2Receipt.error.decision.id).toBe(served.pending.decision.id)
    }

    mode = "refused"
    const r3 = await (client.call("tracking.scan.record", { scan_id: "s-1" }, key) as MiniEffect<any, any>).run()
    expect(r3.ok).toBe(false)
    if (!r3.ok) {
      expect(r3.error).toBeInstanceOf(NornRefusalError)
      expect(r3.error._tag).toBe("NornRefusal")
      expect(r3.error.refusal.code).toBe("action.idempotency_conflict")
    }
  })

  test("EFFECT-BRIDGE-2: liveSubscriptionIterable yields snapshots and unsubscribes cleanly on break", async () => {
    const sent: unknown[] = []
    const listeners = new Map<string, Array<(ev: { code?: number; data?: unknown }) => void>>()
    let closed = false
    let readyState = 0

    const socket: SocketLike = {
      get readyState() {
        return readyState
      },
      send(data: string) {
        sent.push(JSON.parse(data))
      },
      close() {
        closed = true
      },
      addEventListener(type: string, listener: (ev: { code?: number; data?: unknown }) => void) {
        listeners.set(type, [...(listeners.get(type) ?? []), listener])
      },
    }
    const emit = (type: string, ev: { code?: number; data?: unknown } = {}) => {
      if (type === "open") readyState = 1
      for (const fn of listeners.get(type) ?? []) fn(ev)
    }

    const live = new LiveClient({
      url: () => "wss://cell.test/v1/subscribe",
      connect: () => socket,
      schedule: () => {},
    })

    const iter = liveSubscriptionIterable(live, "/v1/objects/supply.Warehouse?orgId=org_a&environmentId=dev")
    const received: unknown[] = []

    const consume = (async () => {
      for await (const item of iter) {
        received.push(item)
        if (received.length === 1) break
      }
    })()

    await new Promise((resolve) => setTimeout(resolve, 0))
    emit("open")
    const subFrame = sent.find((m) => (m as { type?: string }).type === "subscribe") as { id: string } | undefined
    expect(subFrame).toBeDefined()
    emit("message", {
      data: JSON.stringify({
        type: "snapshot",
        id: subFrame!.id,
        status: 200,
        digest: "sha256:abc",
        body: { items: [{ id: "WH-1", qty: "12.500" }] },
      }),
    })

    await consume
    expect(received.length).toBe(1)
    expect((received[0] as { kind: string }).kind).toBe("snapshot")
    expect(closed).toBe(true)
    expect(sent.some((m) => (m as { type?: string }).type === "unsubscribe")).toBe(true)
  })
})
