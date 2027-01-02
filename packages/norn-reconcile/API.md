# @norn/reconcile API

Generated from package exports and TypeScript declarations with `bun tools/lint/api.mjs --write`.

## `@norn/reconcile`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`ActionDeclaration`](src/plan.ts#L168) | Interface | Required fields: `logicalId`, `type`, `input`, `run`. Optional fields: `namespace`, `fqn`. |
| [`ActionHandle`](src/builders.ts#L355) | Interface | Required fields: `fqn`, `logicalId`, `namespace`, `type`, `output`. |
| [`ActionState`](src/state.ts#L130) | TypeAlias | `` RunningActionState \| RanActionState `` |
| [`ActionStateBase`](src/state.ts#L106) | Interface | Required fields: `kind`, `fqn`, `logicalId`, `actionType`, `downstream`, `inputHash`, `input`. Optional fields: `namespace`, `storedInOldForm`. |
| [`ActorFencing`](src/actor.ts#L400) | Interface | Required fields: `epoch`, `token`. |
| [`AdoptPolicy`](src/policies.ts#L93) | Class | — |
| [`AdoptPolicyLayer`](src/policies.ts#L98) | Variable | — |
| [`AllExpr`](src/output.ts#L129) | Interface | Required fields: `kind`, `items`. Optional fields: `_type`. |
| [`AnyProviderService`](src/provider.ts#L129) | TypeAlias | `` ProviderService<unknown, Record<string, unknown>, unknown> `` |
| [`ApplyExpr`](src/output.ts#L111) | Interface | Required fields: `kind`, `base`, `fn`. Optional fields: `_type`. |
| [`ApplyOptions`](src/apply.ts#L103) | Interface | Optional fields: `retry`, `maxConvergeRounds`. |
| [`ApplyResourceNoteEventSchema`](src/events.ts#L65) | Variable | — |
| [`ApplyResourceStatus`](src/events.ts#L37) | TypeAlias | `` typeof ApplyResourceStatusSchema.Type `` |
| [`ApplyResourceStatusEventSchema`](src/events.ts#L57) | Variable | — |
| [`ApplyResourceStatusSchema`](src/events.ts#L18) | Variable | — |
| [`ApplyResult`](src/apply.ts#L109) | Interface | Required fields: `stack`, `stage`, `outputs`, `stackOutput`, `statuses`, `convergedRounds`. |
| [`ArtifactStore`](src/output.ts#L32) | Class | — |
| [`ArtifactStoreHandle`](src/output.ts#L37) | Interface | Required fields: `store`, `layer`. |
| [`ArtifactStoreShape`](src/output.ts#L21) | Interface | Required fields: `getOrCompute`, `get`, `has`, `clear`, `size`. |
| [`BindingAction`](src/diff.ts#L37) | TypeAlias | `` "create" \| "update" \| "delete" \| "noop" `` |
| [`BindingDefinition`](src/builders.ts#L147) | Interface | Required fields: `tag`, `wire`, `runtime`. Optional fields: `permissions`. |
| [`BindingDiff`](src/diff.ts#L40) | Interface | Required fields: `sid`, `tag`, `action`. Optional fields: `old`, `next`. |
| [`BindingEntry`](src/diff.ts#L31) | Interface | Required fields: `sid`, `tag`, `data`. |
| [`BindingHandlerEntry`](src/builders.ts#L101) | Interface | Required fields: `tag`, `call`. |
| [`BindingService`](src/builders.ts#L117) | Class | — |
| [`BindingServiceShape`](src/builders.ts#L107) | Interface | Required fields: `call`, `hasHandler`, `listTags`. |
| [`BlockedDelete`](src/apply.ts#L85) | Interface | Required fields: `fqn`, `blockedBy`. |
| [`CAPTURES_SYMBOL`](src/builders.ts#L256) | Variable | `` unique symbol `` |
| [`CanonicalizeOptions`](src/diff.ts#L226) | Interface | Optional fields: `stripNullish`. |
| [`CapabilityEdge`](src/builders.ts#L63) | Interface | Required fields: `from`, `to`, `tag`, `sid`. Optional fields: `permissions`, `metadata`. |
| [`CapabilityGraph`](src/builders.ts#L73) | Interface | Required fields: `edges`, `outgoing`, `incoming`, `hasCapability`. |
| [`CapturesBag`](src/builders.ts#L259) | Interface | Required fields: `values`. |
| [`CheckpointTraceEntry`](src/testing.ts#L343) | Interface | Required fields: `seq`, `op`, `fqn`, `status`. Optional fields: `row`. |
| [`CheckpointTraceOp`](src/testing.ts#L332) | TypeAlias | `` "set" \| "delete" \| "setOutput" \| "deleteStack" `` |
| [`CheckpointTraceStatus`](src/testing.ts#L334) | TypeAlias | `` \| ResourceStatus \| "running" \| "ran" \| "deleted" \| "output" \| "stack-deleted" `` |
| [`CollectingEventSink`](src/events.ts#L102) | Interface | Required fields: `layer`, `events`. |
| [`CrashPhase`](src/testing.ts#L322) | TypeAlias | `` "before-write" \| "after-write" `` |
| [`CrashSimulationCaseResult`](src/testing.ts#L536) | Interface | Required fields: `seq`, `phase`, `fqn`, `status`, `crashedAsExpected`, `recovered`, `persistedStatusAtCrash`. |
| [`CrashSimulationEnvironment`](src/testing.ts#L555) | Interface | Required fields: `providerLayer`. Optional fields: `encryption`. |
| [`CrashSimulationReport`](src/testing.ts#L547) | Interface | Required fields: `totalCheckpoints`, `observedStatuses`, `cases`, `allRecovered`. |
| [`CreatePlanNode`](src/plan.ts#L226) | Interface | Required fields: `action`, `state`. |
| [`CreatedResourceState`](src/state.ts#L44) | Interface | Required fields: `status`, `attr`. |
| [`CreatingResourceState`](src/state.ts#L38) | Interface | Required fields: `status`, `attr`. |
| [`DERIVED_KEY_CACHE_MAX_ENTRIES`](src/encryption.ts#L21) | Variable | — |
| [`DataPlaneDescriptor`](src/builders.ts#L495) | Interface | Required fields: `mode`, `kind`. Optional fields: `endpoint`, `env`, `metadata`. |
| [`DeclarationCycleError`](src/plan.ts#L101) | Class | — |
| [`DeclareActionOptions`](src/builders.ts#L364) | Interface | Required fields: `run`. Optional fields: `type`, `input`, `captures`. |
| [`DeclareResourceOptions`](src/builders.ts#L307) | Interface | Optional fields: `bindings`, `adopt`, `removalPolicy`, `renamedFrom`, `mode`. |
| [`DecryptDetailedResult`](src/encryption.ts#L284) | Interface | Required fields: `plaintext`, `usedFallbackKey`, `needsReencryption`. |
| [`DefaultProviderMode`](src/provider.ts#L131) | Class | — |
| [`DefaultProviderModeLayer`](src/provider.ts#L136) | Variable | — |
| [`DeferredAdoption`](src/plan.ts#L195) | Interface | Required fields: `adopt`. |
| [`DefinedBinding`](src/builders.ts#L163) | Interface | Required fields: `tag`, `entry`, `attach`, `call`, `layer`, `handler`. Optional fields: `permissions`, `_dataType`. |
| [`DefinedStack`](src/builders.ts#L436) | Interface | Required fields: `stack`, `stage`, `spec`, `output`, `capabilityGraph`. |
| [`DeleteInProgress`](src/provider.ts#L23) | Class | — |
| [`DeleteInput`](src/provider.ts#L86) | Interface | Required fields: `olds`, `output`, `bindings`. |
| [`DeleteResourceHasDownstreamDependencies`](src/plan.ts#L125) | Class | — |
| [`DeletedItem`](src/diff.ts#L4) | Interface | Required fields: `id`. Optional fields: `type`. |
| [`DeletingResourceState`](src/state.ts#L64) | Interface | Required fields: `status`, `attr`. |
| [`DeployRetryOptions`](src/retry.ts#L16) | Interface | Optional fields: `baseDelayMs`, `maxDelayMs`, `throttleFloorMs`, `jitterMs`, `maxRetries`, `maxRetryAfterMs`, `onRetry`. |
| [`DestroyError`](src/apply.ts#L90) | Class | — |
| [`Diff`](src/diff.ts#L28) | TypeAlias | `` NoopDiff \| UpdateDiff \| ReplaceDiff `` |
| [`DiffInput`](src/provider.ts#L44) | Interface | Required fields: `olds`, `news`, `output`, `oldBindings`, `newBindings`. Optional fields: `force`. |
| [`DriftAction`](src/drift.ts#L34) | TypeAlias | `` \| "unchanged" \| "drifted" \| "missing" \| "repaired" \| "recreated" \| "skipped" `` |
| [`DriftEntry`](src/drift.ts#L45) | Interface | Required fields: `fqn`, `resourceType`, `action`. Optional fields: `skip`, `expected`, `actual`, `attr`. |
| [`DriftOptions`](src/drift.ts#L89) | Interface | Required fields: `stack`, `stage`. Optional fields: `only`, `retry`. |
| [`DriftPreviewNode`](src/drift.ts#L69) | Interface | Required fields: `fqn`, `resourceType`, `action`, `drift`. |
| [`DriftPreviewPlan`](src/drift.ts#L81) | Interface | Required fields: `stack`, `stage`, `nodes`, `result`. |
| [`DriftResourceError`](src/drift.ts#L20) | Class | — |
| [`DriftResult`](src/drift.ts#L56) | Interface | Required fields: `stack`, `stage`, `dryRun`, `entries`, `driftedCount`, `missingCount`, `repairedCount`, `recreatedCount`, `skippedCount`. |
| [`DriftSkipReason`](src/drift.ts#L42) | TypeAlias | `` "unstable" \| "unreadable" `` |
| [`DriftStaleReferenceError`](src/drift.ts#L27) | Class | — |
| [`DualProviderBundle`](src/builders.ts#L520) | Interface | Required fields: `type`, `provider`, `typedProvider`, `dataPlaneFor`, `layer`. Optional fields: `localDataPlane`, `liveDataPlane`. |
| [`DualProviderSpec`](src/builders.ts#L504) | Interface | Required fields: `type`, `local`, `live`. Optional fields: `aliases`, `version`, `stables`, `localDataPlane`, `liveDataPlane`. |
| [`DuplicateFqnError`](src/plan.ts#L96) | Class | — |
| [`ENCRYPTED_ENVELOPE_MARKER`](src/encryption.ts#L17) | Variable | — |
| [`EXPR_SYMBOL`](src/diff.ts#L99) | Variable | `` unique symbol `` |
| [`EffectExpr`](src/output.ts#L156) | Interface | Required fields: `kind`, `effect`, `cacheKey`. Optional fields: `base`, `_type`. |
| [`EncryptedEnvelope`](src/encryption.ts#L131) | Interface | Required fields: `__nornEncrypted`, `v`, `alg`, `iv`, `ct`. Optional fields: `keyId`, `salt`, `iterations`. |
| [`EncryptionAadContext`](src/encryption.ts#L24) | Interface | Required fields: `kind`. Optional fields: `stack`, `stage`, `fqn`, `key`. |
| [`EncryptionContext`](src/encryption.ts#L32) | TypeAlias | `` string \| EncryptionAadContext `` |
| [`EventSink`](src/events.ts#L87) | Class | — |
| [`EventSinkShape`](src/events.ts#L83) | Interface | Required fields: `emit`. |
| [`FQN`](src/fqn.ts#L1) | TypeAlias | `` string `` |
| [`FaultInjectingStateHandle`](src/testing.ts#L361) | Interface | Required fields: `store`, `layer`, `trace`, `didTrip`, `setPolicy`, `resetTrace`. |
| [`FaultInjectionPolicy`](src/testing.ts#L352) | Interface | Optional fields: `atSeq`, `onStatus`, `fqn`, `occurrence`, `phase`. |
| [`FencingMismatchError`](src/actor.ts#L393) | Class | — |
| [`FlatMapExpr`](src/output.ts#L120) | Interface | Required fields: `kind`, `base`, `fn`. Optional fields: `_type`. |
| [`FormerFqn`](src/policies.ts#L129) | TypeAlias | `` string \| { readonly fqn: FQN } `` |
| [`InMemoryStateHandle`](src/state.ts#L364) | Interface | Required fields: `store`, `layer`, `snapshot`, `seed`. |
| [`Input`](src/output.ts#L197) | TypeAlias | `` A \| OutputExpr<A> `` |
| [`InvalidReferenceError`](src/output.ts#L204) | Class | — |
| [`InvalidResourceSelection`](src/plan.ts#L116) | Class | — |
| [`LiteralExpr`](src/output.ts#L137) | Interface | Required fields: `kind`, `value`. Optional fields: `_type`. |
| [`LookupExpr`](src/output.ts#L175) | Interface | Required fields: `kind`, `resourceType`, `query`. Optional fields: `mode`, `identityKeys`, `_type`. |
| [`LookupNotFoundError`](src/output.ts#L211) | Class | — |
| [`LookupOfManagedResourceError`](src/provider.ts#L28) | Class | — |
| [`MAX_PBKDF2_ITERATIONS`](src/encryption.ts#L20) | Variable | — |
| [`MissingBindingHandlerError`](src/builders.ts#L95) | Class | — |
| [`MissingProviderError`](src/provider.ts#L7) | Class | — |
| [`Namespace`](src/builders.ts#L33) | Class | — |
| [`NamespaceLayer`](src/builders.ts#L41) | Function | `` Layer.Layer<Namespace> `` |
| [`NamespaceNode`](src/fqn.ts#L4) | Interface | Required fields: `id`. Optional fields: `parent`. |
| [`NamespaceServiceShape`](src/builders.ts#L29) | Interface | Required fields: `node`. |
| [`NonConvergentApplyError`](src/apply.ts#L96) | Class | — |
| [`NoopDiff`](src/diff.ts#L10) | Interface | Required fields: `action`. Optional fields: `stables`. |
| [`NoopEventSinkLayer`](src/events.ts#L91) | Variable | `` Layer.Layer<EventSink> `` |
| [`NoopPlanNode`](src/plan.ts#L259) | Interface | Required fields: `action`, `state`. |
| [`NornCellEntityAdapter`](src/actor.ts#L33) | Interface | Required fields: `listKeys`, `getRecord`, `putRecord`, `deleteRecord`. |
| [`ObserveInput`](src/provider.ts#L73) | Interface | Required fields: `news`. Optional fields: `previous`. |
| [`ObserveResult`](src/provider.ts#L98) | TypeAlias | `` \| A \| UnownedValue<A> \| UnresolvedMarker \| undefined `` |
| [`OutputExpr`](src/output.ts#L185) | TypeAlias | — |
| [`OutputProxy`](src/output.ts#L263) | TypeAlias | `` E & ProxyChainedFields<A> `` |
| [`OwnedBySomeoneElse`](src/policies.ts#L69) | Class | — |
| [`PLAINTEXT_REDACTED_MARKER`](src/encryption.ts#L18) | Variable | — |
| [`PassphraseEncryptionLayer`](src/encryption.ts#L645) | Function | `` Layer.Layer<StateEncryption, StateEncryptionError> `` |
| [`PassphraseEncryptionOptions`](src/encryption.ts#L314) | Interface | Optional fields: `keyId`, `iterations`, `mode`, `fallbackPassphrases`. |
| [`PersistedRefs`](src/output.ts#L15) | Interface | Optional fields: `props`, `bindings`. |
| [`PhysicalNameOptions`](src/builders.ts#L638) | Interface | Required fields: `stack`, `stage`, `fqn`. Optional fields: `instanceId`, `prefix`, `maxLength`, `separator`, `hashLength`, `lowercase`. |
| [`PlaintextRedactedEnvelope`](src/encryption.ts#L143) | Interface | Required fields: `__nornRedacted`, `value`. |
| [`Plan`](src/plan.ts#L319) | Interface | Required fields: `stack`, `stage`, `resources`, `actions`, `deletions`, `actionDeletions`, `renameMigrations`, `cycleMembers`, `cycles`, `defaultMode`. Optional fields: `selectedFqns`, `output`, `destroy`, `artifactStore`. |
| [`PlanActionDeleteNode`](src/plan.ts#L311) | Interface | Required fields: `action`, `fqn`, `actionType`, `state`. |
| [`PlanActionNode`](src/plan.ts#L308) | TypeAlias | `` PlanActionRunNode \| PlanActionNoopNode `` |
| [`PlanActionNoopNode`](src/plan.ts#L297) | Interface | Required fields: `action`, `fqn`, `logicalId`, `actionType`, `input`, `downstream`, `state`. Optional fields: `namespace`. |
| [`PlanActionRunNode`](src/plan.ts#L283) | Interface | Required fields: `action`, `fqn`, `logicalId`, `actionType`, `input`, `run`, `forced`, `downstream`, `state`. Optional fields: `namespace`. |
| [`PlanDeleteNode`](src/plan.ts#L271) | Interface | Required fields: `action`, `fqn`, `logicalId`, `resourceType`, `provider`, `state`, `downstream`. Optional fields: `namespace`. |
| [`PlanError`](src/plan.ts#L133) | TypeAlias | — |
| [`PlanOptions`](src/plan.ts#L187) | Interface | Optional fields: `force`, `include`, `exclude`, `demandRemoteCredentials`. |
| [`PlanPhase`](src/events.ts#L4) | TypeAlias | `` typeof PlanPhaseSchema.Type `` |
| [`PlanPhaseEventSchema`](src/events.ts#L39) | Variable | — |
| [`PlanPhaseSchema`](src/events.ts#L3) | Variable | — |
| [`PlanResourceAction`](src/events.ts#L16) | TypeAlias | `` typeof PlanResourceActionSchema.Type `` |
| [`PlanResourceActionSchema`](src/events.ts#L6) | Variable | — |
| [`PlanResourceFinishedEventSchema`](src/events.ts#L50) | Variable | — |
| [`PlanResourceNode`](src/plan.ts#L264) | TypeAlias | `` \| CreatePlanNode \| UpdatePlanNode \| ReplacePlanNode \| NoopPlanNode `` |
| [`PlanResourceNodeBase`](src/plan.ts#L207) | Interface | Required fields: `fqn`, `logicalId`, `resourceType`, `provider`, `props`, `bindings`, `bindingDiffs`, `downstream`. Optional fields: `namespace`, `providerMode`, `removalPolicy`, `adoptionBlocked`, `refs`, `renamedFrom`, `deferredAdoption`. |
| [`PlanResourceStartedEventSchema`](src/events.ts#L44) | Variable | — |
| [`PrecreateInput`](src/provider.ts#L80) | Interface | Required fields: `news`, `bindings`. |
| [`PropExpr`](src/output.ts#L102) | Interface | Required fields: `kind`, `base`, `key`. Optional fields: `_type`. |
| [`ProtectedResource`](src/policies.ts#L107) | Class | — |
| [`ProviderCallMeta`](src/provider.ts#L35) | Interface | Required fields: `id`, `fqn`, `instanceId`, `stack`, `stage`. |
| [`ProviderInput`](src/builders.ts#L620) | TypeAlias | `` \| AnyProviderService \| { readonly provider: AnyProviderService } `` |
| [`ProviderLayer`](src/builders.ts#L628) | Variable | — |
| [`ProviderMode`](src/state.ts#L7) | TypeAlias | `` "local" \| "live" `` |
| [`ProviderRegistry`](src/provider.ts#L153) | Class | — |
| [`ProviderRegistryLayer`](src/provider.ts#L207) | Function | `` Layer.Layer<ProviderRegistry> `` |
| [`ProviderRegistryShape`](src/provider.ts#L144) | Interface | Required fields: `findRegistration`, `find`, `listTypes`. |
| [`ProviderService`](src/provider.ts#L105) | Interface | Required fields: `type`, `reconcile`, `delete`. Optional fields: `aliases`, `version`, `stables`, `modes`, `diff`, `read`, `observe`, `precreate`, `lookup`, `list`. |
| [`RENAME_POLICY_KEY`](src/policies.ts#L131) | Variable | — |
| [`RanActionState`](src/state.ts#L125) | Interface | Required fields: `status`, `output`. |
| [`ReadInput`](src/provider.ts#L66) | Interface | Required fields: `olds`, `output`. |
| [`ReadOnlyStateError`](src/state.ts#L295) | Class | — |
| [`ReadResult`](src/provider.ts#L93) | TypeAlias | `` \| A \| UnownedValue<A> \| undefined `` |
| [`ReconcileEvent`](src/events.ts#L80) | TypeAlias | `` typeof ReconcileEventSchema.Type `` |
| [`ReconcileEventListener`](src/actor.ts#L417) | TypeAlias | `` (event: ReconcileEvent) => void `` |
| [`ReconcileEventSchema`](src/events.ts#L72) | Variable | — |
| [`ReconcileInput`](src/provider.ts#L55) | Interface | Required fields: `news`, `olds`, `output`, `bindings`, `protected`, `op`. |
| [`ReconcileOperation`](src/actor.ts#L167) | TypeAlias | `` "plan" \| "apply" \| "destroy" \| "drift-detect" \| "drift-repair" `` |
| [`ReconcilePerformerConfig`](src/actor.ts#L248) | Interface | Required fields: `id`, `version`, `manifest`, `resolveSpec`. Optional fields: `applyOptions`. |
| [`ReconcilePerformerContext`](src/actor.ts#L156) | Interface | Required fields: `operationId`, `tenant`, `world`, `run`, `attempt`, `deadlineMillis`, `fencing`, `signal`. |
| [`ReconcilePerformerError`](src/actor.ts#L196) | Class | — |
| [`ReconcilePerformerInput`](src/actor.ts#L170) | Interface | Required fields: `op`, `stack`, `stage`. Optional fields: `force`, `include`, `exclude`, `only`. |
| [`ReconcilePerformerSummary`](src/actor.ts#L181) | Interface | Required fields: `op`, `stack`, `stage`, `operationId`, `eventCount`. Optional fields: `plannedResources`, `plannedDeletions`, `convergedRounds`, `driftedCount`, `missingCount`, `repairedCount`, `recreatedCount`. |
| [`ReconcilerActor`](src/actor.ts#L420) | Interface | Required fields: `actorId`, `status`, `subscribe`, `plan`, `apply`, `destroy`, `driftDetect`, `driftRepair`. |
| [`ReconcilerActorStatus`](src/actor.ts#L406) | Interface | Required fields: `actorId`, `busy`, `currentOp`, `lastEpoch`, `lastToken`, `lastCompletedAtMillis`, `totalRuns`, `listenerErrors`. |
| [`RecordedRef`](src/output.ts#L7) | Interface | Required fields: `fqn`, `attr`, `path`, `computed`. |
| [`RefCycleError`](src/plan.ts#L106) | Class | — |
| [`RefExpr`](src/output.ts#L145) | Interface | Required fields: `kind`, `fqn`. Optional fields: `stack`, `stage`, `bound`, `_type`. |
| [`RemovalPolicy`](src/policies.ts#L105) | TypeAlias | `` "destroy" \| "retain" \| "protect" `` |
| [`RenameConflictError`](src/policies.ts#L182) | Class | — |
| [`RenameCycleError`](src/policies.ts#L188) | Class | — |
| [`RenameMigration`](src/plan.ts#L200) | Interface | Required fields: `fqn`, `state`, `formerFqns`. |
| [`RenameTypeMismatchError`](src/policies.ts#L193) | Class | — |
| [`ReplaceDiff`](src/diff.ts#L23) | Interface | Required fields: `action`. Optional fields: `deleteFirst`. |
| [`ReplacePlanNode`](src/plan.ts#L244) | Interface | Required fields: `action`, `deleteFirst`, `state`. Optional fields: `restart`. |
| [`ReplacedResourceState`](src/state.ts#L87) | Interface | Required fields: `status`, `attr`, `old`, `deleteFirst`. |
| [`ReplacementOldResourceState`](src/state.ts#L69) | TypeAlias | — |
| [`ReplacingResourceState`](src/state.ts#L79) | Interface | Required fields: `status`, `attr`, `old`, `deleteFirst`. |
| [`ResourceDeclaration`](src/plan.ts#L154) | Interface | Required fields: `logicalId`, `type`, `props`. Optional fields: `namespace`, `fqn`, `bindings`, `adopt`, `removalPolicy`, `renamedFrom`, `mode`. |
| [`ResourceExpr`](src/output.ts#L93) | Interface | Required fields: `kind`, `fqn`. Optional fields: `stables`, `_type`. |
| [`ResourceHandle`](src/builders.ts#L297) | Interface | Required fields: `fqn`, `logicalId`, `namespace`, `type`, `attr`, `output`. |
| [`ResourceState`](src/state.ts#L94) | TypeAlias | — |
| [`ResourceStateBase`](src/state.ts#L10) | Interface | Required fields: `fqn`, `logicalId`, `resourceType`, `instanceId`, `providerVersion`, `downstream`, `props`, `bindings`. Optional fields: `kind`, `namespace`, `removalPolicy`, `adoptionBlocked`, `propsIncomplete`, `providerMode`, `refs`, `storedInOldForm`. |
| [`ResourceStatus`](src/state.ts#L103) | TypeAlias | `` ResourceState["status"] `` |
| [`RetryClassification`](src/retry.ts#L35) | Interface | Required fields: `retryable`, `throttled`, `retryAfterMs`. |
| [`RetryNotice`](src/retry.ts#L27) | Interface | Required fields: `attempt`, `delayMs`, `throttled`, `error`. |
| [`RunningActionState`](src/state.ts#L119) | Interface | Required fields: `status`. Optional fields: `output`. |
| [`ScratchStackHandle`](src/testing.ts#L109) | Interface | Required fields: `stack`, `stage`, `scope`, `plan`, `apply`, `applySpec`, `destroy`, `detectDrift`, `repairDrift`, `snapshot`, `destroyed`. |
| [`ScratchStackOptions`](src/testing.ts#L98) | Interface | Optional fields: `stack`, `stage`, `worktree`, `testName`, `autoDestroy`, `applyOptions`, `onTeardownError`. |
| [`SecretEntryValue`](src/encryption.ts#L1364) | TypeAlias | `` string \| Redacted.Redacted<string> \| EncryptedEnvelope `` |
| [`Secrets`](src/encryption.ts#L1519) | Variable | — |
| [`SecretsProviderOptions`](src/encryption.ts#L1373) | Interface | Required fields: `stage`, `secrets`. Optional fields: `encryption`, `fallback`, `prefix`. |
| [`SecretsStageMap`](src/encryption.ts#L1367) | Interface | Optional fields: `defaults`, `stages`. |
| [`SimulateCheckpointCrashesOptions`](src/testing.ts#L561) | Interface | Required fields: `stack`, `stage`, `createEnv`, `operation`. Optional fields: `setup`, `phases`, `verify`. |
| [`SimulatedCrashError`](src/testing.ts#L324) | Class | — |
| [`StackCollector`](src/builders.ts#L292) | Class | — |
| [`StackCollectorShape`](src/builders.ts#L284) | Interface | Required fields: `stack`, `stage`, `addResource`, `addAction`, `recordCapability`. |
| [`StackRefExpr`](src/output.ts#L166) | Interface | Required fields: `kind`, `stack`. Optional fields: `stage`, `_type`. |
| [`StackSpec`](src/plan.ts#L178) | Interface | Required fields: `stack`, `stage`, `resources`. Optional fields: `actions`, `output`. |
| [`StageStateRow`](src/state.ts#L132) | TypeAlias | `` ResourceState \| ActionState `` |
| [`StateAccess`](src/state.ts#L281) | TypeAlias | `` "read-write" \| "read-only" `` |
| [`StateAccessLayer`](src/state.ts#L288) | Variable | — |
| [`StateAccessService`](src/state.ts#L283) | Class | — |
| [`StateEncryption`](src/encryption.ts#L309) | Class | — |
| [`StateEncryptionError`](src/encryption.ts#L148) | Class | — |
| [`StateEncryptionMode`](src/encryption.ts#L281) | TypeAlias | `` "encrypt" \| "decrypt-only" `` |
| [`StateEncryptionShape`](src/encryption.ts#L291) | Interface | Required fields: `mode`, `encrypt`, `decrypt`. Optional fields: `keyId`, `iterations`, `decryptWithMeta`. |
| [`StateScope`](src/state.ts#L307) | Interface | Required fields: `stack`, `stage`. |
| [`StateStore`](src/state.ts#L338) | Class | — |
| [`StateStoreError`](src/state.ts#L300) | Class | — |
| [`StateStoreShape`](src/state.ts#L313) | Interface | Required fields: `list`, `get`, `set`, `delete`, `getReplacedResources`, `getOutput`, `setOutput`, `deleteStack`. |
| [`TestHarness`](src/testing.ts#L815) | Interface | Required fields: `stateStore`, `layer`, `events`, `snapshot`, `rawSnapshot`, `withScratchStack`. |
| [`TestHarnessOptions`](src/testing.ts#L806) | Interface | Required fields: `providers`. Optional fields: `encryption`, `worktree`, `defaultStack`, `applyOptions`. |
| [`UNOWNED_SYMBOL`](src/policies.ts#L4) | Variable | `` unique symbol `` |
| [`UNRESOLVED_SYMBOL`](src/policies.ts#L5) | Variable | `` unique symbol `` |
| [`Unowned`](src/policies.ts#L11) | Function | `` UnownedValue<A> `` |
| [`UnownedValue`](src/policies.ts#L7) | TypeAlias | `` A & { readonly [UNOWNED_SYMBOL]: true } `` |
| [`Unresolved`](src/policies.ts#L56) | Variable | `` UnresolvedMarker `` |
| [`UnresolvedIdentity`](src/policies.ts#L81) | Class | — |
| [`UnresolvedMarker`](src/policies.ts#L52) | Interface | — |
| [`UnresolvedObservation`](src/policies.ts#L87) | Class | — |
| [`UnresolvedOutputError`](src/output.ts#L199) | Class | — |
| [`UnsafeSelectionBoundary`](src/plan.ts#L120) | Class | — |
| [`UnsatisfiedResourceCycle`](src/plan.ts#L111) | Class | — |
| [`UnverifiableReplacement`](src/policies.ts#L75) | Class | — |
| [`UnwrapInput`](src/builders.ts#L272) | TypeAlias | — |
| [`UpdateDiff`](src/diff.ts#L16) | Interface | Required fields: `action`. Optional fields: `stables`, `deletes`. |
| [`UpdatePlanNode`](src/plan.ts#L232) | Interface | Required fields: `action`, `state`. Optional fields: `adopting`, `deletes`. |
| [`UpdatedResourceState`](src/state.ts#L58) | Interface | Required fields: `status`, `attr`. |
| [`UpdatingOldSnapshot`](src/state.ts#L30) | Interface | Required fields: `props`, `bindings`, `attr`. Optional fields: `removalPolicy`. |
| [`UpdatingResourceState`](src/state.ts#L50) | Interface | Required fields: `status`, `attr`, `old`. Optional fields: `adopting`. |
| [`WorktreeStageNameOptions`](src/testing.ts#L37) | Interface | Optional fields: `prefix`, `worktree`, `testName`, `nonce`, `maxLength`. |
| [`allOutputs`](src/output.ts#L345) | Function | `` AllExpr<readonly unknown[]> `` |
| [`applyPlan`](src/apply.ts#L192) | Function | `` Effect.Effect<ApplyResult, unknown, StateStore \| ProviderRegistry> `` |
| [`assertWritable`](src/state.ts#L342) | Function | `` Effect.Effect<void, ReadOnlyStateError> `` |
| [`bindRefExpr`](src/output.ts#L372) | Function | `` RefExpr<A> `` |
| [`canonicalString`](src/diff.ts#L337) | Function | `` string `` |
| [`canonicalize`](src/diff.ts#L333) | Function | `` unknown `` |
| [`captures`](src/builders.ts#L264) | Function | `` CapturesBag<C> `` |
| [`classifyRetryableError`](src/retry.ts#L204) | Function | `` RetryClassification `` |
| [`collectDownstreamAcrossChain`](src/state.ts#L179) | Function | `` readonly FQN[] `` |
| [`collectOldChain`](src/state.ts#L163) | Function | `` readonly ResourceState[] `` |
| [`collectReferences`](src/output.ts#L910) | Function | `` readonly RecordedRef[] `` |
| [`collectRefs`](src/output.ts#L717) | Function | `` readonly RefExpr<unknown>[] `` |
| [`collectResourceAttrsAcrossChain`](src/state.ts#L189) | Function | `` readonly { readonly resourceType: string; readonly attr: Record<string, unknown> }[] `` |
| [`collectUpstream`](src/output.ts#L649) | Function | `` ReadonlySet<FQN> `` |
| [`computeRetryDelayMs`](src/retry.ts#L208) | Function | `` number `` |
| [`createReconcilePerformer`](src/actor.ts#L256) | Function | — |
| [`createReconcilerActor`](src/actor.ts#L451) | Function | `` Effect.Effect<ReconcilerActor> `` |
| [`createTestHarness`](src/testing.ts#L831) | Function | `` Effect.Effect<TestHarness> `` |
| [`currentAdoptPolicy`](src/policies.ts#L101) | Variable | `` Effect.Effect<boolean> `` |
| [`currentDefaultProviderMode`](src/provider.ts#L139) | Variable | `` Effect.Effect<ProviderMode> `` |
| [`currentNamespace`](src/builders.ts#L37) | Variable | `` Effect.Effect<NamespaceNode \| undefined> `` |
| [`currentStateAccess`](src/state.ts#L291) | Variable | `` Effect.Effect<StateAccess> `` |
| [`declareAction`](src/builders.ts#L379) | Function | `` Effect.Effect<ActionHandle<O>, never, StackCollector> `` |
| [`declareResource`](src/builders.ts#L315) | Function | `` Effect.Effect<ResourceHandle<A>, never, StackCollector> `` |
| [`decodeSecretsInValue`](src/encryption.ts#L943) | Function | `` Effect.Effect<{ readonly value: T; readonly storedInOldForm: boolean }, StateEncryptionError> `` |
| [`decodeStateRow`](src/encryption.ts#L1231) | Function | `` Effect.Effect<{ readonly row: StageStateRow; readonly storedInOldForm: boolean }, StateEncryptionError> `` |
| [`dedupeBindings`](src/diff.ts#L48) | Function | `` readonly BindingEntry[] `` |
| [`deepEqual`](src/diff.ts#L558) | Function | `` boolean `` |
| [`defineBinding`](src/builders.ts#L187) | Function | `` DefinedBinding<Target, DataPayload, Req, Res, E> `` |
| [`defineProvider`](src/provider.ts#L213) | Function | `` AnyProviderService `` |
| [`defineStack`](src/builders.ts#L444) | Function | `` Effect.Effect<DefinedStack<Out>, E, Exclude<R, StackCollector \| Namespace>> `` |
| [`detectDrift`](src/drift.ts#L899) | Function | `` Effect.Effect<DriftResult, unknown, StateStore \| ProviderRegistry> `` |
| [`diffBindings`](src/diff.ts#L59) | Function | `` readonly BindingDiff[] `` |
| [`effectExprCacheKey`](src/output.ts#L463) | Function | `` string `` |
| [`effectOutput`](src/output.ts#L402) | Function | `` OutputProxy<A, EffectExpr<A, E>> `` |
| [`emitEvent`](src/events.ts#L95) | Function | `` Effect.Effect<void> `` |
| [`encodeSecretsInValue`](src/encryption.ts#L783) | Function | `` Effect.Effect<T, StateEncryptionError> `` |
| [`encodeStateRow`](src/encryption.ts#L1196) | Function | `` Effect.Effect<StageStateRow, StateEncryptionError> `` |
| [`evaluateAvailable`](src/output.ts#L1180) | Function | `` T `` |
| [`evaluateOutputs`](src/output.ts#L1165) | Function | `` { readonly ok: true; readonly value: T } \| { readonly ok: false; readonly missingFqn: FQN } `` |
| [`findCycleMembers`](src/fqn.ts#L117) | Function | `` ReadonlySet<FQN> `` |
| [`findCycles`](src/fqn.ts#L49) | Function | `` ReadonlyMap<FQN, ReadonlySet<FQN>> `` |
| [`flatMapOutput`](src/output.ts#L333) | Function | `` OutputProxy<O, FlatMapExpr<O>> `` |
| [`formatFailureMessage`](src/events.ts#L121) | Function | `` string `` |
| [`formatFqn`](src/fqn.ts#L29) | Function | `` FQN `` |
| [`generateDistinctInstanceId`](src/state.ts#L271) | Function | `` Effect.Effect<string> `` |
| [`generateInstanceId`](src/state.ts#L262) | Variable | `` Effect.Effect<string> `` |
| [`getIn`](src/output.ts#L916) | Function | `` unknown `` |
| [`hasModeSwitched`](src/state.ts#L155) | Function | `` boolean `` |
| [`hashInput`](src/diff.ts#L695) | Function | `` string `` |
| [`havePropsChanged`](src/diff.ts#L608) | Function | `` boolean `` |
| [`interpolate`](src/output.ts#L377) | Function | `` OutputExpr<string> `` |
| [`isActionState`](src/state.ts#L134) | Function | `` row is ActionState `` |
| [`isCapturesBag`](src/builders.ts#L268) | Function | `` value is CapturesBag<Record<string, unknown>> `` |
| [`isEncryptedEnvelope`](src/encryption.ts#L154) | Function | `` value is EncryptedEnvelope `` |
| [`isExpr`](src/output.ts#L307) | Function | `` value is OutputExpr<unknown> `` |
| [`isPlaintextRedactedEnvelope`](src/encryption.ts#L166) | Function | `` value is PlaintextRedactedEnvelope `` |
| [`isProtectedState`](src/policies.ts#L114) | Function | `` boolean `` |
| [`isResolved`](src/output.ts#L575) | Function | `` boolean `` |
| [`isResourceState`](src/state.ts#L138) | Function | `` row is ResourceState `` |
| [`isStoredInOldForm`](src/encryption.ts#L1537) | Function | `` boolean `` |
| [`isUnowned`](src/policies.ts#L21) | Function | `` value is UnownedValue<Record<string, unknown>> `` |
| [`isUnresolved`](src/policies.ts#L60) | Function | `` value is UnresolvedMarker `` |
| [`literalOutput`](src/output.ts#L355) | Function | `` LiteralExpr<A> `` |
| [`lookupOutput`](src/output.ts#L442) | Function | `` OutputProxy<A, LookupExpr<A>> `` |
| [`makeArtifactStore`](src/output.ts#L42) | Variable | `` Effect.Effect<ArtifactStoreHandle> `` |
| [`makeBindingServiceLayer`](src/builders.ts#L121) | Function | `` Layer.Layer<BindingService> `` |
| [`makeCapabilityGraph`](src/builders.ts#L80) | Function | `` CapabilityGraph `` |
| [`makeCollectingEventSink`](src/events.ts#L107) | Variable | `` Effect.Effect<CollectingEventSink> `` |
| [`makeDestroyPlan`](src/plan.ts#L2431) | Function | `` Effect.Effect<Plan, PlanError, StateStore \| ProviderRegistry> `` |
| [`makeDualProvider`](src/builders.ts#L581) | Function | `` DualProviderBundle<P, A, E> `` |
| [`makeFaultInjectingStateStore`](src/testing.ts#L374) | Function | `` Effect.Effect<FaultInjectingStateHandle> `` |
| [`makeInMemoryStateStore`](src/state.ts#L375) | Variable | `` Effect.Effect<InMemoryStateHandle> `` |
| [`makeNamespace`](src/fqn.ts#L9) | Function | `` NamespaceNode \| undefined `` |
| [`makeNornCellStateStore`](src/actor.ts#L61) | Function | `` { readonly store: StateStoreShape readonly layer: Layer.Layer<StateStore> } `` |
| [`makePassphraseEncryption`](src/encryption.ts#L372) | Function | `` Effect.Effect<StateEncryptionShape, StateEncryptionError> `` |
| [`makePlan`](src/plan.ts#L697) | Function | `` Effect.Effect<Plan, PlanError, StateStore \| ProviderRegistry> `` |
| [`makeProviderRegistry`](src/provider.ts#L168) | Function | `` ProviderRegistryShape `` |
| [`makeSecretsConfigProvider`](src/encryption.ts#L1427) | Function | `` ConfigProvider.ConfigProvider `` |
| [`makeSecretsLayer`](src/encryption.ts#L1511) | Function | `` Layer.Layer<never> `` |
| [`makeSecretsLayerAdd`](src/encryption.ts#L1515) | Function | `` Layer.Layer<never> `` |
| [`makeWorktreeStageName`](src/testing.ts#L69) | Function | `` Effect.Effect<string> `` |
| [`mapEffectOutput`](src/output.ts#L415) | Function | `` OutputProxy<O, EffectExpr<O, E>> `` |
| [`mapOutput`](src/output.ts#L324) | Function | `` ApplyExpr<O> `` |
| [`matchesManagedResourceAttr`](src/output.ts#L477) | Function | `` boolean `` |
| [`materializeStableRefs`](src/output.ts#L1190) | Function | `` T `` |
| [`missingProviderError`](src/provider.ts#L13) | Function | `` MissingProviderError `` |
| [`namespaceSegments`](src/fqn.ts#L18) | Function | `` readonly string[] `` |
| [`nextOldGeneration`](src/state.ts#L204) | Function | `` ResourceState \| undefined `` |
| [`omitRenamePolicy`](src/policies.ts#L168) | Function | `` Omit<T, typeof RENAME_POLICY_KEY> `` |
| [`outputEncryptionContext`](src/encryption.ts#L40) | Function | `` EncryptionAadContext `` |
| [`outputProxy`](src/output.ts#L281) | Function | `` OutputProxy<A, E> `` |
| [`parseFqn`](src/fqn.ts#L34) | Function | `` { readonly namespace: NamespaceNode \| undefined readonly logicalId: string } `` |
| [`physicalName`](src/builders.ts#L674) | Function | `` string `` |
| [`planDrift`](src/drift.ts#L905) | Function | `` Effect.Effect<DriftPreviewPlan, unknown, StateStore \| ProviderRegistry> `` |
| [`prop`](src/output.ts#L320) | Function | `` PropExpr<A> `` |
| [`rebindSameStackRefs`](src/output.ts#L723) | Function | `` T `` |
| [`refOutput`](src/output.ts#L359) | Function | `` RefExpr<A> `` |
| [`renamedFrom`](src/policies.ts#L133) | Function | `` readonly FormerFqn[] `` |
| [`repairDrift`](src/drift.ts#L939) | Function | `` Effect.Effect<DriftResult, unknown, StateStore \| ProviderRegistry> `` |
| [`resolveFormerFqns`](src/policies.ts#L137) | Function | `` readonly FQN[] `` |
| [`resolveProviderForMode`](src/provider.ts#L158) | Function | `` Effect.Effect<AnyProviderService> `` |
| [`resourceOutput`](src/output.ts#L311) | Function | `` ResourceExpr<A> `` |
| [`rowEncryptionContext`](src/encryption.ts#L34) | Function | `` EncryptionAadContext `` |
| [`sameStringSet`](src/fqn.ts#L121) | Function | `` boolean `` |
| [`secretEncryptionContext`](src/encryption.ts#L51) | Function | `` EncryptionAadContext `` |
| [`setIn`](src/output.ts#L933) | Function | `` T `` |
| [`simulateCheckpointCrashes`](src/testing.ts#L690) | Function | `` Effect.Effect<CrashSimulationReport, unknown> `` |
| [`stackOutputRef`](src/output.ts#L430) | Function | `` OutputProxy<A, StackRefExpr<A>> `` |
| [`stampedMode`](src/state.ts#L142) | Function | `` ProviderMode `` |
| [`stripEffects`](src/diff.ts#L213) | Function | `` T `` |
| [`stripUnowned`](src/policies.ts#L30) | Function | `` A extends UnownedValue<infer Inner> ? Inner : A `` |
| [`stripUnresolved`](src/diff.ts#L209) | Function | `` T `` |
| [`unownedUnlessPrevious`](src/policies.ts#L35) | Function | `` A \| UnownedValue<A> `` |
| [`unwrapOutputExpr`](src/output.ts#L275) | Function | `` OutputExpr<A> `` |
| [`withDeployRetry`](src/retry.ts#L230) | Function | `` Effect.Effect<A, E, R> `` |
| [`withEncryptedStateStoreLayer`](src/encryption.ts#L1351) | Function | `` Layer.Layer<StateStore, E, R \| StateEncryption> `` |
| [`withNamespace`](src/builders.ts#L46) | Function | `` Effect.Effect<A, E, Exclude<R, Namespace>> `` |
| [`withScratchStack`](src/testing.ts#L161) | Function | `` Effect.Effect<A, E \| unknown, R \| StateStore \| ProviderRegistry> `` |
| [`withStateEncryption`](src/encryption.ts#L1292) | Function | `` StateStoreShape `` |
| [`withoutGeneration`](src/state.ts#L224) | Function | `` ResourceState `` |

## `@norn/reconcile/fqn`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`FQN`](src/fqn.ts#L1) | TypeAlias | `` string `` |
| [`NamespaceNode`](src/fqn.ts#L4) | Interface | Required fields: `id`. Optional fields: `parent`. |
| [`findCycleMembers`](src/fqn.ts#L117) | Function | `` ReadonlySet<FQN> `` |
| [`findCycles`](src/fqn.ts#L49) | Function | `` ReadonlyMap<FQN, ReadonlySet<FQN>> `` |
| [`formatFqn`](src/fqn.ts#L29) | Function | `` FQN `` |
| [`makeNamespace`](src/fqn.ts#L9) | Function | `` NamespaceNode \| undefined `` |
| [`namespaceSegments`](src/fqn.ts#L18) | Function | `` readonly string[] `` |
| [`parseFqn`](src/fqn.ts#L34) | Function | `` { readonly namespace: NamespaceNode \| undefined readonly logicalId: string } `` |
| [`sameStringSet`](src/fqn.ts#L121) | Function | `` boolean `` |

## `@norn/reconcile/output`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`AllExpr`](src/output.ts#L129) | Interface | Required fields: `kind`, `items`. Optional fields: `_type`. |
| [`ApplyExpr`](src/output.ts#L111) | Interface | Required fields: `kind`, `base`, `fn`. Optional fields: `_type`. |
| [`ArtifactStore`](src/output.ts#L32) | Class | — |
| [`ArtifactStoreHandle`](src/output.ts#L37) | Interface | Required fields: `store`, `layer`. |
| [`ArtifactStoreShape`](src/output.ts#L21) | Interface | Required fields: `getOrCompute`, `get`, `has`, `clear`, `size`. |
| [`EffectExpr`](src/output.ts#L156) | Interface | Required fields: `kind`, `effect`, `cacheKey`. Optional fields: `base`, `_type`. |
| [`FlatMapExpr`](src/output.ts#L120) | Interface | Required fields: `kind`, `base`, `fn`. Optional fields: `_type`. |
| [`Input`](src/output.ts#L197) | TypeAlias | `` A \| OutputExpr<A> `` |
| [`InvalidReferenceError`](src/output.ts#L204) | Class | — |
| [`LiteralExpr`](src/output.ts#L137) | Interface | Required fields: `kind`, `value`. Optional fields: `_type`. |
| [`LookupExpr`](src/output.ts#L175) | Interface | Required fields: `kind`, `resourceType`, `query`. Optional fields: `mode`, `identityKeys`, `_type`. |
| [`LookupNotFoundError`](src/output.ts#L211) | Class | — |
| [`OutputExpr`](src/output.ts#L185) | TypeAlias | — |
| [`OutputProxy`](src/output.ts#L263) | TypeAlias | `` E & ProxyChainedFields<A> `` |
| [`PersistedRefs`](src/output.ts#L15) | Interface | Optional fields: `props`, `bindings`. |
| [`PropExpr`](src/output.ts#L102) | Interface | Required fields: `kind`, `base`, `key`. Optional fields: `_type`. |
| [`RecordedRef`](src/output.ts#L7) | Interface | Required fields: `fqn`, `attr`, `path`, `computed`. |
| [`RefExpr`](src/output.ts#L145) | Interface | Required fields: `kind`, `fqn`. Optional fields: `stack`, `stage`, `bound`, `_type`. |
| [`ResourceExpr`](src/output.ts#L93) | Interface | Required fields: `kind`, `fqn`. Optional fields: `stables`, `_type`. |
| [`StackRefExpr`](src/output.ts#L166) | Interface | Required fields: `kind`, `stack`. Optional fields: `stage`, `_type`. |
| [`UnresolvedOutputError`](src/output.ts#L199) | Class | — |
| [`allOutputs`](src/output.ts#L345) | Function | `` AllExpr<readonly unknown[]> `` |
| [`bindRefExpr`](src/output.ts#L372) | Function | `` RefExpr<A> `` |
| [`collectReferences`](src/output.ts#L910) | Function | `` readonly RecordedRef[] `` |
| [`collectRefs`](src/output.ts#L717) | Function | `` readonly RefExpr<unknown>[] `` |
| [`collectUpstream`](src/output.ts#L649) | Function | `` ReadonlySet<FQN> `` |
| [`effectExprCacheKey`](src/output.ts#L463) | Function | `` string `` |
| [`effectOutput`](src/output.ts#L402) | Function | `` OutputProxy<A, EffectExpr<A, E>> `` |
| [`evaluateAvailable`](src/output.ts#L1180) | Function | `` T `` |
| [`evaluateOutputs`](src/output.ts#L1165) | Function | `` { readonly ok: true; readonly value: T } \| { readonly ok: false; readonly missingFqn: FQN } `` |
| [`flatMapOutput`](src/output.ts#L333) | Function | `` OutputProxy<O, FlatMapExpr<O>> `` |
| [`getIn`](src/output.ts#L916) | Function | `` unknown `` |
| [`interpolate`](src/output.ts#L377) | Function | `` OutputExpr<string> `` |
| [`isExpr`](src/output.ts#L307) | Function | `` value is OutputExpr<unknown> `` |
| [`isResolved`](src/output.ts#L575) | Function | `` boolean `` |
| [`literalOutput`](src/output.ts#L355) | Function | `` LiteralExpr<A> `` |
| [`lookupOutput`](src/output.ts#L442) | Function | `` OutputProxy<A, LookupExpr<A>> `` |
| [`makeArtifactStore`](src/output.ts#L42) | Variable | `` Effect.Effect<ArtifactStoreHandle> `` |
| [`mapEffectOutput`](src/output.ts#L415) | Function | `` OutputProxy<O, EffectExpr<O, E>> `` |
| [`mapOutput`](src/output.ts#L324) | Function | `` ApplyExpr<O> `` |
| [`matchesManagedResourceAttr`](src/output.ts#L477) | Function | `` boolean `` |
| [`materializeStableRefs`](src/output.ts#L1190) | Function | `` T `` |
| [`outputProxy`](src/output.ts#L281) | Function | `` OutputProxy<A, E> `` |
| [`prop`](src/output.ts#L320) | Function | `` PropExpr<A> `` |
| [`rebindSameStackRefs`](src/output.ts#L723) | Function | `` T `` |
| [`refOutput`](src/output.ts#L359) | Function | `` RefExpr<A> `` |
| [`resourceOutput`](src/output.ts#L311) | Function | `` ResourceExpr<A> `` |
| [`setIn`](src/output.ts#L933) | Function | `` T `` |
| [`stackOutputRef`](src/output.ts#L430) | Function | `` OutputProxy<A, StackRefExpr<A>> `` |
| [`unwrapOutputExpr`](src/output.ts#L275) | Function | `` OutputExpr<A> `` |

## `@norn/reconcile/state`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`ActionState`](src/state.ts#L130) | TypeAlias | `` RunningActionState \| RanActionState `` |
| [`ActionStateBase`](src/state.ts#L106) | Interface | Required fields: `kind`, `fqn`, `logicalId`, `actionType`, `downstream`, `inputHash`, `input`. Optional fields: `namespace`, `storedInOldForm`. |
| [`CreatedResourceState`](src/state.ts#L44) | Interface | Required fields: `status`, `attr`. |
| [`CreatingResourceState`](src/state.ts#L38) | Interface | Required fields: `status`, `attr`. |
| [`DeletingResourceState`](src/state.ts#L64) | Interface | Required fields: `status`, `attr`. |
| [`InMemoryStateHandle`](src/state.ts#L364) | Interface | Required fields: `store`, `layer`, `snapshot`, `seed`. |
| [`ProviderMode`](src/state.ts#L7) | TypeAlias | `` "local" \| "live" `` |
| [`RanActionState`](src/state.ts#L125) | Interface | Required fields: `status`, `output`. |
| [`ReadOnlyStateError`](src/state.ts#L295) | Class | — |
| [`ReplacedResourceState`](src/state.ts#L87) | Interface | Required fields: `status`, `attr`, `old`, `deleteFirst`. |
| [`ReplacementOldResourceState`](src/state.ts#L69) | TypeAlias | — |
| [`ReplacingResourceState`](src/state.ts#L79) | Interface | Required fields: `status`, `attr`, `old`, `deleteFirst`. |
| [`ResourceState`](src/state.ts#L94) | TypeAlias | — |
| [`ResourceStateBase`](src/state.ts#L10) | Interface | Required fields: `fqn`, `logicalId`, `resourceType`, `instanceId`, `providerVersion`, `downstream`, `props`, `bindings`. Optional fields: `kind`, `namespace`, `removalPolicy`, `adoptionBlocked`, `propsIncomplete`, `providerMode`, `refs`, `storedInOldForm`. |
| [`ResourceStatus`](src/state.ts#L103) | TypeAlias | `` ResourceState["status"] `` |
| [`RunningActionState`](src/state.ts#L119) | Interface | Required fields: `status`. Optional fields: `output`. |
| [`StageStateRow`](src/state.ts#L132) | TypeAlias | `` ResourceState \| ActionState `` |
| [`StateAccess`](src/state.ts#L281) | TypeAlias | `` "read-write" \| "read-only" `` |
| [`StateAccessLayer`](src/state.ts#L288) | Variable | — |
| [`StateAccessService`](src/state.ts#L283) | Class | — |
| [`StateScope`](src/state.ts#L307) | Interface | Required fields: `stack`, `stage`. |
| [`StateStore`](src/state.ts#L338) | Class | — |
| [`StateStoreError`](src/state.ts#L300) | Class | — |
| [`StateStoreShape`](src/state.ts#L313) | Interface | Required fields: `list`, `get`, `set`, `delete`, `getReplacedResources`, `getOutput`, `setOutput`, `deleteStack`. |
| [`UpdatedResourceState`](src/state.ts#L58) | Interface | Required fields: `status`, `attr`. |
| [`UpdatingOldSnapshot`](src/state.ts#L30) | Interface | Required fields: `props`, `bindings`, `attr`. Optional fields: `removalPolicy`. |
| [`UpdatingResourceState`](src/state.ts#L50) | Interface | Required fields: `status`, `attr`, `old`. Optional fields: `adopting`. |
| [`assertWritable`](src/state.ts#L342) | Function | `` Effect.Effect<void, ReadOnlyStateError> `` |
| [`collectDownstreamAcrossChain`](src/state.ts#L179) | Function | `` readonly FQN[] `` |
| [`collectOldChain`](src/state.ts#L163) | Function | `` readonly ResourceState[] `` |
| [`collectResourceAttrsAcrossChain`](src/state.ts#L189) | Function | `` readonly { readonly resourceType: string; readonly attr: Record<string, unknown> }[] `` |
| [`currentStateAccess`](src/state.ts#L291) | Variable | `` Effect.Effect<StateAccess> `` |
| [`generateDistinctInstanceId`](src/state.ts#L271) | Function | `` Effect.Effect<string> `` |
| [`generateInstanceId`](src/state.ts#L262) | Variable | `` Effect.Effect<string> `` |
| [`hasModeSwitched`](src/state.ts#L155) | Function | `` boolean `` |
| [`isActionState`](src/state.ts#L134) | Function | `` row is ActionState `` |
| [`isResourceState`](src/state.ts#L138) | Function | `` row is ResourceState `` |
| [`makeInMemoryStateStore`](src/state.ts#L375) | Variable | `` Effect.Effect<InMemoryStateHandle> `` |
| [`nextOldGeneration`](src/state.ts#L204) | Function | `` ResourceState \| undefined `` |
| [`stampedMode`](src/state.ts#L142) | Function | `` ProviderMode `` |
| [`withoutGeneration`](src/state.ts#L224) | Function | `` ResourceState `` |

## `@norn/reconcile/policies`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`AdoptPolicy`](src/policies.ts#L93) | Class | — |
| [`AdoptPolicyLayer`](src/policies.ts#L98) | Variable | — |
| [`FormerFqn`](src/policies.ts#L129) | TypeAlias | `` string \| { readonly fqn: FQN } `` |
| [`OwnedBySomeoneElse`](src/policies.ts#L69) | Class | — |
| [`ProtectedResource`](src/policies.ts#L107) | Class | — |
| [`RENAME_POLICY_KEY`](src/policies.ts#L131) | Variable | — |
| [`RemovalPolicy`](src/policies.ts#L105) | TypeAlias | `` "destroy" \| "retain" \| "protect" `` |
| [`RenameConflictError`](src/policies.ts#L182) | Class | — |
| [`RenameCycleError`](src/policies.ts#L188) | Class | — |
| [`RenameTypeMismatchError`](src/policies.ts#L193) | Class | — |
| [`UNOWNED_SYMBOL`](src/policies.ts#L4) | Variable | `` unique symbol `` |
| [`UNRESOLVED_SYMBOL`](src/policies.ts#L5) | Variable | `` unique symbol `` |
| [`Unowned`](src/policies.ts#L11) | Function | `` UnownedValue<A> `` |
| [`UnownedValue`](src/policies.ts#L7) | TypeAlias | `` A & { readonly [UNOWNED_SYMBOL]: true } `` |
| [`Unresolved`](src/policies.ts#L56) | Variable | `` UnresolvedMarker `` |
| [`UnresolvedIdentity`](src/policies.ts#L81) | Class | — |
| [`UnresolvedMarker`](src/policies.ts#L52) | Interface | — |
| [`UnresolvedObservation`](src/policies.ts#L87) | Class | — |
| [`UnverifiableReplacement`](src/policies.ts#L75) | Class | — |
| [`currentAdoptPolicy`](src/policies.ts#L101) | Variable | `` Effect.Effect<boolean> `` |
| [`isProtectedState`](src/policies.ts#L114) | Function | `` boolean `` |
| [`isUnowned`](src/policies.ts#L21) | Function | `` value is UnownedValue<Record<string, unknown>> `` |
| [`isUnresolved`](src/policies.ts#L60) | Function | `` value is UnresolvedMarker `` |
| [`omitRenamePolicy`](src/policies.ts#L168) | Function | `` Omit<T, typeof RENAME_POLICY_KEY> `` |
| [`renamedFrom`](src/policies.ts#L133) | Function | `` readonly FormerFqn[] `` |
| [`resolveFormerFqns`](src/policies.ts#L137) | Function | `` readonly FQN[] `` |
| [`stripUnowned`](src/policies.ts#L30) | Function | `` A extends UnownedValue<infer Inner> ? Inner : A `` |
| [`unownedUnlessPrevious`](src/policies.ts#L35) | Function | `` A \| UnownedValue<A> `` |

## `@norn/reconcile/diff`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`BindingAction`](src/diff.ts#L37) | TypeAlias | `` "create" \| "update" \| "delete" \| "noop" `` |
| [`BindingDiff`](src/diff.ts#L40) | Interface | Required fields: `sid`, `tag`, `action`. Optional fields: `old`, `next`. |
| [`BindingEntry`](src/diff.ts#L31) | Interface | Required fields: `sid`, `tag`, `data`. |
| [`CanonicalizeOptions`](src/diff.ts#L226) | Interface | Optional fields: `stripNullish`. |
| [`DeletedItem`](src/diff.ts#L4) | Interface | Required fields: `id`. Optional fields: `type`. |
| [`Diff`](src/diff.ts#L28) | TypeAlias | `` NoopDiff \| UpdateDiff \| ReplaceDiff `` |
| [`EXPR_SYMBOL`](src/diff.ts#L99) | Variable | `` unique symbol `` |
| [`NoopDiff`](src/diff.ts#L10) | Interface | Required fields: `action`. Optional fields: `stables`. |
| [`ReplaceDiff`](src/diff.ts#L23) | Interface | Required fields: `action`. Optional fields: `deleteFirst`. |
| [`UpdateDiff`](src/diff.ts#L16) | Interface | Required fields: `action`. Optional fields: `stables`, `deletes`. |
| [`canonicalString`](src/diff.ts#L337) | Function | `` string `` |
| [`canonicalize`](src/diff.ts#L333) | Function | `` unknown `` |
| [`dedupeBindings`](src/diff.ts#L48) | Function | `` readonly BindingEntry[] `` |
| [`deepEqual`](src/diff.ts#L558) | Function | `` boolean `` |
| [`diffBindings`](src/diff.ts#L59) | Function | `` readonly BindingDiff[] `` |
| [`hashInput`](src/diff.ts#L695) | Function | `` string `` |
| [`havePropsChanged`](src/diff.ts#L608) | Function | `` boolean `` |
| [`stripEffects`](src/diff.ts#L213) | Function | `` T `` |
| [`stripUnresolved`](src/diff.ts#L209) | Function | `` T `` |

## `@norn/reconcile/provider`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`AnyProviderService`](src/provider.ts#L129) | TypeAlias | `` ProviderService<unknown, Record<string, unknown>, unknown> `` |
| [`DefaultProviderMode`](src/provider.ts#L131) | Class | — |
| [`DefaultProviderModeLayer`](src/provider.ts#L136) | Variable | — |
| [`DeleteInProgress`](src/provider.ts#L23) | Class | — |
| [`DeleteInput`](src/provider.ts#L86) | Interface | Required fields: `olds`, `output`, `bindings`. |
| [`DiffInput`](src/provider.ts#L44) | Interface | Required fields: `olds`, `news`, `output`, `oldBindings`, `newBindings`. Optional fields: `force`. |
| [`LookupOfManagedResourceError`](src/provider.ts#L28) | Class | — |
| [`MissingProviderError`](src/provider.ts#L7) | Class | — |
| [`ObserveInput`](src/provider.ts#L73) | Interface | Required fields: `news`. Optional fields: `previous`. |
| [`ObserveResult`](src/provider.ts#L98) | TypeAlias | `` \| A \| UnownedValue<A> \| UnresolvedMarker \| undefined `` |
| [`PrecreateInput`](src/provider.ts#L80) | Interface | Required fields: `news`, `bindings`. |
| [`ProviderCallMeta`](src/provider.ts#L35) | Interface | Required fields: `id`, `fqn`, `instanceId`, `stack`, `stage`. |
| [`ProviderRegistry`](src/provider.ts#L153) | Class | — |
| [`ProviderRegistryLayer`](src/provider.ts#L207) | Function | `` Layer.Layer<ProviderRegistry> `` |
| [`ProviderRegistryShape`](src/provider.ts#L144) | Interface | Required fields: `findRegistration`, `find`, `listTypes`. |
| [`ProviderService`](src/provider.ts#L105) | Interface | Required fields: `type`, `reconcile`, `delete`. Optional fields: `aliases`, `version`, `stables`, `modes`, `diff`, `read`, `observe`, `precreate`, `lookup`, `list`. |
| [`ReadInput`](src/provider.ts#L66) | Interface | Required fields: `olds`, `output`. |
| [`ReadResult`](src/provider.ts#L93) | TypeAlias | `` \| A \| UnownedValue<A> \| undefined `` |
| [`ReconcileInput`](src/provider.ts#L55) | Interface | Required fields: `news`, `olds`, `output`, `bindings`, `protected`, `op`. |
| [`currentDefaultProviderMode`](src/provider.ts#L139) | Variable | `` Effect.Effect<ProviderMode> `` |
| [`defineProvider`](src/provider.ts#L213) | Function | `` AnyProviderService `` |
| [`makeProviderRegistry`](src/provider.ts#L168) | Function | `` ProviderRegistryShape `` |
| [`missingProviderError`](src/provider.ts#L13) | Function | `` MissingProviderError `` |
| [`resolveProviderForMode`](src/provider.ts#L158) | Function | `` Effect.Effect<AnyProviderService> `` |

## `@norn/reconcile/retry`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`DeployRetryOptions`](src/retry.ts#L16) | Interface | Optional fields: `baseDelayMs`, `maxDelayMs`, `throttleFloorMs`, `jitterMs`, `maxRetries`, `maxRetryAfterMs`, `onRetry`. |
| [`RetryClassification`](src/retry.ts#L35) | Interface | Required fields: `retryable`, `throttled`, `retryAfterMs`. |
| [`RetryNotice`](src/retry.ts#L27) | Interface | Required fields: `attempt`, `delayMs`, `throttled`, `error`. |
| [`classifyRetryableError`](src/retry.ts#L204) | Function | `` RetryClassification `` |
| [`computeRetryDelayMs`](src/retry.ts#L208) | Function | `` number `` |
| [`withDeployRetry`](src/retry.ts#L230) | Function | `` Effect.Effect<A, E, R> `` |

## `@norn/reconcile/events`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`ApplyResourceNoteEventSchema`](src/events.ts#L65) | Variable | — |
| [`ApplyResourceStatus`](src/events.ts#L37) | TypeAlias | `` typeof ApplyResourceStatusSchema.Type `` |
| [`ApplyResourceStatusEventSchema`](src/events.ts#L57) | Variable | — |
| [`ApplyResourceStatusSchema`](src/events.ts#L18) | Variable | — |
| [`CollectingEventSink`](src/events.ts#L102) | Interface | Required fields: `layer`, `events`. |
| [`EventSink`](src/events.ts#L87) | Class | — |
| [`EventSinkShape`](src/events.ts#L83) | Interface | Required fields: `emit`. |
| [`NoopEventSinkLayer`](src/events.ts#L91) | Variable | `` Layer.Layer<EventSink> `` |
| [`PlanPhase`](src/events.ts#L4) | TypeAlias | `` typeof PlanPhaseSchema.Type `` |
| [`PlanPhaseEventSchema`](src/events.ts#L39) | Variable | — |
| [`PlanPhaseSchema`](src/events.ts#L3) | Variable | — |
| [`PlanResourceAction`](src/events.ts#L16) | TypeAlias | `` typeof PlanResourceActionSchema.Type `` |
| [`PlanResourceActionSchema`](src/events.ts#L6) | Variable | — |
| [`PlanResourceFinishedEventSchema`](src/events.ts#L50) | Variable | — |
| [`PlanResourceStartedEventSchema`](src/events.ts#L44) | Variable | — |
| [`ReconcileEvent`](src/events.ts#L80) | TypeAlias | `` typeof ReconcileEventSchema.Type `` |
| [`ReconcileEventSchema`](src/events.ts#L72) | Variable | — |
| [`emitEvent`](src/events.ts#L95) | Function | `` Effect.Effect<void> `` |
| [`formatFailureMessage`](src/events.ts#L121) | Function | `` string `` |
| [`makeCollectingEventSink`](src/events.ts#L107) | Variable | `` Effect.Effect<CollectingEventSink> `` |

## `@norn/reconcile/plan`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`ActionDeclaration`](src/plan.ts#L168) | Interface | Required fields: `logicalId`, `type`, `input`, `run`. Optional fields: `namespace`, `fqn`. |
| [`CreatePlanNode`](src/plan.ts#L226) | Interface | Required fields: `action`, `state`. |
| [`DeclarationCycleError`](src/plan.ts#L101) | Class | — |
| [`DeferredAdoption`](src/plan.ts#L195) | Interface | Required fields: `adopt`. |
| [`DeleteResourceHasDownstreamDependencies`](src/plan.ts#L125) | Class | — |
| [`DuplicateFqnError`](src/plan.ts#L96) | Class | — |
| [`InvalidResourceSelection`](src/plan.ts#L116) | Class | — |
| [`NoopPlanNode`](src/plan.ts#L259) | Interface | Required fields: `action`, `state`. |
| [`Plan`](src/plan.ts#L319) | Interface | Required fields: `stack`, `stage`, `resources`, `actions`, `deletions`, `actionDeletions`, `renameMigrations`, `cycleMembers`, `cycles`, `defaultMode`. Optional fields: `selectedFqns`, `output`, `destroy`, `artifactStore`. |
| [`PlanActionDeleteNode`](src/plan.ts#L311) | Interface | Required fields: `action`, `fqn`, `actionType`, `state`. |
| [`PlanActionNode`](src/plan.ts#L308) | TypeAlias | `` PlanActionRunNode \| PlanActionNoopNode `` |
| [`PlanActionNoopNode`](src/plan.ts#L297) | Interface | Required fields: `action`, `fqn`, `logicalId`, `actionType`, `input`, `downstream`, `state`. Optional fields: `namespace`. |
| [`PlanActionRunNode`](src/plan.ts#L283) | Interface | Required fields: `action`, `fqn`, `logicalId`, `actionType`, `input`, `run`, `forced`, `downstream`, `state`. Optional fields: `namespace`. |
| [`PlanDeleteNode`](src/plan.ts#L271) | Interface | Required fields: `action`, `fqn`, `logicalId`, `resourceType`, `provider`, `state`, `downstream`. Optional fields: `namespace`. |
| [`PlanError`](src/plan.ts#L133) | TypeAlias | — |
| [`PlanOptions`](src/plan.ts#L187) | Interface | Optional fields: `force`, `include`, `exclude`, `demandRemoteCredentials`. |
| [`PlanResourceNode`](src/plan.ts#L264) | TypeAlias | `` \| CreatePlanNode \| UpdatePlanNode \| ReplacePlanNode \| NoopPlanNode `` |
| [`PlanResourceNodeBase`](src/plan.ts#L207) | Interface | Required fields: `fqn`, `logicalId`, `resourceType`, `provider`, `props`, `bindings`, `bindingDiffs`, `downstream`. Optional fields: `namespace`, `providerMode`, `removalPolicy`, `adoptionBlocked`, `refs`, `renamedFrom`, `deferredAdoption`. |
| [`RefCycleError`](src/plan.ts#L106) | Class | — |
| [`RenameMigration`](src/plan.ts#L200) | Interface | Required fields: `fqn`, `state`, `formerFqns`. |
| [`ReplacePlanNode`](src/plan.ts#L244) | Interface | Required fields: `action`, `deleteFirst`, `state`. Optional fields: `restart`. |
| [`ResourceDeclaration`](src/plan.ts#L154) | Interface | Required fields: `logicalId`, `type`, `props`. Optional fields: `namespace`, `fqn`, `bindings`, `adopt`, `removalPolicy`, `renamedFrom`, `mode`. |
| [`StackSpec`](src/plan.ts#L178) | Interface | Required fields: `stack`, `stage`, `resources`. Optional fields: `actions`, `output`. |
| [`UnsafeSelectionBoundary`](src/plan.ts#L120) | Class | — |
| [`UnsatisfiedResourceCycle`](src/plan.ts#L111) | Class | — |
| [`UpdatePlanNode`](src/plan.ts#L232) | Interface | Required fields: `action`, `state`. Optional fields: `adopting`, `deletes`. |
| [`makeDestroyPlan`](src/plan.ts#L2431) | Function | `` Effect.Effect<Plan, PlanError, StateStore \| ProviderRegistry> `` |
| [`makePlan`](src/plan.ts#L697) | Function | `` Effect.Effect<Plan, PlanError, StateStore \| ProviderRegistry> `` |

## `@norn/reconcile/apply`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`ApplyOptions`](src/apply.ts#L103) | Interface | Optional fields: `retry`, `maxConvergeRounds`. |
| [`ApplyResult`](src/apply.ts#L109) | Interface | Required fields: `stack`, `stage`, `outputs`, `stackOutput`, `statuses`, `convergedRounds`. |
| [`BlockedDelete`](src/apply.ts#L85) | Interface | Required fields: `fqn`, `blockedBy`. |
| [`DestroyError`](src/apply.ts#L90) | Class | — |
| [`NonConvergentApplyError`](src/apply.ts#L96) | Class | — |
| [`applyPlan`](src/apply.ts#L192) | Function | `` Effect.Effect<ApplyResult, unknown, StateStore \| ProviderRegistry> `` |

## `@norn/reconcile/drift`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`DriftAction`](src/drift.ts#L34) | TypeAlias | `` \| "unchanged" \| "drifted" \| "missing" \| "repaired" \| "recreated" \| "skipped" `` |
| [`DriftEntry`](src/drift.ts#L45) | Interface | Required fields: `fqn`, `resourceType`, `action`. Optional fields: `skip`, `expected`, `actual`, `attr`. |
| [`DriftOptions`](src/drift.ts#L89) | Interface | Required fields: `stack`, `stage`. Optional fields: `only`, `retry`. |
| [`DriftPreviewNode`](src/drift.ts#L69) | Interface | Required fields: `fqn`, `resourceType`, `action`, `drift`. |
| [`DriftPreviewPlan`](src/drift.ts#L81) | Interface | Required fields: `stack`, `stage`, `nodes`, `result`. |
| [`DriftResourceError`](src/drift.ts#L20) | Class | — |
| [`DriftResult`](src/drift.ts#L56) | Interface | Required fields: `stack`, `stage`, `dryRun`, `entries`, `driftedCount`, `missingCount`, `repairedCount`, `recreatedCount`, `skippedCount`. |
| [`DriftSkipReason`](src/drift.ts#L42) | TypeAlias | `` "unstable" \| "unreadable" `` |
| [`DriftStaleReferenceError`](src/drift.ts#L27) | Class | — |
| [`detectDrift`](src/drift.ts#L899) | Function | `` Effect.Effect<DriftResult, unknown, StateStore \| ProviderRegistry> `` |
| [`planDrift`](src/drift.ts#L905) | Function | `` Effect.Effect<DriftPreviewPlan, unknown, StateStore \| ProviderRegistry> `` |
| [`repairDrift`](src/drift.ts#L939) | Function | `` Effect.Effect<DriftResult, unknown, StateStore \| ProviderRegistry> `` |

## `@norn/reconcile/actor`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`ActorFencing`](src/actor.ts#L400) | Interface | Required fields: `epoch`, `token`. |
| [`FencingMismatchError`](src/actor.ts#L393) | Class | — |
| [`NornCellEntityAdapter`](src/actor.ts#L33) | Interface | Required fields: `listKeys`, `getRecord`, `putRecord`, `deleteRecord`. |
| [`ReconcileEventListener`](src/actor.ts#L417) | TypeAlias | `` (event: ReconcileEvent) => void `` |
| [`ReconcileOperation`](src/actor.ts#L167) | TypeAlias | `` "plan" \| "apply" \| "destroy" \| "drift-detect" \| "drift-repair" `` |
| [`ReconcilePerformerConfig`](src/actor.ts#L248) | Interface | Required fields: `id`, `version`, `manifest`, `resolveSpec`. Optional fields: `applyOptions`. |
| [`ReconcilePerformerContext`](src/actor.ts#L156) | Interface | Required fields: `operationId`, `tenant`, `world`, `run`, `attempt`, `deadlineMillis`, `fencing`, `signal`. |
| [`ReconcilePerformerError`](src/actor.ts#L196) | Class | — |
| [`ReconcilePerformerInput`](src/actor.ts#L170) | Interface | Required fields: `op`, `stack`, `stage`. Optional fields: `force`, `include`, `exclude`, `only`. |
| [`ReconcilePerformerSummary`](src/actor.ts#L181) | Interface | Required fields: `op`, `stack`, `stage`, `operationId`, `eventCount`. Optional fields: `plannedResources`, `plannedDeletions`, `convergedRounds`, `driftedCount`, `missingCount`, `repairedCount`, `recreatedCount`. |
| [`ReconcilerActor`](src/actor.ts#L420) | Interface | Required fields: `actorId`, `status`, `subscribe`, `plan`, `apply`, `destroy`, `driftDetect`, `driftRepair`. |
| [`ReconcilerActorStatus`](src/actor.ts#L406) | Interface | Required fields: `actorId`, `busy`, `currentOp`, `lastEpoch`, `lastToken`, `lastCompletedAtMillis`, `totalRuns`, `listenerErrors`. |
| [`createReconcilePerformer`](src/actor.ts#L256) | Function | — |
| [`createReconcilerActor`](src/actor.ts#L451) | Function | `` Effect.Effect<ReconcilerActor> `` |
| [`makeNornCellStateStore`](src/actor.ts#L61) | Function | `` { readonly store: StateStoreShape readonly layer: Layer.Layer<StateStore> } `` |

## `@norn/reconcile/encryption`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`DERIVED_KEY_CACHE_MAX_ENTRIES`](src/encryption.ts#L21) | Variable | — |
| [`DecryptDetailedResult`](src/encryption.ts#L284) | Interface | Required fields: `plaintext`, `usedFallbackKey`, `needsReencryption`. |
| [`ENCRYPTED_ENVELOPE_MARKER`](src/encryption.ts#L17) | Variable | — |
| [`EncryptedEnvelope`](src/encryption.ts#L131) | Interface | Required fields: `__nornEncrypted`, `v`, `alg`, `iv`, `ct`. Optional fields: `keyId`, `salt`, `iterations`. |
| [`EncryptionAadContext`](src/encryption.ts#L24) | Interface | Required fields: `kind`. Optional fields: `stack`, `stage`, `fqn`, `key`. |
| [`EncryptionContext`](src/encryption.ts#L32) | TypeAlias | `` string \| EncryptionAadContext `` |
| [`MAX_PBKDF2_ITERATIONS`](src/encryption.ts#L20) | Variable | — |
| [`PLAINTEXT_REDACTED_MARKER`](src/encryption.ts#L18) | Variable | — |
| [`PassphraseEncryptionLayer`](src/encryption.ts#L645) | Function | `` Layer.Layer<StateEncryption, StateEncryptionError> `` |
| [`PassphraseEncryptionOptions`](src/encryption.ts#L314) | Interface | Optional fields: `keyId`, `iterations`, `mode`, `fallbackPassphrases`. |
| [`PlaintextRedactedEnvelope`](src/encryption.ts#L143) | Interface | Required fields: `__nornRedacted`, `value`. |
| [`SecretEntryValue`](src/encryption.ts#L1364) | TypeAlias | `` string \| Redacted.Redacted<string> \| EncryptedEnvelope `` |
| [`Secrets`](src/encryption.ts#L1519) | Variable | — |
| [`SecretsProviderOptions`](src/encryption.ts#L1373) | Interface | Required fields: `stage`, `secrets`. Optional fields: `encryption`, `fallback`, `prefix`. |
| [`SecretsStageMap`](src/encryption.ts#L1367) | Interface | Optional fields: `defaults`, `stages`. |
| [`StateEncryption`](src/encryption.ts#L309) | Class | — |
| [`StateEncryptionError`](src/encryption.ts#L148) | Class | — |
| [`StateEncryptionMode`](src/encryption.ts#L281) | TypeAlias | `` "encrypt" \| "decrypt-only" `` |
| [`StateEncryptionShape`](src/encryption.ts#L291) | Interface | Required fields: `mode`, `encrypt`, `decrypt`. Optional fields: `keyId`, `iterations`, `decryptWithMeta`. |
| [`decodeSecretsInValue`](src/encryption.ts#L943) | Function | `` Effect.Effect<{ readonly value: T; readonly storedInOldForm: boolean }, StateEncryptionError> `` |
| [`decodeStateRow`](src/encryption.ts#L1231) | Function | `` Effect.Effect<{ readonly row: StageStateRow; readonly storedInOldForm: boolean }, StateEncryptionError> `` |
| [`encodeSecretsInValue`](src/encryption.ts#L783) | Function | `` Effect.Effect<T, StateEncryptionError> `` |
| [`encodeStateRow`](src/encryption.ts#L1196) | Function | `` Effect.Effect<StageStateRow, StateEncryptionError> `` |
| [`isEncryptedEnvelope`](src/encryption.ts#L154) | Function | `` value is EncryptedEnvelope `` |
| [`isPlaintextRedactedEnvelope`](src/encryption.ts#L166) | Function | `` value is PlaintextRedactedEnvelope `` |
| [`isStoredInOldForm`](src/encryption.ts#L1537) | Function | `` boolean `` |
| [`makePassphraseEncryption`](src/encryption.ts#L372) | Function | `` Effect.Effect<StateEncryptionShape, StateEncryptionError> `` |
| [`makeSecretsConfigProvider`](src/encryption.ts#L1427) | Function | `` ConfigProvider.ConfigProvider `` |
| [`makeSecretsLayer`](src/encryption.ts#L1511) | Function | `` Layer.Layer<never> `` |
| [`makeSecretsLayerAdd`](src/encryption.ts#L1515) | Function | `` Layer.Layer<never> `` |
| [`outputEncryptionContext`](src/encryption.ts#L40) | Function | `` EncryptionAadContext `` |
| [`rowEncryptionContext`](src/encryption.ts#L34) | Function | `` EncryptionAadContext `` |
| [`secretEncryptionContext`](src/encryption.ts#L51) | Function | `` EncryptionAadContext `` |
| [`withEncryptedStateStoreLayer`](src/encryption.ts#L1351) | Function | `` Layer.Layer<StateStore, E, R \| StateEncryption> `` |
| [`withStateEncryption`](src/encryption.ts#L1292) | Function | `` StateStoreShape `` |

## `@norn/reconcile/builders`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`ActionHandle`](src/builders.ts#L355) | Interface | Required fields: `fqn`, `logicalId`, `namespace`, `type`, `output`. |
| [`BindingDefinition`](src/builders.ts#L147) | Interface | Required fields: `tag`, `wire`, `runtime`. Optional fields: `permissions`. |
| [`BindingHandlerEntry`](src/builders.ts#L101) | Interface | Required fields: `tag`, `call`. |
| [`BindingService`](src/builders.ts#L117) | Class | — |
| [`BindingServiceShape`](src/builders.ts#L107) | Interface | Required fields: `call`, `hasHandler`, `listTags`. |
| [`CAPTURES_SYMBOL`](src/builders.ts#L256) | Variable | `` unique symbol `` |
| [`CapabilityEdge`](src/builders.ts#L63) | Interface | Required fields: `from`, `to`, `tag`, `sid`. Optional fields: `permissions`, `metadata`. |
| [`CapabilityGraph`](src/builders.ts#L73) | Interface | Required fields: `edges`, `outgoing`, `incoming`, `hasCapability`. |
| [`CapturesBag`](src/builders.ts#L259) | Interface | Required fields: `values`. |
| [`DataPlaneDescriptor`](src/builders.ts#L495) | Interface | Required fields: `mode`, `kind`. Optional fields: `endpoint`, `env`, `metadata`. |
| [`DeclareActionOptions`](src/builders.ts#L364) | Interface | Required fields: `run`. Optional fields: `type`, `input`, `captures`. |
| [`DeclareResourceOptions`](src/builders.ts#L307) | Interface | Optional fields: `bindings`, `adopt`, `removalPolicy`, `renamedFrom`, `mode`. |
| [`DefinedBinding`](src/builders.ts#L163) | Interface | Required fields: `tag`, `entry`, `attach`, `call`, `layer`, `handler`. Optional fields: `permissions`, `_dataType`. |
| [`DefinedStack`](src/builders.ts#L436) | Interface | Required fields: `stack`, `stage`, `spec`, `output`, `capabilityGraph`. |
| [`DualProviderBundle`](src/builders.ts#L520) | Interface | Required fields: `type`, `provider`, `typedProvider`, `dataPlaneFor`, `layer`. Optional fields: `localDataPlane`, `liveDataPlane`. |
| [`DualProviderSpec`](src/builders.ts#L504) | Interface | Required fields: `type`, `local`, `live`. Optional fields: `aliases`, `version`, `stables`, `localDataPlane`, `liveDataPlane`. |
| [`MissingBindingHandlerError`](src/builders.ts#L95) | Class | — |
| [`Namespace`](src/builders.ts#L33) | Class | — |
| [`NamespaceLayer`](src/builders.ts#L41) | Function | `` Layer.Layer<Namespace> `` |
| [`NamespaceServiceShape`](src/builders.ts#L29) | Interface | Required fields: `node`. |
| [`PhysicalNameOptions`](src/builders.ts#L638) | Interface | Required fields: `stack`, `stage`, `fqn`. Optional fields: `instanceId`, `prefix`, `maxLength`, `separator`, `hashLength`, `lowercase`. |
| [`ProviderInput`](src/builders.ts#L620) | TypeAlias | `` \| AnyProviderService \| { readonly provider: AnyProviderService } `` |
| [`ProviderLayer`](src/builders.ts#L628) | Variable | — |
| [`ResourceHandle`](src/builders.ts#L297) | Interface | Required fields: `fqn`, `logicalId`, `namespace`, `type`, `attr`, `output`. |
| [`StackCollector`](src/builders.ts#L292) | Class | — |
| [`StackCollectorShape`](src/builders.ts#L284) | Interface | Required fields: `stack`, `stage`, `addResource`, `addAction`, `recordCapability`. |
| [`UnwrapInput`](src/builders.ts#L272) | TypeAlias | — |
| [`captures`](src/builders.ts#L264) | Function | `` CapturesBag<C> `` |
| [`currentNamespace`](src/builders.ts#L37) | Variable | `` Effect.Effect<NamespaceNode \| undefined> `` |
| [`declareAction`](src/builders.ts#L379) | Function | `` Effect.Effect<ActionHandle<O>, never, StackCollector> `` |
| [`declareResource`](src/builders.ts#L315) | Function | `` Effect.Effect<ResourceHandle<A>, never, StackCollector> `` |
| [`defineBinding`](src/builders.ts#L187) | Function | `` DefinedBinding<Target, DataPayload, Req, Res, E> `` |
| [`defineStack`](src/builders.ts#L444) | Function | `` Effect.Effect<DefinedStack<Out>, E, Exclude<R, StackCollector \| Namespace>> `` |
| [`isCapturesBag`](src/builders.ts#L268) | Function | `` value is CapturesBag<Record<string, unknown>> `` |
| [`makeBindingServiceLayer`](src/builders.ts#L121) | Function | `` Layer.Layer<BindingService> `` |
| [`makeCapabilityGraph`](src/builders.ts#L80) | Function | `` CapabilityGraph `` |
| [`makeDualProvider`](src/builders.ts#L581) | Function | `` DualProviderBundle<P, A, E> `` |
| [`physicalName`](src/builders.ts#L674) | Function | `` string `` |
| [`withNamespace`](src/builders.ts#L46) | Function | `` Effect.Effect<A, E, Exclude<R, Namespace>> `` |

## `@norn/reconcile/testing`

| Export | Declaration | Contract |
| --- | --- | --- |
| [`CheckpointTraceEntry`](src/testing.ts#L343) | Interface | Required fields: `seq`, `op`, `fqn`, `status`. Optional fields: `row`. |
| [`CheckpointTraceOp`](src/testing.ts#L332) | TypeAlias | `` "set" \| "delete" \| "setOutput" \| "deleteStack" `` |
| [`CheckpointTraceStatus`](src/testing.ts#L334) | TypeAlias | `` \| ResourceStatus \| "running" \| "ran" \| "deleted" \| "output" \| "stack-deleted" `` |
| [`CrashPhase`](src/testing.ts#L322) | TypeAlias | `` "before-write" \| "after-write" `` |
| [`CrashSimulationCaseResult`](src/testing.ts#L536) | Interface | Required fields: `seq`, `phase`, `fqn`, `status`, `crashedAsExpected`, `recovered`, `persistedStatusAtCrash`. |
| [`CrashSimulationEnvironment`](src/testing.ts#L555) | Interface | Required fields: `providerLayer`. Optional fields: `encryption`. |
| [`CrashSimulationReport`](src/testing.ts#L547) | Interface | Required fields: `totalCheckpoints`, `observedStatuses`, `cases`, `allRecovered`. |
| [`FaultInjectingStateHandle`](src/testing.ts#L361) | Interface | Required fields: `store`, `layer`, `trace`, `didTrip`, `setPolicy`, `resetTrace`. |
| [`FaultInjectionPolicy`](src/testing.ts#L352) | Interface | Optional fields: `atSeq`, `onStatus`, `fqn`, `occurrence`, `phase`. |
| [`ScratchStackHandle`](src/testing.ts#L109) | Interface | Required fields: `stack`, `stage`, `scope`, `plan`, `apply`, `applySpec`, `destroy`, `detectDrift`, `repairDrift`, `snapshot`, `destroyed`. |
| [`ScratchStackOptions`](src/testing.ts#L98) | Interface | Optional fields: `stack`, `stage`, `worktree`, `testName`, `autoDestroy`, `applyOptions`, `onTeardownError`. |
| [`SimulateCheckpointCrashesOptions`](src/testing.ts#L561) | Interface | Required fields: `stack`, `stage`, `createEnv`, `operation`. Optional fields: `setup`, `phases`, `verify`. |
| [`SimulatedCrashError`](src/testing.ts#L324) | Class | — |
| [`TestHarness`](src/testing.ts#L815) | Interface | Required fields: `stateStore`, `layer`, `events`, `snapshot`, `rawSnapshot`, `withScratchStack`. |
| [`TestHarnessOptions`](src/testing.ts#L806) | Interface | Required fields: `providers`. Optional fields: `encryption`, `worktree`, `defaultStack`, `applyOptions`. |
| [`WorktreeStageNameOptions`](src/testing.ts#L37) | Interface | Optional fields: `prefix`, `worktree`, `testName`, `nonce`, `maxLength`. |
| [`createTestHarness`](src/testing.ts#L831) | Function | `` Effect.Effect<TestHarness> `` |
| [`makeFaultInjectingStateStore`](src/testing.ts#L374) | Function | `` Effect.Effect<FaultInjectingStateHandle> `` |
| [`makeWorktreeStageName`](src/testing.ts#L69) | Function | `` Effect.Effect<string> `` |
| [`simulateCheckpointCrashes`](src/testing.ts#L690) | Function | `` Effect.Effect<CrashSimulationReport, unknown> `` |
| [`withScratchStack`](src/testing.ts#L161) | Function | `` Effect.Effect<A, E \| unknown, R \| StateStore \| ProviderRegistry> `` |
