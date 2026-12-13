import { Effect, Schema } from "effect"

const pattern = (source: string) => Schema.isPattern(new RegExp(source))

const $ActionCallOutcome = Schema.Literals(["committed", "replayed"])
const $ActionCommit = Schema.Struct({ commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), receiptHash: Schema.String, recordedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $TraceContext = Schema.Struct({ intentRef: Schema.optionalKey(Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(512))), sessionDigest: Schema.optionalKey(Schema.String.check(pattern("^sha256:[0-9a-f]{64}$"))), traceId: Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(256)) })
const $ActionReceipt = Schema.Struct({ objectId: Schema.String, objectType: Schema.String, outcome: $ActionCallOutcome, receipt: $ActionCommit, trace: Schema.optionalKey($TraceContext), version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornActionInput = Schema.Record(Schema.String, Schema.Unknown)
const $ActionRequest = Schema.Struct({ idempotencyKey: Schema.String, input: $NornActionInput, trace: Schema.optionalKey($TraceContext) })
const $AdHocTraceRequest = Schema.Struct({ bucket: Schema.String, knownAsOf: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), lineageRef: Schema.String, nowMs: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), question: Schema.Record(Schema.String, Schema.Unknown) })
const $AdmitDefinitionRequest = Schema.Struct({ id: Schema.String, kind: Schema.String, payload: Schema.Record(Schema.String, Schema.Unknown) })
const $RefusalSpan = Schema.Struct({ pointer: Schema.String })
const $RefusalDiagnostic = Schema.Struct({ code: Schema.String, law: Schema.optionalKey(Schema.NullOr(Schema.String)), message: Schema.String, severity: Schema.String, span: Schema.NullOr($RefusalSpan), witness: Schema.optionalKey(Schema.Record(Schema.String, Schema.Unknown)) })
const $AdmitDefinitionResponse = Schema.Struct({ admitted: Schema.Boolean, diagnostics: Schema.mutable(Schema.Array($RefusalDiagnostic)), restatement: Schema.NullOr(Schema.String), restatementSha256: Schema.NullOr(Schema.String) })
const $ApplyOutcome = Schema.Literals(["installed", "unchanged"])
const $BeginStageRequest = Schema.Struct({ expectedBytes: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), expectedSha256: Schema.String, expectedVersion: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), id: Schema.optionalKey(Schema.NullOr(Schema.String)), kind: Schema.optionalKey(Schema.NullOr(Schema.String)), metadata: Schema.optionalKey(Schema.Record(Schema.String, Schema.Unknown)), totalParts: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), ttlSeconds: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))) })
const $CatalogLink = Schema.Struct({ id: Schema.String, target: Schema.String })
const $CatalogProperty = Schema.Struct({ id: Schema.String, type: Schema.optionalKey(Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown))) })
const $CatalogObjectType = Schema.Struct({ links: Schema.mutable(Schema.Array($CatalogLink)), name: Schema.String, properties: Schema.mutable(Schema.Array($CatalogProperty)) })
const $CompileTransformRequest = Schema.Struct({ id: Schema.String, sql: Schema.String, title: Schema.String, version: Schema.String })
const $ComposeColumnAdditivity = Schema.Literals(["additive", "semi_additive", "non_additive"])
const $ComposeColumnSpec = Schema.Struct({ additivity: Schema.optionalKey($ComposeColumnAdditivity), currency: Schema.optionalKey(Schema.NullOr(Schema.String)), isKey: Schema.optionalKey(Schema.Boolean), name: Schema.String, unit: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $ComposeInputViewSpec = Schema.Struct({ columns: Schema.mutable(Schema.Array($ComposeColumnSpec)), readReceiptSha256: Schema.String.check(pattern("^[0-9a-f]{64}$")), rows: Schema.mutable(Schema.Array(Schema.Record(Schema.String, Schema.Unknown))), snapshotSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), viewName: Schema.String })
const $ComposeLimitsSpec = Schema.Struct({ maxInputRows: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), maxMemoryBytes: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), maxOutputRows: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))) })
const $ComposeHttpRequest = Schema.Struct({ inputs: Schema.mutable(Schema.Array($ComposeInputViewSpec)), limits: Schema.optionalKey(Schema.NullOr($ComposeLimitsSpec)), sql: Schema.String })
const $DatasetLoadRequest = Schema.Struct({ mapping: Schema.optionalKey(Schema.NullOr(Schema.String)), objectType: Schema.String, requestKey: Schema.optionalKey(Schema.NullOr(Schema.String)), uploadId: Schema.String })
const $DecideOutcome = Schema.Literals(["decided", "replayed"])
const $RefusalCategory = Schema.Literals(["visibility", "permission", "precondition", "conflict", "invalid", "limit", "internal"])
const $RefusalFormat = Schema.Literals(["norn/refusal@2"])
const $NornIrObjectTypeName = Schema.String.check(pattern("^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*\\.[A-Z][A-Za-z0-9]*$"))
const $NornIrInterfaceName = Schema.String.check(pattern("^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*\\.[A-Z][A-Za-z0-9]*$"))
const $NornIrInvariantOwner = Schema.Union([Schema.Struct({ kind: Schema.Literals(["object"]), name: $NornIrObjectTypeName }), Schema.Struct({ kind: Schema.Literals(["interface"]), name: $NornIrInterfaceName })])
const $NornIrDataQualityRuleRef = Schema.Union([Schema.Struct({ artifactId: Schema.String, kind: Schema.Literals(["law"]), lawId: Schema.String, version: Schema.String }), Schema.Struct({ invariantId: Schema.String.check(pattern("^[a-z][a-z0-9_]*$")), kind: Schema.Literals(["invariant"]), owner: $NornIrInvariantOwner, version: Schema.String }), Schema.Struct({ id: Schema.String, kind: Schema.Literals(["builtin"]), version: Schema.String })])
const $NornIrRefusalReason = Schema.Struct({ law: Schema.String, pin: Schema.optionalKey(Schema.NullOr($NornIrDataQualityRuleRef)), subject: Schema.String, values: Schema.Record(Schema.String, Schema.Unknown) })
const $Refusal = Schema.Struct({ decidedAt: Schema.optionalKey(Schema.String), incidentId: Schema.optionalKey(Schema.String), restatement: Schema.optionalKey(Schema.String), restatementSha256: Schema.optionalKey(Schema.String), category: $RefusalCategory, code: Schema.String, diagnostics: Schema.optionalKey(Schema.mutable(Schema.Array($RefusalDiagnostic))), explanation: Schema.String, format: $RefusalFormat, message: Schema.String, reason: Schema.NullOr($NornIrRefusalReason), retryable: Schema.Boolean })
const $DecidedCallState = Schema.Literals(["committed", "refused", "not_executed"])
const $DecidedCall = Schema.Struct({ code: Schema.optionalKey(Schema.NullOr(Schema.String)), committed: Schema.Boolean, state: $DecidedCallState })
const $DecisionResolution = Schema.Struct({ atMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), by: Schema.optionalKey(Schema.NullOr(Schema.String)), call: Schema.optionalKey(Schema.NullOr($DecidedCall)), choice: Schema.optionalKey(Schema.NullOr(Schema.String)), resolution: Schema.String })
const $DecideRefusal = Schema.Struct({ decidedAt: Schema.optionalKey(Schema.String), incidentId: Schema.optionalKey(Schema.String), restatement: Schema.optionalKey(Schema.String), restatementSha256: Schema.optionalKey(Schema.String), category: $RefusalCategory, code: Schema.String, diagnostics: Schema.optionalKey(Schema.mutable(Schema.Array($RefusalDiagnostic))), explanation: Schema.String, format: $RefusalFormat, message: Schema.String, reason: Schema.NullOr($NornIrRefusalReason), retryable: Schema.Boolean, resolution: Schema.optionalKey(Schema.NullOr($DecisionResolution)) })
const $DecideRequest = Schema.Struct({ choice: Schema.String, idempotencyKey: Schema.String, note: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $DecidedDecision = Schema.Struct({ choice: Schema.String, decidedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), decidedBy: Schema.String, id: Schema.String, note: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $DecidedReceipt = Schema.Struct({ commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), receiptHash: Schema.String, recordedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $DecidedRun = Schema.Struct({ id: Schema.String, state: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $Decided = Schema.Struct({ call: Schema.optionalKey(Schema.NullOr($DecidedCall)), decision: $DecidedDecision, outcome: $DecideOutcome, receipt: $DecidedReceipt, run: $DecidedRun })
const $DecisionCall = Schema.Struct({ action: Schema.String, definition: Schema.String, input: Schema.Record(Schema.String, Schema.Unknown), trace: Schema.optionalKey($TraceContext) })
const $DecisionSubject = Schema.Struct({ id: Schema.String, objectType: Schema.String })
const $DecisionContext = Schema.Struct({ subjects: Schema.mutable(Schema.Array($DecisionSubject)) })
const $DecisionFlow = Schema.Struct({ ruleId: Schema.String, title: Schema.optionalKey(Schema.NullOr(Schema.String)), version: Schema.String })
const $DecisionOptionEffect = Schema.Struct({ action: Schema.optionalKey(Schema.NullOr(Schema.String)), binding: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $DecisionOptionDocument = Schema.Struct({ effect: $DecisionOptionEffect, id: Schema.String, label: Schema.String, scope: Schema.String })
const $DecisionRisk = Schema.Literals(["low", "medium", "high"])
const $DecisionRun = Schema.Struct({ generation: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), id: Schema.String, state: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $DecisionStep = Schema.Struct({ id: Schema.String, label: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $DecisionDocument = Schema.Struct({ agentPick: Schema.optionalKey(Schema.NullOr(Schema.String)), call: Schema.optionalKey(Schema.NullOr($DecisionCall)), context: $DecisionContext, expiresAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), flow: $DecisionFlow, id: Schema.String, inputSchema: Schema.optionalKey(Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown))), options: Schema.mutable(Schema.Array($DecisionOptionDocument)), question: Schema.String, requestedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), risk: $DecisionRisk, run: $DecisionRun, step: $DecisionStep })
const $DecisionsPage = Schema.Struct({ items: Schema.mutable(Schema.Array($DecisionDocument)), nextCursor: Schema.optionalKey(Schema.NullOr(Schema.String)), serverNowMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), total: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), totalCapped: Schema.optionalKey(Schema.Boolean) })
const $FlowSummary = Schema.Struct({ flowId: Schema.String, ruleArtifactId: Schema.String, runType: Schema.String, title: Schema.optionalKey(Schema.NullOr(Schema.String)), version: Schema.String })
const $DefinitionReceipt = Schema.Struct({ commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), receiptHash: Schema.NullOr(Schema.String), recordedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $SignoffDocument = Schema.Struct({ restatementSha256: Schema.String, signedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), signer: Schema.String })
const $DefinitionDocument = Schema.Struct({ flow: Schema.optionalKey(Schema.NullOr($FlowSummary)), id: Schema.String, kind: Schema.String, lifecycle: Schema.String, payload: Schema.Record(Schema.String, Schema.Unknown), receipt: $DefinitionReceipt, restatement: Schema.NullOr(Schema.String), restatementSha256: Schema.NullOr(Schema.String), signoff: Schema.NullOr($SignoffDocument), version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $DefinitionSummary = Schema.Struct({ canStart: Schema.optionalKey(Schema.NullOr(Schema.Boolean)), id: Schema.String, kind: Schema.String, lifecycle: Schema.String, pinnedVersion: Schema.optionalKey(Schema.NullOr(Schema.String)), title: Schema.String, updatedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $DefinitionPage = Schema.Struct({ cursor: Schema.optionalKey(Schema.NullOr(Schema.String)), items: Schema.mutable(Schema.Array($DefinitionSummary)) })
const $PlannedArtifact = Schema.Struct({ artifactId: Schema.String, fromVersion: Schema.optionalKey(Schema.NullOr(Schema.String)), kind: Schema.String, toVersion: Schema.String })
const $PlannedApproval = Schema.Struct({ fromRevision: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), id: Schema.String, restatement: Schema.String, restatementSha256: Schema.String, unchanged: Schema.Boolean })
const $PlanRippleBudgetExceeded = Schema.Struct({ detail: Schema.String, limit: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), resource: Schema.String })
const $PlanRippleImpactKind = Schema.Literals(["direct_change", "specialization_affected", "writer_affected", "law_affected", "lifecycle_affected", "policy_affected", "projection_or_ui_affected", "removed_dependency_broken"])
const $PlanRippleEntry = Schema.Struct({ artifactId: Schema.String, impactKind: $PlanRippleImpactKind, kind: Schema.String, triggeredBy: Schema.mutable(Schema.Array(Schema.String)), via: Schema.mutable(Schema.Array(Schema.String)) })
const $PlanRippleStatus = Schema.Literals(["exact", "unknown"])
const $PlanRippleReport = Schema.Struct({ budgetExceeded: Schema.optionalKey($PlanRippleBudgetExceeded), reason: Schema.optionalKey(Schema.String), ripples: Schema.mutable(Schema.Array($PlanRippleEntry)), roots: Schema.mutable(Schema.Array(Schema.String)), status: $PlanRippleStatus })
const $DefinitionsPlan = Schema.Struct({ added: Schema.mutable(Schema.Array($PlannedArtifact)), approvals: Schema.optionalKey(Schema.mutable(Schema.Array($PlannedApproval))), baseVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), changed: Schema.mutable(Schema.Array($PlannedArtifact)), checkedObjects: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), diagnostics: Schema.mutable(Schema.Array($RefusalDiagnostic)), newObjectTypes: Schema.mutable(Schema.Array(Schema.String)), nextVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), receiptSha256: Schema.String, ripples: Schema.optionalKey($PlanRippleReport), same: Schema.mutable(Schema.Array(Schema.String)), unchanged: Schema.Boolean })
const $DefinitionsApplied = Schema.Struct({ commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), definitionsVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), outcome: $ApplyOutcome, plan: $DefinitionsPlan, previousVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), receiptSha256: Schema.String })
const $SignoffRequest = Schema.Struct({ restatementSha256: Schema.String })
const $InstallDefinitionRequest = Schema.Struct({ expectedVersion: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), id: Schema.String, kind: Schema.String, payload: Schema.Record(Schema.String, Schema.Unknown), signoff: Schema.optionalKey(Schema.NullOr($SignoffRequest)) })
const $NornIrArtifactKind = Schema.Union([Schema.Literals(["entity", "relation", "action", "rule", "connector", "widget", "customization", "setting", "business_pack", "policy"]), Schema.Literals(["derived"]), Schema.Literals(["source_schema"]), Schema.Literals(["mapping"]), Schema.Literals(["law"]), Schema.Literals(["defined_concept"]), Schema.Literals(["labels"]), Schema.Literals(["model"])])
const $NornIrArtifactDependency = Schema.Struct({ artifactId: Schema.String, kind: $NornIrArtifactKind, required: Schema.Boolean, version: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornIrArtifactLifecycle = Schema.Literals(["draft", "proposed", "approved", "active", "deprecated", "superseded", "rejected"])
const $NornIrProvenanceSource = Schema.Literals(["authoring_sdk", "agent", "migration", "import", "system"])
const $NornIrArtifactProvenance = Schema.Struct({ actorId: Schema.optionalKey(Schema.NullOr(Schema.String)), createdAt: Schema.optionalKey(Schema.NullOr(Schema.String)), source: $NornIrProvenanceSource, sourcePath: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornIrScopeRef = Schema.Struct({ businessUnitId: Schema.optionalKey(Schema.NullOr(Schema.String)), environmentId: Schema.optionalKey(Schema.NullOr(Schema.String)), orgId: Schema.optionalKey(Schema.NullOr(Schema.String)), tenantId: Schema.optionalKey(Schema.NullOr(Schema.String)), workspaceId: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornArtifactEnvelope = Schema.Struct({ artifactId: Schema.String, dependencies: Schema.mutable(Schema.Array($NornIrArtifactDependency)), irVersion: Schema.String, kind: Schema.Literals(["action", "business_pack", "connector", "customization", "defined_concept", "derived", "entity", "labels", "law", "mapping", "model", "policy", "relation", "rule", "setting", "source_schema", "widget"]), lifecycle: $NornIrArtifactLifecycle, name: Schema.String, namespace: Schema.String, payload: Schema.Unknown, provenance: $NornIrArtifactProvenance, scope: $NornIrScopeRef, version: Schema.String })
const $DefinitionsChangeRequest = Schema.Struct({ approvals: Schema.optionalKey(Schema.mutable(Schema.Array($InstallDefinitionRequest))), artifacts: Schema.mutable(Schema.Array($NornArtifactEnvelope)), expectedVersion: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))) })
const $EntityBlockingRule = Schema.Struct({ field: Schema.String, prefixChars: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), strategy: Schema.String })
const $EntityComparisonRule = Schema.Struct({ comparator: Schema.String, field: Schema.String, threshold: Schema.optionalKey(Schema.NullOr(Schema.Finite)) })
const $EntityResolveRecord = Schema.Struct({ fields: Schema.optionalKey(Schema.Record(Schema.String, Schema.String)), id: Schema.String })
const $EntityResolveRequest = Schema.Struct({ blockingRules: Schema.optionalKey(Schema.mutable(Schema.Array($EntityBlockingRule))), comparisonRules: Schema.optionalKey(Schema.mutable(Schema.Array($EntityComparisonRule))), config: Schema.optionalKey(Schema.Unknown), records: Schema.optionalKey(Schema.mutable(Schema.Array($EntityResolveRecord))), vectorSearch: Schema.optionalKey(Schema.Unknown) })
const $EvaluateRequest = Schema.Struct({ knownAsOf: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), nowMs: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), question: Schema.Record(Schema.String, Schema.Unknown) })
const $ScenarioVisibility = Schema.Literals(["private", "cell"])
const $ForkScenarioRequest = Schema.Struct({ atCommit: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), name: Schema.String, visibility: Schema.optionalKey($ScenarioVisibility) })
const $NornIcebergDataFile = Schema.Struct({ content: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), fileFormat: Schema.String, filePath: Schema.String, fileSizeInBytes: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), recordCount: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), sha256: Schema.String })
const $IcebergImportRequest = Schema.Struct({ commit: Schema.optionalKey(Schema.Boolean), dataFiles: Schema.mutable(Schema.Array($NornIcebergDataFile)), metadata: Schema.Unknown, objectType: Schema.String, pinnedSnapshotId: Schema.optionalKey(Schema.NullOr(Schema.Int)), requestKey: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $InstallDefinitionResponse = Schema.Struct({ flow: Schema.optionalKey(Schema.NullOr($FlowSummary)), id: Schema.String, installed: Schema.Boolean, receipt: $DefinitionReceipt, version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $IntelligenceCompiler = Schema.Literals(["optimize", "hierarchical", "survival", "reconcile", "stochastic", "digital_twin", "ocel", "anomaly", "blast_radius", "causal", "compliance", "variance"])
const $IntelligenceSnapshot = Schema.Struct({ definitionSha256: Schema.String, sequence: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $IntelligenceRequest = Schema.Struct({ input: Schema.Unknown, snapshot: Schema.optionalKey(Schema.NullOr($IntelligenceSnapshot)) })
const $NornIrLayoutEdgeLayout = Schema.Struct({ name: Schema.optionalKey(Schema.NullOr(Schema.String)), targetHandle: Schema.optionalKey(Schema.NullOr(Schema.String)), type: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornIrLayoutColumnLayout = Schema.Struct({ width: Schema.optionalKey(Schema.NullOr(Schema.Finite)) })
const $NornIrLayoutCanvasPosition = Schema.Struct({ x: Schema.Finite, y: Schema.Finite })
const $NornIrLayoutRowLayout = Schema.Struct({ folded: Schema.optionalKey(Schema.NullOr(Schema.Boolean)) })
const $NornIrLayoutNodeLayout = Schema.Struct({ columns: Schema.optionalKey(Schema.Record(Schema.String, $NornIrLayoutColumnLayout)), description: Schema.optionalKey(Schema.NullOr(Schema.String)), folded: Schema.optionalKey(Schema.NullOr(Schema.Boolean)), position: Schema.optionalKey(Schema.NullOr($NornIrLayoutCanvasPosition)), rows: Schema.optionalKey(Schema.Record(Schema.String, $NornIrLayoutRowLayout)) })
const $NornIrLayoutLayoutViewport = Schema.Struct({ x: Schema.Finite, y: Schema.Finite, zoom: Schema.Finite })
const $NornIrLayoutArtifactLayout = Schema.Struct({ edges: Schema.optionalKey(Schema.Record(Schema.String, $NornIrLayoutEdgeLayout)), nodes: Schema.optionalKey(Schema.Record(Schema.String, $NornIrLayoutNodeLayout)), settings: Schema.optionalKey(Schema.Unknown), viewport: Schema.optionalKey(Schema.NullOr($NornIrLayoutLayoutViewport)) })
const $LayoutSidecar = Schema.Struct({ artifacts: Schema.Record(Schema.String, $NornIrLayoutArtifactLayout), layoutVersion: Schema.Literals(["0.1"]) })
const $LiveClientMessage = Schema.Union([Schema.Struct({ id: Schema.String, path: Schema.String, type: Schema.Literals(["subscribe"]) }), Schema.Struct({ id: Schema.String, type: Schema.Literals(["unsubscribe"]) })])
const $LiveServerMessage = Schema.Union([Schema.Struct({ body: Schema.Unknown, digest: Schema.String, id: Schema.String, status: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), type: Schema.Literals(["snapshot"]) }), Schema.Struct({ code: Schema.String, id: Schema.NullOr(Schema.String), message: Schema.String, type: Schema.Literals(["refused"]) })])
const $McpError = Schema.Struct({ code: Schema.Int, data: $Refusal, message: Schema.String })
const $McpMessage = Schema.Struct({ id: Schema.optionalKey(Schema.Union([Schema.String, Schema.Finite])), jsonrpc: Schema.String, method: Schema.String, params: Schema.optionalKey(Schema.Record(Schema.String, Schema.Unknown)) })
const $McpReply = Schema.Struct({ error: Schema.optionalKey(Schema.NullOr($McpError)), id: Schema.Union([Schema.String, Schema.Finite]), jsonrpc: Schema.String, result: Schema.optionalKey(Schema.Record(Schema.String, Schema.Unknown)) })
const $MiningRational = Schema.Struct({ denominator: Schema.optionalKey(Schema.Int), numerator: Schema.Int })
const $MiningCandidateCoordinate = Schema.Struct({ id: Schema.String, scope: Schema.Record(Schema.String, Schema.String), unitCode: Schema.String, unitSystem: Schema.String, weight: $MiningRational })
const $MiningCoordinate = Schema.Struct({ id: Schema.String, scope: Schema.optionalKey(Schema.Record(Schema.String, Schema.String)), unitCode: Schema.String, unitSystem: Schema.optionalKey(Schema.String), weight: Schema.optionalKey(Schema.NullOr($MiningRational)) })
const $MiningCounterexample = Schema.Struct({ coordinate: Schema.String, record: Schema.String, residual: $MiningRational })
const $MiningObservedFlow = Schema.Struct({ delta: Schema.mutable(Schema.Array($MiningRational)), record: Schema.String })
const $MiningDiscoverRequest = Schema.Struct({ anchors: Schema.mutable(Schema.Array(Schema.NullOr($MiningRational))), coordinates: Schema.mutable(Schema.Array($MiningCoordinate)), observations: Schema.mutable(Schema.Array($MiningObservedFlow)), trainingRecords: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), window: Schema.String })
const $NornActionConsumption = Schema.Literals(["unrestricted", "affine", "linear"])
const $NornActionEffect = Schema.Literals(["upsert_input_object", "fire_transition", "mutate_parent_with_rows"])
const $NornActionInputLink = Schema.Struct({ field: Schema.String, objectKind: Schema.String })
const $NornActionIntervalBound = Schema.Struct({ input: Schema.String, property: Schema.String })
const $NornActionInterval = Schema.Struct({ end: $NornActionIntervalBound, start: $NornActionIntervalBound })
const $NornActionConfirmation = Schema.Literals(["none", "click", "typed"])
const $NornActionUiEffects = Schema.Struct({ destructive: Schema.Boolean, irreversible: Schema.Boolean, money: Schema.mutable(Schema.Array(Schema.String)) })
const $NornActionSummary = Schema.Struct({ actionId: Schema.String, consumption: Schema.optionalKey($NornActionConsumption), description: Schema.optionalKey(Schema.NullOr(Schema.String)), effect: $NornActionEffect, inputLinks: Schema.optionalKey(Schema.mutable(Schema.Array($NornActionInputLink))), inputSchema: Schema.Record(Schema.String, Schema.Unknown), interval: Schema.optionalKey(Schema.NullOr($NornActionInterval)), objectIdField: Schema.String, objectKind: Schema.String, refusalCodes: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.String))), requiredConfirmation: Schema.optionalKey($NornActionConfirmation), title: Schema.String, toState: Schema.optionalKey(Schema.NullOr(Schema.String)), uiEffects: $NornActionUiEffects })
const $NornActionCatalog = Schema.Struct({ definitionsVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), items: Schema.mutable(Schema.Array($NornActionSummary)) })
const $NornSortDirection = Schema.Literals(["asc", "desc"])
const $NornSortKey = Schema.Struct({ direction: $NornSortDirection, property: Schema.String })
const $NornAppliedQuery = Schema.Struct({ filter: Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown)), sort: Schema.mutable(Schema.Array($NornSortKey)) })
const $NornBin = Schema.Struct({ count: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), lower: Schema.Unknown, upper: Schema.Unknown })
const $NornBuiltinDefinition = Schema.Struct({ artifact: Schema.Record(Schema.String, Schema.Unknown), sha256: Schema.String })
const $NornColumnOrigin = Schema.Struct({ input: Schema.String, property: Schema.String })
const $NornTransformInput = Schema.Struct({ alias: Schema.String, artifactId: Schema.String, objectType: Schema.String, version: Schema.String })
const $NornTransformColumn = Schema.Struct({ additivity: Schema.String, currencyFrom: Schema.NullOr(Schema.String), identity: Schema.NullOr(Schema.String), label: Schema.NullOr(Schema.String), markings: Schema.mutable(Schema.Array(Schema.String)), name: Schema.String, nullable: Schema.Boolean, origins: Schema.mutable(Schema.Array($NornColumnOrigin)), type: Schema.String, unitFrom: Schema.mutable(Schema.Array(Schema.String)) })
const $NornTransformNode = Schema.Struct({ columns: Schema.mutable(Schema.Array($NornTransformColumn)), grain: Schema.mutable(Schema.Array(Schema.String)), id: Schema.String, inputs: Schema.mutable(Schema.Array(Schema.String)), op: Schema.String })
const $NornRefresh = Schema.Struct({ maxAgeMs: Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), policy: Schema.String })
const $NornTransformPlan = Schema.Struct({ inputs: Schema.mutable(Schema.Array($NornTransformInput)), nodes: Schema.mutable(Schema.Array($NornTransformNode)), output: Schema.String, refresh: Schema.NullOr($NornRefresh), transform: Schema.String, version: Schema.String, viewId: Schema.String })
const $NornCompiledTransform = Schema.Struct({ admitted: Schema.Boolean, artifact: Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown)), diagnostics: Schema.mutable(Schema.Array($RefusalDiagnostic)), plan: Schema.NullOr($NornTransformPlan) })
const $NornComposeReceipt = Schema.Struct({ columns: Schema.mutable(Schema.Array(Schema.String)), derivedSql: Schema.Boolean, inputReceiptDigests: Schema.Record(Schema.String, Schema.String), planSha256: Schema.String, rowCount: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), rows: Schema.mutable(Schema.Array(Schema.Record(Schema.String, Schema.Unknown))), snapshotSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornCvarCertificate = Schema.Struct({ alphaBps: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), constraintName: Schema.String, maxTailLoss: Schema.Finite, realizedCvar: Schema.Finite, satisfied: Schema.Boolean, scenarioCount: Schema.String, varEstimate: Schema.Finite, worstScenarioLoss: Schema.Finite })
const $NornDatasetFile = Schema.Struct({ bytes: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), rows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), sha256: Schema.String, uri: Schema.String })
const $NornLineageFile = Schema.Struct({ row: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), sha256: Schema.String, uri: Schema.String })
const $NornRowFinding = Schema.Struct({ holds: Schema.Boolean, label: Schema.String, rule: Schema.String })
const $NornDatasetLineage = Schema.Struct({ commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), data: Schema.optionalKey(Schema.NullOr($NornLineageFile)), findings: Schema.mutable(Schema.Array($NornRowFinding)), held: Schema.Boolean, manifest: Schema.String, objectType: Schema.String, refused: Schema.optionalKey(Schema.NullOr(Schema.String)), row: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), source: $NornLineageFile })
const $NornRuleFindings = Schema.Struct({ holds: Schema.Boolean, label: Schema.String, rows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornDatasetLoad = Schema.Struct({ bytes: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), connectionId: Schema.String, data: $NornDatasetFile, findings: Schema.Record(Schema.String, $NornRuleFindings), held: $NornDatasetFile, heldByRules: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), load: Schema.String, manifest: Schema.String, millis: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), objectType: Schema.String, reasons: Schema.Record(Schema.String, Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), receipt: Schema.String, rejected: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), rows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), sha256: Schema.String, uri: Schema.String })
const $NornDecisionEconomicsPolicy = Schema.Struct({ criticalFractile: Schema.optionalKey(Schema.NullOr(Schema.Finite)), decisionId: Schema.String, enforcedValue: Schema.optionalKey(Schema.NullOr(Schema.Finite)), falseNegativeCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)), falsePositiveCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)), kind: Schema.String, overageCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)), overridesExpectedCostValue: Schema.optionalKey(Schema.NullOr(Schema.Finite)), rationale: Schema.optionalKey(Schema.NullOr(Schema.String)), threshold: Schema.optionalKey(Schema.NullOr(Schema.Finite)), tier: Schema.optionalKey(Schema.NullOr(Schema.String)), underageCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)) })
const $NornQueryTotal = Schema.Struct({ approximate: Schema.Boolean, count: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornDefinitionsCatalog = Schema.Struct({ admitted: Schema.Literals([true]), artifacts: Schema.mutable(Schema.Array(Schema.Record(Schema.String, Schema.Unknown))), baseArtifactIds: Schema.mutable(Schema.Array(Schema.String)), builtins: Schema.mutable(Schema.Array($NornBuiltinDefinition)), diagnostics: Schema.Null, layout: $LayoutSidecar, layoutDiagnostics: Schema.Null, layoutRevision: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), objectCounts: Schema.Record(Schema.String, $NornQueryTotal), receipt: Schema.Record(Schema.String, Schema.Unknown), receiptSha256: Schema.String, registry: Schema.mutable(Schema.Array(Schema.String)), version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornEntityResolveResponse = Schema.Struct({ blocks: Schema.mutable(Schema.Array(Schema.Unknown)), clusters: Schema.mutable(Schema.Array(Schema.Unknown)), format: Schema.String, model: Schema.optionalKey(Schema.Unknown), proposals: Schema.mutable(Schema.Array(Schema.Unknown)), vectorHits: Schema.optionalKey(Schema.NullOr(Schema.mutable(Schema.Array(Schema.Unknown)))) })
const $NornEvidenceRef = Schema.Struct({ id: Schema.String, objectType: Schema.String })
const $NornFacetValue = Schema.Struct({ count: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), value: Schema.Unknown })
const $NornFacet = Schema.Struct({ nulls: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), otherRows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), property: Schema.String, values: Schema.mutable(Schema.Array($NornFacetValue)) })
const $NornGlossaryLock = Schema.Struct({ caseSensitive: Schema.Boolean, kind: Schema.String, term: Schema.String, translation: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornGuardRef = Schema.Struct({ id: Schema.String, objectType: Schema.String })
const $NornGuardRequest = Schema.Struct({ context: Schema.optionalKey(Schema.mutable(Schema.Array($NornGuardRef))), idempotencyKey: Schema.String, purpose: Schema.optionalKey(Schema.NullOr(Schema.String)), text: Schema.String })
const $NornGuardSource = Schema.Literals(["field", "detected"])
const $NornGuardToken = Schema.Struct({ field: Schema.optionalKey(Schema.NullOr(Schema.String)), kind: Schema.String, label: Schema.String, markings: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.String))), revealable: Schema.Boolean, source: $NornGuardSource, token: Schema.String })
const $NornGuarded = Schema.Struct({ guardId: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), receiptHash: Schema.String, safePrompt: Schema.String, tokens: Schema.mutable(Schema.Array($NornGuardToken)), withheld: Schema.mutable(Schema.Array(Schema.String)) })
const $NornInboxFinding = Schema.Struct({ compared: Schema.Record(Schema.String, Schema.Unknown), id: Schema.String, message: Schema.String, words: Schema.String })
const $NornMaskMode = Schema.Literals(["pseudonym", "redacted", "null", "last-n", "refuse"])
const $NornMaskedProperty = Schema.Struct({ markings: Schema.mutable(Schema.Array(Schema.String)), mode: $NornMaskMode, revealable: Schema.Boolean })
const $NornSuggestedFix = Schema.Struct({ actionId: Schema.String, arguments: Schema.Record(Schema.String, Schema.Unknown), label: Schema.String, needs: Schema.mutable(Schema.Array(Schema.String)), property: Schema.String, title: Schema.String, value: Schema.String })
const $NornHeldBackRecord = Schema.Struct({ finding: Schema.optionalKey(Schema.NullOr($NornInboxFinding)), id: Schema.String, masked: Schema.optionalKey(Schema.Record(Schema.String, $NornMaskedProperty)), objectType: Schema.String, otherFindings: Schema.optionalKey(Schema.mutable(Schema.Array($NornInboxFinding))), suggestedFix: Schema.optionalKey(Schema.NullOr($NornSuggestedFix)), target: Schema.String, values: Schema.optionalKey(Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown))) })
const $NornHeldBackGroup = Schema.Struct({ approximate: Schema.Boolean, count: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), objectType: Schema.String, rationale: Schema.optionalKey(Schema.NullOr(Schema.String)), records: Schema.mutable(Schema.Array($NornHeldBackRecord)), ruleRef: $NornIrDataQualityRuleRef, target: Schema.String, title: Schema.String })
const $NornHistogram = Schema.Struct({ bins: Schema.mutable(Schema.Array($NornBin)), kind: Schema.String })
const $NornIrUtcTimestamp = Schema.String.check(pattern("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,9})?Z$"))
const $NornQueryEngine = Schema.Literals(["ivm", "cell", "duckdb", "datafusion"])
const $NornQueryFreshness = Schema.Literals(["fresh", "exact", "stale", "incomplete"])
const $NornLedgerHead = Schema.Struct({ commits: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), hash: Schema.String, seq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornQueryMember = Schema.Struct({ amounts: Schema.NullOr(Schema.mutable(Schema.Array(Schema.NullOr(Schema.Finite)))), restricted: Schema.optionalKey(Schema.Boolean), version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornQueryRow = Schema.Struct({ bucket: Schema.Unknown, memberCount: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), members: Schema.Record(Schema.String, $NornQueryMember), membershipDigest: Schema.optionalKey(Schema.NullOr(Schema.String)), nullCounts: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))))), suppressed: Schema.optionalKey(Schema.Boolean), totals: Schema.mutable(Schema.Array(Schema.Finite)), value: Schema.NullOr(Schema.Finite) })
const $NornSourceDisagreementGroup = Schema.Struct({ property: Schema.String, subjects: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornSourceDisagreements = Schema.Struct({ bound: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), complete: Schema.Boolean, groups: Schema.mutable(Schema.Array($NornSourceDisagreementGroup)) })
const $NornQueryWatermark = Schema.Struct({ complete: Schema.Boolean, heartbeatMs: Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), observed: Schema.String })
const $NornQueryResult = Schema.Struct({ authorizationEpoch: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), complete: Schema.Boolean, definitionPin: Schema.String, effectiveAsOf: $NornIrUtcTimestamp, engine: $NornQueryEngine, exclusions: Schema.Record(Schema.String, Schema.String), freshness: $NornQueryFreshness, grain: Schema.String, knownAsOf: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), lineageRef: Schema.String, mappingPin: Schema.String, nowMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), populationPin: Schema.String, queryPin: Schema.String, revision: $NornLedgerHead, rows: Schema.Record(Schema.String, $NornQueryRow), scope: Schema.String, sourceCursors: Schema.Record(Schema.String, Schema.Record(Schema.String, Schema.String)), sourceDisagreements: Schema.optionalKey($NornSourceDisagreements), unlinked: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), watermarks: Schema.Record(Schema.String, Schema.Record(Schema.String, $NornQueryWatermark)), world: Schema.String })
const $NornWorld = Schema.Union([Schema.Literals(["main"]), Schema.Struct({ fork: Schema.Struct({ id: Schema.String }) }), Schema.Struct({ historical: Schema.Struct({ commit: Schema.String }) })])
const $NornHistoricalQuestionResult = Schema.Struct({ knowledgeTimeMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), result: $NornQueryResult, world: $NornWorld })
const $NornIcebergExport = Schema.Struct({ cellExportFormat: Schema.String, dcatCatalog: Schema.optionalKey(Schema.Unknown), format: Schema.String, interopResourceId: Schema.String, manifestEntries: Schema.mutable(Schema.Array($NornIcebergDataFile)), metadata: Schema.Unknown, metadataSha256: Schema.String, objectType: Schema.String, snapshot: Schema.String })
const $NornIcebergPlannedFile = Schema.Struct({ bytes: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), format: Schema.String, rows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), sha256: Schema.String, uri: Schema.String })
const $NornIcebergImportPlan = Schema.Struct({ committed: Schema.Boolean, files: Schema.mutable(Schema.Array($NornIcebergPlannedFile)), format: Schema.String, interopResourceId: Schema.String, location: Schema.String, manifestHash: Schema.optionalKey(Schema.NullOr(Schema.String)), objectType: Schema.String, planSha256: Schema.String, schemaId: Schema.Int, sequenceNumber: Schema.Int, snapshotId: Schema.Int, tablePin: Schema.String, tableUuid: Schema.String, totalBytes: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), totalRows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornInboxDecision = Schema.Struct({ decision: $DecisionDocument, target: Schema.String })
const $NornInboxSource = Schema.Struct({ id: Schema.String, target: Schema.String, values: Schema.Record(Schema.String, Schema.Unknown) })
const $NornInboxItem = Schema.Union([Schema.Struct({ approximate: Schema.Boolean, count: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), objectType: Schema.String, rationale: Schema.optionalKey(Schema.NullOr(Schema.String)), records: Schema.mutable(Schema.Array($NornHeldBackRecord)), ruleRef: $NornIrDataQualityRuleRef, target: Schema.String, title: Schema.String, kind: Schema.Literals(["held_back"]) }), Schema.Struct({ decision: $DecisionDocument, target: Schema.String, kind: Schema.Literals(["decision"]) }), Schema.Struct({ id: Schema.String, target: Schema.String, values: Schema.Record(Schema.String, Schema.Unknown), kind: Schema.Literals(["source_error"]) })])
const $NornInboxKind = Schema.Literals(["held_back", "decision", "source_error"])
const $NornInboxSection = Schema.Struct({ approximate: Schema.Boolean, count: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), kind: $NornInboxKind, shown: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornInbox = Schema.Struct({ items: Schema.mutable(Schema.Array($NornInboxItem)), scanLimit: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), sections: Schema.mutable(Schema.Array($NornInboxSection)) })
const $NornIrSourceRecordRef = Schema.Struct({ record: Schema.String, system: Schema.String })
const $NornIrMarkingId = Schema.String.check(pattern("^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*$"))
const $NornIrFactRef = Schema.Struct({ key: Schema.String, objectType: Schema.String.check(pattern("^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*\\.[A-Z][A-Za-z0-9]*$")), version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornIrInstanceProvenance = Schema.Struct({ mappingVersion: Schema.String, markings: Schema.optionalKey(Schema.mutable(Schema.Array($NornIrMarkingId))), observedAt: Schema.optionalKey(Schema.String.check(pattern("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,9})?Z$"))), recordedAt: Schema.String.check(pattern("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,9})?Z$")), source: $NornIrSourceRecordRef, sourceFields: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.String))), transform: Schema.optionalKey(Schema.String), upstream: Schema.optionalKey(Schema.mutable(Schema.Array($NornIrFactRef))) })
const $NornMappingPin = Schema.Struct({ artifactId: Schema.String, sha256: Schema.String, version: Schema.String })
const $NornInstanceSourceProvenance = Schema.Struct({ bundleDigest: Schema.optionalKey(Schema.NullOr(Schema.String)), documentDigest: Schema.optionalKey(Schema.NullOr(Schema.String)), documentRef: $NornIrSourceRecordRef, fieldProvenance: Schema.Record(Schema.String, $NornIrInstanceProvenance), mappingPin: $NornMappingPin, sourceRecordRef: $NornIrSourceRecordRef })
const $NornIntelligenceResponse = Schema.Struct({ compiler: Schema.String, evidence: Schema.Unknown, format: Schema.String, inputSha256: Schema.String, receiptSha256: Schema.String, snapshot: $IntelligenceSnapshot })
const $NornIrComparisonMetricMapping = Schema.Struct({ metric: Schema.String, referenceMetric: Schema.String })
const $NornIrLinkId = Schema.String.check(pattern("^[a-z][a-z0-9_]*$"))
const $NornIrDimensionPath = Schema.Struct({ links: Schema.optionalKey(Schema.mutable(Schema.Array($NornIrLinkId))), property: Schema.String.check(pattern("^[a-z][a-z0-9_]*$")) })
const $NornIrCurrencyConversion = Schema.Struct({ rate: $NornIrDimensionPath, target: Schema.String })
const $NornIrSourceClaim = Schema.Struct({ fact: $NornIrFactRef, system: Schema.String, value: Schema.optionalKey(Schema.String) })
const $NornIrDataQualityOutcome = Schema.Union([Schema.Struct({ kind: Schema.Literals(["not_satisfied"]) }), Schema.Struct({ actual: Schema.String, kind: Schema.Literals(["non_boolean"]) }), Schema.Struct({ kind: Schema.Literals(["evaluation_failed"]), reason: Schema.String }), Schema.Struct({ from: Schema.optionalKey(Schema.NullOr(Schema.String)), kind: Schema.Literals(["observed_out_of_band"]), property: Schema.String.check(pattern("^[a-z][a-z0-9_]*$")), reason: Schema.Literals(["no_declared_path", "ambiguous_shortest_path"]), state: Schema.String }), Schema.Struct({ kind: Schema.Literals(["invalid_temporal_observation"]), property: Schema.String.check(pattern("^[a-z][a-z0-9_]*$")), reason: Schema.String, value: Schema.String }), Schema.Struct({ code: Schema.String, detail: Schema.String, kind: Schema.Literals(["identity_projection_isolation"]) }), Schema.Struct({ earlier: $NornIrSourceClaim, kind: Schema.Literals(["source_disagreement"]), later: $NornIrSourceClaim, property: Schema.String.check(pattern("^[a-z][a-z0-9_]*$")) })])
const $NornIrDataQualityLineage = Schema.Struct({ observationIds: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.String))), provenance: $NornIrInstanceProvenance })
const $NornIrDataQualitySubject = Schema.Struct({ key: Schema.String, objectType: Schema.String.check(pattern("^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*\\.[A-Z][A-Za-z0-9]*$")) })
const $NornIrDataQualityFinding = Schema.Struct({ dedupeKey: Schema.String, evidenceDigest: Schema.optionalKey(Schema.String), firstSeen: Schema.String.check(pattern("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,9})?Z$")), id: Schema.String, lastSeen: Schema.String.check(pattern("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,9})?Z$")), links: Schema.optionalKey(Schema.Record(Schema.String, $NornIrFactRef)), message: Schema.String, outcome: $NornIrDataQualityOutcome, provenance: Schema.mutable(Schema.Array($NornIrDataQualityLineage)), ruleRef: $NornIrDataQualityRuleRef, schemaVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0), Schema.isLessThanOrEqualTo(65535)), severity: Schema.Literals(["info", "warning", "error", "critical"]), status: Schema.Literals(["open", "acknowledged", "resolved", "superseded"]), subjects: Schema.mutable(Schema.Array($NornIrDataQualitySubject)), values: Schema.optionalKey(Schema.Record(Schema.String, Schema.Unknown)) })
const $NornIrLawRootOneOf0 = Schema.Struct({ id: Schema.String, kind: Schema.Literals(["company"]) })
const $NornIrLawRootOneOf1 = Schema.Struct({ id: Schema.String, kind: Schema.Literals(["app"]) })
const $NornIrLawRootOneOf2 = Schema.Struct({ id: Schema.String, kind: Schema.Literals(["cell"]) })
const $NornIrLawRootOneOf3 = Schema.Struct({ id: Schema.String, kind: Schema.Literals(["entity"]) })
const $NornIrLawRootOneOf4 = Schema.Struct({ id: Schema.String, kind: Schema.Literals(["pack"]) })
const $NornIrLawRoot = Schema.Union([$NornIrLawRootOneOf0, $NornIrLawRootOneOf1, $NornIrLawRootOneOf2, $NornIrLawRootOneOf3, $NornIrLawRootOneOf4])
const $NornIrMemberOneOf0 = Schema.Struct({ kind: Schema.Literals(["artifact"]) })
const $NornIrMemberOneOf1 = Schema.Struct({ kind: Schema.Literals(["type"]), typeName: Schema.String })
const $NornIrMemberOneOf2 = Schema.Struct({ kind: Schema.Literals(["property"]), property: Schema.String, typeName: Schema.String })
const $NornIrMemberOneOf3 = Schema.Struct({ kind: Schema.Literals(["link"]), link: Schema.String, typeName: Schema.String })
const $NornIrMemberOneOf4 = Schema.Struct({ kind: Schema.Literals(["state"]), lifecycle: Schema.String, state: Schema.String, typeName: Schema.String })
const $NornIrMemberOneOf5 = Schema.Struct({ kind: Schema.Literals(["transition"]), lifecycle: Schema.String, transition: Schema.String, typeName: Schema.String })
const $NornIrMemberOneOf6 = Schema.Struct({ kind: Schema.Literals(["object_map"]), map: Schema.String })
const $NornIrMemberOneOf7 = Schema.Struct({ kind: Schema.Literals(["law"]), law: Schema.String })
const $NornIrMember = Schema.Union([$NornIrMemberOneOf0, $NornIrMemberOneOf1, $NornIrMemberOneOf2, $NornIrMemberOneOf3, $NornIrMemberOneOf4, $NornIrMemberOneOf5, $NornIrMemberOneOf6, $NornIrMemberOneOf7])
const $NornIrMemberRef = Schema.Struct({ artifactId: Schema.String, member: $NornIrMember, version: Schema.String })
const $NornIrInterpretationEndpoint = Schema.Struct({ artifactId: Schema.String, sha256: Schema.String, version: Schema.String })
const $NornIrPackInstanceRef = Schema.Struct({ instanceId: Schema.String, pack: $NornIrInterpretationEndpoint })
const $NornIrEffectiveLawInstance = Schema.Struct({ attachment: $NornIrLawRoot, bindings: Schema.Record(Schema.String, $NornIrMemberRef), instancePaths: Schema.mutable(Schema.Array(Schema.mutable(Schema.Array($NornIrPackInstanceRef)))), law: $NornIrMemberRef, lawDigest: Schema.String, origin: $NornIrMemberRef, paths: Schema.mutable(Schema.Array(Schema.mutable(Schema.Array($NornIrMemberRef)))), subject: $NornIrMemberRef, subjectDigest: Schema.String })
const $NornIrFreshnessPolicy = Schema.Union([Schema.Struct({ kind: Schema.Literals(["live"]), maxAgeMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0), Schema.isLessThanOrEqualTo(9007199254740992)) }), Schema.Struct({ kind: Schema.Literals(["delayed"]), maxAgeMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0), Schema.isLessThanOrEqualTo(9007199254740992)) }), Schema.Struct({ at: Schema.String.check(pattern("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,9})?Z$")), kind: Schema.Literals(["as_of"]) })])
const $NornIrMetricAdditivity = Schema.Union([Schema.Struct({ kind: Schema.Literals(["additive"]) }), Schema.Struct({ aggregate: Schema.Literals(["sum", "first", "last", "min", "max"]), kind: Schema.Literals(["semi_additive"]), over: Schema.Literals(["time"]) }), Schema.Struct({ kind: Schema.Literals(["non_additive"]) })])
const $NornIrMetricAuthorization = Schema.Struct({ action: Schema.String, minGroupSize: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0), Schema.isLessThanOrEqualTo(9007199254740992)) })
const $NornIrMetricCurrency = Schema.Struct({ conversion: Schema.optionalKey($NornIrCurrencyConversion), property: $NornIrDimensionPath })
const $NornIrMetricFilter = Schema.Struct({ operator: Schema.Literals(["eq", "ne", "lt", "le", "gt", "ge"]), path: $NornIrDimensionPath, value: Schema.Unknown })
const $NornIrUnitSystem = Schema.Literals(["ucum", "qudt"])
const $NornIrUnitRef = Schema.Struct({ code: Schema.String, system: $NornIrUnitSystem })
const $NornIrMetricPropertySemantics = Schema.Struct({ currencySource: Schema.optionalKey($NornIrDimensionPath), unit: Schema.optionalKey($NornIrUnitRef) })
const $NornIrMetricNorn = Schema.Struct({ additivity: $NornIrMetricAdditivity, authz: Schema.optionalKey($NornIrMetricAuthorization), certified: Schema.Boolean, currency: Schema.optionalKey($NornIrMetricCurrency), defaultFilters: Schema.optionalKey(Schema.mutable(Schema.Array($NornIrMetricFilter))), derived: Schema.optionalKey($NornIrMetricPropertySemantics), freshness: Schema.optionalKey($NornIrFreshnessPolicy), incremental: Schema.optionalKey(Schema.Literals(["recompute", "ledger_delta"])), irVersion: Schema.Literals(["0.1"]), owner: Schema.String, safeAggregation: Schema.optionalKey(Schema.Literals(["symmetric"])), timeDimension: Schema.optionalKey($NornIrDimensionPath) })
const $NornIrInlineAggregation = Schema.Struct({ agg: Schema.Literals(["sum", "count", "min", "max", "average", "count_distinct"]), aggTimeDimension: $NornIrDimensionPath, name: Schema.String, property: Schema.optionalKey(Schema.String.check(pattern("^[a-z][a-z0-9_]*$"))), "x-norn": $NornIrMetricNorn })
const $NornIrMemberInterpretation = Schema.Struct({ source: $NornIrMemberRef, target: $NornIrMemberRef, transform: Schema.optionalKey(Schema.String) })
const $NornIrLawInterpretationIr = Schema.Struct({ format: Schema.Literals(["norn.interpretation/1"]), members: Schema.mutable(Schema.Array($NornIrMemberInterpretation)), role: Schema.Literals(["law_interpretation"]), sourceLayer: $NornIrInterpretationEndpoint, targetLayer: $NornIrInterpretationEndpoint })
const $NornIrMetricRollup = Schema.Struct({ across: Schema.mutable(Schema.Array($NornIrDimensionPath)), aggregate: Schema.Literals(["sum", "first", "last", "min", "max"]), overTime: Schema.Boolean })
const $NornIrQuestionMetric = Schema.Struct({ inline: Schema.optionalKey($NornIrInlineAggregation), metric: Schema.String, reaggregate: Schema.optionalKey($NornIrMetricRollup) })
const $NornIrQuestionComparison = Schema.Union([Schema.Struct({ kind: Schema.Literals(["previous_period"]) }), Schema.Struct({ kind: Schema.Literals(["plan"]), mapping: Schema.optionalKey(Schema.mutable(Schema.Array($NornIrComparisonMetricMapping))), question: Schema.String }), Schema.Struct({ kind: Schema.Literals(["forecast"]), mapping: Schema.optionalKey(Schema.mutable(Schema.Array($NornIrComparisonMetricMapping))), question: Schema.String })])
const $NornIrQuestionDimension = Schema.Struct({ grain: Schema.optionalKey(Schema.Literals(["day", "week", "month", "quarter", "year"])), path: $NornIrDimensionPath })
const $NornIrQuestionTimeWindow = Schema.Struct({ end: Schema.String.check(pattern("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,9})?Z$")), start: Schema.String.check(pattern("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,9})?Z$")) })
const $NornIrQuestion = Schema.Struct({ aggregate: Schema.mutable(Schema.Array($NornIrQuestionMetric)), calendar: Schema.Literals(["iso_utc"]).pipe(Schema.withDecodingDefaultKey(Effect.succeed("iso_utc" as const))), compare: Schema.optionalKey($NornIrQuestionComparison), filter: Schema.optionalKey(Schema.mutable(Schema.Array($NornIrMetricFilter))), freshness: $NornIrFreshnessPolicy, groupBy: Schema.optionalKey(Schema.mutable(Schema.Array($NornIrQuestionDimension))), irVersion: Schema.Literals(["0.1"]), name: Schema.String, objectSet: Schema.String.check(pattern("^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*\\.[A-Z][A-Za-z0-9]*$")), searchAround: Schema.optionalKey(Schema.mutable(Schema.Array($NornIrLinkId))), window: $NornIrQuestionTimeWindow })
const $NornLabelReview = Schema.Literals(["needs_review", "reviewed"])
const $NornResolvedLabel = Schema.Struct({ aliases: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.String))), description: Schema.optionalKey(Schema.NullOr(Schema.String)), label: Schema.String, plural: Schema.optionalKey(Schema.Record(Schema.String, Schema.String)), review: $NornLabelReview })
const $NornLabelsCatalog = Schema.Struct({ definitionsVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), direction: Schema.String, entries: Schema.Record(Schema.String, $NornResolvedLabel), etag: Schema.String, glossary: Schema.mutable(Schema.Array($NornGlossaryLock)), locale: Schema.String, requiredLocales: Schema.mutable(Schema.Array(Schema.String)), rtl: Schema.Boolean, uiStrings: Schema.Record(Schema.String, $NornResolvedLabel) })
const $NornLinkDirection = Schema.Literals(["out", "in"])
const $NornLinkCount = Schema.Struct({ count: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), direction: $NornLinkDirection, link: Schema.String, sourceType: Schema.String, targetType: Schema.String })
const $NornLinkCounts = Schema.Struct({ bound: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), complete: Schema.Boolean, groups: Schema.mutable(Schema.Array($NornLinkCount)) })
const $NornLinkEdge = Schema.Struct({ link: Schema.String, source: Schema.String, sourceType: Schema.String, target: Schema.String, targetType: Schema.String, version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornMaterialization = Schema.Struct({ frontier: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), refreshedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), stale: Schema.Boolean })
const $NornMetricSummary = Schema.Struct({ additivity: $NornIrMetricAdditivity, denominator: Schema.NullOr(Schema.String), display: Schema.optionalKey(Schema.String), expression: Schema.NullOr(Schema.String), kind: Schema.String, label: Schema.String, name: Schema.String, numerator: Schema.NullOr(Schema.String), objectType: Schema.NullOr(Schema.String), timeLinks: Schema.mutable(Schema.Array(Schema.String)), timeProperty: Schema.NullOr(Schema.String), unitPartition: Schema.mutable(Schema.Array(Schema.String)) })
const $NornMetricList = Schema.Struct({ metrics: Schema.mutable(Schema.Array($NornMetricSummary)) })
const $NornMiningDiscoverResponse = Schema.Struct({ coordinates: Schema.mutable(Schema.Array($MiningCandidateCoordinate)), counterexamples: Schema.mutable(Schema.Array($MiningCounterexample)), format: Schema.String, status: Schema.String, supportingRecords: Schema.mutable(Schema.Array(Schema.String)), trainingRecords: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), window: Schema.String })
const $NornNumericContribution = Schema.Struct({ amounts: Schema.NullOr(Schema.mutable(Schema.Array(Schema.NullOr(Schema.Finite)))), commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), fact: $NornIrFactRef, factDigest: Schema.NullOr(Schema.String), receiptHash: Schema.NullOr(Schema.String), recordedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), restricted: Schema.Boolean, source: Schema.Union([Schema.Struct({ provenance: $NornInstanceSourceProvenance, status: Schema.Literals(["resolved"]) }), Schema.Struct({ status: Schema.Literals(["restricted"]) }), Schema.Struct({ status: Schema.Literals(["unavailable"]) })]), values: Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown)) })
const $NornNumericTrace = Schema.Struct({ bucket: Schema.String, contributions: Schema.mutable(Schema.Array($NornNumericContribution)), result: $NornQueryResult })
const $NornObjectFacets = Schema.Struct({ facets: Schema.mutable(Schema.Array($NornFacet)), lowerBound: Schema.Boolean, objectType: Schema.String, quarantinedRows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), rows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), scanLimit: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), withheldRows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornObjectFindings = Schema.Struct({ evidence: Schema.mutable(Schema.Array($NornEvidenceRef)), findings: Schema.mutable(Schema.Array($NornIrDataQualityFinding)), id: Schema.String, objectType: Schema.String, quarantined: Schema.Boolean })
const $NornVersionWriter = Schema.Union([Schema.Struct({ kind: Schema.Literals(["mapping"]), lineage: $NornInstanceSourceProvenance }), Schema.Struct({ actionId: Schema.String, actor: Schema.String, input: Schema.Record(Schema.String, Schema.Unknown), kind: Schema.Literals(["action"]), trace: Schema.optionalKey($TraceContext) }), Schema.Struct({ kind: Schema.Literals(["other"]) })])
const $NornObjectVersion = Schema.Struct({ commit: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), logicalTime: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), values: Schema.optionalKey(Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown))), version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), writer: $NornVersionWriter })
const $NornObjectHistory = Schema.Struct({ id: Schema.String, objectType: Schema.String, truncated: Schema.Boolean, versions: Schema.mutable(Schema.Array($NornObjectVersion)) })
const $NornObjectLinkPage = Schema.Struct({ counts: Schema.optionalKey(Schema.NullOr($NornLinkCounts)), id: Schema.String, items: Schema.mutable(Schema.Array($NornLinkEdge)), next: Schema.NullOr(Schema.String), objectType: Schema.String })
const $NornOutlier = Schema.Struct({ id: Schema.String, value: Schema.Unknown })
const $NornOutliers = Schema.Struct({ count: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), examples: Schema.mutable(Schema.Array($NornOutlier)), k: Schema.String, lowerFence: Schema.Unknown, method: Schema.String, q1: Schema.Unknown, q3: Schema.Unknown, upperFence: Schema.Unknown })
const $NornQuantile = Schema.Struct({ percent: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), value: Schema.Unknown })
const $NornPropertyProfile = Schema.Struct({ count: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), distinct: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), histogram: Schema.NullOr($NornHistogram), kind: Schema.String, max: Schema.Unknown, min: Schema.Unknown, nulls: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), outliers: Schema.NullOr($NornOutliers), property: Schema.String, quantiles: Schema.mutable(Schema.Array($NornQuantile)) })
const $NornObjectProfile = Schema.Struct({ approximate: Schema.Boolean, engine: Schema.String, objectType: Schema.String, properties: Schema.mutable(Schema.Array($NornPropertyProfile)), quarantinedRows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), rows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), scanLimit: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), withheldRows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornQueriedRecord = Schema.Struct({ id: Schema.String, masked: Schema.optionalKey(Schema.Record(Schema.String, $NornMaskedProperty)), objectType: Schema.String, scope: Schema.String, values: Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown)), version: Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), withheld: Schema.Boolean, withheldProperties: Schema.mutable(Schema.Array(Schema.String)) })
const $NornObjectQueryPage = Schema.Struct({ next: Schema.NullOr(Schema.String), objectType: Schema.String, quarantineCount: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), query: $NornAppliedQuery, records: Schema.mutable(Schema.Array($NornQueriedRecord)), total: Schema.NullOr($NornQueryTotal) })
const $NornOptimizationStageReceipt = Schema.Struct({ bnbNodesExplored: Schema.String, label: Schema.String, lockedTolerance: Schema.Finite, objectiveValue: Schema.NullOr(Schema.Finite), simplexIterations: Schema.String, status: Schema.String, tier: Schema.String })
const $NornOptimizationResponse = Schema.Struct({ cvarCertificates: Schema.optionalKey(Schema.NullOr(Schema.mutable(Schema.Array($NornCvarCertificate)))), economicsPolicy: Schema.optionalKey(Schema.NullOr($NornDecisionEconomicsPolicy)), maxConstraintViolation: Schema.optionalKey(Schema.NullOr(Schema.Finite)), objectiveValue: Schema.optionalKey(Schema.NullOr(Schema.Finite)), optimalityGap: Schema.optionalKey(Schema.NullOr(Schema.Finite)), problemSha256: Schema.optionalKey(Schema.NullOr(Schema.String)), receiptSha256: Schema.optionalKey(Schema.NullOr(Schema.String)), solution: Schema.optionalKey(Schema.NullOr(Schema.Record(Schema.String, Schema.Finite))), solverVersion: Schema.optionalKey(Schema.NullOr(Schema.String)), stages: Schema.optionalKey(Schema.NullOr(Schema.mutable(Schema.Array($NornOptimizationStageReceipt)))), status: Schema.String, totalBnbNodes: Schema.optionalKey(Schema.NullOr(Schema.String)), totalSimplexIterations: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $PendingDecision = Schema.Struct({ expiresAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), id: Schema.String })
const $ProposedOutcome = Schema.Literals(["pending", "replayed", "refused"])
const $NornProposedCall = Schema.Struct({ action: Schema.String, decision: Schema.optionalKey($PendingDecision), idempotencyKey: Schema.String, outcome: $ProposedOutcome, refusal: Schema.optionalKey($Refusal) })
const $NornQuarantinedObject = Schema.Struct({ id: Schema.String, openFindings: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornQuarantinedPage = Schema.Struct({ approximate: Schema.Boolean, items: Schema.mutable(Schema.Array($NornQuarantinedObject)), objectType: Schema.String, scanLimit: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornQuestionAnswer = Schema.Union([$NornQueryResult, $NornHistoricalQuestionResult])
const $NornRestoreRequest = Schema.Struct({ idempotencyKey: Schema.String, text: Schema.String })
const $NornRestoredSegment = Schema.Struct({ kind: Schema.optionalKey(Schema.NullOr(Schema.String)), state: Schema.optionalKey(Schema.NullOr(Schema.String)), text: Schema.String, token: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornRestored = Schema.Struct({ complete: Schema.Boolean, guardId: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), reveals: Schema.mutable(Schema.Array(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), segments: Schema.mutable(Schema.Array($NornRestoredSegment)) })
const $NornRevealReceipt = Schema.Struct({ actor: Schema.String, commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), id: Schema.String, markings: Schema.mutable(Schema.Array(Schema.String)), objectType: Schema.String, property: Schema.String, purpose: Schema.String, receiptHash: Schema.String, replayed: Schema.Boolean, revealedAt: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornRevealRequest = Schema.Struct({ idempotencyKey: Schema.String, property: Schema.String, purpose: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornRevealed = Schema.Struct({ receipt: $NornRevealReceipt, value: Schema.Unknown })
const $NornScenarioBase = Schema.Struct({ commits: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), hash: Schema.NullOr(Schema.String) })
const $ScenarioState = Schema.Literals(["open", "discarded"])
const $NornScenario = Schema.Struct({ base: $NornScenarioBase, calls: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), createdAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), id: Schema.String, name: Schema.String, owner: Schema.String, state: $ScenarioState, visibility: $ScenarioVisibility })
const $NornScenarioMetric = Schema.Struct({ comparison: Schema.optionalKey(Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown))), question: Schema.String, refusal: Schema.optionalKey($Refusal) })
const $ScenarioChange = Schema.Literals(["added", "removed", "changed"])
const $NornScenarioRecordChange = Schema.Struct({ baseline: Schema.optionalKey($NornQueriedRecord), candidate: Schema.optionalKey($NornQueriedRecord), change: $ScenarioChange, objectId: Schema.String, objectType: Schema.String })
const $NornScenarioDiff = Schema.Struct({ against: Schema.String, metrics: Schema.mutable(Schema.Array($NornScenarioMetric)), records: Schema.mutable(Schema.Array($NornScenarioRecordChange)), scenario: Schema.String, truncated: Schema.Boolean })
const $NornScenarioList = Schema.Struct({ items: Schema.mutable(Schema.Array($NornScenario)) })
const $NornScenarioProposal = Schema.Struct({ items: Schema.mutable(Schema.Array($NornProposedCall)), scenario: Schema.String })
const $NornScienceResponse = Schema.Struct({ format: Schema.String, op: Schema.String, result: Schema.Unknown })
const $TransformDestination = Schema.Struct({ id: Schema.String, objectType: Schema.String })
const $NornTransformMember = Schema.Struct({ drillTo: Schema.optionalKey(Schema.NullOr($TransformDestination)), id: Schema.String, input: Schema.String, objectType: Schema.String, version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornTransformLineage = Schema.Struct({ commits: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), materialization: Schema.NullOr($NornMaterialization), members: Schema.mutable(Schema.Array($NornTransformMember)), rowId: Schema.String, transform: Schema.String, values: Schema.Record(Schema.String, Schema.Unknown) })
const $NornTransformRow = Schema.Struct({ memberCount: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), rowId: Schema.String, values: Schema.Record(Schema.String, Schema.Unknown) })
const $NornTransformPage = Schema.Struct({ columns: Schema.mutable(Schema.Array($NornTransformColumn)), commits: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), complete: Schema.Boolean, engine: Schema.String, excluded: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), grain: Schema.mutable(Schema.Array(Schema.String)), materialization: Schema.NullOr($NornMaterialization), nextAfter: Schema.NullOr(Schema.String), nodeRows: Schema.Record(Schema.String, Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), rows: Schema.mutable(Schema.Array($NornTransformRow)), totalRows: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), transform: Schema.String, version: Schema.String, withheld: Schema.Record(Schema.String, Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $NornTransparencyCheckpoint = Schema.Struct({ cellExportFormat: Schema.String, format: Schema.String, sha256RootHash: Schema.String, sthJson: Schema.String, treeSize: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornTransparencyConsistency = Schema.Struct({ format: Schema.String, hashesCount: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), newSize: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), oldSize: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), proofBase64: Schema.String, sha256RootHash: Schema.String })
const $NornTransparencyInclusion = Schema.Struct({ format: Schema.String, hashesCount: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), index: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), proofBase64: Schema.String, sha256RootHash: Schema.String, treeSize: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornViewRows = Schema.Struct({ fieldMarkings: Schema.optionalKey(Schema.Record(Schema.String, Schema.mutable(Schema.Array(Schema.String)))), limit: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), revealPurposes: Schema.optionalKey(Schema.Record(Schema.String, Schema.mutable(Schema.Array(Schema.String)))), rows: Schema.mutable(Schema.Array(Schema.Record(Schema.String, Schema.Unknown))), snapshotVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), viewId: Schema.String })
const $OptimizeBound = Schema.Union([Schema.Finite, Schema.String])
const $OptimizeConstraint = Schema.Struct({ name: Schema.String, rhs: Schema.Finite, sense: Schema.String, terms: Schema.optionalKey(Schema.Record(Schema.String, Schema.Finite)) })
const $OptimizeScenarioDraw = Schema.Struct({ coefficients: Schema.optionalKey(Schema.Record(Schema.String, Schema.Finite)), probability: Schema.Finite, rhs: Schema.Finite, scenarioId: Schema.String })
const $OptimizeCvarConstraint = Schema.Struct({ alphaBps: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), maxTailLoss: Schema.Finite, name: Schema.String, scenarios: Schema.mutable(Schema.Array($OptimizeScenarioDraw)) })
const $OptimizeSafetyFloor = Schema.Struct({ enforcedValue: Schema.Finite, rationale: Schema.String, tier: Schema.String })
const $OptimizeDecisionEconomics = Schema.Struct({ criticalFractile: Schema.optionalKey(Schema.NullOr(Schema.Finite)), decisionId: Schema.optionalKey(Schema.String), enforcedValue: Schema.optionalKey(Schema.NullOr(Schema.Finite)), falseNegativeCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)), falsePositiveCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)), kind: Schema.optionalKey(Schema.NullOr(Schema.String)), overageCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)), overridesExpectedCostValue: Schema.optionalKey(Schema.NullOr(Schema.Finite)), rationale: Schema.optionalKey(Schema.NullOr(Schema.String)), safetyFloor: Schema.optionalKey(Schema.NullOr($OptimizeSafetyFloor)), threshold: Schema.optionalKey(Schema.NullOr(Schema.Finite)), tier: Schema.optionalKey(Schema.NullOr(Schema.String)), underageCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)) })
const $OptimizeObjective = Schema.Struct({ constant: Schema.optionalKey(Schema.NullOr(Schema.Finite)), sense: Schema.String, terms: Schema.optionalKey(Schema.Record(Schema.String, Schema.Finite)) })
const $OptimizeSolverConfig = Schema.Struct({ feasibilityTolerance: Schema.optionalKey(Schema.NullOr(Schema.Finite)), integralityTolerance: Schema.optionalKey(Schema.NullOr(Schema.Finite)), maxBnbNodes: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), maxSimplexIterations: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), optimalityTolerance: Schema.optionalKey(Schema.NullOr(Schema.Finite)) })
const $OptimizeStage = Schema.Struct({ constant: Schema.optionalKey(Schema.NullOr(Schema.Finite)), epsilonTolerance: Schema.optionalKey(Schema.NullOr(Schema.Finite)), label: Schema.String, objective: Schema.optionalKey(Schema.NullOr($OptimizeObjective)), sense: Schema.optionalKey(Schema.NullOr(Schema.String)), terms: Schema.optionalKey(Schema.NullOr(Schema.Record(Schema.String, Schema.Finite))), tier: Schema.String })
const $OptimizeVariable = Schema.Struct({ kind: Schema.optionalKey(Schema.NullOr(Schema.String)), lower: Schema.optionalKey(Schema.NullOr($OptimizeBound)), name: Schema.String, upper: Schema.optionalKey(Schema.NullOr($OptimizeBound)) })
const $OptimizeRequest = Schema.Struct({ config: Schema.optionalKey(Schema.NullOr($OptimizeSolverConfig)), constraints: Schema.optionalKey(Schema.mutable(Schema.Array($OptimizeConstraint))), criticalFractile: Schema.optionalKey(Schema.NullOr(Schema.Finite)), cvarConstraints: Schema.optionalKey(Schema.mutable(Schema.Array($OptimizeCvarConstraint))), decisionEconomics: Schema.optionalKey(Schema.NullOr($OptimizeDecisionEconomics)), decisionId: Schema.optionalKey(Schema.String), enforcedValue: Schema.optionalKey(Schema.NullOr(Schema.Finite)), falseNegativeCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)), falsePositiveCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)), kind: Schema.optionalKey(Schema.NullOr(Schema.String)), objective: Schema.optionalKey(Schema.NullOr($OptimizeObjective)), overageCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)), overridesExpectedCostValue: Schema.optionalKey(Schema.NullOr(Schema.Finite)), rationale: Schema.optionalKey(Schema.NullOr(Schema.String)), safetyFloor: Schema.optionalKey(Schema.NullOr($OptimizeSafetyFloor)), stages: Schema.optionalKey(Schema.mutable(Schema.Array($OptimizeStage))), threshold: Schema.optionalKey(Schema.NullOr(Schema.Finite)), tier: Schema.optionalKey(Schema.NullOr(Schema.String)), underageCost: Schema.optionalKey(Schema.NullOr(Schema.Finite)), variables: Schema.optionalKey(Schema.mutable(Schema.Array($OptimizeVariable))) })
const $PendingAction = Schema.Struct({ decision: $PendingDecision, outcome: Schema.String })
const $ProvisionOutcome = Schema.Literals(["provisioned", "replayed"])
const $ProvisionReceipt = Schema.Struct({ baseSha256: Schema.String, cellId: Schema.String, definitionsVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), outcome: $ProvisionOutcome, receiptSha256: Schema.String })
const $ProvisionRequest = Schema.Struct({ artifacts: Schema.mutable(Schema.Array($NornArtifactEnvelope)), baseSha256: Schema.String })
const $QuestionCatalog = Schema.Struct({ grains: Schema.mutable(Schema.Array(Schema.String)), maxBuckets: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), maxGroupBy: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), metrics: Schema.mutable(Schema.Array(Schema.Record(Schema.String, Schema.Unknown))), objectTypes: Schema.mutable(Schema.Array($CatalogObjectType)), operators: Schema.mutable(Schema.Array(Schema.String)) })
const $RequestedCall = Schema.Struct({ action: Schema.String, definition: Schema.String, encodedInput: Schema.String, idempotencyKey: Schema.String, input: Schema.Record(Schema.String, Schema.Unknown), state: Schema.optionalKey(Schema.NullOr($DecidedCall)), trace: Schema.optionalKey($TraceContext) })
const $RequestedStatus = Schema.Literals(["pending", "approved", "rejected", "expired", "withdrawn"])
const $RequestedDecision = Schema.Struct({ call: $RequestedCall, canRun: Schema.Boolean, expiresAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), id: Schema.String, question: Schema.String, requestedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), resolvedAtMs: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), risk: $DecisionRisk, status: $RequestedStatus })
const $RequestedPage = Schema.Struct({ items: Schema.mutable(Schema.Array($RequestedDecision)), serverNowMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), totalCapped: Schema.optionalKey(Schema.Boolean) })
const $RetireDefinitionRequest = Schema.Struct({ expectedVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $RunDecision = Schema.Struct({ expiresAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), id: Schema.String })
const $RunFlow = Schema.Struct({ id: Schema.String, ruleId: Schema.String, title: Schema.optionalKey(Schema.NullOr(Schema.String)), version: Schema.String })
const $RunStepError = Schema.Struct({ code: Schema.String, message: Schema.String })
const $RunStepKind = Schema.Literals(["perform", "decide", "wait", "succeed", "fail"])
const $StepReceiptKind = Schema.Literals(["function", "decision", "commit"])
const $StepReceipt = Schema.Struct({ commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), executor: Schema.optionalKey(Schema.NullOr(Schema.String)), kind: $StepReceiptKind, receiptHash: Schema.String, recordedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $RunStepStatus = Schema.Literals(["running", "waiting", "done", "failed"])
const $StepWait = Schema.Literals(["decision", "executor", "timer"])
const $RunStep = Schema.Struct({ endedAtMs: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), error: Schema.optionalKey(Schema.NullOr($RunStepError)), id: Schema.String, kind: $RunStepKind, label: Schema.optionalKey(Schema.NullOr(Schema.String)), receipts: Schema.mutable(Schema.Array($StepReceipt)), startedAtMs: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), status: $RunStepStatus, waitingOn: Schema.optionalKey(Schema.NullOr($StepWait)) })
const $RunDocument = Schema.Struct({ createdAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), createdCommitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), decision: Schema.optionalKey(Schema.NullOr($RunDecision)), flow: $RunFlow, generation: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), id: Schema.String, objectType: Schema.String, state: Schema.optionalKey(Schema.NullOr(Schema.String)), steps: Schema.mutable(Schema.Array($RunStep)), terminal: Schema.Boolean, updatedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), updatedCommitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $ScienceOp = Schema.Literals(["forecast", "survival", "conformal", "drift", "audit", "lifecycle", "lineage"])
const $ScienceRequest = Schema.Struct({ input: Schema.Unknown })
const $StageMode = Schema.Literals(["bundle", "definition"])
const $StageAdmitResponse = Schema.Struct({ admitted: Schema.Boolean, bytes: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), definition: Schema.optionalKey(Schema.NullOr($AdmitDefinitionResponse)), mode: $StageMode, plan: Schema.optionalKey(Schema.NullOr($DefinitionsPlan)), sha256: Schema.String, stageId: Schema.String })
const $StageInstallRequest = Schema.Struct({ expectedVersion: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), signoff: Schema.optionalKey(Schema.NullOr($SignoffRequest)) })
const $StageInstallResponse = Schema.Struct({ applied: Schema.optionalKey(Schema.NullOr($DefinitionsApplied)), bytes: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), definition: Schema.optionalKey(Schema.NullOr($InstallDefinitionResponse)), installed: Schema.Boolean, mode: $StageMode, sha256: Schema.String, stageId: Schema.String })
const $StagePartRequest = Schema.Struct({ data: Schema.optionalKey(Schema.NullOr(Schema.String)), dataBase64: Schema.optionalKey(Schema.NullOr(Schema.String)), sha256: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $StagePartResponse = Schema.Struct({ bytes: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), duplicate: Schema.Boolean, index: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), sha256: Schema.String, stageId: Schema.String, totalParts: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), uploadedCount: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $StageStatus = Schema.Literals(["open", "consumed", "aborted", "expired"])
const $StageStatusResponse = Schema.Struct({ consumedDefinitionsVersion: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), createdAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), expectedBytes: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), expectedSha256: Schema.String, expectedVersion: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), expiresAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), id: Schema.optionalKey(Schema.NullOr(Schema.String)), kind: Schema.optionalKey(Schema.NullOr(Schema.String)), metadata: Schema.optionalKey(Schema.Record(Schema.String, Schema.Unknown)), mode: $StageMode, stageId: Schema.String, status: $StageStatus, totalParts: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), uploadedCount: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), uploadedParts: Schema.mutable(Schema.Array(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))) })
const $StartRunRequest = Schema.Struct({ flow: Schema.String, runId: Schema.String })
const $list_actions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, objectKind: Schema.optionalKey(Schema.String), objectId: Schema.optionalKey(Schema.String) })
const $call_action$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, version: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $call_action$path = Schema.Struct({ actionId: Schema.String })
const $apply_cell_definitions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $plan_cell_definitions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $provision_cell$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $dataset_lineage$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $dataset_lineage$path = Schema.Struct({ type: Schema.String, row: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $export_iceberg$query = Schema.Struct({ orgId: Schema.optionalKey(Schema.String), environmentId: Schema.optionalKey(Schema.String), location: Schema.optionalKey(Schema.String) })
const $export_iceberg$path = Schema.Struct({ type: Schema.String })
const $import_iceberg$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $load_dataset$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $list_decisions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, state: Schema.optionalKey(Schema.String), flow: Schema.optionalKey(Schema.String), cursor: Schema.optionalKey(Schema.String), limit: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $decide$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $decide$path = Schema.Struct({ id: Schema.String })
const $requested_decisions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, id: Schema.optionalKey(Schema.String) })
const $get_definitions_catalog$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, version: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $get_definition$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, version: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $get_definition$path = Schema.Struct({ id: Schema.String })
const $retire_definition$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $retire_definition$path = Schema.Struct({ id: Schema.String })
const $admit_definition$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $install_definition$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $list_definitions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, kind: Schema.optionalKey(Schema.String), include: Schema.optionalKey(Schema.String), limit: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), cursor: Schema.optionalKey(Schema.String), uses: Schema.optionalKey(Schema.String) })
const $begin_definition_stage$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_definition_stage$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_definition_stage$path = Schema.Struct({ stageId: Schema.String })
const $put_definition_stage_part$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $put_definition_stage_part$path = Schema.Struct({ stageId: Schema.String, index: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $abort_definition_stage$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $abort_definition_stage$path = Schema.Struct({ stageId: Schema.String })
const $admit_definition_stage$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $admit_definition_stage$path = Schema.Struct({ stageId: Schema.String })
const $install_definition_stage$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $install_definition_stage$path = Schema.Struct({ stageId: Schema.String })
const $resolve_entities$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $guard_restore$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $guard_restore$path = Schema.Struct({ id: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $guard_prompt$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_inbox$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $run_intelligence_compiler$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $run_intelligence_compiler$path = Schema.Struct({ compiler: $IntelligenceCompiler })
const $get_labels_catalog$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, locale: Schema.String, version: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $post_message$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $discover_conservation$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $query_objects$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, limit: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(1), Schema.isLessThanOrEqualTo(200))), sort: Schema.optionalKey(Schema.String), filter: Schema.optionalKey(Schema.String), after: Schema.optionalKey(Schema.String) })
const $query_objects$path = Schema.Struct({ type: Schema.String })
const $get_object$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_object$path = Schema.Struct({ type: Schema.String, id: Schema.String })
const $get_object_findings$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_object_findings$path = Schema.Struct({ type: Schema.String, id: Schema.String })
const $get_object_history$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, validAt: Schema.optionalKey(Schema.String), validTime: Schema.optionalKey(Schema.String) })
const $get_object_history$path = Schema.Struct({ type: Schema.String, id: Schema.String })
const $get_object_lineage$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, version: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $get_object_lineage$path = Schema.Struct({ type: Schema.String, id: Schema.String })
const $get_object_links$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, direction: Schema.optionalKey(Schema.String.check(pattern("^(out|in|both)$"))), link: Schema.optionalKey(Schema.String), limit: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(1), Schema.isLessThanOrEqualTo(100))), after: Schema.optionalKey(Schema.String) })
const $get_object_links$path = Schema.Struct({ type: Schema.String, id: Schema.String })
const $reveal_object_property$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $reveal_object_property$path = Schema.Struct({ type: Schema.String, id: Schema.String })
const $export_objects$query = Schema.Struct({ orgId: Schema.optionalKey(Schema.String), environmentId: Schema.optionalKey(Schema.String), columns: Schema.String, format: Schema.optionalKey(Schema.String) })
const $export_objects$path = Schema.Struct({ type: Schema.String })
const $export_objects$200$0 = Schema.Unknown
const $export_objects$200$1 = Schema.Unknown
const $get_object_facets$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, properties: Schema.optionalKey(Schema.String), filter: Schema.optionalKey(Schema.String) })
const $get_object_facets$path = Schema.Struct({ type: Schema.String })
const $get_object_profile$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_object_profile$path = Schema.Struct({ type: Schema.String })
const $get_quarantined_objects$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_quarantined_objects$path = Schema.Struct({ type: Schema.String })
const $run_optimization$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_answer$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_answer$path = Schema.Struct({ question: Schema.String })
const $get_numeric_trace$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, lineageRef: Schema.String, bucket: Schema.String, knownAsOf: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), nowMs: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $get_numeric_trace$path = Schema.Struct({ question: Schema.String })
const $question_catalog$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $compose_questions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $evaluate_question$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, knownAsOf: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), nowMs: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $list_metrics$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $trace_ad_hoc$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $start_run$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_run$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_run$path = Schema.Struct({ id: Schema.String })
const $list_scenarios$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_scenario$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_scenario$path = Schema.Struct({ scenarioId: Schema.String })
const $scenario_action_catalog$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, objectKind: Schema.optionalKey(Schema.String), objectId: Schema.optionalKey(Schema.String) })
const $scenario_action_catalog$path = Schema.Struct({ scenarioId: Schema.String })
const $scenario_action$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, version: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $scenario_action$path = Schema.Struct({ scenarioId: Schema.String, actionId: Schema.String })
const $scenario_objects$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, limit: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(1), Schema.isLessThanOrEqualTo(200))), sort: Schema.optionalKey(Schema.String), filter: Schema.optionalKey(Schema.String), after: Schema.optionalKey(Schema.String) })
const $scenario_objects$path = Schema.Struct({ scenarioId: Schema.String, type: Schema.String })
const $scenario_object$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $scenario_object$path = Schema.Struct({ scenarioId: Schema.String, type: Schema.String, id: Schema.String })
const $scenario_answer$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $scenario_answer$path = Schema.Struct({ scenarioId: Schema.String, question: Schema.String })
const $scenario_answer$200$0 = Schema.Record(Schema.String, Schema.Unknown)
const $diff_scenario$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, against: Schema.optionalKey(Schema.String), question: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.String))) })
const $diff_scenario$path = Schema.Struct({ scenarioId: Schema.String })
const $discard_scenario$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $discard_scenario$path = Schema.Struct({ scenarioId: Schema.String })
const $propose_scenario$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $propose_scenario$path = Schema.Struct({ scenarioId: Schema.String })
const $fork_scenario$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $run_science_op$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $run_science_op$path = Schema.Struct({ op: $ScienceOp })
const $get_transform_plan$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_transform_plan$path = Schema.Struct({ transform: Schema.String })
const $get_transform_rows$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, limit: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(1), Schema.isLessThanOrEqualTo(1000))), after: Schema.optionalKey(Schema.String) })
const $get_transform_rows$path = Schema.Struct({ transform: Schema.String })
const $get_transform_row_lineage$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_transform_row_lineage$path = Schema.Struct({ transform: Schema.String, row: Schema.String })
const $refresh_transform$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $refresh_transform$path = Schema.Struct({ transform: Schema.String })
const $compile_transform$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_checkpoint$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_consistency$query = Schema.Struct({ orgId: Schema.optionalKey(Schema.String), environmentId: Schema.optionalKey(Schema.String), oldSize: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $get_inclusion$query = Schema.Struct({ orgId: Schema.optionalKey(Schema.String), environmentId: Schema.optionalKey(Schema.String), index: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $query_view$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, limit: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $query_view$path = Schema.Struct({ viewId: Schema.String })

export const schemas = {
  ActionCallOutcome: $ActionCallOutcome,
  ActionCommit: $ActionCommit,
  ActionReceipt: $ActionReceipt,
  ActionRequest: $ActionRequest,
  AdHocTraceRequest: $AdHocTraceRequest,
  AdmitDefinitionRequest: $AdmitDefinitionRequest,
  AdmitDefinitionResponse: $AdmitDefinitionResponse,
  ApplyOutcome: $ApplyOutcome,
  BeginStageRequest: $BeginStageRequest,
  CatalogLink: $CatalogLink,
  CatalogObjectType: $CatalogObjectType,
  CatalogProperty: $CatalogProperty,
  CompileTransformRequest: $CompileTransformRequest,
  ComposeColumnAdditivity: $ComposeColumnAdditivity,
  ComposeColumnSpec: $ComposeColumnSpec,
  ComposeHttpRequest: $ComposeHttpRequest,
  ComposeInputViewSpec: $ComposeInputViewSpec,
  ComposeLimitsSpec: $ComposeLimitsSpec,
  DatasetLoadRequest: $DatasetLoadRequest,
  DecideOutcome: $DecideOutcome,
  DecideRefusal: $DecideRefusal,
  DecideRequest: $DecideRequest,
  Decided: $Decided,
  DecidedCall: $DecidedCall,
  DecidedCallState: $DecidedCallState,
  DecidedDecision: $DecidedDecision,
  DecidedReceipt: $DecidedReceipt,
  DecidedRun: $DecidedRun,
  DecisionCall: $DecisionCall,
  DecisionContext: $DecisionContext,
  DecisionDocument: $DecisionDocument,
  DecisionFlow: $DecisionFlow,
  DecisionOptionDocument: $DecisionOptionDocument,
  DecisionOptionEffect: $DecisionOptionEffect,
  DecisionResolution: $DecisionResolution,
  DecisionRisk: $DecisionRisk,
  DecisionRun: $DecisionRun,
  DecisionStep: $DecisionStep,
  DecisionSubject: $DecisionSubject,
  DecisionsPage: $DecisionsPage,
  DefinitionDocument: $DefinitionDocument,
  DefinitionPage: $DefinitionPage,
  DefinitionReceipt: $DefinitionReceipt,
  DefinitionSummary: $DefinitionSummary,
  DefinitionsApplied: $DefinitionsApplied,
  DefinitionsChangeRequest: $DefinitionsChangeRequest,
  DefinitionsPlan: $DefinitionsPlan,
  EntityBlockingRule: $EntityBlockingRule,
  EntityComparisonRule: $EntityComparisonRule,
  EntityResolveRecord: $EntityResolveRecord,
  EntityResolveRequest: $EntityResolveRequest,
  EvaluateRequest: $EvaluateRequest,
  FlowSummary: $FlowSummary,
  ForkScenarioRequest: $ForkScenarioRequest,
  IcebergImportRequest: $IcebergImportRequest,
  InstallDefinitionRequest: $InstallDefinitionRequest,
  InstallDefinitionResponse: $InstallDefinitionResponse,
  IntelligenceCompiler: $IntelligenceCompiler,
  IntelligenceRequest: $IntelligenceRequest,
  IntelligenceSnapshot: $IntelligenceSnapshot,
  LayoutSidecar: $LayoutSidecar,
  LiveClientMessage: $LiveClientMessage,
  LiveServerMessage: $LiveServerMessage,
  McpError: $McpError,
  McpMessage: $McpMessage,
  McpReply: $McpReply,
  MiningCandidateCoordinate: $MiningCandidateCoordinate,
  MiningCoordinate: $MiningCoordinate,
  MiningCounterexample: $MiningCounterexample,
  MiningDiscoverRequest: $MiningDiscoverRequest,
  MiningObservedFlow: $MiningObservedFlow,
  MiningRational: $MiningRational,
  NornActionCatalog: $NornActionCatalog,
  NornActionConfirmation: $NornActionConfirmation,
  NornActionConsumption: $NornActionConsumption,
  NornActionEffect: $NornActionEffect,
  NornActionInput: $NornActionInput,
  NornActionInputLink: $NornActionInputLink,
  NornActionInterval: $NornActionInterval,
  NornActionIntervalBound: $NornActionIntervalBound,
  NornActionSummary: $NornActionSummary,
  NornActionUiEffects: $NornActionUiEffects,
  NornAppliedQuery: $NornAppliedQuery,
  NornArtifactEnvelope: $NornArtifactEnvelope,
  NornBin: $NornBin,
  NornBuiltinDefinition: $NornBuiltinDefinition,
  NornColumnOrigin: $NornColumnOrigin,
  NornCompiledTransform: $NornCompiledTransform,
  NornComposeReceipt: $NornComposeReceipt,
  NornCvarCertificate: $NornCvarCertificate,
  NornDatasetFile: $NornDatasetFile,
  NornDatasetLineage: $NornDatasetLineage,
  NornDatasetLoad: $NornDatasetLoad,
  NornDecisionEconomicsPolicy: $NornDecisionEconomicsPolicy,
  NornDefinitionsCatalog: $NornDefinitionsCatalog,
  NornEntityResolveResponse: $NornEntityResolveResponse,
  NornEvidenceRef: $NornEvidenceRef,
  NornFacet: $NornFacet,
  NornFacetValue: $NornFacetValue,
  NornGlossaryLock: $NornGlossaryLock,
  NornGuardRef: $NornGuardRef,
  NornGuardRequest: $NornGuardRequest,
  NornGuardSource: $NornGuardSource,
  NornGuardToken: $NornGuardToken,
  NornGuarded: $NornGuarded,
  NornHeldBackGroup: $NornHeldBackGroup,
  NornHeldBackRecord: $NornHeldBackRecord,
  NornHistogram: $NornHistogram,
  NornHistoricalQuestionResult: $NornHistoricalQuestionResult,
  NornIcebergDataFile: $NornIcebergDataFile,
  NornIcebergExport: $NornIcebergExport,
  NornIcebergImportPlan: $NornIcebergImportPlan,
  NornIcebergPlannedFile: $NornIcebergPlannedFile,
  NornInbox: $NornInbox,
  NornInboxDecision: $NornInboxDecision,
  NornInboxFinding: $NornInboxFinding,
  NornInboxItem: $NornInboxItem,
  NornInboxKind: $NornInboxKind,
  NornInboxSection: $NornInboxSection,
  NornInboxSource: $NornInboxSource,
  NornInstanceSourceProvenance: $NornInstanceSourceProvenance,
  NornIntelligenceResponse: $NornIntelligenceResponse,
  NornIrArtifactDependency: $NornIrArtifactDependency,
  NornIrArtifactKind: $NornIrArtifactKind,
  NornIrArtifactLifecycle: $NornIrArtifactLifecycle,
  NornIrArtifactProvenance: $NornIrArtifactProvenance,
  NornIrComparisonMetricMapping: $NornIrComparisonMetricMapping,
  NornIrCurrencyConversion: $NornIrCurrencyConversion,
  NornIrDataQualityFinding: $NornIrDataQualityFinding,
  NornIrDataQualityLineage: $NornIrDataQualityLineage,
  NornIrDataQualityOutcome: $NornIrDataQualityOutcome,
  NornIrDataQualityRuleRef: $NornIrDataQualityRuleRef,
  NornIrDataQualitySubject: $NornIrDataQualitySubject,
  NornIrDimensionPath: $NornIrDimensionPath,
  NornIrEffectiveLawInstance: $NornIrEffectiveLawInstance,
  NornIrFactRef: $NornIrFactRef,
  NornIrFreshnessPolicy: $NornIrFreshnessPolicy,
  NornIrInlineAggregation: $NornIrInlineAggregation,
  NornIrInstanceProvenance: $NornIrInstanceProvenance,
  NornIrInterfaceName: $NornIrInterfaceName,
  NornIrInterpretationEndpoint: $NornIrInterpretationEndpoint,
  NornIrInvariantOwner: $NornIrInvariantOwner,
  NornIrLawInterpretationIr: $NornIrLawInterpretationIr,
  NornIrLawRoot: $NornIrLawRoot,
  NornIrLawRootOneOf0: $NornIrLawRootOneOf0,
  NornIrLawRootOneOf1: $NornIrLawRootOneOf1,
  NornIrLawRootOneOf2: $NornIrLawRootOneOf2,
  NornIrLawRootOneOf3: $NornIrLawRootOneOf3,
  NornIrLawRootOneOf4: $NornIrLawRootOneOf4,
  NornIrLayoutArtifactLayout: $NornIrLayoutArtifactLayout,
  NornIrLayoutCanvasPosition: $NornIrLayoutCanvasPosition,
  NornIrLayoutColumnLayout: $NornIrLayoutColumnLayout,
  NornIrLayoutEdgeLayout: $NornIrLayoutEdgeLayout,
  NornIrLayoutLayoutViewport: $NornIrLayoutLayoutViewport,
  NornIrLayoutNodeLayout: $NornIrLayoutNodeLayout,
  NornIrLayoutRowLayout: $NornIrLayoutRowLayout,
  NornIrLinkId: $NornIrLinkId,
  NornIrMarkingId: $NornIrMarkingId,
  NornIrMember: $NornIrMember,
  NornIrMemberInterpretation: $NornIrMemberInterpretation,
  NornIrMemberOneOf0: $NornIrMemberOneOf0,
  NornIrMemberOneOf1: $NornIrMemberOneOf1,
  NornIrMemberOneOf2: $NornIrMemberOneOf2,
  NornIrMemberOneOf3: $NornIrMemberOneOf3,
  NornIrMemberOneOf4: $NornIrMemberOneOf4,
  NornIrMemberOneOf5: $NornIrMemberOneOf5,
  NornIrMemberOneOf6: $NornIrMemberOneOf6,
  NornIrMemberOneOf7: $NornIrMemberOneOf7,
  NornIrMemberRef: $NornIrMemberRef,
  NornIrMetricAdditivity: $NornIrMetricAdditivity,
  NornIrMetricAuthorization: $NornIrMetricAuthorization,
  NornIrMetricCurrency: $NornIrMetricCurrency,
  NornIrMetricFilter: $NornIrMetricFilter,
  NornIrMetricNorn: $NornIrMetricNorn,
  NornIrMetricPropertySemantics: $NornIrMetricPropertySemantics,
  NornIrMetricRollup: $NornIrMetricRollup,
  NornIrObjectTypeName: $NornIrObjectTypeName,
  NornIrPackInstanceRef: $NornIrPackInstanceRef,
  NornIrProvenanceSource: $NornIrProvenanceSource,
  NornIrQuestion: $NornIrQuestion,
  NornIrQuestionComparison: $NornIrQuestionComparison,
  NornIrQuestionDimension: $NornIrQuestionDimension,
  NornIrQuestionMetric: $NornIrQuestionMetric,
  NornIrQuestionTimeWindow: $NornIrQuestionTimeWindow,
  NornIrRefusalReason: $NornIrRefusalReason,
  NornIrScopeRef: $NornIrScopeRef,
  NornIrSourceClaim: $NornIrSourceClaim,
  NornIrSourceRecordRef: $NornIrSourceRecordRef,
  NornIrUnitRef: $NornIrUnitRef,
  NornIrUnitSystem: $NornIrUnitSystem,
  NornIrUtcTimestamp: $NornIrUtcTimestamp,
  NornLabelReview: $NornLabelReview,
  NornLabelsCatalog: $NornLabelsCatalog,
  NornLedgerHead: $NornLedgerHead,
  NornLineageFile: $NornLineageFile,
  NornLinkCount: $NornLinkCount,
  NornLinkCounts: $NornLinkCounts,
  NornLinkDirection: $NornLinkDirection,
  NornLinkEdge: $NornLinkEdge,
  NornMappingPin: $NornMappingPin,
  NornMaskMode: $NornMaskMode,
  NornMaskedProperty: $NornMaskedProperty,
  NornMaterialization: $NornMaterialization,
  NornMetricList: $NornMetricList,
  NornMetricSummary: $NornMetricSummary,
  NornMiningDiscoverResponse: $NornMiningDiscoverResponse,
  NornNumericContribution: $NornNumericContribution,
  NornNumericTrace: $NornNumericTrace,
  NornObjectFacets: $NornObjectFacets,
  NornObjectFindings: $NornObjectFindings,
  NornObjectHistory: $NornObjectHistory,
  NornObjectLinkPage: $NornObjectLinkPage,
  NornObjectProfile: $NornObjectProfile,
  NornObjectQueryPage: $NornObjectQueryPage,
  NornObjectVersion: $NornObjectVersion,
  NornOptimizationResponse: $NornOptimizationResponse,
  NornOptimizationStageReceipt: $NornOptimizationStageReceipt,
  NornOutlier: $NornOutlier,
  NornOutliers: $NornOutliers,
  NornPropertyProfile: $NornPropertyProfile,
  NornProposedCall: $NornProposedCall,
  NornQuantile: $NornQuantile,
  NornQuarantinedObject: $NornQuarantinedObject,
  NornQuarantinedPage: $NornQuarantinedPage,
  NornQueriedRecord: $NornQueriedRecord,
  NornQueryEngine: $NornQueryEngine,
  NornQueryFreshness: $NornQueryFreshness,
  NornQueryMember: $NornQueryMember,
  NornQueryResult: $NornQueryResult,
  NornQueryRow: $NornQueryRow,
  NornQueryTotal: $NornQueryTotal,
  NornQueryWatermark: $NornQueryWatermark,
  NornQuestionAnswer: $NornQuestionAnswer,
  NornRefresh: $NornRefresh,
  NornResolvedLabel: $NornResolvedLabel,
  NornRestoreRequest: $NornRestoreRequest,
  NornRestored: $NornRestored,
  NornRestoredSegment: $NornRestoredSegment,
  NornRevealReceipt: $NornRevealReceipt,
  NornRevealRequest: $NornRevealRequest,
  NornRevealed: $NornRevealed,
  NornRowFinding: $NornRowFinding,
  NornRuleFindings: $NornRuleFindings,
  NornScenario: $NornScenario,
  NornScenarioBase: $NornScenarioBase,
  NornScenarioDiff: $NornScenarioDiff,
  NornScenarioList: $NornScenarioList,
  NornScenarioMetric: $NornScenarioMetric,
  NornScenarioProposal: $NornScenarioProposal,
  NornScenarioRecordChange: $NornScenarioRecordChange,
  NornScienceResponse: $NornScienceResponse,
  NornSortDirection: $NornSortDirection,
  NornSortKey: $NornSortKey,
  NornSourceDisagreementGroup: $NornSourceDisagreementGroup,
  NornSourceDisagreements: $NornSourceDisagreements,
  NornSuggestedFix: $NornSuggestedFix,
  NornTransformColumn: $NornTransformColumn,
  NornTransformInput: $NornTransformInput,
  NornTransformLineage: $NornTransformLineage,
  NornTransformMember: $NornTransformMember,
  NornTransformNode: $NornTransformNode,
  NornTransformPage: $NornTransformPage,
  NornTransformPlan: $NornTransformPlan,
  NornTransformRow: $NornTransformRow,
  NornTransparencyCheckpoint: $NornTransparencyCheckpoint,
  NornTransparencyConsistency: $NornTransparencyConsistency,
  NornTransparencyInclusion: $NornTransparencyInclusion,
  NornVersionWriter: $NornVersionWriter,
  NornViewRows: $NornViewRows,
  NornWorld: $NornWorld,
  OptimizeBound: $OptimizeBound,
  OptimizeConstraint: $OptimizeConstraint,
  OptimizeCvarConstraint: $OptimizeCvarConstraint,
  OptimizeDecisionEconomics: $OptimizeDecisionEconomics,
  OptimizeObjective: $OptimizeObjective,
  OptimizeRequest: $OptimizeRequest,
  OptimizeSafetyFloor: $OptimizeSafetyFloor,
  OptimizeScenarioDraw: $OptimizeScenarioDraw,
  OptimizeSolverConfig: $OptimizeSolverConfig,
  OptimizeStage: $OptimizeStage,
  OptimizeVariable: $OptimizeVariable,
  PendingAction: $PendingAction,
  PendingDecision: $PendingDecision,
  PlanRippleBudgetExceeded: $PlanRippleBudgetExceeded,
  PlanRippleEntry: $PlanRippleEntry,
  PlanRippleImpactKind: $PlanRippleImpactKind,
  PlanRippleReport: $PlanRippleReport,
  PlanRippleStatus: $PlanRippleStatus,
  PlannedApproval: $PlannedApproval,
  PlannedArtifact: $PlannedArtifact,
  ProposedOutcome: $ProposedOutcome,
  ProvisionOutcome: $ProvisionOutcome,
  ProvisionReceipt: $ProvisionReceipt,
  ProvisionRequest: $ProvisionRequest,
  QuestionCatalog: $QuestionCatalog,
  Refusal: $Refusal,
  RefusalCategory: $RefusalCategory,
  RefusalDiagnostic: $RefusalDiagnostic,
  RefusalFormat: $RefusalFormat,
  RefusalSpan: $RefusalSpan,
  RequestedCall: $RequestedCall,
  RequestedDecision: $RequestedDecision,
  RequestedPage: $RequestedPage,
  RequestedStatus: $RequestedStatus,
  RetireDefinitionRequest: $RetireDefinitionRequest,
  RunDecision: $RunDecision,
  RunDocument: $RunDocument,
  RunFlow: $RunFlow,
  RunStep: $RunStep,
  RunStepError: $RunStepError,
  RunStepKind: $RunStepKind,
  RunStepStatus: $RunStepStatus,
  ScenarioChange: $ScenarioChange,
  ScenarioState: $ScenarioState,
  ScenarioVisibility: $ScenarioVisibility,
  ScienceOp: $ScienceOp,
  ScienceRequest: $ScienceRequest,
  SignoffDocument: $SignoffDocument,
  SignoffRequest: $SignoffRequest,
  StageAdmitResponse: $StageAdmitResponse,
  StageInstallRequest: $StageInstallRequest,
  StageInstallResponse: $StageInstallResponse,
  StageMode: $StageMode,
  StagePartRequest: $StagePartRequest,
  StagePartResponse: $StagePartResponse,
  StageStatus: $StageStatus,
  StageStatusResponse: $StageStatusResponse,
  StartRunRequest: $StartRunRequest,
  StepReceipt: $StepReceipt,
  StepReceiptKind: $StepReceiptKind,
  StepWait: $StepWait,
  TraceContext: $TraceContext,
  TransformDestination: $TransformDestination,
}

export interface paths {
  "/v1/actions": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["list_actions"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/actions/{actionId}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["call_action"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell/definitions:apply": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["apply_cell_definitions"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell/definitions:plan": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["plan_cell_definitions"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell:provision": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["provision_cell"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/datasets/{type}/rows/{row}:lineage": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["dataset_lineage"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/datasets/{type}:iceberg": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["export_iceberg"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/datasets:import-iceberg": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["import_iceberg"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/datasets:load": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["load_dataset"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/decisions": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["list_decisions"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/decisions/{id}:decide": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["decide"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/decisions:requested": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["requested_decisions"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_definitions_catalog"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions/{id}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_definition"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions/{id}:retire": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["retire_definition"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions:admit": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["admit_definition"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions:install": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["install_definition"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions:list": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["list_definitions"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions:stage": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["begin_definition_stage"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions:stage/{stageId}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_definition_stage"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions:stage/{stageId}/parts/{index}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put: operations["put_definition_stage_part"]
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions:stage/{stageId}:abort": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post?: never
    delete: operations["abort_definition_stage"]
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions:stage/{stageId}:admit": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["admit_definition_stage"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/definitions:stage/{stageId}:install": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["install_definition_stage"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/entities:resolve": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["resolve_entities"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/guard/{id}:restore": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["guard_restore"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/guard:prompt": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["guard_prompt"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/inbox": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_inbox"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/intelligence/{compiler}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["run_intelligence_compiler"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/labels": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_labels_catalog"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/mcp": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["post_message"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/mining:discover": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["discover_conservation"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/objects/{type}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["query_objects"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/objects/{type}/{id}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_object"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/objects/{type}/{id}/findings": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_object_findings"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/objects/{type}/{id}/history": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_object_history"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/objects/{type}/{id}/lineage": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_object_lineage"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/objects/{type}/{id}/links": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_object_links"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/objects/{type}/{id}/reveal": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["reveal_object_property"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/objects/{type}:export": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["export_objects"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/objects/{type}:facets": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_object_facets"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/objects/{type}:profile": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_object_profile"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/objects/{type}:quarantined": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_quarantined_objects"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/optimize": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["run_optimization"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/questions/{question}/answer": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_answer"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/questions/{question}/trace": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_numeric_trace"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/questions:catalog": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["question_catalog"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/questions:compose": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["compose_questions"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/questions:evaluate": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["evaluate_question"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/questions:metrics": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["list_metrics"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/questions:trace": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["trace_ad_hoc"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/runs": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["start_run"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/runs/{id}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_run"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/scenarios": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["list_scenarios"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/scenarios/{scenarioId}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_scenario"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/scenarios/{scenarioId}/actions": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["scenario_action_catalog"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/scenarios/{scenarioId}/actions/{actionId}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["scenario_action"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/scenarios/{scenarioId}/objects/{type}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["scenario_objects"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/scenarios/{scenarioId}/objects/{type}/{id}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["scenario_object"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/scenarios/{scenarioId}/questions/{question}/answer": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["scenario_answer"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/scenarios/{scenarioId}:diff": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["diff_scenario"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/scenarios/{scenarioId}:discard": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["discard_scenario"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/scenarios/{scenarioId}:propose": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["propose_scenario"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/scenarios:fork": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["fork_scenario"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/science/{op}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["run_science_op"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/transforms/{transform}/plan": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_transform_plan"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/transforms/{transform}/rows": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_transform_rows"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/transforms/{transform}/rows/{row}/lineage": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_transform_row_lineage"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/transforms/{transform}:refresh": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["refresh_transform"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/transforms:compile": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["compile_transform"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/transparency/checkpoint": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_checkpoint"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/transparency/consistency": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_consistency"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/transparency/inclusion": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_inclusion"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/views/{viewId}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["query_view"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
}
export type webhooks = Record<string, never>
export interface components {
  schemas: {
    ActionCallOutcome: typeof $ActionCallOutcome.Type
    ActionCommit: typeof $ActionCommit.Type
    ActionReceipt: typeof $ActionReceipt.Type
    ActionRequest: typeof $ActionRequest.Type
    AdHocTraceRequest: typeof $AdHocTraceRequest.Type
    AdmitDefinitionRequest: typeof $AdmitDefinitionRequest.Type
    AdmitDefinitionResponse: typeof $AdmitDefinitionResponse.Type
    ApplyOutcome: typeof $ApplyOutcome.Type
    BeginStageRequest: typeof $BeginStageRequest.Type
    CatalogLink: typeof $CatalogLink.Type
    CatalogObjectType: typeof $CatalogObjectType.Type
    CatalogProperty: typeof $CatalogProperty.Type
    CompileTransformRequest: typeof $CompileTransformRequest.Type
    ComposeColumnAdditivity: typeof $ComposeColumnAdditivity.Type
    ComposeColumnSpec: typeof $ComposeColumnSpec.Type
    ComposeHttpRequest: typeof $ComposeHttpRequest.Type
    ComposeInputViewSpec: typeof $ComposeInputViewSpec.Type
    ComposeLimitsSpec: typeof $ComposeLimitsSpec.Type
    DatasetLoadRequest: typeof $DatasetLoadRequest.Type
    DecideOutcome: typeof $DecideOutcome.Type
    DecideRefusal: typeof $DecideRefusal.Type
    DecideRequest: typeof $DecideRequest.Type
    Decided: typeof $Decided.Type
    DecidedCall: typeof $DecidedCall.Type
    DecidedCallState: typeof $DecidedCallState.Type
    DecidedDecision: typeof $DecidedDecision.Type
    DecidedReceipt: typeof $DecidedReceipt.Type
    DecidedRun: typeof $DecidedRun.Type
    DecisionCall: typeof $DecisionCall.Type
    DecisionContext: typeof $DecisionContext.Type
    DecisionDocument: typeof $DecisionDocument.Type
    DecisionFlow: typeof $DecisionFlow.Type
    DecisionOptionDocument: typeof $DecisionOptionDocument.Type
    DecisionOptionEffect: typeof $DecisionOptionEffect.Type
    DecisionResolution: typeof $DecisionResolution.Type
    DecisionRisk: typeof $DecisionRisk.Type
    DecisionRun: typeof $DecisionRun.Type
    DecisionStep: typeof $DecisionStep.Type
    DecisionSubject: typeof $DecisionSubject.Type
    DecisionsPage: typeof $DecisionsPage.Type
    DefinitionDocument: typeof $DefinitionDocument.Type
    DefinitionPage: typeof $DefinitionPage.Type
    DefinitionReceipt: typeof $DefinitionReceipt.Type
    DefinitionSummary: typeof $DefinitionSummary.Type
    DefinitionsApplied: typeof $DefinitionsApplied.Type
    DefinitionsChangeRequest: typeof $DefinitionsChangeRequest.Type
    DefinitionsPlan: typeof $DefinitionsPlan.Type
    EntityBlockingRule: typeof $EntityBlockingRule.Type
    EntityComparisonRule: typeof $EntityComparisonRule.Type
    EntityResolveRecord: typeof $EntityResolveRecord.Type
    EntityResolveRequest: typeof $EntityResolveRequest.Type
    EvaluateRequest: typeof $EvaluateRequest.Type
    FlowSummary: typeof $FlowSummary.Type
    ForkScenarioRequest: typeof $ForkScenarioRequest.Type
    IcebergImportRequest: typeof $IcebergImportRequest.Type
    InstallDefinitionRequest: typeof $InstallDefinitionRequest.Type
    InstallDefinitionResponse: typeof $InstallDefinitionResponse.Type
    IntelligenceCompiler: typeof $IntelligenceCompiler.Type
    IntelligenceRequest: typeof $IntelligenceRequest.Type
    IntelligenceSnapshot: typeof $IntelligenceSnapshot.Type
    LayoutSidecar: typeof $LayoutSidecar.Type
    LiveClientMessage: typeof $LiveClientMessage.Type
    LiveServerMessage: typeof $LiveServerMessage.Type
    McpError: typeof $McpError.Type
    McpMessage: typeof $McpMessage.Type
    McpReply: typeof $McpReply.Type
    MiningCandidateCoordinate: typeof $MiningCandidateCoordinate.Type
    MiningCoordinate: typeof $MiningCoordinate.Type
    MiningCounterexample: typeof $MiningCounterexample.Type
    MiningDiscoverRequest: typeof $MiningDiscoverRequest.Type
    MiningObservedFlow: typeof $MiningObservedFlow.Type
    MiningRational: typeof $MiningRational.Type
    NornActionCatalog: typeof $NornActionCatalog.Type
    NornActionConfirmation: typeof $NornActionConfirmation.Type
    NornActionConsumption: typeof $NornActionConsumption.Type
    NornActionEffect: typeof $NornActionEffect.Type
    NornActionInput: typeof $NornActionInput.Type
    NornActionInputLink: typeof $NornActionInputLink.Type
    NornActionInterval: typeof $NornActionInterval.Type
    NornActionIntervalBound: typeof $NornActionIntervalBound.Type
    NornActionSummary: typeof $NornActionSummary.Type
    NornActionUiEffects: typeof $NornActionUiEffects.Type
    NornAppliedQuery: typeof $NornAppliedQuery.Type
    NornArtifactEnvelope: typeof $NornArtifactEnvelope.Type
    NornBin: typeof $NornBin.Type
    NornBuiltinDefinition: typeof $NornBuiltinDefinition.Type
    NornColumnOrigin: typeof $NornColumnOrigin.Type
    NornCompiledTransform: typeof $NornCompiledTransform.Type
    NornComposeReceipt: typeof $NornComposeReceipt.Type
    NornCvarCertificate: typeof $NornCvarCertificate.Type
    NornDatasetFile: typeof $NornDatasetFile.Type
    NornDatasetLineage: typeof $NornDatasetLineage.Type
    NornDatasetLoad: typeof $NornDatasetLoad.Type
    NornDecisionEconomicsPolicy: typeof $NornDecisionEconomicsPolicy.Type
    NornDefinitionsCatalog: typeof $NornDefinitionsCatalog.Type
    NornEntityResolveResponse: typeof $NornEntityResolveResponse.Type
    NornEvidenceRef: typeof $NornEvidenceRef.Type
    NornFacet: typeof $NornFacet.Type
    NornFacetValue: typeof $NornFacetValue.Type
    NornGlossaryLock: typeof $NornGlossaryLock.Type
    NornGuardRef: typeof $NornGuardRef.Type
    NornGuardRequest: typeof $NornGuardRequest.Type
    NornGuardSource: typeof $NornGuardSource.Type
    NornGuardToken: typeof $NornGuardToken.Type
    NornGuarded: typeof $NornGuarded.Type
    NornHeldBackGroup: typeof $NornHeldBackGroup.Type
    NornHeldBackRecord: typeof $NornHeldBackRecord.Type
    NornHistogram: typeof $NornHistogram.Type
    NornHistoricalQuestionResult: typeof $NornHistoricalQuestionResult.Type
    NornIcebergDataFile: typeof $NornIcebergDataFile.Type
    NornIcebergExport: typeof $NornIcebergExport.Type
    NornIcebergImportPlan: typeof $NornIcebergImportPlan.Type
    NornIcebergPlannedFile: typeof $NornIcebergPlannedFile.Type
    NornInbox: typeof $NornInbox.Type
    NornInboxDecision: typeof $NornInboxDecision.Type
    NornInboxFinding: typeof $NornInboxFinding.Type
    NornInboxItem: typeof $NornInboxItem.Type
    NornInboxKind: typeof $NornInboxKind.Type
    NornInboxSection: typeof $NornInboxSection.Type
    NornInboxSource: typeof $NornInboxSource.Type
    NornInstanceSourceProvenance: typeof $NornInstanceSourceProvenance.Type
    NornIntelligenceResponse: typeof $NornIntelligenceResponse.Type
    NornIrArtifactDependency: typeof $NornIrArtifactDependency.Type
    NornIrArtifactKind: typeof $NornIrArtifactKind.Type
    NornIrArtifactLifecycle: typeof $NornIrArtifactLifecycle.Type
    NornIrArtifactProvenance: typeof $NornIrArtifactProvenance.Type
    NornIrComparisonMetricMapping: typeof $NornIrComparisonMetricMapping.Type
    NornIrCurrencyConversion: typeof $NornIrCurrencyConversion.Type
    NornIrDataQualityFinding: typeof $NornIrDataQualityFinding.Type
    NornIrDataQualityLineage: typeof $NornIrDataQualityLineage.Type
    NornIrDataQualityOutcome: typeof $NornIrDataQualityOutcome.Type
    NornIrDataQualityRuleRef: typeof $NornIrDataQualityRuleRef.Type
    NornIrDataQualitySubject: typeof $NornIrDataQualitySubject.Type
    NornIrDimensionPath: typeof $NornIrDimensionPath.Type
    NornIrEffectiveLawInstance: typeof $NornIrEffectiveLawInstance.Type
    NornIrFactRef: typeof $NornIrFactRef.Type
    NornIrFreshnessPolicy: typeof $NornIrFreshnessPolicy.Type
    NornIrInlineAggregation: typeof $NornIrInlineAggregation.Type
    NornIrInstanceProvenance: typeof $NornIrInstanceProvenance.Type
    NornIrInterfaceName: typeof $NornIrInterfaceName.Type
    NornIrInterpretationEndpoint: typeof $NornIrInterpretationEndpoint.Type
    NornIrInvariantOwner: typeof $NornIrInvariantOwner.Type
    NornIrLawInterpretationIr: typeof $NornIrLawInterpretationIr.Type
    NornIrLawRoot: typeof $NornIrLawRoot.Type
    NornIrLawRootOneOf0: typeof $NornIrLawRootOneOf0.Type
    NornIrLawRootOneOf1: typeof $NornIrLawRootOneOf1.Type
    NornIrLawRootOneOf2: typeof $NornIrLawRootOneOf2.Type
    NornIrLawRootOneOf3: typeof $NornIrLawRootOneOf3.Type
    NornIrLawRootOneOf4: typeof $NornIrLawRootOneOf4.Type
    NornIrLayoutArtifactLayout: typeof $NornIrLayoutArtifactLayout.Type
    NornIrLayoutCanvasPosition: typeof $NornIrLayoutCanvasPosition.Type
    NornIrLayoutColumnLayout: typeof $NornIrLayoutColumnLayout.Type
    NornIrLayoutEdgeLayout: typeof $NornIrLayoutEdgeLayout.Type
    NornIrLayoutLayoutViewport: typeof $NornIrLayoutLayoutViewport.Type
    NornIrLayoutNodeLayout: typeof $NornIrLayoutNodeLayout.Type
    NornIrLayoutRowLayout: typeof $NornIrLayoutRowLayout.Type
    NornIrLinkId: typeof $NornIrLinkId.Type
    NornIrMarkingId: typeof $NornIrMarkingId.Type
    NornIrMember: typeof $NornIrMember.Type
    NornIrMemberInterpretation: typeof $NornIrMemberInterpretation.Type
    NornIrMemberOneOf0: typeof $NornIrMemberOneOf0.Type
    NornIrMemberOneOf1: typeof $NornIrMemberOneOf1.Type
    NornIrMemberOneOf2: typeof $NornIrMemberOneOf2.Type
    NornIrMemberOneOf3: typeof $NornIrMemberOneOf3.Type
    NornIrMemberOneOf4: typeof $NornIrMemberOneOf4.Type
    NornIrMemberOneOf5: typeof $NornIrMemberOneOf5.Type
    NornIrMemberOneOf6: typeof $NornIrMemberOneOf6.Type
    NornIrMemberOneOf7: typeof $NornIrMemberOneOf7.Type
    NornIrMemberRef: typeof $NornIrMemberRef.Type
    NornIrMetricAdditivity: typeof $NornIrMetricAdditivity.Type
    NornIrMetricAuthorization: typeof $NornIrMetricAuthorization.Type
    NornIrMetricCurrency: typeof $NornIrMetricCurrency.Type
    NornIrMetricFilter: typeof $NornIrMetricFilter.Type
    NornIrMetricNorn: typeof $NornIrMetricNorn.Type
    NornIrMetricPropertySemantics: typeof $NornIrMetricPropertySemantics.Type
    NornIrMetricRollup: typeof $NornIrMetricRollup.Type
    NornIrObjectTypeName: typeof $NornIrObjectTypeName.Type
    NornIrPackInstanceRef: typeof $NornIrPackInstanceRef.Type
    NornIrProvenanceSource: typeof $NornIrProvenanceSource.Type
    NornIrQuestion: typeof $NornIrQuestion.Type
    NornIrQuestionComparison: typeof $NornIrQuestionComparison.Type
    NornIrQuestionDimension: typeof $NornIrQuestionDimension.Type
    NornIrQuestionMetric: typeof $NornIrQuestionMetric.Type
    NornIrQuestionTimeWindow: typeof $NornIrQuestionTimeWindow.Type
    NornIrRefusalReason: typeof $NornIrRefusalReason.Type
    NornIrScopeRef: typeof $NornIrScopeRef.Type
    NornIrSourceClaim: typeof $NornIrSourceClaim.Type
    NornIrSourceRecordRef: typeof $NornIrSourceRecordRef.Type
    NornIrUnitRef: typeof $NornIrUnitRef.Type
    NornIrUnitSystem: typeof $NornIrUnitSystem.Type
    NornIrUtcTimestamp: typeof $NornIrUtcTimestamp.Type
    NornLabelReview: typeof $NornLabelReview.Type
    NornLabelsCatalog: typeof $NornLabelsCatalog.Type
    NornLedgerHead: typeof $NornLedgerHead.Type
    NornLineageFile: typeof $NornLineageFile.Type
    NornLinkCount: typeof $NornLinkCount.Type
    NornLinkCounts: typeof $NornLinkCounts.Type
    NornLinkDirection: typeof $NornLinkDirection.Type
    NornLinkEdge: typeof $NornLinkEdge.Type
    NornMappingPin: typeof $NornMappingPin.Type
    NornMaskMode: typeof $NornMaskMode.Type
    NornMaskedProperty: typeof $NornMaskedProperty.Type
    NornMaterialization: typeof $NornMaterialization.Type
    NornMetricList: typeof $NornMetricList.Type
    NornMetricSummary: typeof $NornMetricSummary.Type
    NornMiningDiscoverResponse: typeof $NornMiningDiscoverResponse.Type
    NornNumericContribution: typeof $NornNumericContribution.Type
    NornNumericTrace: typeof $NornNumericTrace.Type
    NornObjectFacets: typeof $NornObjectFacets.Type
    NornObjectFindings: typeof $NornObjectFindings.Type
    NornObjectHistory: typeof $NornObjectHistory.Type
    NornObjectLinkPage: typeof $NornObjectLinkPage.Type
    NornObjectProfile: typeof $NornObjectProfile.Type
    NornObjectQueryPage: typeof $NornObjectQueryPage.Type
    NornObjectVersion: typeof $NornObjectVersion.Type
    NornOptimizationResponse: typeof $NornOptimizationResponse.Type
    NornOptimizationStageReceipt: typeof $NornOptimizationStageReceipt.Type
    NornOutlier: typeof $NornOutlier.Type
    NornOutliers: typeof $NornOutliers.Type
    NornPropertyProfile: typeof $NornPropertyProfile.Type
    NornProposedCall: typeof $NornProposedCall.Type
    NornQuantile: typeof $NornQuantile.Type
    NornQuarantinedObject: typeof $NornQuarantinedObject.Type
    NornQuarantinedPage: typeof $NornQuarantinedPage.Type
    NornQueriedRecord: typeof $NornQueriedRecord.Type
    NornQueryEngine: typeof $NornQueryEngine.Type
    NornQueryFreshness: typeof $NornQueryFreshness.Type
    NornQueryMember: typeof $NornQueryMember.Type
    NornQueryResult: typeof $NornQueryResult.Type
    NornQueryRow: typeof $NornQueryRow.Type
    NornQueryTotal: typeof $NornQueryTotal.Type
    NornQueryWatermark: typeof $NornQueryWatermark.Type
    NornQuestionAnswer: typeof $NornQuestionAnswer.Type
    NornRefresh: typeof $NornRefresh.Type
    NornResolvedLabel: typeof $NornResolvedLabel.Type
    NornRestoreRequest: typeof $NornRestoreRequest.Type
    NornRestored: typeof $NornRestored.Type
    NornRestoredSegment: typeof $NornRestoredSegment.Type
    NornRevealReceipt: typeof $NornRevealReceipt.Type
    NornRevealRequest: typeof $NornRevealRequest.Type
    NornRevealed: typeof $NornRevealed.Type
    NornRowFinding: typeof $NornRowFinding.Type
    NornRuleFindings: typeof $NornRuleFindings.Type
    NornScenario: typeof $NornScenario.Type
    NornScenarioBase: typeof $NornScenarioBase.Type
    NornScenarioDiff: typeof $NornScenarioDiff.Type
    NornScenarioList: typeof $NornScenarioList.Type
    NornScenarioMetric: typeof $NornScenarioMetric.Type
    NornScenarioProposal: typeof $NornScenarioProposal.Type
    NornScenarioRecordChange: typeof $NornScenarioRecordChange.Type
    NornScienceResponse: typeof $NornScienceResponse.Type
    NornSortDirection: typeof $NornSortDirection.Type
    NornSortKey: typeof $NornSortKey.Type
    NornSourceDisagreementGroup: typeof $NornSourceDisagreementGroup.Type
    NornSourceDisagreements: typeof $NornSourceDisagreements.Type
    NornSuggestedFix: typeof $NornSuggestedFix.Type
    NornTransformColumn: typeof $NornTransformColumn.Type
    NornTransformInput: typeof $NornTransformInput.Type
    NornTransformLineage: typeof $NornTransformLineage.Type
    NornTransformMember: typeof $NornTransformMember.Type
    NornTransformNode: typeof $NornTransformNode.Type
    NornTransformPage: typeof $NornTransformPage.Type
    NornTransformPlan: typeof $NornTransformPlan.Type
    NornTransformRow: typeof $NornTransformRow.Type
    NornTransparencyCheckpoint: typeof $NornTransparencyCheckpoint.Type
    NornTransparencyConsistency: typeof $NornTransparencyConsistency.Type
    NornTransparencyInclusion: typeof $NornTransparencyInclusion.Type
    NornVersionWriter: typeof $NornVersionWriter.Type
    NornViewRows: typeof $NornViewRows.Type
    NornWorld: typeof $NornWorld.Type
    OptimizeBound: typeof $OptimizeBound.Type
    OptimizeConstraint: typeof $OptimizeConstraint.Type
    OptimizeCvarConstraint: typeof $OptimizeCvarConstraint.Type
    OptimizeDecisionEconomics: typeof $OptimizeDecisionEconomics.Type
    OptimizeObjective: typeof $OptimizeObjective.Type
    OptimizeRequest: typeof $OptimizeRequest.Type
    OptimizeSafetyFloor: typeof $OptimizeSafetyFloor.Type
    OptimizeScenarioDraw: typeof $OptimizeScenarioDraw.Type
    OptimizeSolverConfig: typeof $OptimizeSolverConfig.Type
    OptimizeStage: typeof $OptimizeStage.Type
    OptimizeVariable: typeof $OptimizeVariable.Type
    PendingAction: typeof $PendingAction.Type
    PendingDecision: typeof $PendingDecision.Type
    PlanRippleBudgetExceeded: typeof $PlanRippleBudgetExceeded.Type
    PlanRippleEntry: typeof $PlanRippleEntry.Type
    PlanRippleImpactKind: typeof $PlanRippleImpactKind.Type
    PlanRippleReport: typeof $PlanRippleReport.Type
    PlanRippleStatus: typeof $PlanRippleStatus.Type
    PlannedApproval: typeof $PlannedApproval.Type
    PlannedArtifact: typeof $PlannedArtifact.Type
    ProposedOutcome: typeof $ProposedOutcome.Type
    ProvisionOutcome: typeof $ProvisionOutcome.Type
    ProvisionReceipt: typeof $ProvisionReceipt.Type
    ProvisionRequest: typeof $ProvisionRequest.Type
    QuestionCatalog: typeof $QuestionCatalog.Type
    Refusal: typeof $Refusal.Type
    RefusalCategory: typeof $RefusalCategory.Type
    RefusalDiagnostic: typeof $RefusalDiagnostic.Type
    RefusalFormat: typeof $RefusalFormat.Type
    RefusalSpan: typeof $RefusalSpan.Type
    RequestedCall: typeof $RequestedCall.Type
    RequestedDecision: typeof $RequestedDecision.Type
    RequestedPage: typeof $RequestedPage.Type
    RequestedStatus: typeof $RequestedStatus.Type
    RetireDefinitionRequest: typeof $RetireDefinitionRequest.Type
    RunDecision: typeof $RunDecision.Type
    RunDocument: typeof $RunDocument.Type
    RunFlow: typeof $RunFlow.Type
    RunStep: typeof $RunStep.Type
    RunStepError: typeof $RunStepError.Type
    RunStepKind: typeof $RunStepKind.Type
    RunStepStatus: typeof $RunStepStatus.Type
    ScenarioChange: typeof $ScenarioChange.Type
    ScenarioState: typeof $ScenarioState.Type
    ScenarioVisibility: typeof $ScenarioVisibility.Type
    ScienceOp: typeof $ScienceOp.Type
    ScienceRequest: typeof $ScienceRequest.Type
    SignoffDocument: typeof $SignoffDocument.Type
    SignoffRequest: typeof $SignoffRequest.Type
    StageAdmitResponse: typeof $StageAdmitResponse.Type
    StageInstallRequest: typeof $StageInstallRequest.Type
    StageInstallResponse: typeof $StageInstallResponse.Type
    StageMode: typeof $StageMode.Type
    StagePartRequest: typeof $StagePartRequest.Type
    StagePartResponse: typeof $StagePartResponse.Type
    StageStatus: typeof $StageStatus.Type
    StageStatusResponse: typeof $StageStatusResponse.Type
    StartRunRequest: typeof $StartRunRequest.Type
    StepReceipt: typeof $StepReceipt.Type
    StepReceiptKind: typeof $StepReceiptKind.Type
    StepWait: typeof $StepWait.Type
    TraceContext: typeof $TraceContext.Type
    TransformDestination: typeof $TransformDestination.Type
  }
  responses: never
  parameters: never
  requestBodies: never
  headers: never
  pathItems: never
}
export type $defs = Record<string, never>
export interface operations {
  list_actions: {
    parameters: {
      query: typeof $list_actions$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornActionCatalog.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  call_action: {
    parameters: {
      query: typeof $call_action$query.Type
      header?: never
      path: typeof $call_action$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $ActionRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $ActionReceipt.Type } }
      202: { headers: { [name: string]: unknown }; content: { "application/json": typeof $PendingAction.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      410: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      429: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  apply_cell_definitions: {
    parameters: {
      query: typeof $apply_cell_definitions$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $DefinitionsChangeRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DefinitionsApplied.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  plan_cell_definitions: {
    parameters: {
      query: typeof $plan_cell_definitions$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $DefinitionsChangeRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DefinitionsPlan.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  provision_cell: {
    parameters: {
      query: typeof $provision_cell$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $ProvisionRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $ProvisionReceipt.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      405: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  dataset_lineage: {
    parameters: {
      query: typeof $dataset_lineage$query.Type
      header?: never
      path: typeof $dataset_lineage$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornDatasetLineage.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  export_iceberg: {
    parameters: {
      query?: typeof $export_iceberg$query.Type
      header?: never
      path: typeof $export_iceberg$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornIcebergExport.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  import_iceberg: {
    parameters: {
      query: typeof $import_iceberg$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $IcebergImportRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornIcebergImportPlan.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  load_dataset: {
    parameters: {
      query: typeof $load_dataset$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $DatasetLoadRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornDatasetLoad.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  list_decisions: {
    parameters: {
      query: typeof $list_decisions$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DecisionsPage.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  decide: {
    parameters: {
      query: typeof $decide$query.Type
      header?: never
      path: typeof $decide$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $DecideRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Decided.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DecideRefusal.Type } }
      410: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  requested_decisions: {
    parameters: {
      query: typeof $requested_decisions$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $RequestedPage.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_definitions_catalog: {
    parameters: {
      query: typeof $get_definitions_catalog$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornDefinitionsCatalog.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_definition: {
    parameters: {
      query: typeof $get_definition$query.Type
      header?: never
      path: typeof $get_definition$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DefinitionDocument.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  retire_definition: {
    parameters: {
      query: typeof $retire_definition$query.Type
      header?: never
      path: typeof $retire_definition$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $RetireDefinitionRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $InstallDefinitionResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  admit_definition: {
    parameters: {
      query: typeof $admit_definition$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $AdmitDefinitionRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $AdmitDefinitionResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  install_definition: {
    parameters: {
      query: typeof $install_definition$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $InstallDefinitionRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $InstallDefinitionResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  list_definitions: {
    parameters: {
      query: typeof $list_definitions$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DefinitionPage.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  begin_definition_stage: {
    parameters: {
      query: typeof $begin_definition_stage$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $BeginStageRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $StageStatusResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      429: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_definition_stage: {
    parameters: {
      query: typeof $get_definition_stage$query.Type
      header?: never
      path: typeof $get_definition_stage$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $StageStatusResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  put_definition_stage_part: {
    parameters: {
      query: typeof $put_definition_stage_part$query.Type
      header?: never
      path: typeof $put_definition_stage_part$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $StagePartRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $StagePartResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      410: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  abort_definition_stage: {
    parameters: {
      query: typeof $abort_definition_stage$query.Type
      header?: never
      path: typeof $abort_definition_stage$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $StageStatusResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  admit_definition_stage: {
    parameters: {
      query: typeof $admit_definition_stage$query.Type
      header?: never
      path: typeof $admit_definition_stage$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $StageAdmitResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      410: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  install_definition_stage: {
    parameters: {
      query: typeof $install_definition_stage$query.Type
      header?: never
      path: typeof $install_definition_stage$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $StageInstallRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $StageInstallResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      410: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  resolve_entities: {
    parameters: {
      query: typeof $resolve_entities$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $EntityResolveRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornEntityResolveResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  guard_restore: {
    parameters: {
      query: typeof $guard_restore$query.Type
      header?: never
      path: typeof $guard_restore$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $NornRestoreRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornRestored.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  guard_prompt: {
    parameters: {
      query: typeof $guard_prompt$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $NornGuardRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornGuarded.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_inbox: {
    parameters: {
      query: typeof $get_inbox$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornInbox.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  run_intelligence_compiler: {
    parameters: {
      query: typeof $run_intelligence_compiler$query.Type
      header?: never
      path: typeof $run_intelligence_compiler$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $IntelligenceRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornIntelligenceResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_labels_catalog: {
    parameters: {
      query: typeof $get_labels_catalog$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornLabelsCatalog.Type } }
      304: { headers: { [name: string]: unknown }; content?: never }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  post_message: {
    parameters: {
      query: typeof $post_message$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $McpMessage.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $McpReply.Type } }
      202: { headers: { [name: string]: unknown }; content?: never }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      405: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  discover_conservation: {
    parameters: {
      query: typeof $discover_conservation$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $MiningDiscoverRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornMiningDiscoverResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  query_objects: {
    parameters: {
      query: typeof $query_objects$query.Type
      header?: never
      path: typeof $query_objects$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornObjectQueryPage.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_object: {
    parameters: {
      query: typeof $get_object$query.Type
      header?: never
      path: typeof $get_object$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornQueriedRecord.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_object_findings: {
    parameters: {
      query: typeof $get_object_findings$query.Type
      header?: never
      path: typeof $get_object_findings$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornObjectFindings.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_object_history: {
    parameters: {
      query: typeof $get_object_history$query.Type
      header?: never
      path: typeof $get_object_history$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornObjectHistory.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_object_lineage: {
    parameters: {
      query: typeof $get_object_lineage$query.Type
      header?: never
      path: typeof $get_object_lineage$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornInstanceSourceProvenance.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_object_links: {
    parameters: {
      query: typeof $get_object_links$query.Type
      header?: never
      path: typeof $get_object_links$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornObjectLinkPage.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  reveal_object_property: {
    parameters: {
      query: typeof $reveal_object_property$query.Type
      header?: never
      path: typeof $reveal_object_property$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $NornRevealRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornRevealed.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  export_objects: {
    parameters: {
      query: typeof $export_objects$query.Type
      header?: never
      path: typeof $export_objects$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/vnd.apache.parquet": typeof $export_objects$200$0.Type; "application/x-ndjson": typeof $export_objects$200$1.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_object_facets: {
    parameters: {
      query: typeof $get_object_facets$query.Type
      header?: never
      path: typeof $get_object_facets$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornObjectFacets.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_object_profile: {
    parameters: {
      query: typeof $get_object_profile$query.Type
      header?: never
      path: typeof $get_object_profile$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornObjectProfile.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_quarantined_objects: {
    parameters: {
      query: typeof $get_quarantined_objects$query.Type
      header?: never
      path: typeof $get_quarantined_objects$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornQuarantinedPage.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  run_optimization: {
    parameters: {
      query: typeof $run_optimization$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $OptimizeRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornOptimizationResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_answer: {
    parameters: {
      query: typeof $get_answer$query.Type
      header?: never
      path: typeof $get_answer$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornQuestionAnswer.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_numeric_trace: {
    parameters: {
      query: typeof $get_numeric_trace$query.Type
      header?: never
      path: typeof $get_numeric_trace$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornNumericTrace.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  question_catalog: {
    parameters: {
      query: typeof $question_catalog$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $QuestionCatalog.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  compose_questions: {
    parameters: {
      query: typeof $compose_questions$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $ComposeHttpRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornComposeReceipt.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      501: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  evaluate_question: {
    parameters: {
      query: typeof $evaluate_question$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $EvaluateRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornQuestionAnswer.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  list_metrics: {
    parameters: {
      query: typeof $list_metrics$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornMetricList.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  trace_ad_hoc: {
    parameters: {
      query: typeof $trace_ad_hoc$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $AdHocTraceRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornNumericTrace.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  start_run: {
    parameters: {
      query: typeof $start_run$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $StartRunRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $RunDocument.Type } }
      201: { headers: { [name: string]: unknown }; content: { "application/json": typeof $RunDocument.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_run: {
    parameters: {
      query: typeof $get_run$query.Type
      header?: never
      path: typeof $get_run$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $RunDocument.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  list_scenarios: {
    parameters: {
      query: typeof $list_scenarios$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornScenarioList.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_scenario: {
    parameters: {
      query: typeof $get_scenario$query.Type
      header?: never
      path: typeof $get_scenario$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornScenario.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  scenario_action_catalog: {
    parameters: {
      query: typeof $scenario_action_catalog$query.Type
      header?: never
      path: typeof $scenario_action_catalog$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornActionCatalog.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  scenario_action: {
    parameters: {
      query: typeof $scenario_action$query.Type
      header?: never
      path: typeof $scenario_action$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $ActionRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $ActionReceipt.Type } }
      202: { headers: { [name: string]: unknown }; content: { "application/json": typeof $PendingAction.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      429: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  scenario_objects: {
    parameters: {
      query: typeof $scenario_objects$query.Type
      header?: never
      path: typeof $scenario_objects$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornObjectQueryPage.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  scenario_object: {
    parameters: {
      query: typeof $scenario_object$query.Type
      header?: never
      path: typeof $scenario_object$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornQueriedRecord.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  scenario_answer: {
    parameters: {
      query: typeof $scenario_answer$query.Type
      header?: never
      path: typeof $scenario_answer$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $scenario_answer$200$0.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  diff_scenario: {
    parameters: {
      query: typeof $diff_scenario$query.Type
      header?: never
      path: typeof $diff_scenario$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornScenarioDiff.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  discard_scenario: {
    parameters: {
      query: typeof $discard_scenario$query.Type
      header?: never
      path: typeof $discard_scenario$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornScenario.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  propose_scenario: {
    parameters: {
      query: typeof $propose_scenario$query.Type
      header?: never
      path: typeof $propose_scenario$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornScenarioProposal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  fork_scenario: {
    parameters: {
      query: typeof $fork_scenario$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $ForkScenarioRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornScenario.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      429: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      501: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  run_science_op: {
    parameters: {
      query: typeof $run_science_op$query.Type
      header?: never
      path: typeof $run_science_op$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $ScienceRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornScienceResponse.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_transform_plan: {
    parameters: {
      query: typeof $get_transform_plan$query.Type
      header?: never
      path: typeof $get_transform_plan$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornTransformPlan.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_transform_rows: {
    parameters: {
      query: typeof $get_transform_rows$query.Type
      header?: never
      path: typeof $get_transform_rows$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornTransformPage.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_transform_row_lineage: {
    parameters: {
      query: typeof $get_transform_row_lineage$query.Type
      header?: never
      path: typeof $get_transform_row_lineage$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornTransformLineage.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  refresh_transform: {
    parameters: {
      query: typeof $refresh_transform$query.Type
      header?: never
      path: typeof $refresh_transform$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornMaterialization.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  compile_transform: {
    parameters: {
      query: typeof $compile_transform$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $CompileTransformRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornCompiledTransform.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_checkpoint: {
    parameters: {
      query: typeof $get_checkpoint$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornTransparencyCheckpoint.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_consistency: {
    parameters: {
      query: typeof $get_consistency$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornTransparencyConsistency.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_inclusion: {
    parameters: {
      query: typeof $get_inclusion$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornTransparencyInclusion.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  query_view: {
    parameters: {
      query: typeof $query_view$query.Type
      header?: never
      path: typeof $query_view$path.Type
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornViewRows.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      501: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
}
