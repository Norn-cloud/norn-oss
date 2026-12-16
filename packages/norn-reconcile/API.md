# @norn/reconcile reference

[`actor.ts`](#srcactorts) · [`apply.ts`](#srcapplyts) · [`builders.ts`](#srcbuildersts) · [`diff.ts`](#srcdiffts) · [`drift.ts`](#srcdriftts) · [`encryption.ts`](#srcencryptionts) · [`events.ts`](#srceventsts) · [`fqn.ts`](#srcfqnts) · [`index.ts`](#srcindexts) · [`output.ts`](#srcoutputts) · [`plan.ts`](#srcplants) · [`policies.ts`](#srcpoliciests) · [`provider.ts`](#srcproviderts) · [`retry.ts`](#srcretryts) · [`state.ts`](#srcstatets) · [`testing.ts`](#srctestingts)

## [src/actor.ts](src/actor.ts)

Native Norn runtime bridges for `@norn/reconcile`:
1. `makeNornCellStateStore`: Ring-0 Norn Cell entity adapter implementing `StateStore`.
2. `createReconcilePerformer`: `@norn/sdk` `Performer`-compatible outbox executor with
   deterministic summary receipts and domain-vs-transient error classification.
3. `createReconcilerActor`: Ring-1 Rivet Actor controller with single-writer serialization,
   fencing token enforcement, live `ReconcileEvent` fan-out, and read-only plan/drift ops.

### `NornCellEntityAdapter`

Minimal Ring-0 Norn Cell key/entity persistence seam.

### `makeNornCellStateStore`

Wrap a Ring-0 Norn Cell entity adapter as a full `StateStore` with `StateAccess`
read-only enforcement and deterministic FQN-sorted listing.

### `ReconcilePerformerContext`

Structural mirror of `@norn/sdk/performer` `PerformerContext`.

### `ReconcilePerformerError`

Terminal domain refusal thrown by the reconcile performer (maps directly to
`@norn/sdk` `PerformerError` / `FunctionOutcome.failure`). Transient provider errors
are NOT wrapped so the Ring-0 cell's durable alarm retries with the same `operationId`.

### `createReconcilePerformer`

Create an Effect-native performer handler compatible with `@norn/sdk`'s `defineEffectPerformer`.

### `createReconcilerActor`

Instantiate a Ring-1 Rivet Actor reconciler controller.
Serializes mutating operations (`apply`, `destroy`, `driftRepair`) via a single-permit
semaphore, rejects stale fencing epochs, and broadcasts live `ReconcileEvent`s to subscribers.

## [src/apply.ts](src/apply.ts)

Concurrent crash-safe DAG executor (`applyPlan`):
- Phase 0: FQN rename migrations (write-before-delete for shifts & crash safety)
- Phase 1: Dual-deferred concurrent execution (`ready` for same-SCC peers, `readyStable` otherwise)
- Phase 2: Iterative reverse-topological garbage collection & deletion (`.old` chains, `DeleteInProgress`)
- Phase 3: Fixed-point convergence loop + destroy verification / stack output commit

### `ApplyOptions.retry`

Retry policy for transient provider errors (default enabled with standard backoff).

### `ApplyOptions.maxConvergeRounds`

Maximum convergence loop rounds in Phase 3 (default: 16).

### `applyPlan`

Execute a computed `Plan` with crash-safe checkpoints, concurrent DAG scheduling,
reverse-topological GC/deletion, and fixed-point convergence.

## [src/builders.ts](src/builders.ts)

Ergonomic Effect builders and dual-mode provider/binding primitives for `@norn/reconcile`:
- `Namespace` ambient Effect service (`withNamespace("billing", eff)`)
- `defineStack`, `declareResource`, `declareAction` (with `Captures` reactive capture support)
- `ProviderLayer.dual` (lazy memoized `local`/`live` variants + `localDataPlane`/`liveDataPlane`)
- `physicalName` deterministic length-bounded naming helper
- `defineBinding` (`BindingService` dual deploy-time wiring + runtime call + `CapabilityGraph`)

### `currentNamespace`

Read the active ambient `NamespaceNode` (or `undefined` at stack root).

### `NamespaceLayer`

Build a `Layer` providing a root `Namespace`.

### `withNamespace`

Scope nested resource/action declarations inside one or more namespace segments,
auto-prefixing onto any enclosing `Namespace`.

### `makeBindingServiceLayer`

Compose one or more `defineBinding` definitions into a single runtime `BindingService` Layer.

### `BindingDefinition.wire`

Produce deploy-time `BindingEntry` wiring payload from the target handle/descriptor.

### `BindingDefinition.runtime`

Runtime capability handler executed via `BindingService` or `binding.call`.

### `DefinedBinding.entry`

Pure deploy-time `BindingEntry` builder (does not require `StackCollector`).

### `DefinedBinding.attach`

Deploy-time binding attachment that also records the edge in the stack's `CapabilityGraph`.

### `DefinedBinding.call`

Runtime capability invocation (routes through ambient `BindingService` when registered, else runs default `runtime`).

### `DefinedBinding.layer`

Single-handler `BindingService` Layer for this capability.

### `defineBinding`

Define a dual deploy-time / runtime capability binding:
- At deploy time, `.attach(consumer, target)` produces a `BindingEntry` and records a
  `CapabilityEdge` in the stack's `CapabilityGraph`.
- At runtime, `.call(target, request)` invokes the capability via `BindingService` (if provided)
  or directly via the binding's `runtime` handler.

### `captures`

Wrap a typed record of values / `OutputExpr`s as reactive Action `Captures`.

### `UnwrapInput`

Recursively unwrap `OutputExpr<V>` leaves into their concrete resolved types `V`.

### `ResourceHandle.attr`

Proxy-chained attribute output (`db.attr.id`, `db.attr.endpoint.host`).

### `ResourceHandle.output`

Alias for `attr` (root `ResourceExpr<A>` proxy).

### `declareResource`

Declare a managed resource inside `defineStack`, automatically inheriting the ambient
`Namespace` and returning a typed `ResourceHandle<A>` with proxy-chained `.attr`.

### `DeclareActionOptions.captures`

Reactive captured values or `OutputExpr`s hashed with input and passed resolved to `run`.

### `declareAction`

Declare a cached side-effecting action inside `defineStack` with ambient `Namespace`
and reactive `Captures` support.

### `defineStack`

Execute an Effect stack declaration program, collecting resources, actions,
stack output, and `CapabilityGraph` edges into a canonical `StackSpec`.

### `makeDualProvider`

Build a dual-mode provider bundle whose `local` and `live` variants are lazily constructed
on first use and memoized across concurrent lookups, alongside optional data-plane descriptors.

### `PhysicalNameOptions.prefix`

Optional explicit human prefix override (defaults to `stack-stage-fqn`).

### `PhysicalNameOptions.maxLength`

Maximum total length (default: 63, DNS/bucket safe).

### `PhysicalNameOptions.separator`

Separator character (default: "-").

### `PhysicalNameOptions.hashLength`

Deterministic hex suffix length between 4 and 32 (default: 8).

### `PhysicalNameOptions.lowercase`

Convert output to lowercase ASCII (default: true).

### `physicalName`

Compute a deterministic, collision-resistant, length-bounded physical resource name
with a SHA-256 hex suffix derived from `(stack, stage, fqn, instanceId)`.

## [src/diff.ts](src/diff.ts)

Diff contracts, canonical structural equality, binding deduplication/diffing,
and cycle-safe unresolved/Effect leaf stripping.

### `NoopDiff.stables`

Attributes that remain unchanged even when `--force` re-reconciles this resource.

### `UpdateDiff.stables`

Attributes guaranteed stable across this update (overrides provider-level `stables`).

### `UpdateDiff.deletes`

Sub-items removed as part of this update (informational for previews/events).

### `ReplaceDiff.deleteFirst`

When true, delete the previous generation before creating the replacement.

### `BindingEntry.sid`

Stable identifier distinguishing multiple bindings attached to the same resource.

### `BindingEntry.tag`

Resource or capability tag (e.g. `"aws:s3:bucket-read"` or `"norn:action:invoke"`).

### `BindingEntry.data`

Binding payload (may contain `Output` expressions before apply-time evaluation).

### `dedupeBindings`

Deduplicate bindings by `sid` (last declaration wins) and sort deterministically by `sid`.

### `diffBindings`

Compute deterministic per-`sid` binding diffs between prior and desired binding sets.

### `stripUnresolved`

Strip unresolved Output expressions, Effect/Layer/Context leaves, functions, and non-plain
runtime handles while preserving shared DAG diamonds and opaque value types
(`Date`, `Uint8Array`, `Duration`, `Redacted`).

### `stripEffects`

Strip only Effect/Layer/Context leaves and functions while keeping unresolved `Output`
expressions intact so `isResolved(stripEffects(props))` distinguishes runtime handlers
from genuinely unresolved dependency outputs.

### `canonicalize`

Produce a deterministic JSON-compatible canonical form with sorted object keys.

### `canonicalString`

Deterministic canonical JSON string for equality comparisons and input hashing.

### `deepEqual`

Deep structural equality over canonicalized values (`Redacted` by value, `Uint8Array` by bytes).

### `havePropsChanged`

Default property diff predicate: returns true when desired props contain any unresolved
Output expression (cannot prove equality at plan time) or differ from prior props after
stripping Effect leaves while preserving `null` vs `undefined` transitions.

### `hashInput`

Compute a deterministic, runtime-portable SHA-256 hex digest for action input caching.

## [src/drift.ts](src/drift.ts)

Live drift detection (`detectDrift`), read-only drift preview (`planDrift`), and
two-phase dependency-ordered drift repair (`repairDrift`) with recreated-resource
reference re-resolution.

### `DriftOptions.only`

Optional subset of FQNs to inspect or repair.

### `DriftOptions.retry`

Retry policy for transient provider calls.

### `PendingRepair.live`

`undefined` means missing in cloud (needs Phase 2a bare recreate).

### `detectDrift`

Strictly read-only drift detection; never mutates cloud resources or persisted state.

### `planDrift`

Observe live cloud state and project drift onto a preview plan (strictly read-only).

### `repairDrift`

Observe live cloud state and reconcile drifted or missing resources back to their
last-deployed desired state using two-phase recreate/rebind and reference patching.

## [src/encryption.ts](src/encryption.ts)

Client-side WebCrypto AES-256-GCM envelope encryption (`StateEncryption`,
`makePassphraseEncryption`), `StateStore` transparent `Redacted` codec with
`storedInOldForm` lazy noop migration when encryption toggles on/off or rotates keys,
and stage-aware composable `Secrets` Effect `ConfigProvider` helpers.

### `EncryptedEnvelope.iv`

Base64-encoded 12-byte GCM IV.

### `EncryptedEnvelope.ct`

Base64-encoded ciphertext + 16-byte GCM auth tag.

### `EncryptedEnvelope.salt`

Base64-encoded 16-byte PBKDF2 salt (for passphrase-derived keys).

### `EncryptedEnvelope.iterations`

PBKDF2 iteration count used to derive the key (for forward-compatible verification).

### `StateEncryptionShape.mode`

`"encrypt"` encrypts on write; `"decrypt-only"` decrypts legacy rows and writes plaintext on noop migration.

### `PassphraseEncryptionOptions.keyId`

Optional key identifier stamped onto envelopes to trigger lazy re-encryption on key rotation.

### `PassphraseEncryptionOptions.iterations`

PBKDF2-SHA256 iterations (default: 100_000).

### `PassphraseEncryptionOptions.mode`

Set `"decrypt-only"` when toggling encryption off to decrypt legacy rows and lazily migrate to plaintext.

### `PassphraseEncryptionOptions.fallbackPassphrases`

Previous passphrases tried during decryption to support zero-downtime key rotation.

### `makePassphraseEncryption`

Construct a WebCrypto AES-256-GCM envelope encryption codec backed by PBKDF2-SHA256.
Caches derived `(passphraseIndex, salt, iterations) -> CryptoKey` in memory so repeated
reads avoid redundant PBKDF2 derivations.

### `PassphraseEncryptionLayer`

Layer providing `StateEncryption` derived from a passphrase.

### `encodeSecretsInValue`

Walk `value` and encode every `Redacted` leaf either as an AES-256-GCM
`EncryptedEnvelope` (when `encryption.mode === "encrypt"`) or as a JSON-safe
`PlaintextRedactedEnvelope` (when encryption is absent or `"decrypt-only"`).

### `decodeSecretsInValue`

Walk `value` and restore every `EncryptedEnvelope` or `PlaintextRedactedEnvelope`
back into `Redacted.Redacted<unknown>`, tracking `storedInOldForm` when persisted
representation differs from the currently active encryption policy.

### `encodeStateRow`

Encode all `Redacted` values inside a `ResourceState` or `ActionState` row before persisting.

### `decodeStateRow`

Decode persisted secrets inside a `ResourceState` or `ActionState` row.
Sets `storedInOldForm: true` on the returned row whenever encryption toggled on/off
or rotated keys so a subsequent noop apply lazily rewrites the row without touching cloud resources.

### `withStateEncryption`

Wrap any `StateStore` with transparent client-side `Redacted` envelope encryption
and `storedInOldForm` lazy migration detection.

### `withEncryptedStateStoreLayer`

Layer combinator wrapping a base `StateStore` layer with the ambient `StateEncryption` service.

### `SecretsProviderOptions.encryption`

Optional `StateEncryption` codec used to decrypt `EncryptedEnvelope` entries on demand.

### `SecretsProviderOptions.fallback`

Optional fallback `ConfigProvider` consulted when a key is missing in both stage and defaults.

### `SecretsProviderOptions.prefix`

Optional namespace prefix applied via `ConfigProvider.nested`.

### `makeSecretsConfigProvider`

Create a stage-aware Effect `ConfigProvider` resolving keys from
`secrets.stages[stage]` -> `secrets.defaults` -> optional `fallback` provider,
decrypting any `EncryptedEnvelope` values lazily on read.

### `makeSecretsLayer`

Layer installing the stage-aware `Secrets` `ConfigProvider` as the active config source.

### `makeSecretsLayerAdd`

Layer adding the stage-aware `Secrets` `ConfigProvider` as a fallback behind existing providers.

### `Secrets`

Stage-aware composable `Secrets` namespace helper built on Effect `Config` / `ConfigProvider`.

### `isStoredInOldForm`

Type guard re-export helper checking whether a row carries `storedInOldForm`.

## [src/events.ts](src/events.ts)

Typed Effect Schema event stream emitted during `plan`, `apply`, and `drift`,
plus failure-message extraction and test/actor event collection helpers.

### `makeCollectingEventSink`

Build an in-memory `EventSink` that records every emitted `ReconcileEvent` in order.

### `formatFailureMessage`

Extract a concise human-readable failure message from an Effect `Cause` or raw error value.

## [src/fqn.ts](src/fqn.ts)

### `FQN`

Fully Qualified Names (FQNs), namespace hierarchy, and deterministic Tarjan SCC
cycle detection for the Norn declarative reconciler graph.

### `makeNamespace`

Build a hierarchical namespace chain from path segments (e.g. `["billing", "eu"]`).

### `namespaceSegments`

Flatten a `NamespaceNode` chain into ordered root-to-leaf path segments.

### `formatFqn`

Format a namespace chain and logical resource ID into a canonical `/`-delimited FQN.

### `parseFqn`

Split a canonical FQN into its namespace chain and trailing logical ID.

### `findCycles`

Compute all non-trivial strongly connected components (cycles, including self-loops)
in a directed graph `node -> upstream dependencies` using Tarjan's algorithm.

Returns a map from every node that belongs to a cycle to the full set of nodes in its SCC.

### `findCycleMembers`

Return the flat set of all nodes that participate in any directed cycle.

### `sameStringSet`

Return true iff two string arrays contain the exact same set of elements.

## [src/index.ts](src/index.ts)

`@norn/reconcile` — Effect-native declarative resource reconciler core for Norn.

## [src/output.ts](src/output.ts)

Lazy `Output<A>` expression graph for cross-resource dependencies, proxy-based
attribute chaining, template interpolation, dynamic `flatMap`, plan-time memoized
`effectOutput` (`ArtifactStore`), cross-stack `stackOutputRef`, external `lookupOutput`,
stable-attribute propagation, partial precreate evaluation, and persisted reference
tracking for drift repair.

### `RecordedRef.attr`

Path inside the upstream resource's `attr` object (empty when computed/root).

### `RecordedRef.path`

Path inside the consumer's `props` or `binding.data` where the value lives.

### `RecordedRef.computed`

True when derived through `map` / `all` / `flatMap` / `effect` and therefore cannot be patched without re-running the program.

### `makeArtifactStore`

Create a concurrency-safe per-deploy `ArtifactStore` memo.
Concurrent calls with the same key deduplicate on an in-flight `Deferred` so
expensive build/hash/lookup effects execute at most once per deploy.

### `ResourceExpr.stables`

Concrete attributes proven stable across an update/force-reconcile.

### `RefExpr.bound`

Bound to a resource declared in the same stack during Phase 1 of planning.

### `EffectExpr.cacheKey`

Deterministic cache prefix combined with canonical base input hash in `ArtifactStore`.

### `Input`

Either a concrete value `A` or a lazy `OutputExpr<A>`.

### `unwrapOutputExpr`

Unwrap an `outputProxy`-wrapped expression back to its underlying plain `OutputExpr`.

### `outputProxy`

Wrap any `OutputExpr<A>` in a lazy property-chaining Proxy so `db.id` or
`db.endpoint.host` constructs nested `PropExpr` nodes without losing `OutputExpr` identity.

### `interpolate`

Tagged template helper composing concrete values and lazy `OutputExpr`s into
a single string `OutputExpr<string>` (e.g. ``interpolate`https://${host}/api` ``).

### `effectOutput`

Plan-time Effect expression memoized per deploy in `ArtifactStore`.
Runs once per `(cacheKey)` across plan passes and apply.

### `mapEffectOutput`

Reactive Effect expression that depends on an upstream `OutputExpr<I>` and memoizes
results per `(cacheKey, hashInput(resolvedInput))` in `ArtifactStore`.

### `stackOutputRef`

Reference the persisted stack output (`stateStore.getOutput`) of another stack/stage.

### `lookupOutput`

Read-only external resource lookup resolved via `provider.lookup(query)`.
Fails with `LookupOfManagedResourceError` if the looked-up physical resource
is already managed by a persisted state row in the current stack/stage.

### `effectExprCacheKey`

Compute the deterministic `ArtifactStore` cache key for an `EffectExpr` and its resolved input.

### `matchesManagedResourceAttr`

Determine whether a read-only `lookup` result refers to the same physical resource
as an existing managed row's persisted `attr`.

### `isResolved`

Returns true iff no unresolved `OutputExpr` leaves remain anywhere in `value`.

### `collectUpstream`

Collect all upstream resource/action FQNs referenced by `OutputExpr` leaves in `value`.

### `collectRefs`

Collect all `RefExpr` nodes anywhere inside `value`.

### `rebindSameStackRefs`

Rebind matching same-stack `RefExpr` nodes in `value` to declared resources.

### `collectReferences`

Extract all direct and computed upstream references inside a declaration tree.

### `getIn`

Read a nested property path from an object/array; returns `undefined` if missing.

### `setIn`

Immutably patch a nested property path inside an object/array.

### `evaluateOutputs`

Evaluate every pure `OutputExpr` in `value` using `outputs`.
Returns `{ ok: true, value }` or `{ ok: false, missingFqn }` without throwing.

### `evaluateAvailable`

Partially evaluate `OutputExpr` leaves whose upstreams are already present in `outputs`,
leaving unavailable references intact (used for cycle `precreate` props).

### `materializeStableRefs`

Lossy diff-only projection that replaces any `ResourceExpr` carrying `.stables`
(and `PropExpr` / `ApplyExpr` / `FlatMapExpr` reading solely those stables) with
concrete values so `provider.diff` and `havePropsChanged` see stable identities
without leaking them into persisted `applyProps`.

## [src/plan.ts](src/plan.ts)

Declarative planner (`makePlan` and `makeDestroyPlan`):
resolves same-stack refs, FQN renames/shifts, dependency graphs, cycle settlement,
stable-attribute propagation, cold/interrupted adoption probes, provider-mode switches,
orphan detection, and pre-apply `RemovalPolicy.protect` enforcement — strictly read-only.

### `PlanOptions.force`

Force re-reconciliation of all resources & actions even when diff is noop.

### `PlanOptions.include`

Filtered selection: include only these FQNs (plus transitive dependencies).

### `PlanOptions.exclude`

Filtered selection: exclude these FQNs (unless pulled in as a transitive dependency).

### `PlanOptions.demandRemoteCredentials`

Optional credential pre-flight check invoked for live resources during local dev runs.

### `Plan.artifactStore`

Per-deploy memo store shared between `makePlan` and `applyPlan` for `EffectExpr` and `LookupExpr`.

### `makePlan`

Compute an execution plan without mutating external infrastructure or persisted state.

### `makeDestroyPlan`

Compute a full-stack destroy plan. Filtered destroy (`include`/`exclude`) is always rejected.

## [src/policies.ts](src/policies.ts)

Resource lifecycle policies:
- Adoption & ownership (`Unowned`, `unownedUnlessPrevious`, `Unresolved`, `AdoptPolicy`)
- Removal protection (`RemovalPolicy`: `"destroy" | "retain" | "protect"`)
- FQN migration / rename history (`RenamePolicy`, `renamedFrom`)

### `UnownedValue`

Branded attributes indicating an existing physical resource not owned by this stack/stage.

### `Unowned`

Tag a `read` or `observe` result as belonging to someone else (or outside the current stack/stage).
The marker is non-enumerable so JSON serialization and `Object.keys` stay clean, while
`stripUnowned` creates a clean shallow copy without the symbol before persisting state.

### `isUnowned`

Type guard for an `Unowned(...)`-branded provider observation.

### `stripUnowned`

Strip the `Unowned` brand before storing attributes in state or returning them to callers.

### `unownedUnlessPrevious`

Mark an observed resource as `Unowned` unless its identity matches `previous`
(the prior generation's attributes during a delete-first replacement reusing its own identity).

### `UnresolvedMarker`

Sentinel returned by `provider.observe` when the resource identity depends on unresolved outputs.

### `isUnresolved`

Type guard for the `Unresolved` observation sentinel.

### `OwnedBySomeoneElse`

Raised when a physical resource exists, is marked `Unowned`, and adoption is not enabled.

### `UnverifiableReplacement`

Raised before deleting the old generation of a delete-first replacement in a cycle
when the replacement's target identity is still unresolved and adoption is disabled.

### `UnresolvedIdentity`

Raised when an operation needs a concrete physical identity that is still unresolved.

### `UnresolvedObservation`

Defect raised when `provider.observe` returns `Unresolved` despite all props being resolved.

### `AdoptPolicy`

Stack-wide adoption default service (`adopt: true` enables taking over `Unowned` resources).

### `ProtectedResource`

Raised at plan time before any cloud mutation when a `RemovalPolicy: "protect"` resource
would be deleted, replaced, or overwritten by an action.

### `isProtectedState`

Returns true if the state row carries `removalPolicy: "protect"` either directly
or on its pre-update baseline (`status === "updating"`).

### `FormerFqn`

A former resource identity: either namespace-relative logical ID or absolute `{ fqn }`.

### `renamedFrom`

Build a rename history list from one or more former logical IDs or absolute `{ fqn }` refs.

### `resolveFormerFqns`

Resolve namespace-relative and absolute `FormerFqn` entries to deduplicated canonical FQNs.

### `omitRenamePolicy`

Strip policy-only `renamedFrom` key from a resource props bag before diffing or persistence.

## [src/provider.ts](src/provider.ts)

Resource provider contract, dual-mode (`local` / `live`) routing, legacy alias resolution,
and `ProviderRegistry` Effect service.

### `MissingProviderError`

Raised at plan time when a persisted state row references a resource type with no
registered provider (or alias). Refuses to proceed so physical resources are never stranded.

### `DeleteInProgress`

A started deletion that the external provider cannot finish synchronously.
During replacement GC, the old generation stays in state and is retried on the next apply;
during explicit destroy or orphan delete, this fails the operation.

### `LookupOfManagedResourceError`

Raised when a read-only `lookup` targets a resource already managed by this stack.

### `DiffInput.force`

True when `--force` is active so providers can still emit stable attributes on NoopDiff.

### `ReconcileInput.olds`

`undefined` on initial create, post-adoption reconcile, and replacement create.

### `ReconcileInput.output`

Prior live attributes (`undefined` on fresh create; precreate stub or observed attr otherwise).

### `ReconcileInput.protected`

True when the resource carries `RemovalPolicy: "protect"`.

### `ProviderService.type`

Canonical resource type string (e.g. `"polar:product"`, `"cloudflare:r2-bucket"`).

### `ProviderService.aliases`

Legacy type names migrated seamlessly to this provider without replacing physical resources.

### `ProviderService.version`

Schema/provider version stamped onto persisted state rows.

### `ProviderService.stables`

Attribute keys guaranteed stable across updates unless overridden by `diff.stables`.

### `ProviderService.modes`

Dual-mode variants (`local` emulator vs `live` cloud); omitted for mode-agnostic providers.

### `resolveProviderForMode`

Resolve a concrete provider variant for `mode` (or the registration itself if mode-agnostic).

### `makeProviderRegistry`

Build a `ProviderRegistry` from a list of providers (supporting canonical types and `aliases`).

### `ProviderRegistryLayer`

Provide a `ProviderRegistry` Layer from a list of typed providers.

### `defineProvider`

Helper to define a strongly-typed `ProviderService` widened cleanly to `AnyProviderService`.

## [src/retry.ts](src/retry.ts)

Transient provider error retry policy compatible with `@distilled.cloud/error`
metadata (`categories` and `retryable`) without requiring a runtime dependency
on any provider SDK.

### `DeployRetryOptions.baseDelayMs`

Base exponential delay in milliseconds (default: 250ms).

### `DeployRetryOptions.maxDelayMs`

Maximum exponential delay before Retry-After override (default: 5000ms).

### `DeployRetryOptions.throttleFloorMs`

Minimum delay floor for throttled errors (default: 500ms).

### `DeployRetryOptions.jitterMs`

Upper bound for uniform jitter in milliseconds (default: 50ms).

### `DeployRetryOptions.maxRetries`

Maximum retry attempts after the initial call (default: 8).

### `DeployRetryOptions.maxRetryAfterMs`

Cap for explicit `Retry-After` hints in milliseconds (default: 60000ms).

### `DeployRetryOptions.onRetry`

Optional hook invoked right before sleeping for a retry attempt.

### `classifyRetryableError`

Inspect an error for `@distilled.cloud/error/categories`, `@distilled.cloud/error/retryable`,
or standard HTTP/transport status codes to determine retryability and backoff hints.

### `computeRetryDelayMs`

Compute deterministic-given-jitter retry delay in milliseconds for 0-based `attempt`.

### `withDeployRetry`

Wrap a provider lifecycle Effect with transient retry + exponential backoff + Retry-After support.
Uses Effect's `Random` and `Effect.sleep` (TestClock & `Random.withSeed` friendly).

## [src/state.ts](src/state.ts)

7-state crash-safe resource state machine (`creating`, `created`, `updating`, `updated`,
`deleting`, `replacing`, `replaced`), action state (`running`, `ran`), `StateStore`
Effect service, `StateAccess` read-only enforcement, and `InMemoryStateStore`.

### `ResourceStateBase.instanceId`

Stable across creates/updates/renames; rotates ONLY on replacement.

### `ResourceStateBase.adoptionBlocked`

Set when a resource reuses a former FQN whose previous row was migrated elsewhere.

### `ResourceStateBase.propsIncomplete`

True when `attr === undefined` and persisted props still had unresolved non-Effect refs.

### `ResourceStateBase.providerMode`

Concrete provider mode stamped on dual-mode providers (`undefined` for mode-agnostic).

### `ResourceStateBase.refs`

Persisted upstream reference paths used by `Drift` to patch recreated references.

### `ResourceStateBase.storedInOldForm`

Transient flag set on read when persisted secret encoding differs from active `StateEncryption`.

### `ActionStateBase.storedInOldForm`

Transient flag set on read when persisted secret encoding differs from active `StateEncryption`.

### `stampedMode`

Infer the concrete mode stamped on a resource row (legacy unstamped rows infer from `dev:`).

### `hasModeSwitched`

True iff a dual-mode provider's desired mode differs from the persisted row's stamped mode.

### `collectOldChain`

Walk the `.old` replacement chain starting at `state`, returning oldest-last order.

### `collectDownstreamAcrossChain`

Union `downstream` across a resource and every generation in its `.old` chain.

### `collectResourceAttrsAcrossChain`

Collect every persisted attribute snapshot across a resource row, its `updating.old`
baseline, and every generation in its `replacing`/`replaced` `.old` chain.

### `nextOldGeneration`

Pick the newest old generation in a `replacing` or `replaced` row whose `instanceId`
is not already in `inProgress` (from an earlier `DeleteInProgress`).

### `withoutGeneration`

Remove the generation matching `targetInstanceId` from a `replacing`/`replaced` `.old` chain.
When the last old generation is removed, collapses `replaced -> created` and `replacing -> creating`.

### `generateInstanceId`

Generate a deterministic-under-`Random.withSeed` 128-bit hex instance ID.

### `generateDistinctInstanceId`

Generate a fresh instance ID guaranteed distinct from every ID in `avoid`.

### `assertWritable`

Guard helper for StateStore implementations to enforce `StateAccess === "read-only"`.

### `makeInMemoryStateStore`

Create an isolated in-memory `StateStore` with full `StateAccess` read-only enforcement.

## [src/testing.ts](src/testing.ts)

Provider integration test harness for `@norn/reconcile`:
- `makeWorktreeStageName`: collision-free worktree-safe stage naming
- `withScratchStack`: durable per-test scratch stack with per-scratch `Semaphore`
  preventing timeout/teardown races and guaranteed `Effect.ensuring(destroy)` cleanup
- `createTestHarness`: batteries-included harness wiring state store, encryption,
  provider registry, event collection, scratch stacks, and crash simulation
- `makeFaultInjectingStateStore` & `simulateCheckpointCrashes`: deterministic
  fault-injection crash & recovery simulator across every `ResourceState` checkpoint transition

### `WorktreeStageNameOptions.worktree`

Worktree path, branch, or checkout identifier hashed into the stage name.

### `WorktreeStageNameOptions.testName`

Test or scenario name sanitized into the stage slug.

### `WorktreeStageNameOptions.nonce`

Optional explicit nonce (when omitted, generated via Effect `Random`).

### `WorktreeStageNameOptions.maxLength`

Maximum total stage name length (default: 48).

### `makeWorktreeStageName`

Generate a DNS/cloud-safe, worktree-isolated scratch stage name using Effect's `Random`
(deterministic under `Random.withSeed`) and a SHA-256 worktree hash.

### `ScratchStackOptions.stage`

Explicit stage name; when omitted, generated via `makeWorktreeStageName`.

### `ScratchStackOptions.autoDestroy`

Automatically destroy any remaining rows on exit (default: true).

### `ScratchStackOptions.applyOptions`

Default `ApplyOptions` forwarded to `apply` and teardown `destroy`.

### `ScratchStackOptions.onTeardownError`

Optional observer invoked if teardown destroy encounters an error during a failing test.

### `ScratchStackHandle.plan`

Read-only plan without acquiring the mutation semaphore.

### `ScratchStackHandle.apply`

Serialized `plan + apply` protected by the per-scratch semaphore.

### `ScratchStackHandle.applySpec`

Serialized `apply` accepting a pre-built `StackSpec` (e.g. from `defineStack`).

### `ScratchStackHandle.destroy`

Serialized full-stack destroy protected by the per-scratch semaphore.

### `ScratchStackHandle.detectDrift`

Read-only drift detection on the scratch stack.

### `ScratchStackHandle.repairDrift`

Serialized drift repair protected by the per-scratch semaphore.

### `ScratchStackHandle.snapshot`

Snapshot every persisted row currently stored in this scratch stack.

### `ScratchStackHandle.destroyed`

True once the teardown finalizer has run.

### `withScratchStack`

Execute `body` with an isolated, durable per-test scratch stack:
- Uses a per-scratch `Semaphore(1)` to serialize mutating operations and prevent
  timeout/interruption teardown races.
- Guarantees teardown `destroy` via `Effect.ensuring` whenever rows remain in state.

### `FaultInjectionPolicy.atSeq`

Inject crash at this 1-based write sequence number.

### `FaultInjectionPolicy.onStatus`

Inject crash when a write matches this status (paired with optional `fqn` & 1-based `occurrence`).

### `FaultInjectionPolicy.phase`

Crash before persisting the checkpoint or immediately after persisting it (default: `"after-write"`).

### `makeFaultInjectingStateStore`

Wrap a `StateStore` to trace every checkpoint write/delete and deterministically inject
`SimulatedCrashError` before or after any targeted checkpoint transition.

### `SimulateCheckpointCrashesOptions.createEnv`

Create a fresh isolated provider environment for each simulation run (baseline + every crash point).

### `SimulateCheckpointCrashesOptions.setup`

Optional setup executed BEFORE fault injection begins (e.g. initial create before testing update/replace/destroy).

### `SimulateCheckpointCrashesOptions.operation`

The target `plan + apply` (or destroy) step to crash at every checkpoint and then recover by re-running.

### `SimulateCheckpointCrashesOptions.phases`

Phases to simulate at each checkpoint (default: `["after-write"]`).

### `SimulateCheckpointCrashesOptions.verify`

Optional custom assertion invoked after each recovery run.

### `simulateCheckpointCrashes`

Exhaustively simulate deterministic crashes across EVERY recorded `ResourceState`
checkpoint transition (`creating`, `created`, `updating`, `updated`, `replacing`,
`replaced`, `deleting`, `deleted`) and verify crash-safe convergence on re-run.

### `createTestHarness`

Create a self-contained provider integration test harness combining an in-memory
`StateStore` (optionally wrapped in `StateEncryption`), `ProviderRegistry`,
collecting `EventSink`, and pre-wired `withScratchStack`.
