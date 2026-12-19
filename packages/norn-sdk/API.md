# @norn/sdk API

Generated from package exports and TypeScript declarations with `bun tools/lint/api.mjs --write`.

## `@norn/sdk`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`ActionCatalog`](src/client.ts#L89) | TypeAlias | — |
| [`ActionContract`](src/client.ts#L21) | Interface | Required fields: `input`, `output`. |
| [`ActionId`](src/client.ts#L40) | TypeAlias | `` keyof M & string `` |
| [`ActionInput`](src/client.ts#L41) | TypeAlias | `` M[A] extends ActionContract ? M[A]["input"] : never `` |
| [`ActionMapShape`](src/client.ts#L26) | TypeAlias | `` { readonly [A in keyof M]: ActionContract } `` |
| [`ActionOutput`](src/client.ts#L42) | TypeAlias | `` M[A] extends ActionContract ? M[A]["output"] : never `` |
| [`ActionReceipt`](src/client.ts#L53) | TypeAlias | Uses `ActionReceipt` from `Wire`. |
| [`ActionSummary`](src/client.ts#L49) | TypeAlias | Uses `NornActionSummary` from `Wire`. |
| [`BlobRef`](src/perform.ts#L23) | Interface | Required fields: `digest`, `mediaType`, `sizeBytes`. |
| [`CacheOrigin`](src/perform.ts#L98) | TypeAlias | `` \| { readonly miss: Record<string, never> } \| { readonly hit: { readonly actionKey: Digest } } `` |
| [`CallOptions`](src/client.ts#L267) | Interface | Required fields: `idempotencyKey`. Optional fields: `signal`, `definitionsVersion`, `trace`. |
| [`CallResult`](src/client.ts#L84) | TypeAlias | — |
| [`CollaborativeBinding`](src/session.ts#L478) | Interface | Required fields: `client`, `doc`. |
| [`CrdtDocAdapter`](src/session.ts#L58) | Interface | Required fields: `driverName`. |
| [`DEFAULT_POSTHOG_HOST`](src/telemetry.ts#L4) | Variable | — |
| [`DEFAULT_TELEMETRY_BATCH_SIZE`](src/telemetry.ts#L5) | Variable | — |
| [`DEFAULT_TELEMETRY_FLUSH_MS`](src/telemetry.ts#L6) | Variable | — |
| [`DecisionListOptions`](src/resources.ts#L67) | Interface | — |
| [`Decisions`](src/resources.ts#L69) | Interface | — |
| [`DeleteRoute`](src/client.ts#L176) | TypeAlias | `` DocumentRoutesWith<"delete"> `` |
| [`Diagnostic`](src/client.ts#L64) | Interface | Required fields: `code`, `message`, `pointer`. |
| [`DiffOptions`](src/scenarios.ts#L32) | Interface | Optional fields: `against`, `questions`, `signal`. |
| [`Digest`](src/perform.ts#L10) | TypeAlias | `` `sha256:${string}` `` |
| [`DispatchOptions`](src/perform.ts#L185) | Interface | Optional fields: `signal`. |
| [`EMPTY_SUCCESS`](src/client.ts#L192) | Variable | — |
| [`EffectAdapter`](src/effect-bridge.ts#L46) | Interface | Required fields: `tryPromise`, `fail`, `succeed`, `flatMap`. |
| [`EffectCallSuccess`](src/effect-bridge.ts#L61) | TypeAlias | `` \| { readonly kind: "receipt"; readonly receipt: ActionReceipt } \| { readonly kind: "pending"; readonly decision: PendingDecision } `` |
| [`EffectCatalogSuccess`](src/effect-bridge.ts#L65) | TypeAlias | — |
| [`EffectDocumentSuccess`](src/effect-bridge.ts#L70) | Interface | Required fields: `kind`, `status`, `document`. |
| [`EffectExitLike`](src/perform.ts#L155) | TypeAlias | `` \| { readonly _tag: "Success"; readonly value: A } \| { readonly _tag: "Failure"; readonly cause: unknown } `` |
| [`EffectFileSuccess`](src/effect-bridge.ts#L77) | Interface | Required fields: `kind`, `status`, `contentType`, `bytes`. |
| [`EffectLike`](src/perform.ts#L168) | Interface | Optional fields: `_A`, `_E`, `_R`. |
| [`EffectNornClient`](src/effect-bridge.ts#L202) | TypeAlias | `` ReturnType<typeof createEffectNornClient<M, O>> `` |
| [`EffectRuntimeLike`](src/perform.ts#L160) | Interface | Required fields: `runPromiseExit`. |
| [`ExactDocument`](src/documents.ts#L18) | TypeAlias | `` T extends object ? { readonly [K in keyof T]: K extends DecimalFields<T> ? ExactValue<T[K]> : ExactDocument<T[K]> } : T `` |
| [`ExactJson`](src/exact-json.ts#L3) | TypeAlias | `` null \| boolean \| string \| readonly ExactJson[] \| { readonly [key: string]: ExactJson } `` |
| [`ExecutionProvenance`](src/perform.ts#L83) | Interface | Required fields: `executor`, `placement`, `runtime`. |
| [`ExhaustedResource`](src/perform.ts#L73) | TypeAlias | `` "cpu" \| "memory" \| "output" \| "wall" `` |
| [`FILE_MEDIA`](src/client.ts#L179) | Variable | — |
| [`FailureOutcome`](src/perform.ts#L68) | Interface | Required fields: `code`, `detail`. |
| [`Fencing`](src/perform.ts#L38) | Interface | Required fields: `token`, `issuedAtMillis`. |
| [`Fetch`](src/client.ts#L18) | TypeAlias | `` (input: string, init?: RequestInit) => Promise<Response> `` |
| [`FileResult`](src/client.ts#L227) | TypeAlias | — |
| [`FileRoute`](src/client.ts#L177) | TypeAlias | `` { [P in RoutesWith<"get">]: ServesFile<Operation<P, "get">> extends true ? P : never }[RoutesWith<"get">] `` |
| [`ForkOptions`](src/scenarios.ts#L25) | Interface | Optional fields: `visibility`, `atCommit`, `signal`. |
| [`FunctionInvocationEnvelope`](src/perform.ts#L44) | Interface | Required fields: `tenant`, `world`, `commandId`, `run`, `attempt`, `dispatch`, `manifest`, `inputIdentity`, `dependencyToken`, `inputs`, `deadlineMillis`, `fencing`. Optional fields: `blobs`. |
| [`FunctionOutcome`](src/perform.ts#L75) | TypeAlias | — |
| [`FunctionReceipt`](src/perform.ts#L103) | Interface | Required fields: `commandId`, `run`, `attempt`, `dispatch`, `manifest`, `executionProfile`, `inputIdentity`, `dependencyToken`, `outcome`, `provenance`, `resources`, `cache`. |
| [`GetRoute`](src/client.ts#L173) | TypeAlias | `` DocumentRoutesWith<"get"> `` |
| [`Immutable`](src/client.ts#L13) | TypeAlias | — |
| [`Intent`](src/client.ts#L277) | Interface | Required fields: `actionId`, `idempotencyKey`, `input`. |
| [`IntentOptions`](src/client.ts#L274) | TypeAlias | `` Omit<CallOptions, "idempotencyKey" \| "signal"> & { readonly idempotencyKey?: string } `` |
| [`LIVE_PROTOCOL`](src/live.ts#L6) | Variable | — |
| [`LIVE_UNAVAILABLE`](src/live.ts#L75) | Variable | `` LiveRefusal `` |
| [`LiveClient`](src/live.ts#L81) | Class | — |
| [`LiveClientMessage`](src/live.ts#L8) | TypeAlias | `` components["schemas"]["LiveClientMessage"] `` |
| [`LiveClientRefusal`](src/live.ts#L27) | Interface | Required fields: `id`, `path`. |
| [`LiveListener`](src/live.ts#L34) | TypeAlias | `` (snapshot: LiveSnapshot) => void `` |
| [`LiveOptions`](src/live.ts#L51) | Interface | Required fields: `url`. Optional fields: `connect`, `maxFailures`, `delay`, `schedule`, `onState`, `onRefused`. |
| [`LiveRefusal`](src/live.ts#L21) | Interface | Required fields: `code`, `message`. |
| [`LiveServerMessage`](src/live.ts#L9) | TypeAlias | `` components["schemas"]["LiveServerMessage"] `` |
| [`LiveSnapshot`](src/live.ts#L12) | Interface | Required fields: `status`, `digest`, `body`, `exact`. Optional fields: `refusal`. |
| [`LiveState`](src/live.ts#L32) | TypeAlias | `` "idle" \| "connecting" \| "open" \| "unavailable" `` |
| [`LiveStreamItem`](src/live.ts#L313) | TypeAlias | `` \| { readonly kind: "snapshot"; readonly snapshot: LiveSnapshot } \| { readonly kind: "refused"; readonly refusal: LiveRefusal } `` |
| [`LiveSubscribeOptions`](src/live.ts#L37) | Interface | Optional fields: `onStale`, `onRefused`. |
| [`LoroDocLike`](src/session.ts#L50) | Interface | — |
| [`MAX_OFFLINE_QUEUE`](src/session.ts#L14) | Variable | — |
| [`MAX_RECEIPT_SUMMARY_BYTES`](src/perform.ts#L8) | Variable | — |
| [`MAX_SESSION_FRAME_BYTES`](src/session.ts#L13) | Variable | — |
| [`MAX_TELEMETRY_BUFFER`](src/telemetry.ts#L7) | Variable | — |
| [`MemoryCrdtAdapter`](src/session.ts#L100) | Interface | — |
| [`MemoryCrdtOp`](src/session.ts#L89) | Interface | Required fields: `peerId`, `counter`, `lamport`, `kind`. |
| [`NOOP_TELEMETRY_SINK`](src/telemetry.ts#L91) | Variable | `` TelemetrySink `` |
| [`NORN_TELEMETRY_SCHEMA`](src/telemetry.ts#L3) | Variable | — |
| [`NO_HOST_ERROR`](src/client.ts#L94) | Variable | — |
| [`NornClient`](src/client.ts#L285) | Interface | Required fields: `scope`, `definitionsVersion`, `objects`, `questions`, `decisions`, `scenarios`. |
| [`NornClientOptions`](src/client.ts#L258) | Interface | Required fields: `scope`. Optional fields: `baseUrl`, `fetch`, `definitionsVersion`, `headers`. |
| [`NornDefinitions`](src/client.ts#L34) | Interface | Required fields: `actions`, `objects`, `definitionsDigest`. |
| [`NornEffectError`](src/effect-bridge.ts#L59) | TypeAlias | `` NornRefusalError \| NornUnavailable `` |
| [`NornEventSink`](src/telemetry.ts#L236) | Interface | — |
| [`NornEventSinkOptions`](src/telemetry.ts#L228) | Interface | Optional fields: `ingestUrl`, `maxBuffer`, `batchSize`, `flushIntervalMs`, `fetch`. |
| [`NornPendingError`](src/effect-bridge.ts#L22) | Class | — |
| [`NornRefusalError`](src/effect-bridge.ts#L12) | Class | — |
| [`NornUnavailable`](src/client.ts#L96) | Class | — |
| [`NornUnexpectedResponse`](src/client.ts#L112) | Class | — |
| [`OUTPUT_MANIFEST_DOMAIN`](src/perform.ts#L6) | Variable | — |
| [`ObjectFields`](src/client.ts#L43) | TypeAlias | `` O[T] `` |
| [`ObjectFilter`](src/resources.ts#L32) | TypeAlias | `` { readonly all: readonly { [K in Comparable<F>]: { readonly property: K } & Predicate<QueryValue<F[K]>> }[Comparable<F>][] } `` |
| [`ObjectMapShape`](src/client.ts#L28) | TypeAlias | `` { readonly [T in keyof O]: object } `` |
| [`ObjectQueryOptions`](src/resources.ts#L43) | Interface | Optional fields: `after`, `limit`, `sort`, `filter`. |
| [`ObjectRecord`](src/resources.ts#L9) | TypeAlias | — |
| [`Objects`](src/resources.ts#L50) | Interface | — |
| [`Operation`](src/client.ts#L166) | TypeAlias | `` Defined<paths[P][M]> `` |
| [`OutputRef`](src/perform.ts#L30) | Interface | Required fields: `name`, `digest`, `mediaType`, `sizeBytes`. |
| [`PendingDecision`](src/client.ts#L55) | TypeAlias | Uses `PendingDecision` from `Wire`. |
| [`Performer`](src/perform.ts#L148) | Interface | Required fields: `id`, `version`, `manifest`, `run`. |
| [`PerformerContext`](src/perform.ts#L119) | Interface | Required fields: `operationId`, `tenant`, `world`, `run`, `attempt`, `deadlineMillis`, `fencing`, `blobs`, `signal`. |
| [`PerformerDispatchResult`](src/perform.ts#L189) | TypeAlias | — |
| [`PerformerError`](src/perform.ts#L135) | Class | — |
| [`PerformerRegistry`](src/perform.ts#L323) | Interface | Required fields: `execute`, `hasManifest`. |
| [`PerformerRegistryOptions`](src/perform.ts#L176) | Interface | Required fields: `executor`, `placement`, `runtimeDigest`, `executionProfileDigest`. Optional fields: `clock`. |
| [`PerformerReturn`](src/perform.ts#L131) | TypeAlias | `` \| O \| { readonly summary: O; readonly outputs: readonly OutputRef[] } `` |
| [`PostHogSinkOptions`](src/telemetry.ts#L116) | Interface | Required fields: `apiKey`. Optional fields: `host`, `batchSize`, `flushIntervalMs`, `fetch`. |
| [`PostRoute`](src/client.ts#L174) | TypeAlias | `` DocumentRoutesWith<"post"> `` |
| [`PresenceCursor`](src/session.ts#L21) | Interface | Required fields: `field`, `anchor`, `head`. |
| [`PutRoute`](src/client.ts#L175) | TypeAlias | `` DocumentRoutesWith<"put"> `` |
| [`QuestionInput`](src/resources.ts#L55) | TypeAlias | — |
| [`Questions`](src/resources.ts#L62) | Interface | — |
| [`ReadOptions`](src/resources.ts#L39) | Interface | Optional fields: `signal`. |
| [`Refusal`](src/client.ts#L71) | Interface | Required fields: `status`, `code`, `message`, `diagnostics`, `category`, `retryable`, `explanation`. Optional fields: `reason`, `decidedAt`, `incidentId`. |
| [`RefusalCategory`](src/client.ts#L59) | TypeAlias | Uses `RefusalCategory` from `Wire`. |
| [`RefusalReason`](src/client.ts#L61) | TypeAlias | Uses `NornIrRefusalReason` from `Wire`. |
| [`RegisteredPerformer`](src/perform.ts#L332) | Interface | Required fields: `id`, `version`, `manifest`. |
| [`ResourceUse`](src/perform.ts#L90) | Interface | Required fields: `cpuMillis`, `wallMillis`, `peakMemoryBytes`, `outputBytes`, `fuel`. |
| [`RouteArgs`](src/client.ts#L218) | TypeAlias | `` [RequiredKeys<RouteCall<O>>] extends [never] ? [call?: RouteCall<O>] : [call: RouteCall<O>] `` |
| [`RouteCall`](src/client.ts#L214) | TypeAlias | — |
| [`RouteResult`](src/client.ts#L223) | TypeAlias | `` \| { readonly kind: "document"; readonly status: number; readonly document: ExactDocument<T> } \| ({ readonly kind: "refused" } & Refusal) `` |
| [`RunRef`](src/perform.ts#L17) | Interface | Required fields: `runId`, `generation`. |
| [`RuntimeObject`](src/perform.ts#L14) | TypeAlias | `` { readonly [key: string]: RuntimeValue } `` |
| [`RuntimeValue`](src/perform.ts#L12) | TypeAlias | `` null \| boolean \| number \| RawJSON \| string \| readonly RuntimeValue[] \| { readonly [key: string]: RuntimeValue } `` |
| [`SESSION_PROTOCOL`](src/session.ts#L12) | Variable | — |
| [`Scenario`](src/scenarios.ts#L12) | TypeAlias | Uses `NornScenario` from `Wire`. |
| [`ScenarioDiff`](src/scenarios.ts#L16) | TypeAlias | Uses `NornScenarioDiff` from `Wire`. |
| [`ScenarioList`](src/scenarios.ts#L14) | TypeAlias | Uses `NornScenarioList` from `Wire`. |
| [`ScenarioProposal`](src/scenarios.ts#L18) | TypeAlias | Uses `NornScenarioProposal` from `Wire`. |
| [`ScenarioVisibility`](src/scenarios.ts#L20) | TypeAlias | Uses `ScenarioVisibility` from `Wire`. |
| [`Scenarios`](src/scenarios.ts#L38) | Interface | — |
| [`Schemas`](src/schema.ts#L4) | TypeAlias | `` components["schemas"] `` |
| [`Scope`](src/client.ts#L46) | Interface | Required fields: `orgId`, `environmentId`. |
| [`SessionClient`](src/session.ts#L248) | Class | — |
| [`SessionClientOptions`](src/session.ts#L228) | Interface | Required fields: `url`, `kind`, `scopeKey`, `resourceKey`, `capability`. Optional fields: `connect`, `telemetry`, `onState`, `onOp`, `onSync`, `onPresence`, `onCheckpoint`, `onRevoke`, `onAck`, `onError`. |
| [`SessionConnectionState`](src/session.ts#L18) | TypeAlias | `` "idle" \| "connecting" \| "authenticating" \| "open" \| "revoked" \| "closed" `` |
| [`SessionFrame`](src/session.ts#L27) | TypeAlias | — |
| [`SessionKind`](src/session.ts#L16) | TypeAlias | `` "crdt" \| "presence" \| "connector" \| "stream" `` |
| [`SessionMode`](src/session.ts#L17) | TypeAlias | `` "read" \| "write" \| "admin" `` |
| [`SocketLike`](src/live.ts#L43) | Interface | Required fields: `readyState`. |
| [`Success`](src/client.ts#L221) | TypeAlias | `` O extends { readonly responses: infer R } ? ResponseJson<R[Extract<keyof R, SuccessStatus>]> : never `` |
| [`SuccessMedia`](src/client.ts#L170) | TypeAlias | `` O extends { readonly responses: infer R } ? MediaOf<R[Extract<keyof R, SuccessStatus>]> : never `` |
| [`SuccessOutcome`](src/perform.ts#L61) | Interface | Required fields: `outputManifest`, `outputs`, `summary`. |
| [`TelemetryEvent`](src/telemetry.ts#L19) | Interface | Required fields: `event`, `timestampMs`, `scopeHash`, `actorKind`, `resourceHash`, `bytes`, `latencyMs`, `peerCount`. Optional fields: `principalHash`, `refusalCode`, `mode`. |
| [`TelemetryEventKind`](src/telemetry.ts#L9) | TypeAlias | — |
| [`TelemetryFetch`](src/telemetry.ts#L41) | TypeAlias | — |
| [`TelemetrySink`](src/telemetry.ts#L34) | Interface | Required fields: `sinkName`. |
| [`TraceContext`](src/client.ts#L57) | TypeAlias | Uses `TraceContext` from `Wire`. |
| [`UiEffects`](src/client.ts#L51) | TypeAlias | Uses `NornActionUiEffects` from `Wire`. |
| [`UntypedActions`](src/client.ts#L30) | TypeAlias | `` { readonly [actionId: string]: { readonly input: { readonly [field: string]: unknown }; readonly output: object } } `` |
| [`UntypedObjects`](src/client.ts#L31) | TypeAlias | `` Readonly<Record<string, Readonly<Record<string, ExactJson>>>> `` |
| [`canonicalJson`](src/norn1.ts#L23) | Function | `` string `` |
| [`components`](src/generated/norn-api.ts#L1611) | Interface | — |
| [`computeOutputManifestDigest`](src/perform.ts#L201) | Function | `` Promise<Digest> `` |
| [`createCollaborativeBinding`](src/session.ts#L487) | Function | `` CollaborativeBinding `` |
| [`createCompositeTelemetrySink`](src/telemetry.ts#L96) | Function | `` TelemetrySink `` |
| [`createEffectNornClient`](src/effect-bridge.ts#L102) | Function | — |
| [`createIntentKey`](src/client.ts#L121) | Variable | — |
| [`createLoroAdapter`](src/session.ts#L67) | Function | `` CrdtDocAdapter `` |
| [`createMemoryCrdtAdapter`](src/session.ts#L109) | Function | `` MemoryCrdtAdapter `` |
| [`createNornClient`](src/client.ts#L331) | Function | `` NornClient<D["actions"], D["objects"]> `` |
| [`createNornEventSink`](src/telemetry.ts#L240) | Function | `` NornEventSink `` |
| [`createPerformerRegistry`](src/perform.ts#L339) | Function | `` PerformerRegistry `` |
| [`createPostHogSink`](src/telemetry.ts#L214) | Function | `` TelemetrySink `` |
| [`createSessionClient`](src/session.ts#L473) | Function | `` SessionClient `` |
| [`createTelemetryEvent`](src/telemetry.ts#L58) | Function | `` TelemetryEvent `` |
| [`decodeBase64Url`](src/session.ts#L217) | Function | `` Uint8Array `` |
| [`defineEffectPerformer`](src/perform.ts#L225) | Function | `` Performer<I, O> `` |
| [`definePerformer`](src/perform.ts#L214) | Function | `` Performer<I, O> `` |
| [`encodeBase64Url`](src/session.ts#L209) | Function | `` string `` |
| [`formatNornTelemetryBatch`](src/telemetry.ts#L145) | Function | `` string `` |
| [`formatPostHogBatch`](src/telemetry.ts#L124) | Function | `` string `` |
| [`hashTelemetryId`](src/telemetry.ts#L43) | Function | `` string `` |
| [`isWellFormedDigest`](src/perform.ts#L197) | Function | `` value is Digest `` |
| [`liveSubscriptionIterable`](src/live.ts#L317) | Function | `` AsyncIterable<LiveStreamItem> `` |
| [`parseExactJson`](src/exact-json.ts#L11) | Function | `` ExactJson \| undefined `` |
| [`paths`](src/generated/norn-api.ts#L794) | Interface | — |
| [`readRefusal`](src/client.ts#L134) | Function | `` Refusal \| null `` |
| [`scenarios`](src/scenarios.ts#L52) | Function | `` Scenarios<M, O> `` |

## `@norn/sdk/live`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`LIVE_PROTOCOL`](src/live.ts#L6) | Variable | — |
| [`LIVE_UNAVAILABLE`](src/live.ts#L75) | Variable | `` LiveRefusal `` |
| [`LiveClient`](src/live.ts#L81) | Class | — |
| [`LiveClientMessage`](src/live.ts#L8) | TypeAlias | `` components["schemas"]["LiveClientMessage"] `` |
| [`LiveClientRefusal`](src/live.ts#L27) | Interface | Required fields: `id`, `path`. |
| [`LiveListener`](src/live.ts#L34) | TypeAlias | `` (snapshot: LiveSnapshot) => void `` |
| [`LiveOptions`](src/live.ts#L51) | Interface | Required fields: `url`. Optional fields: `connect`, `maxFailures`, `delay`, `schedule`, `onState`, `onRefused`. |
| [`LiveRefusal`](src/live.ts#L21) | Interface | Required fields: `code`, `message`. |
| [`LiveServerMessage`](src/live.ts#L9) | TypeAlias | `` components["schemas"]["LiveServerMessage"] `` |
| [`LiveSnapshot`](src/live.ts#L12) | Interface | Required fields: `status`, `digest`, `body`, `exact`. Optional fields: `refusal`. |
| [`LiveState`](src/live.ts#L32) | TypeAlias | `` "idle" \| "connecting" \| "open" \| "unavailable" `` |
| [`LiveStreamItem`](src/live.ts#L313) | TypeAlias | `` \| { readonly kind: "snapshot"; readonly snapshot: LiveSnapshot } \| { readonly kind: "refused"; readonly refusal: LiveRefusal } `` |
| [`LiveSubscribeOptions`](src/live.ts#L37) | Interface | Optional fields: `onStale`, `onRefused`. |
| [`SocketLike`](src/live.ts#L43) | Interface | Required fields: `readyState`. |
| [`liveSubscriptionIterable`](src/live.ts#L317) | Function | `` AsyncIterable<LiveStreamItem> `` |

## `@norn/sdk/session`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`CollaborativeBinding`](src/session.ts#L478) | Interface | Required fields: `client`, `doc`. |
| [`CrdtDocAdapter`](src/session.ts#L58) | Interface | Required fields: `driverName`. |
| [`LoroDocLike`](src/session.ts#L50) | Interface | — |
| [`MAX_OFFLINE_QUEUE`](src/session.ts#L14) | Variable | — |
| [`MAX_SESSION_FRAME_BYTES`](src/session.ts#L13) | Variable | — |
| [`MemoryCrdtAdapter`](src/session.ts#L100) | Interface | — |
| [`MemoryCrdtOp`](src/session.ts#L89) | Interface | Required fields: `peerId`, `counter`, `lamport`, `kind`. |
| [`PresenceCursor`](src/session.ts#L21) | Interface | Required fields: `field`, `anchor`, `head`. |
| [`SESSION_PROTOCOL`](src/session.ts#L12) | Variable | — |
| [`SessionClient`](src/session.ts#L248) | Class | — |
| [`SessionClientOptions`](src/session.ts#L228) | Interface | Required fields: `url`, `kind`, `scopeKey`, `resourceKey`, `capability`. Optional fields: `connect`, `telemetry`, `onState`, `onOp`, `onSync`, `onPresence`, `onCheckpoint`, `onRevoke`, `onAck`, `onError`. |
| [`SessionConnectionState`](src/session.ts#L18) | TypeAlias | `` "idle" \| "connecting" \| "authenticating" \| "open" \| "revoked" \| "closed" `` |
| [`SessionFrame`](src/session.ts#L27) | TypeAlias | — |
| [`SessionKind`](src/session.ts#L16) | TypeAlias | `` "crdt" \| "presence" \| "connector" \| "stream" `` |
| [`SessionMode`](src/session.ts#L17) | TypeAlias | `` "read" \| "write" \| "admin" `` |
| [`createCollaborativeBinding`](src/session.ts#L487) | Function | `` CollaborativeBinding `` |
| [`createLoroAdapter`](src/session.ts#L67) | Function | `` CrdtDocAdapter `` |
| [`createMemoryCrdtAdapter`](src/session.ts#L109) | Function | `` MemoryCrdtAdapter `` |
| [`createSessionClient`](src/session.ts#L473) | Function | `` SessionClient `` |
| [`decodeBase64Url`](src/session.ts#L217) | Function | `` Uint8Array `` |
| [`encodeBase64Url`](src/session.ts#L209) | Function | `` string `` |

## `@norn/sdk/telemetry`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`DEFAULT_POSTHOG_HOST`](src/telemetry.ts#L4) | Variable | — |
| [`DEFAULT_TELEMETRY_BATCH_SIZE`](src/telemetry.ts#L5) | Variable | — |
| [`DEFAULT_TELEMETRY_FLUSH_MS`](src/telemetry.ts#L6) | Variable | — |
| [`MAX_TELEMETRY_BUFFER`](src/telemetry.ts#L7) | Variable | — |
| [`NOOP_TELEMETRY_SINK`](src/telemetry.ts#L91) | Variable | `` TelemetrySink `` |
| [`NORN_TELEMETRY_SCHEMA`](src/telemetry.ts#L3) | Variable | — |
| [`NornEventSink`](src/telemetry.ts#L236) | Interface | — |
| [`NornEventSinkOptions`](src/telemetry.ts#L228) | Interface | Optional fields: `ingestUrl`, `maxBuffer`, `batchSize`, `flushIntervalMs`, `fetch`. |
| [`PostHogSinkOptions`](src/telemetry.ts#L116) | Interface | Required fields: `apiKey`. Optional fields: `host`, `batchSize`, `flushIntervalMs`, `fetch`. |
| [`TelemetryEvent`](src/telemetry.ts#L19) | Interface | Required fields: `event`, `timestampMs`, `scopeHash`, `actorKind`, `resourceHash`, `bytes`, `latencyMs`, `peerCount`. Optional fields: `principalHash`, `refusalCode`, `mode`. |
| [`TelemetryEventKind`](src/telemetry.ts#L9) | TypeAlias | — |
| [`TelemetryFetch`](src/telemetry.ts#L41) | TypeAlias | — |
| [`TelemetrySink`](src/telemetry.ts#L34) | Interface | Required fields: `sinkName`. |
| [`createCompositeTelemetrySink`](src/telemetry.ts#L96) | Function | `` TelemetrySink `` |
| [`createNornEventSink`](src/telemetry.ts#L240) | Function | `` NornEventSink `` |
| [`createPostHogSink`](src/telemetry.ts#L214) | Function | `` TelemetrySink `` |
| [`createTelemetryEvent`](src/telemetry.ts#L58) | Function | `` TelemetryEvent `` |
| [`formatNornTelemetryBatch`](src/telemetry.ts#L145) | Function | `` string `` |
| [`formatPostHogBatch`](src/telemetry.ts#L124) | Function | `` string `` |
| [`hashTelemetryId`](src/telemetry.ts#L43) | Function | `` string `` |

## `@norn/sdk/performer`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`BlobRef`](src/perform.ts#L23) | Interface | Required fields: `digest`, `mediaType`, `sizeBytes`. |
| [`CacheOrigin`](src/perform.ts#L98) | TypeAlias | `` \| { readonly miss: Record<string, never> } \| { readonly hit: { readonly actionKey: Digest } } `` |
| [`Digest`](src/perform.ts#L10) | TypeAlias | `` `sha256:${string}` `` |
| [`DispatchOptions`](src/perform.ts#L185) | Interface | Optional fields: `signal`. |
| [`EffectExitLike`](src/perform.ts#L155) | TypeAlias | `` \| { readonly _tag: "Success"; readonly value: A } \| { readonly _tag: "Failure"; readonly cause: unknown } `` |
| [`EffectLike`](src/perform.ts#L168) | Interface | Optional fields: `_A`, `_E`, `_R`. |
| [`EffectRuntimeLike`](src/perform.ts#L160) | Interface | Required fields: `runPromiseExit`. |
| [`ExecutionProvenance`](src/perform.ts#L83) | Interface | Required fields: `executor`, `placement`, `runtime`. |
| [`ExhaustedResource`](src/perform.ts#L73) | TypeAlias | `` "cpu" \| "memory" \| "output" \| "wall" `` |
| [`FailureOutcome`](src/perform.ts#L68) | Interface | Required fields: `code`, `detail`. |
| [`Fencing`](src/perform.ts#L38) | Interface | Required fields: `token`, `issuedAtMillis`. |
| [`FunctionInvocationEnvelope`](src/perform.ts#L44) | Interface | Required fields: `tenant`, `world`, `commandId`, `run`, `attempt`, `dispatch`, `manifest`, `inputIdentity`, `dependencyToken`, `inputs`, `deadlineMillis`, `fencing`. Optional fields: `blobs`. |
| [`FunctionOutcome`](src/perform.ts#L75) | TypeAlias | — |
| [`FunctionReceipt`](src/perform.ts#L103) | Interface | Required fields: `commandId`, `run`, `attempt`, `dispatch`, `manifest`, `executionProfile`, `inputIdentity`, `dependencyToken`, `outcome`, `provenance`, `resources`, `cache`. |
| [`MAX_RECEIPT_SUMMARY_BYTES`](src/perform.ts#L8) | Variable | — |
| [`OUTPUT_MANIFEST_DOMAIN`](src/perform.ts#L6) | Variable | — |
| [`OutputRef`](src/perform.ts#L30) | Interface | Required fields: `name`, `digest`, `mediaType`, `sizeBytes`. |
| [`Performer`](src/perform.ts#L148) | Interface | Required fields: `id`, `version`, `manifest`, `run`. |
| [`PerformerContext`](src/perform.ts#L119) | Interface | Required fields: `operationId`, `tenant`, `world`, `run`, `attempt`, `deadlineMillis`, `fencing`, `blobs`, `signal`. |
| [`PerformerDispatchResult`](src/perform.ts#L189) | TypeAlias | — |
| [`PerformerError`](src/perform.ts#L135) | Class | — |
| [`PerformerRegistry`](src/perform.ts#L323) | Interface | Required fields: `execute`, `hasManifest`. |
| [`PerformerRegistryOptions`](src/perform.ts#L176) | Interface | Required fields: `executor`, `placement`, `runtimeDigest`, `executionProfileDigest`. Optional fields: `clock`. |
| [`PerformerReturn`](src/perform.ts#L131) | TypeAlias | `` \| O \| { readonly summary: O; readonly outputs: readonly OutputRef[] } `` |
| [`RegisteredPerformer`](src/perform.ts#L332) | Interface | Required fields: `id`, `version`, `manifest`. |
| [`ResourceUse`](src/perform.ts#L90) | Interface | Required fields: `cpuMillis`, `wallMillis`, `peakMemoryBytes`, `outputBytes`, `fuel`. |
| [`RunRef`](src/perform.ts#L17) | Interface | Required fields: `runId`, `generation`. |
| [`RuntimeObject`](src/perform.ts#L14) | TypeAlias | `` { readonly [key: string]: RuntimeValue } `` |
| [`RuntimeValue`](src/perform.ts#L12) | TypeAlias | `` null \| boolean \| number \| RawJSON \| string \| readonly RuntimeValue[] \| { readonly [key: string]: RuntimeValue } `` |
| [`SuccessOutcome`](src/perform.ts#L61) | Interface | Required fields: `outputManifest`, `outputs`, `summary`. |
| [`canonicalJson`](src/norn1.ts#L23) | Function | `` string `` |
| [`computeOutputManifestDigest`](src/perform.ts#L201) | Function | `` Promise<Digest> `` |
| [`createPerformerRegistry`](src/perform.ts#L339) | Function | `` PerformerRegistry `` |
| [`defineEffectPerformer`](src/perform.ts#L225) | Function | `` Performer<I, O> `` |
| [`definePerformer`](src/perform.ts#L214) | Function | `` Performer<I, O> `` |
| [`isWellFormedDigest`](src/perform.ts#L197) | Function | `` value is Digest `` |

## `@norn/sdk/effect`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`EffectCallSuccess`](src/effect-bridge.ts#L61) | TypeAlias | `` \| { readonly kind: "receipt"; readonly receipt: ActionReceipt } \| { readonly kind: "pending"; readonly decision: PendingDecision } `` |
| [`EffectCatalogSuccess`](src/effect-bridge.ts#L65) | TypeAlias | — |
| [`EffectDocumentSuccess`](src/effect-bridge.ts#L70) | Interface | Required fields: `kind`, `status`, `document`. |
| [`EffectFileSuccess`](src/effect-bridge.ts#L77) | Interface | Required fields: `kind`, `status`, `contentType`, `bytes`. |
| [`EffectNornClient`](src/effect.ts#L23) | TypeAlias | `` ReturnType<typeof createEffectNornClient<M, O>> `` |
| [`NornEffectError`](src/effect-bridge.ts#L59) | TypeAlias | `` NornRefusalError \| NornUnavailable `` |
| [`NornPendingError`](src/effect-bridge.ts#L22) | Class | — |
| [`NornRefusalError`](src/effect-bridge.ts#L12) | Class | — |
| [`createEffectNornClient`](src/effect.ts#L12) | Function | — |

## `@norn/sdk/schema`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`Schemas`](src/schema.ts#L4) | TypeAlias | `` components["schemas"] `` |
| [`components`](src/generated/norn-api.ts#L1611) | Interface | — |
| [`paths`](src/generated/norn-api.ts#L794) | Interface | — |
