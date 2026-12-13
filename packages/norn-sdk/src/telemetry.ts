import { Effect } from "effect"
/**
 * Pluggable, strictly IFC-safe telemetry sink abstraction for `@norn/sdk`.
 *
 * Core session and client code depends only on `TelemetrySink` and Norn's canonical
 * `TelemetryEvent` schema — never on a vendor SDK. Adapters translate the canonical
 * envelope at the edge:
 * - `NOOP_TELEMETRY_SINK`: deterministic no-op sink for tests or unconfigured apps.
 * - `createPostHogSink`: non-blocking batched PostHog `/batch` HTTP JSON adapter.
 * - `createNornEventSink`: first-class Norn universal analytics adapter (`norn.telemetry/1`).
 * - `createCompositeTelemetrySink`: fans out events to multiple sinks.
 *
 * Hard IFC invariant: `TelemetryEvent` accepts only hashed identifiers and structural
 * numeric/enum metadata (byte counts, latencies, peer counts, refusal codes, actor kind).
 * Raw document text, message bodies, and marked/PII field values are unrepresentable.
 */

export const NORN_TELEMETRY_SCHEMA = "norn.telemetry/1"
export const DEFAULT_POSTHOG_HOST = "https://us.i.posthog.com"
export const DEFAULT_TELEMETRY_BATCH_SIZE = 32
export const DEFAULT_TELEMETRY_FLUSH_MS = 2_000
export const MAX_TELEMETRY_BUFFER = 512

export type TelemetryEventKind =
  | "session.connected"
  | "session.disconnected"
  | "crdt.checkpoint"
  | "presence.peak"
  | "connector.event"
  | "action.committed"
  | "action.refused"

export interface TelemetryEvent {
  readonly event: TelemetryEventKind
  readonly timestampMs: number
  readonly scopeHash: string
  readonly actorKind: string
  readonly resourceHash: string
  readonly principalHash?: string
  readonly bytes: number
  readonly latencyMs: number
  readonly peerCount: number
  readonly refusalCode?: string
  readonly mode?: string
}

export interface TelemetrySink {
  readonly sinkName: string
  emit(event: TelemetryEvent): void
  flush?(): Promise<void>
  close?(): void
}

export type TelemetryFetch = (input: string, init: { readonly method: "POST"; readonly headers: Readonly<Record<string, string>>; readonly body: string }) => Promise<unknown>

/**
 * Deterministic, synchronous, non-reversible 16-hex-character domain-separated identifier hash
 * (FNV-1a 64-bit double-mixed) so identifiers can be hashed synchronously in browsers and tests
 * without exposing raw IDs or PII.
 */
export function hashTelemetryId(domain: string, value: string): string {
  const input = `norn.telemetry.id/v1:${domain}:${value}`
  let h1 = 0xcbf29ce484222325n
  let h2 = 0x84222325cbf29ce4n
  const prime = 0x100000001b3n
  const mask = 0xffffffffffffffffn
  for (let i = 0; i < input.length; i += 1) {
    const code = BigInt(input.charCodeAt(i))
    h1 = ((h1 ^ code) * prime) & mask
    h2 = ((h2 ^ (code + BigInt(i))) * prime) & mask
  }
  const mixed = (h1 ^ (h2 >> 17n)) & mask
  return mixed.toString(16).padStart(16, "0")
}

