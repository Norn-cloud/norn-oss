import { test } from "bun:test"
import assert from "node:assert/strict"
import { Arbitrary, Effect, between, checkProperty, matching } from "../../../tools/norn-ts/test/property.ts"
import type { SocketLike } from "@norn/sdk/legacy/live"
import { createCollaborativeBinding, createMemoryCrdtAdapter, encodeBase64Url, type SessionFrame } from "@norn/sdk/session"
import { createCompositeTelemetrySink, createNornEventSink, createPostHogSink, hashTelemetryId, NORN_TELEMETRY_SCHEMA } from "@norn/sdk/telemetry"

type Listener = (event: { readonly code?: number; readonly data?: unknown }) => void
class MockSocket implements SocketLike {
  readyState = 0; readonly sent: SessionFrame[] = []; readonly listeners = new Map<string, Listener[]>(); closed: number | null = null
  send(data: string) { this.sent.push(JSON.parse(data) as SessionFrame) }
  close(code = 1000) { this.closed = code }
  addEventListener(type: string, listener: Listener) { this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener]) }
  emit(type: string, event: { readonly code?: number; readonly data?: unknown } = {}) {
    if (type === "open") this.readyState = 1
    for (const l of this.listeners.get(type) ?? []) l(event)
  }
  deliver(frame: SessionFrame) { this.emit("message", { data: JSON.stringify(frame) }) }
}

test("auth gates offline operations and telemetry excludes every private field", () => Effect.runPromise(checkProperty(
  "queued operations wait for auth and no private scope, resource or content reaches telemetry",
  Arbitrary.all({ count: between(0, 12), title: matching(/^[A-Z][a-z]{2,8} [A-Z0-9][a-z0-9]{2,8}$/), text: matching(/^[A-Z][a-z]{3,10} [a-z]{3,10} [a-z]{3,10}$/) }),
  ({ count, title, text }) => Effect.gen(function* () {
  const socket = new MockSocket()
  const delivered: Array<{ url: string; body: string }> = []
  const capture = (url: string, init: { readonly body: string }) => Promise.resolve().then(() => { delivered.push({ url, body: init.body }); return { ok: true } })
  const posthog = createPostHogSink({ apiKey: "phc_test", host: "https://ingest.example", batchSize: 1, flushIntervalMs: 0, fetch: capture })
  const nornSink = createNornEventSink({ ingestUrl: "https://analytics.norn.example/v1/telemetry", batchSize: 1, flushIntervalMs: 0, fetch: capture })
  const telemetry = createCompositeTelemetrySink([posthog, nornSink])
  const [docA, docB] = [createMemoryCrdtAdapter(1), createMemoryCrdtAdapter(2)]
  const presences: SessionFrame[] = []; const revokes: SessionFrame[] = []
  const binding = createCollaborativeBinding({
    doc: docA,
    session: {
      url: "wss://host/v1/sessions/crdt/doc:salary_2026?orgId=org_secret&environmentId=prod",
      scopeKey: "org_secret/prod", resourceKey: "doc:salary_2026", capability: () => "nses1.payload.sig",
      connect: () => socket, telemetry, onPresence: (p) => presences.push(p), onRevoke: (r) => revokes.push(r),
    },
  })
  for (let i = 0; i < count; i++) binding.pushUpdate(docA.setMap("meta", "title", title), "op_" + i)
  assert.equal(binding.client.pendingOfflineOps, count)
  yield* Effect.promise(() => binding.client.connect())
  socket.emit("open")
  assert.deepEqual(socket.sent, [{ type: "auth", capability: "nses1.payload.sig" }])
  socket.deliver({ type: "ack", ref_id: "auth", seq: 1, accepted: true })
  assert.deepEqual([binding.client.state, binding.client.pendingOfflineOps], ["open", 0])
  binding.client.sendPresence({ cursor: { field: "body", anchor: 0, head: 4 }, typing: true })
  socket.deliver({ type: "presence", peer_id: "p2", typing: true, ttl_ms: 5000 })
  assert.equal(presences?.length, 1)
  socket.deliver({ type: "op", op_id: "op_remote_1", payload_b64: encodeBase64Url(docB.writeText("body", text)), seq: 2 })
  assert.deepEqual(JSON.parse(JSON.stringify(docA.toJSON())), { ...(count ? { meta: { title } } : {}), body: text })
  assert.deepEqual(socket.sent.filter(f => f.type === "op").map(f => f.op_id), Array.from({ length: count }, (_, i) => "op_" + i))
  binding.checkpoint("doc.checkpoint", "chk_1")
  socket.deliver({ type: "checkpoint", action_id: "doc.checkpoint", idempotency_key: "chk_1", revision: 1, digest: "abc" })
  socket.deliver({ type: "revoke", principal: "u1", reason: "policy revoked", revoked_at_ms: 1234 })
  assert.deepEqual([binding.client.state, socket.closed, revokes.length], ["revoked", 4403, 1])
  if (telemetry.flush) yield* Effect.promise(() => telemetry.flush!())
  assert.deepEqual(nornSink.snapshot().map((e) => e.event), ["session.connected", "crdt.checkpoint"])
  const bodies = delivered.map((d) => d.body).join("\n")
  for (const secret of ["org_secret", "salary_2026", text, ...(count ? [title] : [])]) assert(!bodies.includes(secret))
  assert(bodies.includes(hashTelemetryId("scope", "org_secret/prod")))
  assert(bodies.includes(NORN_TELEMETRY_SCHEMA))
}),
  { runs: 25 },
)))
