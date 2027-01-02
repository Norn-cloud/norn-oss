import { Schema } from "effect"

const pattern = (source: string) => Schema.isPattern(new RegExp(source))

const $ChangeAction = Schema.Struct({ actionId: Schema.String, actor: Schema.String })
const $Attribution = Schema.Literals(["recorded", "none", "unclear"])
const $FieldChange = Schema.Struct({ after: Schema.optionalKey(Schema.Unknown), before: Schema.optionalKey(Schema.Unknown), masked: Schema.Boolean, property: Schema.String })
const $ChangeKind = Schema.Literals(["created", "changed"])
const $RecordChange = Schema.Struct({ actions: Schema.mutable(Schema.Array($ChangeAction)), at: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), attribution: $Attribution, commit: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), definitionsVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), fields: Schema.mutable(Schema.Array($FieldChange)), kind: $ChangeKind })
const $ActivityEntry = Schema.Struct({ change: Schema.optionalKey(Schema.NullOr($RecordChange)), changedProperties: Schema.mutable(Schema.Array(Schema.String)), day: Schema.String, id: Schema.String, objectType: Schema.String, partial: Schema.Boolean })
const $ActivityPage = Schema.Struct({ entries: Schema.mutable(Schema.Array($ActivityEntry)), nextCursor: Schema.optionalKey(Schema.NullOr(Schema.String)), truncated: Schema.optionalKey(Schema.Boolean) })
const $ApplyOutcome = Schema.Literals(["installed", "unchanged"])
const $ApprovalRuleKind = Schema.Literals(["approvals"])
const $ApprovalRulePlan = Schema.Struct({ kind: $ApprovalRuleKind, onePersonIsEnough: Schema.Boolean })
const $CellHead = Schema.Struct({ commits: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), hash: Schema.String, seq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $ClockAdvance = Schema.Struct({ toMs: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))) })
const $NotRun = Schema.Literals(["notPermitted", "postsToLedger", "refused"])
const $TimerNotRun = Schema.Struct({ action: Schema.String, dueMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), why: $NotRun })
const $ClockAdvanced = Schema.Struct({ done: Schema.Boolean, nextDueMs: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), notRun: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), nowMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), ran: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), timersNotRun: Schema.optionalKey(Schema.NullOr(Schema.mutable(Schema.Array($TimerNotRun)))) })
const $DayChanges = Schema.Struct({ changedProperties: Schema.mutable(Schema.Array(Schema.String)), day: Schema.String, withheldProperties: Schema.mutable(Schema.Array(Schema.String)) })
const $PlannedArtifact = Schema.Struct({ artifactId: Schema.String, fromVersion: Schema.optionalKey(Schema.NullOr(Schema.String)), kind: Schema.String, toVersion: Schema.String })
const $RefusalSpan = Schema.Struct({ pointer: Schema.String })
const $RefusalDiagnostic = Schema.Struct({ code: Schema.String, law: Schema.optionalKey(Schema.NullOr(Schema.String)), message: Schema.String, severity: Schema.String, span: Schema.NullOr($RefusalSpan), witness: Schema.optionalKey(Schema.Record(Schema.String, Schema.Unknown)) })
const $DefinitionsPlan = Schema.Struct({ added: Schema.mutable(Schema.Array($PlannedArtifact)), baseVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), changed: Schema.mutable(Schema.Array($PlannedArtifact)), checkedObjects: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), diagnostics: Schema.mutable(Schema.Array($RefusalDiagnostic)), impactSnapshot: Schema.optionalKey(Schema.NullOr(Schema.String)), newObjectTypes: Schema.mutable(Schema.Array(Schema.String)), nextVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), receiptSha256: Schema.String, same: Schema.mutable(Schema.Array(Schema.String)), unchanged: Schema.Boolean })
const $DefinitionsApplied = Schema.Struct({ commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), definitionsVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), outcome: $ApplyOutcome, plan: $DefinitionsPlan, previousVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), receiptSha256: Schema.String })
const $DefinitionsInstalled = Schema.Struct({ commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), definitionsVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), receiptSha256: Schema.String })
const $DefinitionsChangePlan = Schema.Union([$DefinitionsPlan, $ApprovalRulePlan])
const $ReviewedTerms = Schema.Struct({ diffDigest: Schema.String, expectedMainHead: $CellHead, frozenForkHead: Schema.optionalKey(Schema.NullOr($CellHead)), reviewedInputsDigest: Schema.String })
const $DefinitionsChangeState = Schema.Struct({ approvedBy: Schema.optionalKey(Schema.NullOr(Schema.String)), changedBy: Schema.mutable(Schema.Array(Schema.String)), decision: Schema.String, format: Schema.String, installed: Schema.optionalKey(Schema.NullOr($DefinitionsInstalled)), operation: Schema.String, plan: Schema.optionalKey(Schema.NullOr($DefinitionsChangePlan)), proposedAtMs: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), proposedBy: Schema.String, rule: Schema.String, terms: Schema.optionalKey(Schema.NullOr($ReviewedTerms)), world: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $DefinitionsApplyAnswer = Schema.Union([$DefinitionsApplied, $DefinitionsChangeState])
const $NornIrArtifactKind = Schema.Literals(["entity", "relation", "action", "rule", "connector", "widget", "customization", "setting", "business_pack", "policy", "derived", "source_schema", "mapping", "law", "defined_concept", "labels", "model", "membership"])
const $NornIrArtifactDependency = Schema.Struct({ artifactId: Schema.String, kind: $NornIrArtifactKind, required: Schema.Boolean, version: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornIrArtifactLifecycle = Schema.Literals(["draft", "proposed", "approved", "active", "deprecated", "superseded", "rejected"])
const $NornIrJsonValueAnyOf5 = Schema.Record(Schema.String, Schema.Unknown)
const $NornIrJsonValue = Schema.Union([Schema.Null, Schema.Boolean, Schema.Finite, Schema.String, Schema.mutable(Schema.Array(Schema.Unknown)), $NornIrJsonValueAnyOf5])
const $NornArtifactEnvelopePropertyPayload = Schema.Record(Schema.String, $NornIrJsonValue)
const $NornIrProvenanceSource = Schema.Literals(["authoring_sdk", "agent", "migration", "import", "system"])
const $NornIrArtifactProvenance = Schema.Struct({ actorId: Schema.optionalKey(Schema.NullOr(Schema.String)), createdAt: Schema.optionalKey(Schema.NullOr(Schema.String)), source: $NornIrProvenanceSource, sourcePath: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornIrScopeRef = Schema.Struct({ businessUnitId: Schema.optionalKey(Schema.NullOr(Schema.String)), environmentId: Schema.optionalKey(Schema.NullOr(Schema.String)), orgId: Schema.optionalKey(Schema.NullOr(Schema.String)), tenantId: Schema.optionalKey(Schema.NullOr(Schema.String)), workspaceId: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornArtifactEnvelope = Schema.Struct({ artifactId: Schema.String, dependencies: Schema.mutable(Schema.Array($NornIrArtifactDependency)), irVersion: Schema.String, kind: $NornIrArtifactKind, lifecycle: $NornIrArtifactLifecycle, name: Schema.String, namespace: Schema.String, payload: $NornArtifactEnvelopePropertyPayload, provenance: $NornIrArtifactProvenance, scope: $NornIrScopeRef, version: Schema.String })
const $DefinitionsChangeRequest = Schema.Struct({ approvedLawChanges: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.String))), artifacts: Schema.mutable(Schema.Array($NornArtifactEnvelope)), expectedSnapshot: Schema.optionalKey(Schema.NullOr(Schema.String)), expectedVersion: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), impactContext: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $DefinitionsOperation = Schema.Struct({ operation: Schema.String })
const $DefinitionsApplyRequest = Schema.Union([$DefinitionsChangeRequest, $DefinitionsOperation])
const $DefinitionsApproval = Schema.Struct({ operation: Schema.String, terms: $ReviewedTerms })
const $DefinitionsProposal = Schema.Struct({ approvedLawChanges: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.String))), artifacts: Schema.optionalKey(Schema.mutable(Schema.Array($NornArtifactEnvelope))), onePersonIsEnough: Schema.optionalKey(Schema.NullOr(Schema.Boolean)), operation: Schema.String, world: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $DefinitionsRebase = Schema.Struct({ approvedLawChanges: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.String))), from: Schema.String })
const $DefinitionsRebased = Schema.Struct({ from: Schema.String, fromHead: $CellHead, installed: $DefinitionsInstalled })
const $ReportedRule = Schema.Struct({ sourceFields: Schema.mutable(Schema.Array(Schema.String)), transform: Schema.String })
const $NornIrSourceRecordRef = Schema.Struct({ record: Schema.String, system: Schema.String })
const $ReportedSource = Schema.Struct({ fields: Schema.Record(Schema.String, $ReportedRule), mappingVersion: Schema.String, sourceRecordRef: $NornIrSourceRecordRef, sourceVersion: Schema.String })
const $FieldChanges = Schema.Struct({ changedProperties: Schema.mutable(Schema.Array(Schema.String)), commit: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), definitionsVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), logicalTime: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), reportedSource: Schema.optionalKey(Schema.NullOr($ReportedSource)), reportedSourceHidden: Schema.Boolean, version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $LayoutSidecar = Schema.Record(Schema.String, Schema.Unknown)
const $RefusalCategory = Schema.Literals(["visibility", "permission", "precondition", "conflict", "invalid", "limit", "internal"])
const $RefusalFormat = Schema.Literals(["norn/refusal@2"])
const $NornIrInvariantId = Schema.String.check(pattern("^[a-z][a-z0-9_]*$"))
const $NornIrObjectTypeName = Schema.String.check(pattern("^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*\\.[A-Z][A-Za-z0-9]*$"))
const $NornIrInterfaceName = Schema.String.check(pattern("^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*\\.[A-Z][A-Za-z0-9]*$"))
const $NornIrInvariantOwner = Schema.Union([Schema.Struct({ kind: Schema.Literals(["object"]), name: $NornIrObjectTypeName }), Schema.Struct({ kind: Schema.Literals(["interface"]), name: $NornIrInterfaceName })])
const $NornIrDataQualityRuleRef = Schema.Union([Schema.Struct({ artifactId: Schema.String, kind: Schema.Literals(["law"]), lawId: Schema.String, version: Schema.String }), Schema.Struct({ invariantId: $NornIrInvariantId, kind: Schema.Literals(["invariant"]), owner: $NornIrInvariantOwner, version: Schema.String }), Schema.Struct({ id: Schema.String, kind: Schema.Literals(["builtin"]), version: Schema.String })])
const $NornIrRefusalReason = Schema.Struct({ law: Schema.String, pin: Schema.optionalKey(Schema.NullOr($NornIrDataQualityRuleRef)), subject: Schema.String, values: Schema.Record(Schema.String, Schema.Unknown) })
const $Refusal = Schema.Struct({ decidedAt: Schema.optionalKey(Schema.String), incidentId: Schema.optionalKey(Schema.String), restatement: Schema.optionalKey(Schema.String), restatementSha256: Schema.optionalKey(Schema.String), category: $RefusalCategory, code: Schema.String, diagnostics: Schema.optionalKey(Schema.mutable(Schema.Array($RefusalDiagnostic))), explanation: Schema.String, format: $RefusalFormat, message: Schema.String, reason: Schema.NullOr($NornIrRefusalReason), retryable: Schema.Boolean })
const $McpError = Schema.Struct({ code: Schema.Int, data: $Refusal, message: Schema.String })
const $McpMessage = Schema.Struct({ id: Schema.optionalKey(Schema.Union([Schema.String, Schema.Finite])), jsonrpc: Schema.String, method: Schema.String, params: Schema.optionalKey(Schema.Record(Schema.String, Schema.Unknown)) })
const $McpReply = Schema.Struct({ error: Schema.optionalKey(Schema.NullOr($McpError)), id: Schema.Union([Schema.String, Schema.Finite]), jsonrpc: Schema.String, result: Schema.optionalKey(Schema.Record(Schema.String, Schema.Unknown)) })
const $NornSortDirection = Schema.Literals(["asc", "desc"])
const $NornSortKey = Schema.Struct({ direction: $NornSortDirection, property: Schema.String })
const $NornAppliedQuery = Schema.Struct({ filter: Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown)), sort: Schema.mutable(Schema.Array($NornSortKey)) })
const $NornQueryTotal = Schema.Struct({ approximate: Schema.Boolean, count: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornDefinitionsCatalog = Schema.Struct({ admitted: Schema.Literals([true]), artifacts: Schema.mutable(Schema.Array(Schema.Record(Schema.String, Schema.Unknown))), baseArtifactIds: Schema.mutable(Schema.Array(Schema.String)), diagnostics: Schema.Null, layout: $LayoutSidecar, layoutDiagnostics: Schema.Null, layoutRevision: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), objectCounts: Schema.Record(Schema.String, $NornQueryTotal), receipt: Schema.Record(Schema.String, Schema.Unknown), receiptSha256: Schema.String, registry: Schema.mutable(Schema.Array(Schema.String)), version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornGlossaryLock = Schema.Struct({ caseSensitive: Schema.Boolean, kind: Schema.String, term: Schema.String, translation: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornGoalRequest = Schema.Struct({ weights: Schema.optionalKey(Schema.Record(Schema.String, Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))) })
const $NornGoalTerm = Schema.Struct({ column: Schema.String, contribution: Schema.String, direction: Schema.String, maxWeight: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), minWeight: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), objective: Schema.String, per: Schema.String, unit: Schema.String, value: Schema.String, view: Schema.String, weight: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornGoalScore = Schema.Struct({ actor: Schema.String, constraints: Schema.mutable(Schema.Array(Schema.String)), goalId: Schema.String, markings: Schema.mutable(Schema.Array(Schema.String)), score: Schema.String, snapshotVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), terms: Schema.mutable(Schema.Array($NornGoalTerm)) })
const $NornLabelReview = Schema.Literals(["needs_review", "reviewed"])
const $NornResolvedLabel = Schema.Struct({ aliases: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.String))), description: Schema.optionalKey(Schema.NullOr(Schema.String)), label: Schema.String, plural: Schema.optionalKey(Schema.Record(Schema.String, Schema.String)), review: $NornLabelReview })
const $NornLabelsCatalog = Schema.Struct({ definitionsVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), direction: Schema.String, entries: Schema.Record(Schema.String, $NornResolvedLabel), etag: Schema.String, glossary: Schema.mutable(Schema.Array($NornGlossaryLock)), locale: Schema.String, requiredLocales: Schema.mutable(Schema.Array(Schema.String)), rtl: Schema.Boolean, uiStrings: Schema.Record(Schema.String, $NornResolvedLabel) })
const $NornMaskMode = Schema.Literals(["pseudonym", "redacted", "null", "last-n", "refuse"])
const $NornMaskedProperty = Schema.Struct({ markings: Schema.mutable(Schema.Array(Schema.String)), mode: $NornMaskMode, revealable: Schema.Boolean })
const $NornQueriedRecord = Schema.Struct({ id: Schema.String, masked: Schema.optionalKey(Schema.Record(Schema.String, $NornMaskedProperty)), objectType: Schema.String, scope: Schema.String, values: Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown)), version: Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), withheld: Schema.Boolean, withheldProperties: Schema.mutable(Schema.Array(Schema.String)) })
const $NornObjectQueryPage = Schema.Struct({ next: Schema.NullOr(Schema.String), objectType: Schema.String, quarantineCount: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), query: $NornAppliedQuery, records: Schema.mutable(Schema.Array($NornQueriedRecord)), seen: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.NullOr(Schema.String)))), total: Schema.NullOr($NornQueryTotal), totalPending: Schema.optionalKey(Schema.Boolean) })
const $NornRevealReceipt = Schema.Struct({ actor: Schema.String, commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), id: Schema.String, markings: Schema.mutable(Schema.Array(Schema.String)), objectType: Schema.String, property: Schema.String, purpose: Schema.String, receiptHash: Schema.String, replayed: Schema.Boolean, revealedAt: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), version: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornRevealRequest = Schema.Struct({ expectedVersion: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(1))), idempotencyKey: Schema.String, property: Schema.String, purpose: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $NornRevealed = Schema.Struct({ receipt: $NornRevealReceipt, value: Schema.Unknown })
const $NornRevealedView = Schema.Struct({ fieldMarkings: Schema.Record(Schema.String, Schema.mutable(Schema.Array(Schema.String))), limit: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), revealPurposes: Schema.Record(Schema.String, Schema.mutable(Schema.Array(Schema.String))), rows: Schema.mutable(Schema.Array(Schema.Record(Schema.String, Schema.Unknown))), snapshotVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), viewId: Schema.String })
const $NornViewsRevealReceipt = Schema.Struct({ actor: Schema.String, commitSeq: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), purpose: Schema.String, receiptHash: Schema.String, revealedAt: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $NornRevealedViews = Schema.Struct({ receipt: $NornViewsRevealReceipt, snapshotVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), views: Schema.mutable(Schema.Array($NornRevealedView)) })
const $NornShownRecord = Schema.Struct({ id: Schema.String, masked: Schema.optionalKey(Schema.Record(Schema.String, $NornMaskedProperty)), objectType: Schema.String, scope: Schema.String, values: Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown)), version: Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), withheld: Schema.Boolean, withheldProperties: Schema.mutable(Schema.Array(Schema.String)), seen: Schema.optionalKey(Schema.String) })
const $NornViewLookup = Schema.Struct({ key: Schema.Record(Schema.String, Schema.String) })
const $NornViewRows = Schema.Struct({ fieldMarkings: Schema.optionalKey(Schema.Record(Schema.String, Schema.mutable(Schema.Array(Schema.String)))), limit: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), revealPurposes: Schema.optionalKey(Schema.Record(Schema.String, Schema.mutable(Schema.Array(Schema.String)))), revealable: Schema.optionalKey(Schema.Boolean), rows: Schema.mutable(Schema.Array(Schema.Record(Schema.String, Schema.Unknown))), snapshotVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), viewId: Schema.String, withheld: Schema.optionalKey(Schema.mutable(Schema.Array(Schema.String))) })
const $NornViewToReveal = Schema.Struct({ key: Schema.optionalKey(Schema.NullOr(Schema.Record(Schema.String, Schema.String))), limit: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), viewId: Schema.String })
const $NornViewsRevealRequest = Schema.Struct({ idempotencyKey: Schema.String, purpose: Schema.String, views: Schema.mutable(Schema.Array($NornViewToReveal)) })
const $ObjectLineage = Schema.Struct({ days: Schema.optionalKey(Schema.NullOr(Schema.mutable(Schema.Array($DayChanges)))), id: Schema.String, objectType: Schema.String, partial: Schema.optionalKey(Schema.Boolean), truncated: Schema.Boolean, versions: Schema.mutable(Schema.Array($FieldChanges)) })
const $PersonalErase = Schema.Struct({ objectType: Schema.String, record: Schema.String, waitDays: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(7), Schema.isLessThanOrEqualTo(14)))) })
const $PersonalRecheck = Schema.Struct({ datesInDoubt: Schema.Boolean })
const $PersonalRecord = Schema.Struct({ objectType: Schema.String, record: Schema.String })
const $PersonalTextState = Schema.Literals(["empty", "kept", "suspended", "destroying", "destroyed", "erased"])
const $PersonalStanding = Schema.Struct({ askedBy: Schema.optionalKey(Schema.NullOr(Schema.String)), destroysAtMs: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), recoverableUntilMs: Schema.optionalKey(Schema.NullOr(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)))), state: $PersonalTextState, stuck: Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $ProvisionOutcome = Schema.Literals(["provisioned", "replayed"])
const $ProvisionReceipt = Schema.Struct({ baseSha256: Schema.String, cellId: Schema.String, definitionsVersion: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), outcome: $ProvisionOutcome, receiptSha256: Schema.String })
const $ProvisionRequest = Schema.Struct({ artifacts: Schema.mutable(Schema.Array($NornArtifactEnvelope)), baseSha256: Schema.String })
const $TimedAction = Schema.Struct({ action: Schema.String, note: Schema.optionalKey(Schema.NullOr(Schema.String)), oldest: Schema.String, overdue: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), refused: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)) })
const $TimedActions = Schema.Struct({ actions: Schema.mutable(Schema.Array($TimedAction)), partial: Schema.Boolean })
const $get_activity$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, objectType: Schema.optionalKey(Schema.String), id: Schema.optionalKey(Schema.String), actor: Schema.optionalKey(Schema.String), actionId: Schema.optionalKey(Schema.String), from: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), to: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))), limit: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(1), Schema.isLessThanOrEqualTo(100))), cursor: Schema.optionalKey(Schema.String) })
const $advance_fork_clock$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $abort_cell_definitions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $apply_cell_definitions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $approve_cell_definitions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $read_cell_definitions_change$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $plan_cell_definitions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $propose_cell_definitions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $rebase_cell_definitions$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $erase_personal_text$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $keep_personal_text$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $recheck_erasures$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $personal_text_state$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_overdue_timers$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $provision_cell$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_definitions_catalog$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, version: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $evaluate_goal$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $evaluate_goal$path = Schema.Struct({ goalId: Schema.String })
const $get_labels_catalog$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, locale: Schema.String, version: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $post_message$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $query_objects$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, limit: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(1), Schema.isLessThanOrEqualTo(200))), sort: Schema.optionalKey(Schema.String), filter: Schema.optionalKey(Schema.String), after: Schema.optionalKey(Schema.String), totalPending: Schema.optionalKey(Schema.Boolean), seen: Schema.optionalKey(Schema.Boolean) })
const $query_objects$path = Schema.Struct({ type: Schema.String })
const $get_object$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, seen: Schema.optionalKey(Schema.Boolean) })
const $get_object$path = Schema.Struct({ type: Schema.String, id: Schema.String })
const $get_object_lineage$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $get_object_lineage$path = Schema.Struct({ type: Schema.String, id: Schema.String })
const $reveal_object_property$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $reveal_object_property$header = Schema.Struct({ "If-Match": Schema.optionalKey(Schema.NullOr(Schema.String)) })
const $reveal_object_property$path = Schema.Struct({ type: Schema.String, id: Schema.String })
const $reveal_views$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $query_view$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String, limit: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))) })
const $query_view$path = Schema.Struct({ viewId: Schema.String })
const $query_decision$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $query_decision$path = Schema.Struct({ viewId: Schema.String })
const $query_decision$body$0 = Schema.Record(Schema.String, Schema.Never)
const $query_decision$200$0 = Schema.Record(Schema.String, Schema.Never)
const $lookup_view$query = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
const $lookup_view$path = Schema.Struct({ viewId: Schema.String })

