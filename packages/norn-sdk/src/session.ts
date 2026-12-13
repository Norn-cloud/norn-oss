import { Effect, Option, Schema } from "effect"
/**
 * Universal governed `SessionActor` TypeScript client (`norn.session.v1`), pluggable
 * CRDT adapter (`CrdtDocAdapter` + `createLoroAdapter` + `createMemoryCrdtAdapter`),
 * ephemeral presence, offline-first op queuing, and semantic checkpointing.
 */

import type { SocketLike } from "./live.ts"
import {
  NOOP_TELEMETRY_SINK,
  createTelemetryEvent,
  type TelemetrySink,
} from "./telemetry.ts"

const decodeFrame = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Record(Schema.String, Schema.Unknown)))

export const SESSION_PROTOCOL = "norn.session.v1"
export const MAX_SESSION_FRAME_BYTES = 256 * 1024
export const MAX_OFFLINE_QUEUE = 512

export type SessionKind = "crdt" | "presence" | "connector" | "stream"
export type SessionMode = "read" | "write" | "admin"
export type SessionConnectionState = "idle" | "connecting" | "authenticating" | "open" | "revoked" | "closed"

export interface PresenceCursor {
  readonly field: string
  readonly anchor: number
  readonly head: number
}

export type SessionFrame =
  | { readonly type: "auth"; readonly capability: string }
  | { readonly type: "sync"; readonly state_vector_b64: string; readonly update_b64?: string; readonly seq: number }
  | { readonly type: "op"; readonly op_id: string; readonly payload_b64: string; readonly seq: number }
  | {
      readonly type: "presence"
      readonly peer_id: string
      readonly cursor?: PresenceCursor
      readonly typing?: boolean
      readonly state?: unknown
      readonly ttl_ms?: number
    }
  | {
      readonly type: "checkpoint"
      readonly action_id: string
      readonly idempotency_key: string
      readonly revision: number
      readonly digest: string
    }
  | { readonly type: "revoke"; readonly principal: string; readonly reason: string; readonly revoked_at_ms: number }
  | { readonly type: "ack"; readonly ref_id: string; readonly seq: number; readonly accepted: boolean }
  | { readonly type: "error"; readonly code: string; readonly message: string; readonly retryable: boolean }

/** Minimal duck-typed subset of `loro-crdt`'s `LoroDoc` for zero-dependency binding. */
export interface LoroDocLike {
  import(bytes: Uint8Array): unknown
  export(mode: { readonly mode: "snapshot" } | { readonly mode: "update"; readonly from?: unknown }): Uint8Array
  version(): { encode(): Uint8Array }
  toJSON(): unknown
}

/** Pluggable client-side CRDT adapter compatible with Loro, Yjs, or custom drivers. */
export interface CrdtDocAdapter {
  readonly driverName: string
  applyUpdate(bytes: Uint8Array): void
  encodeStateVector(): Uint8Array
  exportUpdateSince?(remoteStateVector?: Uint8Array): Uint8Array
  exportSnapshot(): Uint8Array
  toJSON(): unknown
}

/** Bind a `loro-crdt` `LoroDoc` instance directly to `SessionClient`. */
export function createLoroAdapter(doc: LoroDocLike): CrdtDocAdapter {
  return {
    driverName: "loro",
    applyUpdate(bytes: Uint8Array): void {
      doc.import(bytes)
    },
    encodeStateVector(): Uint8Array {
      return doc.version().encode()
    },
    exportUpdateSince(): Uint8Array {
      return doc.export({ mode: "update" })
    },
    exportSnapshot(): Uint8Array {
      return doc.export({ mode: "snapshot" })
    },
    toJSON(): unknown {
      return doc.toJSON()
    },
  }
}

export interface MemoryCrdtOp {
  readonly peerId: number
  readonly counter: number
  readonly lamport: number
  readonly kind:
    | { readonly container: "map_set"; readonly name: string; readonly key: string; readonly value: unknown }
    | { readonly container: "text_write"; readonly name: string; readonly index?: number; readonly delete_len?: number; readonly insert: string }
    | { readonly container: "list_set"; readonly name: string; readonly item_id: string; readonly value: unknown }
    | { readonly container: "tree_move"; readonly name: string; readonly node_id: string; readonly parent_id?: string | null; readonly meta?: unknown }
}

