import { Effect } from "effect"
import { LiveClient, type LiveClientRefusal, type SocketLike } from "@norn/sdk/legacy/live"

type Listener = (event: { code?: number; data?: unknown }) => void

export class FakeSocket implements SocketLike {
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

export function harness(url: () => string | Promise<string> = () => "wss://studio/api/host/v1/subscribe") {
  const sockets: FakeSocket[] = []
  const timers: (() => void)[] = []
  const states: string[] = []
  const refusals: LiveClientRefusal[] = []
  const client = new LiveClient({
    url,
    connect: (target) => { const s = new FakeSocket(target); sockets.push(s); return s },
    schedule: (callback) => timers.push(callback),
    maxFailures: 3,
    onState: (state) => states.push(state),
    onRefused: (refusal) => refusals.push(refusal),
  })
  const flush = () => Effect.runPromise(Effect.sleep(1))
  return { client, sockets, timers, states, refusals, flush }
}