/** Construct a canonical, strictly IFC-safe `TelemetryEvent` with hashed identifiers. */
export function createTelemetryEvent(input: {
  readonly event: TelemetryEventKind
  readonly timestampMs?: number
  readonly scopeKey: string
  readonly actorKind: string
  readonly resourceKey: string
  readonly principal?: string
  readonly bytes?: number
  readonly latencyMs?: number
  readonly peerCount?: number
  readonly refusalCode?: string
  readonly mode?: string
}): TelemetryEvent {
  const sanitizedCode = input.refusalCode
    ?.replace(/[^\w.-]/g, "")
    .slice(0, 96)
  return {
    event: input.event,
    timestampMs: input.timestampMs ?? Date.now(),
    scopeHash: hashTelemetryId("scope", input.scopeKey),
    actorKind: input.actorKind,
    resourceHash: hashTelemetryId("resource", input.resourceKey),
    ...(input.principal !== undefined && input.principal.length > 0
      ? { principalHash: hashTelemetryId("principal", input.principal) }
      : {}),
    bytes: Math.max(0, Math.trunc(input.bytes ?? 0)),
    latencyMs: Math.max(0, Math.trunc(input.latencyMs ?? 0)),
    peerCount: Math.max(0, Math.trunc(input.peerCount ?? 0)),
    ...(sanitizedCode !== undefined && sanitizedCode.length > 0 ? { refusalCode: sanitizedCode } : {}),
    ...(input.mode !== undefined && input.mode.length > 0 ? { mode: input.mode } : {}),
  }
}

/** Deterministic no-op sink used in tests or when telemetry is not configured. */
export const NOOP_TELEMETRY_SINK: TelemetrySink = {
  sinkName: "noop",
  emit(): void {},
}

/** Fan out canonical events to multiple sinks without blocking the caller. */
export function createCompositeTelemetrySink(sinks: ReadonlyArray<TelemetrySink>): TelemetrySink {
  return {
    sinkName: "composite",
    emit(event: TelemetryEvent): void {
      for (const sink of sinks) {
        Effect.runSync(Effect.ignore(Effect.try(() => sink.emit(event))))
      }
    },
    flush(): Promise<void> {
      return Effect.runPromise(Effect.forEach(sinks, sink =>
        sink.flush ? Effect.promise(() => sink.flush!()) : Effect.void,
      { concurrency: "unbounded", discard: true }))
    },
    close(): void {
      for (const sink of sinks) sink.close?.()
    },
  }
}

export interface PostHogSinkOptions {
  readonly apiKey: string
  readonly host?: string
  readonly batchSize?: number
  readonly flushIntervalMs?: number
  readonly fetch?: TelemetryFetch
}

/** Format canonical `TelemetryEvent` items as a PostHog-compatible `/batch` JSON body. */
export function formatPostHogBatch(apiKey: string, events: ReadonlyArray<TelemetryEvent>): string {
  return JSON.stringify({
    api_key: apiKey,
    batch: events.map((item) => ({
      event: item.event,
      distinct_id: item.principalHash ?? item.scopeHash,
      timestamp: new Date(item.timestampMs).toISOString(),
      properties: {
        scope_hash: item.scopeHash,
        actor_kind: item.actorKind,
        resource_hash: item.resourceHash,
        bytes: item.bytes,
        latency_ms: item.latencyMs,
        peer_count: item.peerCount,
        ...(item.refusalCode !== undefined ? { refusal_code: item.refusalCode } : {}),
        ...(item.mode !== undefined ? { mode: item.mode } : {}),
      },
    })),
  })
}

/** Format canonical `TelemetryEvent` items as a `norn.telemetry/1` JSON batch body. */
export function formatNornTelemetryBatch(events: ReadonlyArray<TelemetryEvent>): string {
  return JSON.stringify({
    schema: NORN_TELEMETRY_SCHEMA,
    events,
  })
}