export const schemas = {
  ActivityEntry: $ActivityEntry,
  ActivityPage: $ActivityPage,
  ApplyOutcome: $ApplyOutcome,
  ApprovalRuleKind: $ApprovalRuleKind,
  ApprovalRulePlan: $ApprovalRulePlan,
  Attribution: $Attribution,
  CellHead: $CellHead,
  ChangeAction: $ChangeAction,
  ChangeKind: $ChangeKind,
  ClockAdvance: $ClockAdvance,
  ClockAdvanced: $ClockAdvanced,
  DayChanges: $DayChanges,
  DefinitionsApplied: $DefinitionsApplied,
  DefinitionsApplyAnswer: $DefinitionsApplyAnswer,
  DefinitionsApplyRequest: $DefinitionsApplyRequest,
  DefinitionsApproval: $DefinitionsApproval,
  DefinitionsChangePlan: $DefinitionsChangePlan,
  DefinitionsChangeRequest: $DefinitionsChangeRequest,
  DefinitionsChangeState: $DefinitionsChangeState,
  DefinitionsInstalled: $DefinitionsInstalled,
  DefinitionsOperation: $DefinitionsOperation,
  DefinitionsPlan: $DefinitionsPlan,
  DefinitionsProposal: $DefinitionsProposal,
  DefinitionsRebase: $DefinitionsRebase,
  DefinitionsRebased: $DefinitionsRebased,
  FieldChange: $FieldChange,
  FieldChanges: $FieldChanges,
  LayoutSidecar: $LayoutSidecar,
  McpError: $McpError,
  McpMessage: $McpMessage,
  McpReply: $McpReply,
  NornAppliedQuery: $NornAppliedQuery,
  NornArtifactEnvelope: $NornArtifactEnvelope,
  NornArtifactEnvelopePropertyPayload: $NornArtifactEnvelopePropertyPayload,
  NornDefinitionsCatalog: $NornDefinitionsCatalog,
  NornGlossaryLock: $NornGlossaryLock,
  NornGoalRequest: $NornGoalRequest,
  NornGoalScore: $NornGoalScore,
  NornGoalTerm: $NornGoalTerm,
  NornIrArtifactDependency: $NornIrArtifactDependency,
  NornIrArtifactKind: $NornIrArtifactKind,
  NornIrArtifactLifecycle: $NornIrArtifactLifecycle,
  NornIrArtifactProvenance: $NornIrArtifactProvenance,
  NornIrDataQualityRuleRef: $NornIrDataQualityRuleRef,
  NornIrInterfaceName: $NornIrInterfaceName,
  NornIrInvariantId: $NornIrInvariantId,
  NornIrInvariantOwner: $NornIrInvariantOwner,
  NornIrJsonValue: $NornIrJsonValue,
  NornIrJsonValueAnyOf5: $NornIrJsonValueAnyOf5,
  NornIrObjectTypeName: $NornIrObjectTypeName,
  NornIrProvenanceSource: $NornIrProvenanceSource,
  NornIrRefusalReason: $NornIrRefusalReason,
  NornIrScopeRef: $NornIrScopeRef,
  NornIrSourceRecordRef: $NornIrSourceRecordRef,
  NornLabelReview: $NornLabelReview,
  NornLabelsCatalog: $NornLabelsCatalog,
  NornMaskMode: $NornMaskMode,
  NornMaskedProperty: $NornMaskedProperty,
  NornObjectQueryPage: $NornObjectQueryPage,
  NornQueriedRecord: $NornQueriedRecord,
  NornQueryTotal: $NornQueryTotal,
  NornResolvedLabel: $NornResolvedLabel,
  NornRevealReceipt: $NornRevealReceipt,
  NornRevealRequest: $NornRevealRequest,
  NornRevealed: $NornRevealed,
  NornRevealedView: $NornRevealedView,
  NornRevealedViews: $NornRevealedViews,
  NornShownRecord: $NornShownRecord,
  NornSortDirection: $NornSortDirection,
  NornSortKey: $NornSortKey,
  NornViewLookup: $NornViewLookup,
  NornViewRows: $NornViewRows,
  NornViewToReveal: $NornViewToReveal,
  NornViewsRevealReceipt: $NornViewsRevealReceipt,
  NornViewsRevealRequest: $NornViewsRevealRequest,
  NotRun: $NotRun,
  ObjectLineage: $ObjectLineage,
  PersonalErase: $PersonalErase,
  PersonalRecheck: $PersonalRecheck,
  PersonalRecord: $PersonalRecord,
  PersonalStanding: $PersonalStanding,
  PersonalTextState: $PersonalTextState,
  PlannedArtifact: $PlannedArtifact,
  ProvisionOutcome: $ProvisionOutcome,
  ProvisionReceipt: $ProvisionReceipt,
  ProvisionRequest: $ProvisionRequest,
  RecordChange: $RecordChange,
  Refusal: $Refusal,
  RefusalCategory: $RefusalCategory,
  RefusalDiagnostic: $RefusalDiagnostic,
  RefusalFormat: $RefusalFormat,
  RefusalSpan: $RefusalSpan,
  ReportedRule: $ReportedRule,
  ReportedSource: $ReportedSource,
  ReviewedTerms: $ReviewedTerms,
  TimedAction: $TimedAction,
  TimedActions: $TimedActions,
  TimerNotRun: $TimerNotRun,
}