export interface MemoryCrdtAdapter extends CrdtDocAdapter {
  setMap(container: string, key: string, value: unknown): Uint8Array
  writeText(container: string, text: string): Uint8Array
}

const MAGIC = new Uint8Array([0x4e, 0x4c, 0x52, 0x31])
const textEncoder = new TextEncoder()
const textDecoder = new TextDecoder()

/** Lightweight zero-dependency CRDT adapter wire-compatible with Rust `LoroWireDriver` (`NLR1`). */
export function createMemoryCrdtAdapter(peerId = 1): MemoryCrdtAdapter {
  const ops = new Map<string, MemoryCrdtOp>()
  const frontier = new Map<number, number>()
  let counter = 0
  let lamport = 0

  const encodeEnvelope = (list: ReadonlyArray<MemoryCrdtOp>): Uint8Array => {
    const json = textEncoder.encode(JSON.stringify({ version: 1, ops: list }))
    const out = new Uint8Array(MAGIC.length + json.length)
    out.set(MAGIC, 0)
    out.set(json, MAGIC.length)
    return out
  }

  const applyOp = (op: MemoryCrdtOp) => {
    const k = `${op.peerId}:${op.counter}`
    if (ops.has(k)) return
    ops.set(k, op)
    const prev = frontier.get(op.peerId) ?? 0
    if (op.counter > prev) frontier.set(op.peerId, op.counter)
    if (op.lamport > lamport) lamport = op.lamport
  }

  return {
    driverName: "loro-wire",
    applyUpdate(bytes: Uint8Array): void {
      if (
        bytes.length < MAGIC.length ||
        bytes[0] !== MAGIC[0] ||
        bytes[1] !== MAGIC[1] ||
        bytes[2] !== MAGIC[2] ||
        bytes[3] !== MAGIC[3]
      ) {
        return
      }
      const payload = textDecoder.decode(bytes.subarray(MAGIC.length))
      const parsed = JSON.parse(payload) as { readonly version?: number; readonly ops?: ReadonlyArray<MemoryCrdtOp> }
      if (parsed.version !== 1 || !Array.isArray(parsed.ops)) return
      for (const op of parsed.ops) applyOp(op)
    },
    encodeStateVector(): Uint8Array {
      const entries: Record<string, number> = {}
      for (const [peer, seq] of frontier.entries()) entries[String(peer)] = seq
      const json = textEncoder.encode(JSON.stringify({ version: 1, frontier: entries }))
      const out = new Uint8Array(MAGIC.length + json.length)
      out.set(MAGIC, 0)
      out.set(json, MAGIC.length)
      return out
    },
    exportSnapshot(): Uint8Array {
      return encodeEnvelope([...ops.values()])
    },
    setMap(container: string, key: string, value: unknown): Uint8Array {
      counter += 1
      lamport += 1
      const op: MemoryCrdtOp = {
        peerId,
        counter,
        lamport,
        kind: { container: "map_set", name: container, key, value },
      }
      applyOp(op)
      return encodeEnvelope([op])
    },
    writeText(container: string, text: string): Uint8Array {
      counter += 1
      lamport += 1
      const op: MemoryCrdtOp = {
        peerId,
        counter,
        lamport,
        kind: { container: "text_write", name: container, insert: text },
      }
      applyOp(op)
      return encodeEnvelope([op])
    },
    toJSON(): unknown {
      const sorted = [...ops.values()].sort(
        (a, b) => a.lamport - b.lamport || a.peerId - b.peerId || a.counter - b.counter,
      )
      const root = Object.create(null) as Record<string, unknown>
      for (const op of sorted) {
        if (op.kind.container === "map_set") {
          const existing = root[op.kind.name]
          const map =
            existing !== undefined && existing !== null && typeof existing === "object"
              ? (existing as Record<string, unknown>)
              : (Object.create(null) as Record<string, unknown>)
          if (op.kind.value === null || op.kind.value === undefined) delete map[op.kind.key]
          else map[op.kind.key] = op.kind.value
          root[op.kind.name] = map
        } else if (op.kind.container === "text_write") {
          root[op.kind.name] = op.kind.insert
        }
      }
      return root
    },
  }
}

