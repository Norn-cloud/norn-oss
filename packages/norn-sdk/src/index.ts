/** Core IR and checker types generated from the Rust OpenAPI projection. */
import type { components } from "./generated/norn-api.ts"
export type { components } from "./generated/norn-api.ts"
export type Schemas = components["schemas"]

/** The generic governed-action client, and typed reads and writes of any route of the contract. */
export { createIntentKey, createNornClient, EMPTY_SUCCESS, FILE_MEDIA, NO_HOST_ERROR, NornUnavailable, NornUnexpectedResponse, readRefusal } from "./client.ts"
export type {
  ActionCatalog, ActionContract, ActionId, ActionInput, ActionMapShape, ActionOutput, ActionReceipt, ActionSummary,
  CallOptions, CallResult, Diagnostic, ExactDocument, Fetch, FileResult, FileRoute, GetRoute, Immutable, Intent, NornClient,
  NornClientOptions, ObjectFields, ObjectMapShape, Operation, PendingDecision, PostRoute, Refusal, RefusalCategory, RefusalReason,
  RouteArgs, RouteCall, RouteResult, Scope, Success, SuccessMedia, TraceContext, UiEffects, UntypedActions,
} from "./client.ts"

/** Scenarios: copy-on-write forks of the live cell under the live rules. */
export { scenarios } from "./scenarios.ts"
export type { DiffOptions, ForkOptions, Scenario, ScenarioDiff, ScenarioList, ScenarioProposal, Scenarios, ScenarioVisibility } from "./scenarios.ts"

/** Exact JSON: numbers kept as their source text. */
export { parseExactJson } from "./exact-json.ts"
export type { ExactJson } from "./exact-json.ts"

/** The live-read client (`norn.live.v1`). */
export { LIVE_PROTOCOL, LIVE_UNAVAILABLE, LiveClient } from "./live.ts"
export type {
  LiveClientMessage, LiveClientRefusal, LiveListener, LiveOptions, LiveRefusal, LiveServerMessage, LiveSnapshot, LiveState,
  LiveSubscribeOptions, SocketLike,
} from "./live.ts"

/** Single durable `perform` worker boundary (`norn.function/v1`). */
export {
  canonicalJson, computeOutputManifestDigest, createPerformerRegistry, defineEffectPerformer, definePerformer,
  isWellFormedDigest, MAX_RECEIPT_SUMMARY_BYTES, OUTPUT_MANIFEST_DOMAIN, PerformerError,
} from "./perform.ts"
export type {
  BlobRef, CacheOrigin, Digest, DispatchOptions, EffectExitLike, EffectLike, EffectRuntimeLike, ExecutionProvenance,
  ExhaustedResource, FailureOutcome, Fencing, FunctionInvocationEnvelope, FunctionOutcome, FunctionReceipt, OutputRef,
  Performer, PerformerContext, PerformerDispatchResult, PerformerRegistry, PerformerRegistryOptions, PerformerReturn,
  ResourceUse, RunRef, RuntimeObject, RuntimeValue, SuccessOutcome,
} from "./perform.ts"

/** Zero-dependency Effect v4 client & live-stream bridge. */
export { createEffectNornClient, liveSubscriptionIterable, NornPendingError, NornRefusalError } from "./effect-bridge.ts"
export type {
  EffectAdapter, EffectCallSuccess, EffectCatalogSuccess, EffectDocumentSuccess, EffectFileSuccess, EffectNornClient,
  LiveStreamItem, NornEffectError,
} from "./effect-bridge.ts"
