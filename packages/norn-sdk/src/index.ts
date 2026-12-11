export type { components, paths, Schemas } from "./schema.ts"

/** The generic governed-action client, and typed reads and writes of any route of the contract. */
export { createIntentKey, createNornClient, EMPTY_SUCCESS, FILE_MEDIA, NO_HOST_ERROR, NornUnavailable, NornUnexpectedResponse, readRefusal } from "./client.ts"
export type {
  ActionCatalog, ActionContract, ActionId, ActionInput, ActionMapShape, ActionOutput, ActionReceipt, ActionSummary,
  CallOptions, CallResult, DeleteRoute, Diagnostic, ExactDocument, Fetch, FileResult, FileRoute, GetRoute, Immutable, Intent, IntentOptions, NornClient, NornDefinitions,
  NornClientOptions, ObjectFields, ObjectMapShape, Operation, PendingDecision, PostRoute, PutRoute, Refusal, RefusalCategory, RefusalReason,
  RouteArgs, RouteCall, RouteResult, Scope, Success, SuccessMedia, TraceContext, UiEffects, UntypedActions, UntypedObjects,
} from "./client.ts"

export type { DecisionListOptions, Decisions, ObjectFilter, ObjectQueryOptions, ObjectRecord, Objects, QuestionInput, Questions, ReadOptions } from "./resources.ts"

/** Scenarios: copy-on-write forks of the live cell under the live rules. */
export { scenarios } from "./scenarios.ts"
export type { DiffOptions, ForkOptions, Scenario, ScenarioDiff, ScenarioList, ScenarioProposal, Scenarios, ScenarioVisibility } from "./scenarios.ts"

/** Exact JSON: numbers kept as their source text. */
export { parseExactJson } from "./exact-json.ts"
export type { ExactJson } from "./exact-json.ts"

/** The live-read client (`norn.live.v1`). */
export { LIVE_PROTOCOL, LIVE_UNAVAILABLE, LiveClient, liveSubscriptionIterable } from "./live.ts"
export type {
  LiveClientMessage, LiveClientRefusal, LiveListener, LiveOptions, LiveRefusal, LiveServerMessage, LiveSnapshot, LiveState, LiveStreamItem,
  LiveSubscribeOptions, SocketLike,
} from "./live.ts"

/** Single durable `perform` worker boundary (`norn.function/v1`). */
export * from "./perform.ts"

/** Zero-dependency Effect v4 client & live-stream bridge. */
export { createEffectNornClient, NornPendingError, NornRefusalError } from "./effect-bridge.ts"
export type {
  EffectAdapter, EffectCallSuccess, EffectCatalogSuccess, EffectDocumentSuccess, EffectFileSuccess, EffectNornClient,
  NornEffectError,
} from "./effect-bridge.ts"

/** Universal governed `SessionActor` client (`norn.session.v1`) and Loro CRDT adapter. */
export {
  createCollaborativeBinding, createLoroAdapter, createMemoryCrdtAdapter, createSessionClient, decodeBase64Url, encodeBase64Url,
  MAX_OFFLINE_QUEUE, MAX_SESSION_FRAME_BYTES, SESSION_PROTOCOL, SessionClient,
} from "./session.ts"
export type {
  CollaborativeBinding, CrdtDocAdapter, LoroDocLike, MemoryCrdtAdapter, MemoryCrdtOp, PresenceCursor, SessionClientOptions,
  SessionConnectionState, SessionFrame, SessionKind, SessionMode,
} from "./session.ts"

/** Pluggable, strictly IFC-safe telemetry sinks (`PostHogSink`, `NornEventSink`, `NoopTelemetrySink`). */
export {
  createCompositeTelemetrySink, createNornEventSink, createPostHogSink, createTelemetryEvent, DEFAULT_POSTHOG_HOST,
  DEFAULT_TELEMETRY_BATCH_SIZE, DEFAULT_TELEMETRY_FLUSH_MS, formatNornTelemetryBatch, formatPostHogBatch, hashTelemetryId,
  MAX_TELEMETRY_BUFFER, NOOP_TELEMETRY_SINK, NORN_TELEMETRY_SCHEMA,
} from "./telemetry.ts"
export type {
  NornEventSink, NornEventSinkOptions, PostHogSinkOptions, TelemetryEvent, TelemetryEventKind, TelemetryFetch, TelemetrySink,
} from "./telemetry.ts"