export function encodeBase64Url(bytes: Uint8Array): string {
  let binary = ""
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i] ?? 0)
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "")
}

export function decodeBase64Url(encoded: string): Uint8Array {
  const padded = encoded.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (encoded.length % 4)) % 4)
  const binary = atob(padded)
  const out = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i)
  }
  return out
}

export interface SessionClientOptions {
  readonly url: string
  readonly kind: SessionKind
  readonly scopeKey: string
  readonly resourceKey: string
  /** Returns a fresh `CellActor`-minted signed session capability (`nses1...`). */
  readonly capability: () => string | Promise<string>
  readonly connect?: (url: string) => SocketLike
  readonly telemetry?: TelemetrySink
  readonly onState?: (state: SessionConnectionState) => void
  readonly onOp?: (op: { readonly opId: string; readonly payload: Uint8Array; readonly seq: number }) => void
  readonly onSync?: (sync: { readonly stateVector: Uint8Array; readonly update?: Uint8Array; readonly seq: number }) => void
  readonly onPresence?: (presence: Extract<SessionFrame, { readonly type: "presence" }>) => void
  readonly onCheckpoint?: (checkpoint: Extract<SessionFrame, { readonly type: "checkpoint" }>) => void
  readonly onRevoke?: (revoke: Extract<SessionFrame, { readonly type: "revoke" }>) => void
  readonly onAck?: (ack: Extract<SessionFrame, { readonly type: "ack" }>) => void
  readonly onError?: (error: Extract<SessionFrame, { readonly type: "error" }>) => void
}

const WS_OPEN = 1

/**
 * Governed WebSocket client for `SessionActor` (`norn.session.v1`):
 * handles capability auth, offline-first op queuing, presence broadcasting,
 * live revocation teardown, and pluggable IFC-safe telemetry.
 */
export class SessionClient {
  readonly #options: SessionClientOptions
  readonly #telemetry: TelemetrySink
  readonly #offlineOps: Array<{ readonly opId: string; readonly payloadB64: string }> = []
  #socket: SocketLike | null = null
  #state: SessionConnectionState = "idle"
  #seq = 0
  #opCounter = 0

  constructor(options: SessionClientOptions) {
    this.#options = options
    this.#telemetry = options.telemetry ?? NOOP_TELEMETRY_SINK
  }

  get state(): SessionConnectionState {
    return this.#state
  }

  get seq(): number {
    return this.#seq
  }

  get pendingOfflineOps(): number {
    return this.#offlineOps.length
  }

