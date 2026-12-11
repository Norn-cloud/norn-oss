import { expect, test } from "bun:test"
import type { SocketLike } from "@norn/sdk/live"
import { createCollaborativeBinding, createLoroAdapter, createMemoryCrdtAdapter, encodeBase64Url, type SessionFrame } from "@norn/sdk/session"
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

test("SessionClient auth, offline ops, CRDT binding, presence, checkpoint, revocation, and IFC-safe telemetry", async () => {
  const socket = new MockSocket()
  const delivered: Array<{ url: string; body: string }> = []
  const capture = async (url: string, init: { readonly body: string }) => { delivered.push({ url, body: init.body }); return { ok: true } }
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
  binding.pushUpdate(docA.setMap("meta", "title", "Q4 Plan"), "op_offline_1")
  expect(binding.client.pendingOfflineOps).toBe(1)
  await binding.client.connect(); socket.emit("open")
  expect(socket.sent[0]).toEqual({ type: "auth", capability: "nses1.payload.sig" })
  socket.deliver({ type: "ack", ref_id: "auth", seq: 1, accepted: true })
  expect([binding.client.state, binding.client.pendingOfflineOps]).toEqual(["open", 0])
  expect(socket.sent[1]).toMatchObject({ type: "op", op_id: "op_offline_1" })
  binding.client.sendPresence({ cursor: { field: "body", anchor: 0, head: 4 }, typing: true })
  socket.deliver({ type: "presence", peer_id: "p2", typing: true, ttl_ms: 5000 })
  expect(presences).toHaveLength(1)
  socket.deliver({ type: "op", op_id: "op_remote_1", payload_b64: encodeBase64Url(docB.writeText("body", "Confidential text")), seq: 2 })
  expect(docA.toJSON()).toEqual({ meta: { title: "Q4 Plan" }, body: "Confidential text" })
  binding.checkpoint("doc.checkpoint", "chk_1")
  socket.deliver({ type: "checkpoint", action_id: "doc.checkpoint", idempotency_key: "chk_1", revision: 1, digest: "abc" })
  socket.deliver({ type: "revoke", principal: "u1", reason: "policy revoked", revoked_at_ms: 1234 })
  expect([binding.client.state, socket.closed, revokes.length]).toEqual(["revoked", 4403, 1])
  await telemetry.flush?.()
  expect(nornSink.snapshot().map((e) => e.event)).toEqual(["session.connected", "crdt.checkpoint"])
  const bodies = delivered.map((d) => d.body).join("\n")
  for (const secret of ["org_secret", "salary_2026", "Confidential text", "Q4 Plan"]) expect(bodies).not.toContain(secret)
  expect(bodies).toContain(hashTelemetryId("scope", "org_secret/prod"))
  expect(bodies).toContain(NORN_TELEMETRY_SCHEMA)
  let imported: Uint8Array | null = null
  const loro = createLoroAdapter({ import: (b) => { imported = b }, export: () => new Uint8Array([1, 2, 3]), version: () => ({ encode: () => new Uint8Array([9]) }), toJSON: () => ({ ok: true }) })
  loro.applyUpdate(new Uint8Array([4, 5]))
  expect([imported, loro.exportSnapshot()]).toEqual([new Uint8Array([4, 5]), new Uint8Array([1, 2, 3])])
})