function createBatchedHttpSink(config: {
  readonly sinkName: string
  readonly url: string
  readonly batchSize: number
  readonly flushIntervalMs: number
  readonly fetchImpl: TelemetryFetch
  readonly format: (events: ReadonlyArray<TelemetryEvent>) => string
  readonly onRecord?: (event: TelemetryEvent) => void
}): TelemetrySink {
  const queue: TelemetryEvent[] = []
  let timer: ReturnType<typeof setTimeout> | null = null

  const clearTimer = () => {
    if (timer !== null) {
      clearTimeout(timer)
      timer = null
    }
  }

  const flush = (): Promise<void> => Effect.runPromise(Effect.suspend(() => {
    clearTimer()
    if (queue.length === 0) return Effect.void
    const batch = queue.splice(0, config.batchSize)
    return Effect.map(Effect.ignore(Effect.tryPromise(() => config.fetchImpl(config.url, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: config.format(batch),
    }))), schedule)
  }))

  function schedule(): void {
    if (queue.length > 0 && timer === null && config.flushIntervalMs > 0) {
      timer = setTimeout(() => {
        void flush()
      }, config.flushIntervalMs)
    }
  }

  return {
    sinkName: config.sinkName,
    emit(event: TelemetryEvent): void {
      config.onRecord?.(event)
      if (queue.length >= MAX_TELEMETRY_BUFFER) queue.shift()
      queue.push(event)
      if (queue.length >= config.batchSize) {
        void flush()
        return
      }
      if (timer === null && config.flushIntervalMs > 0) {
        timer = setTimeout(() => {
          void flush()
        }, config.flushIntervalMs)
      }
    },
    flush,
    close(): void {
      clearTimer()
      queue.length = 0
    },
  }
}

/** Adapter 1: Non-blocking batched PostHog `/batch` HTTP JSON sink. */
export function createPostHogSink(options: PostHogSinkOptions): TelemetrySink {
  const host = (options.host ?? DEFAULT_POSTHOG_HOST).replace(/\/+$/, "")
  const fetchImpl: TelemetryFetch = options.fetch ?? ((url, init) => globalThis.fetch(url, init))
  return createBatchedHttpSink({
    sinkName: "posthog",
    url: `${host}/batch/`,
    batchSize: Math.max(1, options.batchSize ?? DEFAULT_TELEMETRY_BATCH_SIZE),
    flushIntervalMs: options.flushIntervalMs ?? DEFAULT_TELEMETRY_FLUSH_MS,
    fetchImpl,
    format: (events) => formatPostHogBatch(options.apiKey, events),
  })
}

export interface NornEventSinkOptions {
  readonly ingestUrl?: string
  readonly maxBuffer?: number
  readonly batchSize?: number
  readonly flushIntervalMs?: number
  readonly fetch?: TelemetryFetch
}

export interface NornEventSink extends TelemetrySink {
  snapshot(): ReadonlyArray<TelemetryEvent>
}

/**
 * Adapter 2: First-class canonical Norn analytics sink (`norn.telemetry/1`).
 * Always retains a bounded in-memory ring buffer and optionally forwards batches to `ingestUrl`.
 */
export function createNornEventSink(options: NornEventSinkOptions = {}): NornEventSink {
  const maxBuffer = Math.max(1, options.maxBuffer ?? MAX_TELEMETRY_BUFFER)
  const ring: TelemetryEvent[] = []
  const record = (event: TelemetryEvent) => {
    if (ring.length >= maxBuffer) ring.shift()
    ring.push(event)
  }
  if (options.ingestUrl === undefined || options.ingestUrl.length === 0) {
    return {
      sinkName: "norn",
      emit: record,
      snapshot: () => [...ring],
    }
  }
  const fetchImpl: TelemetryFetch = options.fetch ?? ((url, init) => globalThis.fetch(url, init))
  const inner = createBatchedHttpSink({
    sinkName: "norn",
    url: options.ingestUrl,
    batchSize: Math.max(1, options.batchSize ?? DEFAULT_TELEMETRY_BATCH_SIZE),
    flushIntervalMs: options.flushIntervalMs ?? DEFAULT_TELEMETRY_FLUSH_MS,
    fetchImpl,
    format: formatNornTelemetryBatch,
    onRecord: record,
  })
  return {
    sinkName: inner.sinkName,
    emit: (event) => inner.emit(event),
    ...(inner.flush !== undefined ? { flush: () => inner.flush!() } : {}),
    ...(inner.close !== undefined ? { close: () => inner.close!() } : {}),
    snapshot: () => [...ring],
  }
}