  connect(): Promise<void> {
    return Effect.runPromise(Effect.suspend(() => {
      if (this.#state === "revoked" || this.#socket !== null) return Effect.void
      this.#setState("connecting")
      return Effect.map(Effect.promise(() => Promise.resolve(this.#options.capability())), capability => this.#open(capability))
    }))
  }

  #open(capability: string): void {
    const currentState = this.state
    if (currentState === "closed" || currentState === "revoked" || this.#socket !== null) return
    const opener = this.#options.connect ?? ((target: string) => new WebSocket(target, SESSION_PROTOCOL) as unknown as SocketLike)
    const socket = opener(this.#options.url)
    this.#socket = socket

    socket.addEventListener("open", () => {
      if (this.#socket !== socket) return
      this.#setState("authenticating")
      this.#sendRaw({ type: "auth", capability })
    })

    socket.addEventListener("message", (event) => {
      if (this.#socket !== socket || typeof event.data !== "string") return
      const frame = decodeFrame(event.data)
      if (Option.isSome(frame)) this.#handleFrame(frame.value as SessionFrame)
    })

    socket.addEventListener("close", (event) => {
      if (this.#socket !== socket) return
      this.#socket = null
      const code = event.code ?? 1006
      if (code === 4403) {
        this.#setState("revoked")
      } else if (this.#state !== "closed" && this.#state !== "revoked") {
        this.#setState("idle")
      }
      this.#telemetry.emit(
        createTelemetryEvent({
          event: "session.disconnected",
          scopeKey: this.#options.scopeKey,
          actorKind: this.#options.kind,
          resourceKey: this.#options.resourceKey,
          ...(code === 4403 ? { refusalCode: "session.revoked" } : {}),
        }),
      )
    })
  }

  /** Request a delta sync from `SessionActor` given a client state vector or stream sequence. */
  sync(stateVector?: Uint8Array, sinceSeq = this.#seq): void {
    const sv = stateVector !== undefined ? encodeBase64Url(stateVector) : ""
    this.#sendRaw({ type: "sync", state_vector_b64: sv, seq: sinceSeq })
  }

  /** Submit a CRDT op, connector event, or stream chunk. Queues offline until `open`. */
  sendOp(payload: Uint8Array, opId?: string): string {
    const id = opId ?? `op_${++this.#opCounter}_${Date.now()}`
    const payloadB64 = encodeBase64Url(payload)
    if (this.#state === "open" && this.#socket?.readyState === WS_OPEN) {
      this.#sendRaw({ type: "op", op_id: id, payload_b64: payloadB64, seq: 0 })
    } else if (this.#offlineOps.length < MAX_OFFLINE_QUEUE) {
      this.#offlineOps.push({ opId: id, payloadB64 })
    }
    return id
  }

  /** Broadcast ephemeral RAM-only presence, cursor, or typing state. */
  sendPresence(update: {
    readonly cursor?: PresenceCursor
    readonly typing?: boolean
    readonly state?: unknown
    readonly ttlMs?: number
  }): void {
    if (this.#state !== "open" || this.#socket?.readyState !== WS_OPEN) return
    this.#sendRaw({
      type: "presence",
      peer_id: "",
      ...(update.cursor !== undefined ? { cursor: update.cursor } : {}),
      ...(update.typing !== undefined ? { typing: update.typing } : {}),
      ...(update.state !== undefined ? { state: update.state } : {}),
      ...(update.ttlMs !== undefined ? { ttl_ms: update.ttlMs } : {}),
    })
  }

  /** Request a semantic checkpoint from `SessionActor` to `CellActor`. */
  checkpoint(actionId: string, idempotencyKey: string): void {
    this.#sendRaw({
      type: "checkpoint",
      action_id: actionId,
      idempotency_key: idempotencyKey,
      revision: 0,
      digest: "",
    })
  }

  close(): void {
    const socket = this.#socket
    this.#socket = null
    this.#setState("closed")
    socket?.close(1000, "client closed")
  }

  #setState(next: SessionConnectionState): void {
    if (this.#state === next) return
    this.#state = next
    this.#options.onState?.(next)
  }

  #sendRaw(frame: SessionFrame): void {
    if (this.#socket?.readyState !== WS_OPEN) return
    const wire = JSON.stringify(frame)
    if (textEncoder.encode(wire).byteLength > MAX_SESSION_FRAME_BYTES) return
    this.#socket.send(wire)
  }

  #flushOfflineOps(): void {
    if (this.#state !== "open" || this.#socket?.readyState !== WS_OPEN) return
    while (this.#offlineOps.length > 0) {
      const next = this.#offlineOps.shift()
      if (next !== undefined) {
        this.#sendRaw({ type: "op", op_id: next.opId, payload_b64: next.payloadB64, seq: 0 })
      }
    }
  }

  #handleFrame(frame: SessionFrame): void {
    switch (frame.type) {
      case "ack": {
        if (frame.seq > this.#seq) this.#seq = frame.seq
        if (frame.ref_id === "auth" && frame.accepted) {
          this.#setState("open")
          this.#telemetry.emit(
            createTelemetryEvent({
              event: "session.connected",
              scopeKey: this.#options.scopeKey,
              actorKind: this.#options.kind,
              resourceKey: this.#options.resourceKey,
            }),
          )
          this.#flushOfflineOps()
        }
        this.#options.onAck?.(frame)
        break
      }
      case "sync": {
        if (frame.seq > this.#seq) this.#seq = frame.seq
        Effect.runSync(Effect.ignore(Effect.try(() => {
          const stateVector = frame.state_vector_b64.length > 0 ? decodeBase64Url(frame.state_vector_b64) : new Uint8Array(0)
          const update = frame.update_b64 !== undefined && frame.update_b64.length > 0 ? decodeBase64Url(frame.update_b64) : undefined
          this.#options.onSync?.({ stateVector, ...(update !== undefined ? { update } : {}), seq: frame.seq })
        })))
        break
      }
      case "op": {
        if (frame.seq > this.#seq) this.#seq = frame.seq
        Effect.runSync(Effect.ignore(Effect.try(() => {
          const payload = decodeBase64Url(frame.payload_b64)
          this.#options.onOp?.({ opId: frame.op_id, payload, seq: frame.seq })
        })))
        break
      }
      case "presence": {
        this.#options.onPresence?.(frame)
        break
      }
      case "checkpoint": {
        this.#telemetry.emit(
          createTelemetryEvent({
            event: "crdt.checkpoint",
            scopeKey: this.#options.scopeKey,
            actorKind: this.#options.kind,
            resourceKey: this.#options.resourceKey,
          }),
        )
        this.#options.onCheckpoint?.(frame)
        break
      }
      case "revoke": {
        this.#setState("revoked")
        this.#options.onRevoke?.(frame)
        this.#socket?.close(4403, frame.reason)
        this.#socket = null
        break
      }
      case "error": {
        this.#telemetry.emit(
          createTelemetryEvent({
            event: "action.refused",
            scopeKey: this.#options.scopeKey,
            actorKind: this.#options.kind,
            resourceKey: this.#options.resourceKey,
            refusalCode: frame.code,
          }),
        )
        this.#options.onError?.(frame)
        break
      }
      case "auth":
        break
    }
  }
}

/** Create a governed `SessionClient` connected to a Rivet `SessionActor`. */
export function createSessionClient(options: SessionClientOptions): SessionClient {
  return new SessionClient(options)
}

export interface CollaborativeBinding {
  readonly client: SessionClient
  readonly doc: CrdtDocAdapter
  /** Push a local binary CRDT update (queues offline automatically until authenticated). */
  pushUpdate(update: Uint8Array, opId?: string): string
  /** Request delta sync using the CRDT document's current state vector. */
  requestSync(): void
  /** Commit a semantic checkpoint to `CellActor` with a stable idempotency key. */
  checkpoint(actionId: string, idempotencyKey: string): void
  /** Tear down the session socket cleanly. */
  close(): void
}

/**
 * Bind a `CrdtDocAdapter` (e.g. `createLoroAdapter(new LoroDoc())`) to a `SessionClient`
 * for offline-first collaborative sync + presence + semantic checkpointing.
 */
export function createCollaborativeBinding(options: {
  readonly doc: CrdtDocAdapter
  readonly session: Omit<SessionClientOptions, "kind" | "onOp" | "onSync">
  readonly onRemoteChange?: (snapshot: unknown) => void
}): CollaborativeBinding {
  const client = createSessionClient({
    ...options.session,
    kind: "crdt",
    onSync: ({ update }) => {
      if (update !== undefined && update.byteLength > 0) {
        options.doc.applyUpdate(update)
        options.onRemoteChange?.(options.doc.toJSON())
      }
    },
    onOp: ({ payload }) => {
      options.doc.applyUpdate(payload)
      options.onRemoteChange?.(options.doc.toJSON())
    },
  })
  return {
    client,
    doc: options.doc,
    pushUpdate: (update, opId) => client.sendOp(update, opId),
    requestSync: () => client.sync(options.doc.encodeStateVector()),
    checkpoint: (actionId, idempotencyKey) => client.checkpoint(actionId, idempotencyKey),
    close: () => client.close(),
  }
}
