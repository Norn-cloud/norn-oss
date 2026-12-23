export type { components, paths, Schemas } from "./legacy/schema.ts"

export { createIntentKey, createNornClient, EMPTY_SUCCESS, FILE_MEDIA, NO_HOST_ERROR, NornUnavailable, NornUnexpectedResponse, readRefusal } from "./client.ts"
export type {
  ActionCatalog, ActionContract, ActionId, ActionInput, ActionMapShape, ActionOutput, ActionReceipt, ActionSummary,
  CallOptions, CallResult, DeleteRoute, Diagnostic, ExactDocument, Fetch, FileResult, FileRoute, GetRoute, Immutable, Intent, IntentOptions, NornClient, NornDefinitions,
  NornClientOptions, ObjectFields, ObjectMapShape, Operation, PendingDecision, PostRoute, PutRoute, Refusal, RefusalCategory, RefusalReason,
  RouteArgs, RouteCall, RouteResult, Scope, Success, SuccessMedia, TraceContext, UiEffects, UntypedActions, UntypedObjects,
} from "./client.ts"

export type { DecisionListOptions, Decisions, ObjectFilter, ObjectQueryOptions, ObjectRecord, Objects, QuestionInput, Questions, ReadOptions } from "./resources.ts"

export { scenarios } from "./scenarios.ts"
export type { DiffOptions, ForkOptions, Scenario, ScenarioDiff, ScenarioList, ScenarioProposal, Scenarios, ScenarioVisibility } from "./scenarios.ts"

export { parseExactJson } from "./exact-json.ts"
export type { ExactJson } from "./exact-json.ts"

export { LIVE_CHANGES_PROTOCOL, LIVE_PROTOCOL, LIVE_UNAVAILABLE, LiveClient } from "./live.ts"
export { liveSubscriptionIterable } from "./live-iterable.ts"
export type { LiveStreamItem } from "./live-iterable.ts"
export type {
  LiveAccess, LiveChangesClientMessage, LiveClientMessage, LiveClientRefusal, LiveListener, LiveOptions, LivePoint, LiveRefusal, LiveServerMessage, LiveSnapshot, LiveState,
  LiveSubscribeOptions, SocketLike,
} from "./live.ts"

export * from "./perform.ts"

export { createEffectNornClient, NornPendingError, NornRefusalError } from "./effect-bridge.ts"
export type {
  EffectAdapter, EffectCallSuccess, EffectCatalogSuccess, EffectDocumentSuccess, EffectFileSuccess, EffectNornClient,
  NornEffectError,
} from "./effect-bridge.ts"

export {
  createCollaborativeBinding, createLoroAdapter, createMemoryCrdtAdapter, createSessionClient, decodeBase64Url, encodeBase64Url,
  MAX_OFFLINE_QUEUE, MAX_SESSION_FRAME_BYTES, SESSION_PROTOCOL, SessionClient,
} from "./session.ts"
export type {
  CollaborativeBinding, CrdtDocAdapter, LoroDocLike, MemoryCrdtAdapter, MemoryCrdtOp, PresenceCursor, SessionClientOptions,
  SessionConnectionState, SessionFrame, SessionKind, SessionMode,
} from "./session.ts"

export {
  createCompositeTelemetrySink, createNornEventSink, createPostHogSink, createTelemetryEvent, DEFAULT_POSTHOG_HOST,
  DEFAULT_TELEMETRY_BATCH_SIZE, DEFAULT_TELEMETRY_FLUSH_MS, formatNornTelemetryBatch, formatPostHogBatch, hashTelemetryId,
  MAX_TELEMETRY_BUFFER, NOOP_TELEMETRY_SINK, NORN_TELEMETRY_SCHEMA,
} from "./telemetry.ts"
export type {
  NornEventSink, NornEventSinkOptions, PostHogSinkOptions, TelemetryEvent, TelemetryEventKind, TelemetryFetch, TelemetrySink,
} from "./telemetry.ts"