export interface paths {
  "/v1/activity": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_activity"]
    put?: never
    post?: never
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell/clock:advance": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["advance_fork_clock"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell/definitions:abort": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["abort_cell_definitions"]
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
  "/v1/cell/definitions:approve": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["approve_cell_definitions"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell/definitions:change": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["read_cell_definitions_change"]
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
  "/v1/cell/definitions:propose": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["propose_cell_definitions"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell/definitions:rebase": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["rebase_cell_definitions"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell/personal:erase": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["erase_personal_text"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell/personal:keep": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["keep_personal_text"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell/personal:recheck": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["recheck_erasures"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell/personal:state": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["personal_text_state"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/cell/timers": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get: operations["get_overdue_timers"]
    put?: never
    post?: never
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
  "/v1/goals/{goalId}/evaluate": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["evaluate_goal"]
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
  "/v1/views/reveal": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["reveal_views"]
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
  "/v1/views/{viewId}/decision": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["query_decision"]
    delete?: never
    options?: never
    head?: never
    patch?: never
    trace?: never
  }
  "/v1/views/{viewId}/lookup": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never }
    get?: never
    put?: never
    post: operations["lookup_view"]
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
    ActivityEntry: typeof $ActivityEntry.Type
    ActivityPage: typeof $ActivityPage.Type
    ApplyOutcome: typeof $ApplyOutcome.Type
    ApprovalRuleKind: typeof $ApprovalRuleKind.Type
    ApprovalRulePlan: typeof $ApprovalRulePlan.Type
    Attribution: typeof $Attribution.Type
    CellHead: typeof $CellHead.Type
    ChangeAction: typeof $ChangeAction.Type
    ChangeKind: typeof $ChangeKind.Type
    ClockAdvance: typeof $ClockAdvance.Type
    ClockAdvanced: typeof $ClockAdvanced.Type
    DayChanges: typeof $DayChanges.Type
    DefinitionsApplied: typeof $DefinitionsApplied.Type
    DefinitionsApplyAnswer: typeof $DefinitionsApplyAnswer.Type
    DefinitionsApplyRequest: typeof $DefinitionsApplyRequest.Type
    DefinitionsApproval: typeof $DefinitionsApproval.Type
    DefinitionsChangePlan: typeof $DefinitionsChangePlan.Type
    DefinitionsChangeRequest: typeof $DefinitionsChangeRequest.Type
    DefinitionsChangeState: typeof $DefinitionsChangeState.Type
    DefinitionsInstalled: typeof $DefinitionsInstalled.Type
    DefinitionsOperation: typeof $DefinitionsOperation.Type
    DefinitionsPlan: typeof $DefinitionsPlan.Type
    DefinitionsProposal: typeof $DefinitionsProposal.Type
    DefinitionsRebase: typeof $DefinitionsRebase.Type
    DefinitionsRebased: typeof $DefinitionsRebased.Type
    FieldChange: typeof $FieldChange.Type
    FieldChanges: typeof $FieldChanges.Type
    LayoutSidecar: typeof $LayoutSidecar.Type
    McpError: typeof $McpError.Type
    McpMessage: typeof $McpMessage.Type
    McpReply: typeof $McpReply.Type
    NornAppliedQuery: typeof $NornAppliedQuery.Type
    NornArtifactEnvelope: typeof $NornArtifactEnvelope.Type
    NornArtifactEnvelopePropertyPayload: typeof $NornArtifactEnvelopePropertyPayload.Type
    NornDefinitionsCatalog: typeof $NornDefinitionsCatalog.Type
    NornGlossaryLock: typeof $NornGlossaryLock.Type
    NornGoalRequest: typeof $NornGoalRequest.Type
    NornGoalScore: typeof $NornGoalScore.Type
    NornGoalTerm: typeof $NornGoalTerm.Type
    NornIrArtifactDependency: typeof $NornIrArtifactDependency.Type
    NornIrArtifactKind: typeof $NornIrArtifactKind.Type
    NornIrArtifactLifecycle: typeof $NornIrArtifactLifecycle.Type
    NornIrArtifactProvenance: typeof $NornIrArtifactProvenance.Type
    NornIrDataQualityRuleRef: typeof $NornIrDataQualityRuleRef.Type
    NornIrInterfaceName: typeof $NornIrInterfaceName.Type
    NornIrInvariantId: typeof $NornIrInvariantId.Type
    NornIrInvariantOwner: typeof $NornIrInvariantOwner.Type
    NornIrJsonValue: typeof $NornIrJsonValue.Type
    NornIrJsonValueAnyOf5: typeof $NornIrJsonValueAnyOf5.Type
    NornIrObjectTypeName: typeof $NornIrObjectTypeName.Type
    NornIrProvenanceSource: typeof $NornIrProvenanceSource.Type
    NornIrRefusalReason: typeof $NornIrRefusalReason.Type
    NornIrScopeRef: typeof $NornIrScopeRef.Type
    NornIrSourceRecordRef: typeof $NornIrSourceRecordRef.Type
    NornLabelReview: typeof $NornLabelReview.Type
    NornLabelsCatalog: typeof $NornLabelsCatalog.Type
    NornMaskMode: typeof $NornMaskMode.Type
    NornMaskedProperty: typeof $NornMaskedProperty.Type
    NornObjectQueryPage: typeof $NornObjectQueryPage.Type
    NornQueriedRecord: typeof $NornQueriedRecord.Type
    NornQueryTotal: typeof $NornQueryTotal.Type
    NornResolvedLabel: typeof $NornResolvedLabel.Type
    NornRevealReceipt: typeof $NornRevealReceipt.Type
    NornRevealRequest: typeof $NornRevealRequest.Type
    NornRevealed: typeof $NornRevealed.Type
    NornRevealedView: typeof $NornRevealedView.Type
    NornRevealedViews: typeof $NornRevealedViews.Type
    NornShownRecord: typeof $NornShownRecord.Type
    NornSortDirection: typeof $NornSortDirection.Type
    NornSortKey: typeof $NornSortKey.Type
    NornViewLookup: typeof $NornViewLookup.Type
    NornViewRows: typeof $NornViewRows.Type
    NornViewToReveal: typeof $NornViewToReveal.Type
    NornViewsRevealReceipt: typeof $NornViewsRevealReceipt.Type
    NornViewsRevealRequest: typeof $NornViewsRevealRequest.Type
    NotRun: typeof $NotRun.Type
    ObjectLineage: typeof $ObjectLineage.Type
    PersonalErase: typeof $PersonalErase.Type
    PersonalRecheck: typeof $PersonalRecheck.Type
    PersonalRecord: typeof $PersonalRecord.Type
    PersonalStanding: typeof $PersonalStanding.Type
    PersonalTextState: typeof $PersonalTextState.Type
    PlannedArtifact: typeof $PlannedArtifact.Type
    ProvisionOutcome: typeof $ProvisionOutcome.Type
    ProvisionReceipt: typeof $ProvisionReceipt.Type
    ProvisionRequest: typeof $ProvisionRequest.Type
    RecordChange: typeof $RecordChange.Type
    Refusal: typeof $Refusal.Type
    RefusalCategory: typeof $RefusalCategory.Type
    RefusalDiagnostic: typeof $RefusalDiagnostic.Type
    RefusalFormat: typeof $RefusalFormat.Type
    RefusalSpan: typeof $RefusalSpan.Type
    ReportedRule: typeof $ReportedRule.Type
    ReportedSource: typeof $ReportedSource.Type
    ReviewedTerms: typeof $ReviewedTerms.Type
    TimedAction: typeof $TimedAction.Type
    TimedActions: typeof $TimedActions.Type
    TimerNotRun: typeof $TimerNotRun.Type
  }
  responses: never
  parameters: never
  requestBodies: never
  headers: never
  pathItems: never
}
export type $defs = Record<string, never>
export interface operations {
  get_activity: {
    parameters: {
      query: typeof $get_activity$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $ActivityPage.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  advance_fork_clock: {
    parameters: {
      query: typeof $advance_fork_clock$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $ClockAdvance.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $ClockAdvanced.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  abort_cell_definitions: {
    parameters: {
      query: typeof $abort_cell_definitions$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $DefinitionsOperation.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DefinitionsChangeState.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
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
    requestBody: { content: { "application/json": typeof $DefinitionsApplyRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DefinitionsApplyAnswer.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  approve_cell_definitions: {
    parameters: {
      query: typeof $approve_cell_definitions$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $DefinitionsApproval.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DefinitionsChangeState.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  read_cell_definitions_change: {
    parameters: {
      query: typeof $read_cell_definitions_change$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $DefinitionsOperation.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DefinitionsChangeState.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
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
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  propose_cell_definitions: {
    parameters: {
      query: typeof $propose_cell_definitions$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $DefinitionsProposal.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DefinitionsChangeState.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  rebase_cell_definitions: {
    parameters: {
      query: typeof $rebase_cell_definitions$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $DefinitionsRebase.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $DefinitionsRebased.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  erase_personal_text: {
    parameters: {
      query: typeof $erase_personal_text$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $PersonalErase.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $PersonalStanding.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  keep_personal_text: {
    parameters: {
      query: typeof $keep_personal_text$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $PersonalRecord.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $PersonalStanding.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  recheck_erasures: {
    parameters: {
      query: typeof $recheck_erasures$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $PersonalRecheck.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  personal_text_state: {
    parameters: {
      query: typeof $personal_text_state$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $PersonalRecord.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $PersonalStanding.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  get_overdue_timers: {
    parameters: {
      query: typeof $get_overdue_timers$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody?: never
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $TimedActions.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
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
  evaluate_goal: {
    parameters: {
      query: typeof $evaluate_goal$query.Type
      header?: never
      path: typeof $evaluate_goal$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $NornGoalRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornGoalScore.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      501: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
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
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornShownRecord.Type } }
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
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $ObjectLineage.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  reveal_object_property: {
    parameters: {
      query: typeof $reveal_object_property$query.Type
      header?: typeof $reveal_object_property$header.Type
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
      412: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  reveal_views: {
    parameters: {
      query: typeof $reveal_views$query.Type
      header?: never
      path?: never
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $NornViewsRevealRequest.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornRevealedViews.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      413: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      501: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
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
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  query_decision: {
    parameters: {
      query: typeof $query_decision$query.Type
      header?: never
      path: typeof $query_decision$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $query_decision$body$0.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $query_decision$200$0.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
  lookup_view: {
    parameters: {
      query: typeof $lookup_view$query.Type
      header?: never
      path: typeof $lookup_view$path.Type
      cookie?: never
    }
    requestBody: { content: { "application/json": typeof $NornViewLookup.Type } }
    responses: {
      200: { headers: { [name: string]: unknown }; content: { "application/json": typeof $NornViewRows.Type } }
      400: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      403: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      404: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      409: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      422: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      500: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      501: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
      503: { headers: { [name: string]: unknown }; content: { "application/json": typeof $Refusal.Type } }
    }
  }
}
