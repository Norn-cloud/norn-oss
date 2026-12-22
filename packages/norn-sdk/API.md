# @norn/sdk API

Generated from package exports and TypeScript declarations with `bun tools/lint/api.mjs --write`.

## `@norn/sdk`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`ActionCaller`](../../tools/norn-ts/src/client/index.ts#L285) | Interface | Required fields: `ids`, `input`, `refusals`, `consumption`, `requiredConfirmation`, `refusalCodes`, `encode`, `refused`, `projectRefusal`. Optional fields: `reviewSubject`. |
| [`ActionMeta`](../../tools/norn-ts/src/client/index.ts#L259) | Interface | Optional fields: `reviewSubject`, `consumption`, `requiredConfirmation`. |
| [`ActionReceipt`](../../tools/norn-ts/src/client/wire.ts#L161) | Interface | Required fields: `outcome`, `objectType`, `objectId`, `version`, `receiptHash`, `commitSeq`, `recordedAtMs`. |
| [`AnalysisAim`](../../tools/norn-ts/src/client/analysis.ts#L13) | TypeAlias | `` { readonly name: string readonly direction: "minimise" \| "maximise" readonly terms: ReadonlyArray<AnalysisTerm<Row>> } `` |
| [`AnalysisAmount`](../../tools/norn-ts/src/client/analysis.ts#L9) | TypeAlias | `` { readonly from: "column"; readonly column: Column<Row> } \| { readonly from: "value"; readonly value: string } `` |
| [`AnalysisAnswer`](../../tools/norn-ts/src/client/analysis.ts#L190) | TypeAlias | `` \| { readonly ok: true; readonly certificate: AnalysisCertificate<Kind> } \| { readonly ok: false; readonly refusal: Refusal } `` |
| [`AnalysisBlocker`](../../tools/norn-ts/src/client/analysis.ts#L180) | TypeAlias | `` typeof Blocker.Type `` |
| [`AnalysisCertificate`](../../tools/norn-ts/src/client/analysis.ts#L188) | TypeAlias | `` Omit<typeof Certificate.Type, "result"> & { readonly result: Extract<AnalysisResults, { readonly kind: Kind }> \| null } `` |
| [`AnalysisGoal`](../../tools/norn-ts/src/client/analysis.ts#L97) | TypeAlias | `` OptimiseGoal<Row> \| ForecastGoal<Row> \| UnusualGoal<Row> \| VarianceGoal<Row> \| HowLongGoal<Row> \| ProcessGoal<Row> `` |
| [`AnalysisLimit`](../../tools/norn-ts/src/client/analysis.ts#L19) | TypeAlias | — |
| [`AnalysisLineage`](../../tools/norn-ts/src/client/analysis.ts#L179) | TypeAlias | `` typeof Lineage.Type `` |
| [`AnalysisPart`](../../tools/norn-ts/src/client/analysis.ts#L194) | TypeAlias | — |
| [`AnalysisPartRows`](../../tools/norn-ts/src/client/analysis.ts#L201) | TypeAlias | `` { readonly source: number; readonly rows: ReadonlyArray<number> \| "all" } `` |
| [`AnalysisResults`](../../tools/norn-ts/src/client/analysis.ts#L181) | TypeAlias | `` typeof Results.Type `` |
| [`AnalysisTerm`](../../tools/norn-ts/src/client/analysis.ts#L11) | TypeAlias | `` { readonly of: "choice"; readonly perUnit: AnalysisAmount<Row> } \| { readonly of: "change"; readonly perUnit: string } `` |
| [`BlobRef`](src/perform.ts#L23) | Interface | Required fields: `digest`, `mediaType`, `sizeBytes`. |
| [`CacheOrigin`](src/perform.ts#L98) | TypeAlias | `` \| { readonly miss: Record<string, never> } \| { readonly hit: { readonly actionKey: Digest } } `` |
| [`CalendarDate`](../../tools/norn-ts/src/v2/brand.ts#L17) | TypeAlias | `` { readonly [dateBrand]: true } `` |
| [`CapabilityToken`](../../tools/norn-ts/src/client/local-cell.ts#L13) | Interface | Required fields: `claims`, `signature`. |
| [`CapacityDecisionPanelOptions`](../../tools/norn-ts/src/client/decision-panel.ts#L7) | TypeAlias | — |
| [`CapacityGoal`](../../tools/norn-ts/src/client/decision.ts#L11) | TypeAlias | — |
| [`CellWasm`](../../tools/norn-ts/src/client/local-cell.ts#L58) | Interface | Required fields: `loadSnapshot`, `preflight`, `explain`. |
| [`ClientOptions`](../../tools/norn-ts/src/client/index.ts#L501) | TypeAlias | `` NornClientOptions `` |
| [`CollaborativeBinding`](src/session.ts#L478) | Interface | Required fields: `client`, `doc`. |
| [`Comparable`](../../tools/norn-ts/src/client/index.ts#L401) | TypeAlias | `` [V] extends [Masked<infer T>] ? T : V `` |
| [`Consumption`](../../tools/norn-ts/src/v2/brand.ts#L38) | TypeAlias | `` "unrestricted" \| "affine" \| "linear" `` |
| [`CoreTypeJson`](../../tools/norn-ts/src/client/index.ts#L26) | TypeAlias | — |
| [`CrdtDocAdapter`](src/session.ts#L58) | Interface | Required fields: `driverName`. |
| [`DEFAULT_POSTHOG_HOST`](src/telemetry.ts#L4) | Variable | — |
| [`DEFAULT_TELEMETRY_BATCH_SIZE`](src/telemetry.ts#L5) | Variable | — |
| [`DEFAULT_TELEMETRY_FLUSH_MS`](src/telemetry.ts#L6) | Variable | — |
| [`Decimal`](../../tools/norn-ts/src/v2/brand.ts#L15) | TypeAlias | `` { readonly [decimalBrand]: true } `` |
| [`DecisionCertificate`](../../tools/norn-ts/src/client/decision.ts#L88) | TypeAlias | `` typeof Certificate.Type `` |
| [`DecisionResult`](../../tools/norn-ts/src/client/decision.ts#L89) | TypeAlias | `` { readonly ok: true; readonly certificate: DecisionCertificate } \| { readonly ok: false; readonly refusal: Refusal } `` |
| [`Decoded`](../../tools/norn-ts/src/client/index.ts#L37) | TypeAlias | `` { readonly ok: true; readonly value: V } \| { readonly ok: false; readonly pointer: string; readonly expected: string } `` |
| [`Digest`](src/perform.ts#L10) | TypeAlias | `` `sha256:${string}` `` |
| [`DispatchOptions`](src/perform.ts#L185) | Interface | Optional fields: `signal`. |
| [`EffectExitLike`](src/perform.ts#L155) | TypeAlias | `` \| { readonly _tag: "Success"; readonly value: A } \| { readonly _tag: "Failure"; readonly cause: unknown } `` |
| [`EffectLike`](src/perform.ts#L168) | Interface | Optional fields: `_A`, `_E`, `_R`. |
| [`EffectRuntimeLike`](src/perform.ts#L160) | Interface | Required fields: `runPromiseExit`. |
| [`EncryptedHistoryRecord`](../../tools/norn-ts/src/client/forecast-history.ts#L50) | Interface | Required fields: `namespace`, `id`, `sequence`, `iv`, `ciphertext`. |
| [`EncryptedIndexedDbForecastHistory`](../../tools/norn-ts/src/client/forecast-history.ts#L263) | Class | — |
| [`EnvelopePage`](../../tools/norn-ts/src/client/wire.ts#L241) | Interface | Required fields: `records`, `next`, `total`, `quarantineCount`. |
| [`ExactJson`](src/exact-json.ts#L3) | TypeAlias | `` null \| boolean \| string \| readonly ExactJson[] \| { readonly [key: string]: ExactJson } `` |
| [`ExecutionProvenance`](src/perform.ts#L83) | Interface | Required fields: `executor`, `placement`, `runtime`. |
| [`ExhaustedResource`](src/perform.ts#L73) | TypeAlias | `` "cpu" \| "memory" \| "output" \| "wall" `` |
| [`Explanation`](../../tools/norn-ts/src/client/local-cell.ts#L40) | Interface | Required fields: `code`, `category`, `summary`, `fix`, `law`, `subject`, `retryable`. |
| [`FailureOutcome`](src/perform.ts#L68) | Interface | Required fields: `code`, `detail`. |
| [`Fencing`](src/perform.ts#L38) | Interface | Required fields: `token`, `issuedAtMillis`. |
| [`FetchLike`](../../tools/norn-ts/src/client/http.ts#L14) | TypeAlias | — |
| [`FieldSchema`](../../tools/norn-ts/src/client/index.ts#L39) | TypeAlias | `` CoreTypeJson \| { readonly kind: "link" \| "links"; readonly target: string } `` |
| [`FilterClause`](../../tools/norn-ts/src/client/index.ts#L403) | TypeAlias | — |
| [`ForecastGoal`](../../tools/norn-ts/src/client/analysis.ts#L47) | TypeAlias | — |
| [`ForecastHistory`](../../tools/norn-ts/src/client/forecast-history.ts#L319) | Class | — |
| [`ForecastHistoryBackend`](../../tools/norn-ts/src/client/forecast-history.ts#L59) | Interface | Required fields: `read`, `append`. |
| [`ForecastHistoryEvent`](../../tools/norn-ts/src/client/forecast-history.ts#L40) | TypeAlias | — |
| [`ForecastHistoryIdentity`](../../tools/norn-ts/src/client/forecast-history.ts#L45) | Interface | Required fields: `encryptionKey`. |
| [`ForecastHistoryReport`](../../tools/norn-ts/src/client/forecast-history.ts#L103) | Interface | Required fields: `forecasts`, `outcomes`, `corrections`, `duplicateEvents`, `stale`, `horizons`. |
| [`ForecastHistoryScope`](../../tools/norn-ts/src/client/forecast-history.ts#L2) | Interface | Required fields: `cellScope`, `orgId`, `environmentId`, `actor`, `purpose`, `clearanceDigest`. |
| [`ForecastResult`](../../tools/norn-ts/src/client/analysis.ts#L183) | TypeAlias | `` typeof Forecast.Type `` |
| [`ForecastStep`](../../tools/norn-ts/src/client/forecast-history.ts#L12) | Interface | Required fields: `targetAt`, `horizon`, `p10`, `p50`, `p90`. |
| [`FunctionInvocationEnvelope`](src/perform.ts#L44) | Interface | Required fields: `tenant`, `world`, `commandId`, `run`, `attempt`, `dispatch`, `manifest`, `inputIdentity`, `dependencyToken`, `inputs`, `deadlineMillis`, `fencing`. Optional fields: `blobs`. |
| [`FunctionOutcome`](src/perform.ts#L75) | TypeAlias | — |
| [`FunctionReceipt`](src/perform.ts#L103) | Interface | Required fields: `commandId`, `run`, `attempt`, `dispatch`, `manifest`, `executionProfile`, `inputIdentity`, `dependencyToken`, `outcome`, `provenance`, `resources`, `cache`. |
| [`HorizonScore`](../../tools/norn-ts/src/client/forecast-history.ts#L93) | Interface | Required fields: `horizon`, `count`, `missing`, `pending`, `meanAbsoluteError`, `intervalCoverage`. |
| [`HowLongGoal`](../../tools/norn-ts/src/client/analysis.ts#L80) | TypeAlias | — |
| [`HowLongResult`](../../tools/norn-ts/src/client/analysis.ts#L186) | TypeAlias | `` typeof HowLong.Type `` |
| [`HttpTransportOptions`](../../tools/norn-ts/src/client/http.ts#L72) | Interface | Required fields: `baseUrl`, `orgId`, `environmentId`. Optional fields: `live`, `headers`, `fetch`, `newIdempotencyKey`. |
| [`ImpactCapability`](../../tools/norn-ts/src/client/impact.ts#L187) | Interface | Required fields: `role`, `capability`. |
| [`ImpactEvidence`](../../tools/norn-ts/src/client/impact.ts#L59) | TypeAlias | — |
| [`ImpactFields`](../../tools/norn-ts/src/client/impact.ts#L1) | TypeAlias | `` Readonly<Record<string, string \| boolean \| number>> `` |
| [`ImpactInput`](../../tools/norn-ts/src/client/impact.ts#L24) | TypeAlias | — |
| [`ImpactObservation`](../../tools/norn-ts/src/client/impact.ts#L9) | TypeAlias | — |
| [`ImpactPatch`](../../tools/norn-ts/src/client/impact.ts#L35) | Interface | Required fields: `destination`, `updateMask`, `patch`. |
| [`ImpactProjection`](../../tools/norn-ts/src/client/impact.ts#L4) | Interface | Required fields: `destination`, `fields`. |
| [`ImpactRow`](../../tools/norn-ts/src/client/impact.ts#L42) | Interface | Required fields: `key`, `change`, `fields`. Optional fields: `current`, `candidate`, `proposed`. |
| [`ImpactRun`](../../tools/norn-ts/src/client/impact.ts#L19) | Interface | Required fields: `observations`. Optional fields: `projection`. |
| [`ImpactTotal`](../../tools/norn-ts/src/client/impact.ts#L52) | Interface | Required fields: `field`, `current`, `candidate`, `difference`. |
| [`IntentId`](../../tools/norn-ts/src/client/index.ts#L448) | TypeAlias | `` string & { readonly [intentBrand]: true } `` |
| [`InvalidateScope`](../../tools/norn-ts/src/client/index.ts#L440) | Interface | Optional fields: `actionId`, `objectType`, `id`. |
| [`IssuedForecast`](../../tools/norn-ts/src/client/forecast-history.ts#L21) | Interface | Required fields: `id`, `model`, `modelVersion`, `evidenceDigest`, `issuedAt`, `steps`. |
| [`ListQuery`](../../tools/norn-ts/src/client/index.ts#L418) | Interface | Optional fields: `filter`, `sort`, `limit`, `after`. |
| [`ListedObject`](../../tools/norn-ts/src/client/index.ts#L426) | Interface | Required fields: `id`, `state`. |
| [`LiveSource`](../../tools/norn-ts/src/client/http.ts#L44) | Interface | Required fields: `subscribe`. |
| [`LoadedState`](../../tools/norn-ts/src/client/index.ts#L399) | TypeAlias | `` Exclude<ObjectState<Row>, { readonly status: "loading" }> `` |
| [`LocalActionMsg`](../../tools/norn-ts/src/client/local-cell.ts#L5) | Interface | Required fields: `actionId`, `ids`, `input`, `idempotencyKey`. |
| [`LocalCell`](../../tools/norn-ts/src/client/local-cell.ts#L51) | Interface | Required fields: `preflight`, `explain`, `apply`. |
| [`LocalPreflight`](../../tools/norn-ts/src/client/local-cell.ts#L31) | Interface | Required fields: `canRun`, `refusal`, `maskedFields`, `revealPrompt`, `optimisticPreview`. |
| [`LoroDocLike`](src/session.ts#L50) | Interface | — |
| [`MAX_OFFLINE_QUEUE`](src/session.ts#L14) | Variable | — |
| [`MAX_RECEIPT_SUMMARY_BYTES`](src/perform.ts#L8) | Variable | — |
| [`MAX_SESSION_FRAME_BYTES`](src/session.ts#L13) | Variable | — |
| [`MAX_TELEMETRY_BUFFER`](src/telemetry.ts#L7) | Variable | — |
| [`Markings`](../../tools/norn-ts/src/client/index.ts#L159) | TypeAlias | `` Readonly<Record<string, ReadonlyArray<string>>> `` |
| [`MaskMode`](../../tools/norn-ts/src/v2/hooks.ts#L40) | TypeAlias | `` "pseudonym" \| "redacted" \| "null" \| "last-n" \| "refuse" `` |
| [`Masked`](../../tools/norn-ts/src/v2/hooks.ts#L50) | TypeAlias | — |
| [`MaskedField`](../../tools/norn-ts/src/v2/hooks.ts#L43) | Interface | Required fields: `pointer`, `marking`, `revealable`. Optional fields: `mode`. |
| [`MemoryCrdtAdapter`](src/session.ts#L100) | Interface | — |
| [`MemoryCrdtOp`](src/session.ts#L89) | Interface | Required fields: `peerId`, `counter`, `lamport`, `kind`. |
| [`NOOP_TELEMETRY_SINK`](src/telemetry.ts#L91) | Variable | `` TelemetrySink `` |
| [`NORN_TELEMETRY_SCHEMA`](src/telemetry.ts#L3) | Variable | — |
| [`NornClient`](../../tools/norn-ts/src/client/index.ts#L459) | Interface | Required fields: `analyse`, `planCapacity`, `watchCapacity`, `checkCapacity`, `review`, `accept`, `watchObject`, `prepare`, `submit`, `useNornAction`, `check`, `retry`, `useNornObject`, `list`, `lookupView`, `view`, `invalidate`, `subscribe`. |
| [`NornClientOptions`](../../tools/norn-ts/src/client/index.ts#L494) | Interface | Optional fields: `newIdempotencyKey`, `local`, `nextTurn`, `now`. |
| [`NornEventSink`](src/telemetry.ts#L236) | Interface | — |
| [`NornEventSinkOptions`](src/telemetry.ts#L228) | Interface | Optional fields: `ingestUrl`, `maxBuffer`, `batchSize`, `flushIntervalMs`, `fetch`. |
| [`NornRequestError`](../../tools/norn-ts/src/client/http.ts#L62) | Class | — |
| [`NornTransport`](../../tools/norn-ts/src/client/http.ts#L28) | Interface | Required fields: `preflight`, `submit`, `load`. Optional fields: `applyCapacity`, `decision`, `watchView`, `watch`, `review`, `authorize`, `query`, `queryView`, `lookupView`. |
| [`OUTPUT_MANIFEST_DOMAIN`](src/perform.ts#L6) | Variable | — |
| [`ObjectDecoder`](../../tools/norn-ts/src/client/index.ts#L211) | Interface | Required fields: `objectType`, `fields`, `markings`, `decode`. |
| [`ObjectEnvelope`](../../tools/norn-ts/src/client/wire.ts#L192) | Interface | Required fields: `objectType`, `id`, `version`, `values`, `withheld`, `withheldProperties`, `maskedFields`. |
| [`ObjectId`](../../tools/norn-ts/src/v2/brand.ts#L11) | TypeAlias | `` string & { readonly [objectIdBrand]: T } `` |
| [`ObjectIdCodec`](../../tools/norn-ts/src/client/index.ts#L48) | Interface | Required fields: `objectType`, `parse`. |
| [`ObjectPage`](../../tools/norn-ts/src/client/index.ts#L432) | Interface | Required fields: `items`, `next`, `total`, `quarantineCount`. |
| [`ObjectQueryWire`](../../tools/norn-ts/src/client/http.ts#L20) | Interface | Optional fields: `limit`, `sort`, `filter`, `after`. |
| [`ObjectState`](../../tools/norn-ts/src/client/index.ts#L386) | TypeAlias | — |
| [`OptimiseGoal`](../../tools/norn-ts/src/client/analysis.ts#L29) | TypeAlias | — |
| [`OptimiseResult`](../../tools/norn-ts/src/client/analysis.ts#L182) | TypeAlias | `` typeof Optimise.Type `` |
| [`OutputRef`](src/perform.ts#L30) | Interface | Required fields: `name`, `digest`, `mediaType`, `sizeBytes`. |
| [`PendingDecision`](../../tools/norn-ts/src/v2/hooks.ts#L99) | Interface | Required fields: `id`, `expiresAtMs`. |
| [`Performer`](src/perform.ts#L148) | Interface | Required fields: `id`, `version`, `manifest`, `run`. |
| [`PerformerContext`](src/perform.ts#L119) | Interface | Required fields: `operationId`, `tenant`, `world`, `run`, `attempt`, `deadlineMillis`, `fencing`, `blobs`, `signal`. |
| [`PerformerDispatchResult`](src/perform.ts#L189) | TypeAlias | — |
| [`PerformerError`](src/perform.ts#L135) | Class | — |
| [`PerformerRegistry`](src/perform.ts#L323) | Interface | Required fields: `execute`, `hasManifest`. |
| [`PerformerRegistryOptions`](src/perform.ts#L176) | Interface | Required fields: `executor`, `placement`, `runtimeDigest`, `executionProfileDigest`. Optional fields: `clock`. |
| [`PerformerReturn`](src/perform.ts#L131) | TypeAlias | `` \| O \| { readonly summary: O; readonly outputs: readonly OutputRef[] } `` |
| [`PostHogSinkOptions`](src/telemetry.ts#L116) | Interface | Required fields: `apiKey`. Optional fields: `host`, `batchSize`, `flushIntervalMs`, `fetch`. |
| [`PreparedIntent`](../../tools/norn-ts/src/client/index.ts#L451) | Interface | Required fields: `intentId`, `actionId`, `idempotencyKey`, `body`. |
| [`PresenceCursor`](src/session.ts#L21) | Interface | Required fields: `field`, `anchor`, `head`. |
| [`PriceQuantityColumns`](../../tools/norn-ts/src/client/analysis.ts#L69) | TypeAlias | `` { readonly price: Column<Row>; readonly quantity: Column<Row> } `` |
| [`ProcessGoal`](../../tools/norn-ts/src/client/analysis.ts#L89) | TypeAlias | `` { readonly kind: "process" readonly population: string readonly lifecycle: Column<Row> readonly fromMs?: number readonly toMs?: number } `` |
| [`ProcessResult`](../../tools/norn-ts/src/client/analysis.ts#L187) | TypeAlias | `` typeof Process.Type `` |
| [`ProjectedRefusal`](../../tools/norn-ts/src/client/index.ts#L265) | TypeAlias | — |
| [`QueryTotal`](../../tools/norn-ts/src/client/wire.ts#L235) | Interface | Required fields: `count`, `approximate`. |
| [`RealizedOutcome`](../../tools/norn-ts/src/client/forecast-history.ts#L31) | Interface | Required fields: `id`, `forecastId`, `targetAt`, `recordedAt`, `value`. Optional fields: `supersedes`. |
| [`Refusal`](../../tools/norn-ts/src/v2/hooks.ts#L25) | Interface | Required fields: `format`, `retryable`, `reason`, `code`, `category`, `message`, `explanation`. Optional fields: `diagnostics`, `decidedAt`, `incidentId`, `restatement`, `restatementSha256`. |
| [`RefusalCategory`](../../tools/norn-ts/src/v2/hooks.ts#L4) | TypeAlias | `` "visibility" \| "permission" \| "precondition" \| "conflict" \| "invalid" \| "limit" \| "internal" `` |
| [`RegisteredPerformer`](src/perform.ts#L332) | Interface | Required fields: `id`, `version`, `manifest`. |
| [`RequiredConfirmation`](../../tools/norn-ts/src/client/index.ts#L256) | TypeAlias | `` "none" \| "click" \| "typed" `` |
| [`ResourceUse`](src/perform.ts#L90) | Interface | Required fields: `cpuMillis`, `wallMillis`, `peakMemoryBytes`, `outputBytes`, `fuel`. |
| [`ReviewAnswer`](../../tools/norn-ts/src/client/review.ts#L41) | TypeAlias | `` typeof Answer.Type \| { readonly ok: false; readonly finding: typeof Finding.Type } \| { readonly ok: false; readonly refusal: Refusal } `` |
| [`ReviewCommit`](../../tools/norn-ts/src/client/review.ts#L106) | TypeAlias | `` { readonly ok: true; readonly receiptHash: string } \| Extract<ReviewAnswer, { readonly ok: false }> `` |
| [`ReviewedClaim`](../../tools/norn-ts/src/client/review.ts#L43) | TypeAlias | `` typeof Claim.Type `` |
| [`RowCount`](../../tools/norn-ts/src/v2/brand.ts#L2) | TypeAlias | `` number & { readonly [rowCountBrand]: T } `` |
| [`RunRef`](src/perform.ts#L17) | Interface | Required fields: `runId`, `generation`. |
| [`RuntimeObject`](src/perform.ts#L14) | TypeAlias | `` { readonly [key: string]: RuntimeValue } `` |
| [`RuntimeValue`](src/perform.ts#L12) | TypeAlias | `` null \| boolean \| number \| RawJSON \| string \| readonly RuntimeValue[] \| { readonly [key: string]: RuntimeValue } `` |
| [`SESSION_PROTOCOL`](src/session.ts#L12) | Variable | — |
| [`Schemas`](src/schema.ts#L3) | TypeAlias | `` components["schemas"] `` |
| [`Send`](../../tools/norn-ts/src/client/index.ts#L361) | TypeAlias | `` (url: string, init?: RequestInit) => Promise<Response> `` |
| [`SessionClient`](src/session.ts#L248) | Class | — |
| [`SessionClientOptions`](src/session.ts#L228) | Interface | Required fields: `url`, `kind`, `scopeKey`, `resourceKey`, `capability`. Optional fields: `connect`, `telemetry`, `onState`, `onOp`, `onSync`, `onPresence`, `onCheckpoint`, `onRevoke`, `onAck`, `onError`. |
| [`SessionConnectionState`](src/session.ts#L18) | TypeAlias | `` "idle" \| "connecting" \| "authenticating" \| "open" \| "revoked" \| "closed" `` |
| [`SessionFrame`](src/session.ts#L27) | TypeAlias | — |
| [`SessionKind`](src/session.ts#L16) | TypeAlias | `` "crdt" \| "presence" \| "connector" \| "stream" `` |
| [`SessionMode`](src/session.ts#L17) | TypeAlias | `` "read" \| "write" \| "admin" `` |
| [`Settlement`](../../tools/norn-ts/src/v2/hooks.ts#L114) | TypeAlias | — |
| [`SortKey`](../../tools/norn-ts/src/client/index.ts#L412) | Interface | Required fields: `property`. Optional fields: `direction`. |
| [`SubmitOptions`](../../tools/norn-ts/src/v2/hooks.ts#L110) | Interface | Optional fields: `idempotencyKey`. |
| [`SubmitResult`](../../tools/norn-ts/src/v2/hooks.ts#L104) | TypeAlias | — |
| [`SuccessOutcome`](src/perform.ts#L61) | Interface | Required fields: `outputManifest`, `outputs`, `summary`. |
| [`TelemetryEvent`](src/telemetry.ts#L19) | Interface | Required fields: `event`, `timestampMs`, `scopeHash`, `actorKind`, `resourceHash`, `bytes`, `latencyMs`, `peerCount`. Optional fields: `principalHash`, `refusalCode`, `mode`. |
| [`TelemetryEventKind`](src/telemetry.ts#L9) | TypeAlias | — |
| [`TelemetryFetch`](src/telemetry.ts#L41) | TypeAlias | — |
| [`TelemetrySink`](src/telemetry.ts#L34) | Interface | Required fields: `sinkName`. |
| [`UnusualGoal`](../../tools/norn-ts/src/client/analysis.ts#L60) | TypeAlias | — |
| [`UnusualResult`](../../tools/norn-ts/src/client/analysis.ts#L184) | TypeAlias | `` typeof Unusual.Type `` |
| [`VarianceGoal`](../../tools/norn-ts/src/client/analysis.ts#L71) | TypeAlias | — |
| [`VarianceResult`](../../tools/norn-ts/src/client/analysis.ts#L185) | TypeAlias | `` typeof Variance.Type `` |
| [`ViewKey`](../../tools/norn-ts/src/client/index.ts#L239) | TypeAlias | `` { [K in TextColumn<Row>]: Readonly<Pick<Row, K> & Partial<Pick<Row, TextColumn<Row>>>> }[TextColumn<Row>] `` |
| [`ViewRead`](../../tools/norn-ts/src/client/index.ts#L230) | Interface | Required fields: `viewId`, `rowCounts`, `limit`, `decode`. |
| [`acceptReview`](../../tools/norn-ts/src/client/review.ts#L108) | Function | `` Promise<ReviewCommit> `` |
| [`actionCaller`](../../tools/norn-ts/src/client/index.ts#L298) | Variable | — |
| [`analyse`](../../tools/norn-ts/src/client/analysis.ts#L228) | Function | `` Promise<AnalysisAnswer<Goal["kind"]>> `` |
| [`analysisPartRows`](../../tools/norn-ts/src/client/analysis.ts#L203) | Function | `` AnalysisPartRows \| null `` |
| [`appendForecastHistory`](../../tools/norn-ts/src/client/forecast-history.ts#L164) | Function | `` ReadonlyArray<ForecastHistoryEvent> `` |
| [`canonicalJson`](src/norn1.ts#L23) | Function | `` string `` |
| [`capacitySchedules`](../../tools/norn-ts/src/client/decision.ts#L32) | Function | `` ReadonlyArray<ReadonlyArray<number>> `` |
| [`clientRefusal`](../../tools/norn-ts/src/client/wire.ts#L81) | Variable | — |
| [`compareCapabilities`](../../tools/norn-ts/src/client/impact.ts#L192) | Function | — |
| [`compareImpact`](../../tools/norn-ts/src/client/impact.ts#L151) | Function | `` ImpactEvidence `` |
| [`components`](src/generated/norn-api.ts#L422) | Interface | — |
| [`computeOutputManifestDigest`](src/perform.ts#L201) | Function | `` Promise<Digest> `` |
| [`confirmedFacts`](../../tools/norn-ts/src/client/review.ts#L50) | Function | — |
| [`createCollaborativeBinding`](src/session.ts#L487) | Function | `` CollaborativeBinding `` |
| [`createCompositeTelemetrySink`](src/telemetry.ts#L96) | Function | `` TelemetrySink `` |
| [`createHttpTransport`](../../tools/norn-ts/src/client/http.ts#L85) | Function | `` NornTransport `` |
| [`createLoroAdapter`](src/session.ts#L67) | Function | `` CrdtDocAdapter `` |
| [`createMemoryCrdtAdapter`](src/session.ts#L109) | Function | `` MemoryCrdtAdapter `` |
| [`createNornClient`](../../tools/norn-ts/src/client/index.ts#L551) | Function | `` NornClient `` |
| [`createNornEventSink`](src/telemetry.ts#L240) | Function | `` NornEventSink `` |
| [`createPerformerRegistry`](src/perform.ts#L339) | Function | `` PerformerRegistry `` |
| [`createPostHogSink`](src/telemetry.ts#L214) | Function | `` TelemetrySink `` |
| [`createSessionClient`](src/session.ts#L473) | Function | `` SessionClient `` |
| [`createTelemetryEvent`](src/telemetry.ts#L58) | Function | `` TelemetryEvent `` |
| [`decodeBase64Url`](src/session.ts#L217) | Function | `` Uint8Array `` |
| [`decodeEnvelope`](../../tools/norn-ts/src/client/wire.ts#L215) | Function | `` ObjectEnvelope \| null `` |
| [`decodeField`](../../tools/norn-ts/src/client/index.ts#L89) | Function | `` Decoded<unknown> `` |
| [`decodePage`](../../tools/norn-ts/src/client/wire.ts#L248) | Function | `` EnvelopePage \| null `` |
| [`decodePending`](../../tools/norn-ts/src/client/wire.ts#L185) | Function | `` PendingDecision \| null `` |
| [`decodeReceipt`](../../tools/norn-ts/src/client/wire.ts#L177) | Function | `` ActionReceipt \| null `` |
| [`decodeRecord`](../../tools/norn-ts/src/client/index.ts#L147) | Function | `` Decoded<unknown> `` |
| [`decodeRefusal`](../../tools/norn-ts/src/client/wire.ts#L126) | Function | `` Refusal `` |
| [`defineEffectPerformer`](src/perform.ts#L225) | Function | `` Performer<I, O> `` |
| [`definePerformer`](src/perform.ts#L214) | Function | `` Performer<I, O> `` |
| [`encodeBase64Url`](src/session.ts#L209) | Function | `` string `` |
| [`evaluateForecastHistory`](../../tools/norn-ts/src/client/forecast-history.ts#L196) | Function | `` ForecastHistoryReport `` |
| [`formatNornTelemetryBatch`](src/telemetry.ts#L145) | Function | `` string `` |
| [`formatPostHogBatch`](src/telemetry.ts#L124) | Function | `` string `` |
| [`hashTelemetryId`](src/telemetry.ts#L43) | Function | `` string `` |
| [`historyFor`](../../tools/norn-ts/src/client/review.ts#L46) | Function | `` readonly ReviewedClaim[] `` |
| [`hostedTransport`](../../tools/norn-ts/src/client/index.ts#L365) | Function | `` NornTransport `` |
| [`isMasked`](../../tools/norn-ts/src/v2/hooks.ts#L72) | Variable | — |
| [`isWellFormedDigest`](src/perform.ts#L197) | Function | `` value is Digest `` |
| [`maskedValue`](../../tools/norn-ts/src/v2/hooks.ts#L62) | Variable | — |
| [`mountCapacityDecisionPanel`](../../tools/norn-ts/src/client/decision-panel.ts#L190) | Function | `` () => void `` |
| [`objectDecoder`](../../tools/norn-ts/src/client/index.ts#L218) | Variable | — |
| [`objectIdOf`](../../tools/norn-ts/src/client/index.ts#L53) | Variable | — |
| [`parseDate`](../../tools/norn-ts/src/client/index.ts#L63) | Variable | — |
| [`parseDecimal`](../../tools/norn-ts/src/client/index.ts#L61) | Variable | — |
| [`parseExactJson`](src/exact-json.ts#L11) | Function | `` ExactJson \| undefined `` |
| [`paths`](src/generated/norn-api.ts#L188) | Interface | — |
| [`readJson`](src/exact-json.ts#L15) | Function | `` Json<N> \| undefined `` |
| [`recordCapacity`](../../tools/norn-ts/src/client/live-forecast.ts#L19) | Function | `` Promise<ForecastHistoryReport> `` |
| [`revealed`](../../tools/norn-ts/src/v2/hooks.ts#L60) | Variable | — |
| [`reviewEvidence`](../../tools/norn-ts/src/client/review.ts#L69) | Function | `` Promise<ReviewAnswer> `` |
| [`trackCapacity`](../../tools/norn-ts/src/client/live-forecast.ts#L72) | Function | `` () => void `` |
| [`validImpactProjection`](../../tools/norn-ts/src/client/impact.ts#L71) | Function | `` boolean `` |
| [`viewQuery`](../../tools/norn-ts/src/client/index.ts#L246) | Variable | — |
| [`wasmLocalCell`](../../tools/norn-ts/src/client/local-cell.ts#L66) | Function | `` LocalCell `` |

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
| [`NornActions`](../../tools/norn-ts/src/client/effect.ts#L5) | Class | — |
| [`actionStates`](../../tools/norn-ts/src/client/effect.ts#L32) | Variable | — |
| [`checkAction`](../../tools/norn-ts/src/client/effect.ts#L47) | Variable | — |
| [`nornActionsLayer`](../../tools/norn-ts/src/client/effect.ts#L7) | Variable | — |
| [`objectStates`](../../tools/norn-ts/src/client/effect.ts#L9) | Variable | — |
| [`submitAction`](../../tools/norn-ts/src/client/effect.ts#L50) | Variable | — |

## `@norn/sdk/schema`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`Schemas`](src/schema.ts#L3) | TypeAlias | `` components["schemas"] `` |
| [`components`](src/generated/norn-api.ts#L422) | Interface | — |
| [`paths`](src/generated/norn-api.ts#L188) | Interface | — |

## `@norn/sdk/legacy`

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
| [`LiveStreamItem`](src/live.ts#L333) | TypeAlias | `` \| { readonly kind: "snapshot"; readonly snapshot: LiveSnapshot } \| { readonly kind: "refused"; readonly refusal: LiveRefusal } `` |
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
| [`Schemas`](src/legacy/schema.ts#L3) | TypeAlias | `` components["schemas"] `` |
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
| [`components`](src/legacy/generated/norn-api.ts#L1611) | Interface | — |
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
| [`liveSubscriptionIterable`](src/live.ts#L337) | Function | `` AsyncIterable<LiveStreamItem> `` |
| [`parseExactJson`](src/exact-json.ts#L11) | Function | `` ExactJson \| undefined `` |
| [`paths`](src/legacy/generated/norn-api.ts#L794) | Interface | — |
| [`readRefusal`](src/client.ts#L134) | Function | `` Refusal \| null `` |
| [`scenarios`](src/scenarios.ts#L52) | Function | `` Scenarios<M, O> `` |

## `@norn/sdk/legacy/effect`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`EffectCallSuccess`](src/effect-bridge.ts#L61) | TypeAlias | `` \| { readonly kind: "receipt"; readonly receipt: ActionReceipt } \| { readonly kind: "pending"; readonly decision: PendingDecision } `` |
| [`EffectCatalogSuccess`](src/effect-bridge.ts#L65) | TypeAlias | — |
| [`EffectDocumentSuccess`](src/effect-bridge.ts#L70) | Interface | Required fields: `kind`, `status`, `document`. |
| [`EffectFileSuccess`](src/effect-bridge.ts#L77) | Interface | Required fields: `kind`, `status`, `contentType`, `bytes`. |
| [`EffectNornClient`](src/legacy/effect.ts#L23) | TypeAlias | `` ReturnType<typeof createEffectNornClient<M, O>> `` |
| [`NornEffectError`](src/effect-bridge.ts#L59) | TypeAlias | `` NornRefusalError \| NornUnavailable `` |
| [`NornPendingError`](src/effect-bridge.ts#L22) | Class | — |
| [`NornRefusalError`](src/effect-bridge.ts#L12) | Class | — |
| [`createEffectNornClient`](src/legacy/effect.ts#L12) | Function | — |

## `@norn/sdk/legacy/live`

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
| [`LiveStreamItem`](src/live.ts#L333) | TypeAlias | `` \| { readonly kind: "snapshot"; readonly snapshot: LiveSnapshot } \| { readonly kind: "refused"; readonly refusal: LiveRefusal } `` |
| [`LiveSubscribeOptions`](src/live.ts#L37) | Interface | Optional fields: `onStale`, `onRefused`. |
| [`SocketLike`](src/live.ts#L43) | Interface | Required fields: `readyState`. |
| [`liveSubscriptionIterable`](src/live.ts#L337) | Function | `` AsyncIterable<LiveStreamItem> `` |

## `@norn/sdk/legacy/schema`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`Schemas`](src/legacy/schema.ts#L3) | TypeAlias | `` components["schemas"] `` |
| [`components`](src/legacy/generated/norn-api.ts#L1611) | Interface | — |
| [`paths`](src/legacy/generated/norn-api.ts#L794) | Interface | — |
