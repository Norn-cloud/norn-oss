# @norn/sdk reference

[`client.ts`](#srcclientts) · [`documents.ts`](#srcdocumentsts) · [`effect-bridge.ts`](#srceffect-bridgets) · [`effect.ts`](#srceffectts) · [`exact-json.ts`](#srcexact-jsonts) · [`index.ts`](#srcindexts) · [`live.ts`](#srclivets) · [`norn1.ts`](#srcnorn1ts) · [`perform.ts`](#srcperformts) · [`resources.ts`](#srcresourcests) · [`scenarios.ts`](#srcscenariosts) · [`session.ts`](#srcsessionts) · [`shapes.ts`](#srcshapests) · [`telemetry.ts`](#srctelemetryts)

## [src/client.ts](src/client.ts)

The generic governed-action client: the catalog a cell offers this caller, and one call.
It knows the wire contract and nothing about any domain; `norn codegen --ts` emits the
`ActionMap` that types a client for one admitted definition set. Wire shapes come from the
generated OpenAPI projection (`Schemas[...]`), so they never drift from `norn_api`.

  GET  /v1/actions?orgId&environmentId[&objectKind=T[&objectId=I]]
       200 NornActionCatalog { definitionsVersion, items }: only what this caller may call.
  POST /v1/actions/{actionId}?orgId&environmentId[&version=N]   (norn_api::actions)
       body ActionRequest { input, idempotencyKey, trace? }
       200 ActionReceipt; 202 PendingAction (APPROVAL-1); otherwise Refusal@2, among them
       409 `defs.stale` when the pinned definitions version is no longer active.
  A 404 means the cell does not serve the route; so does the 503 a deployment with no host
  bound answers (`NO_HOST_ERROR`). Any other 503 that is not a Refusal@2 (a gateway's page while
  the host restarts) is a cell that did not answer, never "not served". A 503 that is a Refusal@2
  (`action.receipts_unconfigured`, say) is that refusal.
  A visibility or permission refusal is the one opaque 403 `authz.denied`. The guarantee is not
  universal: a caller the host lets call any action and that pins a stale `version` gets 409
  `defs.stale` for a known action but 403 `authz.denied` for an unknown one, until action-level
  host authorization closes that gap.

The client never validates input and never retries on its own. A call's idempotency key
belongs to one user intent: mint it once (`createIntentKey`) and send the same key on every
retry of that intent. It is never derived from the payload, so two deliberate identical
submissions stay two calls. There is no mock mode; `norn dev` serves the real routes locally.

Any other route of the contract is read and written through `get`, `post`, `put`, `delete` and `download`,
typed by the generated `paths`: a route, its path parameters, query, body and success document
come from `norn openapi`, so a server field change is a compile error in every caller. A
document keeps protocol numbers numeric and runtime numbers exact. A route's
Refusal@2 is its `refused` arm, a 404 one included (a record the route does not hold), except
`route.not_found`: like a 404 that is no refusal, and the deployment's no-host 503, the route is
not served (`NornUnavailable` with `notServed`). A success whose body is not a JSON document
(empty, unless the route declares that success without content, or not an object or array) is
`NornUnexpectedResponse`.

### `Immutable`

A wire document as a reader holds it: nothing in it is changed after it arrives.

### `ActionContract`

One action's typed contract, as `norn codegen --ts` emits it: exact decimals are strings.

### `ActionMapShape`

Action id → contract. Generated maps satisfy it; `UntypedActions` admits any id.

### `ObjectMapShape`

Object type id → its stored fields.

### `UntypedActions`

A client with no generated map: any action id, any JSON object input.

### `NornDefinitions`

The interface emitted by `norn codegen --ts`.

### `ActionId`

The action ids of a map.

### `ActionInput`

What action `A` takes.

### `ActionOutput`

The output contract action `A` declares.

### `ObjectFields`

The stored fields of object type `T`.

### `ActionSummary`

One catalog item, as the cell serves it.

### `ActionReceipt`

A committed (or replayed) call.

### `PendingDecision`

An approval-gated call: nothing is committed until a decider settles it.

### `Diagnostic`

One finding of a refusal, at its pointer into the request body (`/input/lines/0/quantity`), if any.

### `Refusal`

A Refusal@2 as read: the whole envelope the contract requires (`conforms("Refusal")`), with each
finding's pointer lifted out of its span and a `null` reason omitted.

### `CallResult`

What the cell answered one call with. Exactly three arms; anything else throws `NornUnavailable`
(or `NornUnexpectedResponse`), whose `outcome` says whether the request may have been applied.

### `ActionCatalog`

A catalog read. `stale` is this client's own check, not the cell's answer: the catalog was served
from another definitions version than the one the client pins, so none of it is trusted.

### `NO_HOST_ERROR`

What a Norn deployment with no host bound answers every cell route with: a 503 whose JSON body
is `{ "error": NO_HOST_ERROR }` (Studio's Worker). The route is not served there, and no retry
changes that. Any other 503 that is not a Refusal@2 is a cell that did not answer.

### `NornUnavailable`

The cell did not answer with a document this client can read: no receipt, decision or refusal.
`notServed`: the route is not served (a 404, or the deployment's no-host 503, `NO_HOST_ERROR`);
any other status, a gateway's 503 included, is a cell that did not answer, so a read may be
repeated. `status` 0: no answer arrived, or it broke off while it was read (see `cause`).

`outcome` says what is known of this HTTP request, and of no earlier one. `not-applied` only for
a 404: the route does not exist, so this request did nothing. It says nothing of an earlier
attempt of the same intent whose answer was lost: that one may still have been applied. Otherwise it is `unknown`: the request may have reached the cell and
been applied before its answer was lost or garbled. Retry a write with its original idempotency
key, never a fresh one, so the cell replays it instead of applying it twice; a read can simply
be repeated.

### `NornUnavailable.constructor`

`options.notServed` defaults to a 404; the client sets it for the no-host 503, which it tells by its body (`answeredUnavailable`).

### `NornUnexpectedResponse`

A success status (2xx) whose document is not the one the contract declares: the cell said it
succeeded, so for a write the outcome is unknown, never failed. Retry with the original key.

### `decodeJson`

A fresh idempotency key for one user intent: a random UUID, well inside the cell's 256-byte bound.

### `parsed`

The parsed body, or null when the text is not JSON.

### `answeredUnavailable`

A non-2xx answer that is no refusal, as `NornUnavailable`: not served for a 404, or for the 503
a deployment with no host bound answers (`NO_HOST_ERROR`); any other (a gateway's 503 page, a
502) is a cell that did not answer.

### `readRefusal`

Read a Refusal@2 body: null unless it is the whole envelope the contract requires
(`format: "norn/refusal@2"`, code, category, message, explanation, retryable, reason, and
well-formed findings), since anything less (a gateway's `{ code, message }`, a truncated body) is
not the cell's answer and the request behind it may have been applied.

### `refusalOf`

[`readRefusal`](#readrefusal) over a body already read: `body` as `JSON.parse` reads it, `exact` the same body as `parseExactJson` does.

### `routeRefusalOf`

A route's non-2xx answer read as its refusal: a Refusal@2, a 404 one included (a record the
route does not hold), except the cell's `route.not_found`, which says the route is not served.
Null for anything else. Both transports apply this one check: a route's HTTP answer, and an
answer the cell pushes over the live socket (`body` and `exact` as `refusalOf` takes them).

### `Operation`

The generated operation behind `route` and `method`.

### `SuccessMedia`

The media types a route answers with when it succeeds.

### `ServesFile`

Whether `O` answers a success with something other than a JSON document (a Parquet export, …).

### `GetRoute`

Every route whose GET answers with a JSON document (or nothing): what `get` reads.

### `PostRoute`

Every route whose POST answers with a JSON document (or nothing): what `post` calls.

### `FileRoute`

Every route whose GET answers with a file (`application/vnd.apache.parquet`, …): what `download` reads.

### `FILE_MEDIA`

The media types each file route declares for its success: `download` accepts an answer only in
one of these. The compiler holds the table to the contract both ways: every file route is
listed, with every media type it declares and no other.

### `EmptySuccess`

The success statuses `O` declares without content (a `202` to a notification).

### `EMPTY_SUCCESS`

The successes each route declares without content: only these may answer with an empty body,
which the route methods return as `document: undefined`. Any other empty success is
`NornUnexpectedResponse`, never an undefined document typed as the route's. The compiler holds
the table to the contract both ways, as it does `FILE_MEDIA`.

### `RouteCall`

What one route call takes: its path parameters, query (never the scope: the client names it), body, and an abort signal.

### `RouteArgs`

`[call]`, optional when the route needs nothing.

### `Success`

The document a route answers with when it succeeds (a union when it has several successes).

### `RouteResult`

What a route answered: its document, read exactly, or its refusal. Anything else throws `NornUnavailable`.

### `FileResult`

What a file route answered: the file in a media type the route declares, never decoded, or its refusal.

### `fillRoute`

`route` with its `{name}` segments filled, each percent-encoded. One linear pass, no pattern.

### `mediaOf`

The media type `contentType` names, parameters such as `charset` aside.

### `readsAsJson`

Whether a success of `contentType` may be read as a JSON document: JSON, text, or no type. A file's media type never is.

### `NornClientOptions.baseUrl`

Prefix of every route (`https://cell.example`, `/api/host`); default none.

### `NornClientOptions.scope`

The org and environment every request names; never inferred.

### `NornClientOptions.definitionsVersion`

The cell definitions version this client was built against. Each call pins it (`version=N`),
so a cell that has since installed other definitions refuses with 409 `defs.stale`; a catalog
served from another version reads as `stale`. Read it from a catalog with `pinned(version)`.

### `NornClientOptions.headers`

Extra headers on every request (an `authorization` bearer).

### `CallOptions.idempotencyKey`

The intent's key: the same value on every retry of one intent, a new one for a new intent.

### `CallOptions.definitionsVersion`

Pin this call to a definitions version (overrides the client's).

### `CallOptions.trace`

W3C-style trace context the cell records with the call.

### `Intent`

One user intent: its body and key are fixed, so `send` may be repeated after a lost answer.

### `Intent.input`

The `input` member's JSON text, exactly as sent.

### `NornClient.pinned`

This client pinned to `version` (a catalog's `definitionsVersion`, say).

### `NornClient.call`

Call `actionId` with typed `input` under the intent's key.

### `NornClient.callEncoded`

Call with `input` already encoded as JSON text (a form that keeps exact digits as typed).

### `NornClient.intent`

Fix one intent (body and a fresh key) to send, and resend, as one call.

### `NornClient.get`

Read a route that answers with a JSON document.

### `NornClient.post`

Call a route that answers with a JSON document (or nothing).

### `NornClient.download`

Read a route that answers with a file (an export): its bytes, never decoded as JSON.

### `NornClient.path`

The scoped path a GET of `route` asks, without the base URL: what a live subscription names.

### `Query`

A request's own query members, in order (the scope is added before them).

### `LooseCall`

A route call as the client reads it, past its types.

### `routeOf`

A call's route and query members, in order; absent members are left out and a list repeats its key. The scope is never the call's.

### `scoped`

`path` with the scope, then its own query members: every request names the client's scope.

### `exchange`

One request. A signal aborted before the request is sent throws its abort as is: nothing was
sent. Once `fetch` is called, a write (`write`, a POST that may change the cell) that gets no
readable answer may have been applied, whatever went wrong (the network, the body stream, the
caller's abort, the host's own fetch): `NornUnavailable` with outcome `unknown`, the original
error as its `cause`. A read's lost answer (`TypeError`) is `NornUnavailable` too; a read's
abort or host error passes through as is.

### `refusalOrThrow`

A non-2xx answer: its refusal, else the route is not served (a 404, the no-host 503) or the cell did not answer.

### `routeRefusal`

A route's non-2xx answer: its refusal (`routeRefusalOf`), else the route is not served (a 404, the no-host 503) or the cell did not answer.

## [src/documents.ts](src/documents.ts)

### `ExactValue`

The representation of an exact runtime value, including any nested numeric tokens.

### `ExactDocument`

A read-only route document. Protocol numbers stay numeric; exact decimals keep their digits.

## [src/effect-bridge.ts](src/effect-bridge.ts)

The legacy structural adapter and the shared implementation behind
the native Effect v4 entry point.

### `NornRefusalError`

Tagged error raised in the Effect failure channel when the cell returns a `Refusal@2`.

### `NornPendingError`

Tagged error raised by `callReceipt` when an approval gate parks the call as `pending`.

### `EffectAdapter`

The operations shared by the structural adapter and the native Effect entry point.

## [src/effect.ts](src/effect.ts)

### `createEffectNornClient`

Lift SDK calls into Effect with tagged refusals and interruption through the request signal.

## [src/exact-json.ts](src/exact-json.ts)

### `ExactJson`

JSON text read with every number kept as its exact source token (a string), never a binary64
`number`: the cell's runtime values are exact decimals (`norn_ir::RuntimeValue`), and
`JSON.parse` rounds `9007199254740993` and drops the scale of `12.500`. Pure TypeScript, so it
reads the same in every engine. Strings are decoded by `JSON.parse` on their own token; objects
own every member (a `__proto__` key is a member, not a prototype). Anything that is not JSON
(RFC 8259) returns `undefined`.

### `readJson`

Decode numbers using their position in the wire document.

### `string`

One string token, scanned in one pass (no regex backtracking): its raw text, quotes included.

## [src/index.ts](src/index.ts)

### Governed actions and HTTP routes

The generic governed-action client, and typed reads and writes of any route of the contract.

### Scenarios

Scenarios: copy-on-write forks of the live cell under the live rules.

### Exact JSON

Exact JSON: numbers kept as their source text.

### Live reads

The live-read client (`norn.live.v1`).

### Performer

Single durable `perform` worker boundary (`norn.function/v1`).

### Effect integration

Zero-dependency Effect v4 client & live-stream bridge.

### Sessions and collaboration

Universal governed `SessionActor` client (`norn.session.v1`) and Loro CRDT adapter.

### Telemetry

Pluggable, strictly IFC-safe telemetry sinks (`PostHogSink`, `NornEventSink`, `NoopTelemetrySink`).

## [src/live.ts](src/live.ts)

### `LiveClientMessage`

A frame a client sends: `subscribe` or `unsubscribe`.

### `LiveServerMessage`

A frame the cell sends: `snapshot` or `refused`.

### `LiveSnapshot.exact`

`body` with every number as its JSON source text, as `parseExactJson` reads it.

### `LiveSnapshot.refusal`

When `status` is no success and `body` is the route's Refusal@2: that refusal, checked as a route's HTTP answer is (`routeRefusalOf`).

### `LiveSubscribeOptions.onRefused`

Called when the cell refuses this subscription (`{"type":"refused",...}`).

### `SocketLike`

The slice of the browser WebSocket the client uses (tests pass their own).

### `LiveOptions.url`

The socket URL, read at every (re)connect.

### `LiveOptions.onRefused`

Called on any protocol `refused` frame, including frames with `id: null`.

### `LIVE_UNAVAILABLE`

Told to every subscriber once the client gives up reconnecting (and to any that subscribes after):
the cell's answers are no longer followed, so a view must say its numbers are the last read and
offer to read again, never keep showing them as live.

### `MAX_MESSAGE`

The cell closes a socket with 1009 on any client frame larger than 4096 bytes.

### `LiveClient.snapshot`

The cell's last answer for `path`, if one arrived.

### `LiveClient.refusal`

The cell's refusal for `path`, if this subscription was refused.

### `LiveClient.subscribe`

Listen to `path`; the last answer or refusal, if any, is delivered at once. Returns the unsubscribe.

### `liveSubscriptionIterable`

Turns a `LiveClient` subscription into an `AsyncIterable<LiveStreamItem>` with
clean unsubscribe on `return()` / abort — directly consumable by `for await`
or `Stream.fromAsyncIterable(...)` in Effect v4.

## [src/norn1.ts](src/norn1.ts)

### `canonicalJson`

Norn1 canonical JSON, as used by norn-canonical for the output-manifest commitment.

## [src/perform.ts](src/perform.ts)

### `OUTPUT_MANIFEST_DOMAIN`

Domain separator of `norn_ir::function::output_manifest_digest`.

### `MAX_RECEIPT_SUMMARY_BYTES`

Maximum canonical UTF-8 byte length of a `SuccessOutcome.summary` (32 KiB).

### `Digest`

Content digest (`sha256:<64 lower-case hex>`).

### `RuntimeValue`

Scalar runtime values allowed in `FunctionInvocation.inputs` and `summary`.

### `RuntimeObject`

Closed record of runtime values (`RuntimeObject` in `norn-ir`).

### `FunctionInvocationEnvelope`

Dispatched `norn.function/v1` invocation delivered from a cell's outbox.

### `FunctionInvocationEnvelope.dispatch`

Invocation content digest (`FunctionInvocation::content_digest`).

### `FunctionInvocationEnvelope.manifest`

Immutable FunctionManifest digest.

### `FunctionInvocationEnvelope.inputIdentity`

Immutable input-identity digest (`FunctionInvocation::input_identity`).

### `FunctionInvocationEnvelope.dependencyToken`

Dependency-token digest (`RelevantStateToken::digest`).

### `FunctionOutcome`

Wire-identical encoding of `norn_ir::function::FunctionOutcome`.

### `FunctionReceipt`

Wire-identical encoding of `norn_ir::function::FunctionReceipt`.

### `PerformerContext`

Context passed to a performer function; `operationId` is the stable idempotency key.

### `PerformerReturn`

Performer return value: either a plain summary object or explicit outputs + summary.

### `PerformerError`

Terminal domain failure thrown by a performer (becomes `FunctionOutcome.failure`).
Any other thrown error is treated as a transient crash so the cell's durable
alarm retries the invocation with the same `operationId`.

### `EffectExitLike`

Structural Effect v4 Exit shape (zero runtime dependency on `effect`).

### `EffectRuntimeLike`

Structural Effect v4 Runtime / ManagedRuntime shape (`runPromiseExit`).

### `EffectLike`

Structural Effect v4 Effect shape (zero runtime dependency on `effect`).

### `isWellFormedDigest`

Returns whether `value` is a well-formed `sha256:<64 hex>` digest.

### `computeOutputManifestDigest`

Computes `norn_ir::function::output_manifest_digest` using WebCrypto SHA-256.

### `definePerformer`

Declares one plain async performer bound to its immutable `FunctionManifest` digest.

### `defineEffectPerformer`

Declares an Effect v4 performer without coupling `@norn/sdk` to a specific Effect
release. Tagged Effect failures (`Fail`) map to `FunctionOutcome.failure`;
interruptions map to `cancelled`; unexpected defects stay retryable crashes.

### `createPerformerRegistry`

Creates the single durable dispatcher for a set of performers.
Every invocation goes through the same world, manifest, deadline, and receipt
contract; there is no ephemeral/non-durable execution mode.

## [src/resources.ts](src/resources.ts)

### `ObjectFilter`

Scalar values use the wire grammar. The cell checks the operators allowed for each property.

### `objectRecord`

Project the generated object type onto the policy-shaped values in a wire record.

## [src/scenarios.ts](src/scenarios.ts)

Scenarios: copy-on-write forks of the live cell where governed actions run under the live rules
and never reach live (`norn_api::scenarios`). Every call goes through the server's own routes and
permission system; this module only names them.

  POST /v1/scenarios:fork                                  fork the live head as a named scenario
  GET  /v1/scenarios                                       the scenarios the caller may read
  GET  /v1/scenarios/{scenarioId}                          one scenario
  POST /v1/scenarios/{scenarioId}/actions/{actionId}       a governed action inside the scenario
  GET  /v1/scenarios/{scenarioId}/objects/{type}[/{id}]    reads inside the scenario
  GET  /v1/scenarios/{scenarioId}/questions/{q}/answer     a question answered inside the scenario
  GET  /v1/scenarios/{scenarioId}:diff                     records and metric deltas against live or another scenario
  POST /v1/scenarios/{scenarioId}:propose                  the scenario's calls as pending decisions on live
  POST /v1/scenarios/{scenarioId}:discard                  discard it

### `ForkOptions.atCommit`

The live commit count the caller observed; the fork refuses `scenario.stale_base` once live moved past it.

### `DiffOptions.against`

`live` (the default) or another scenario's id.

### `DiffOptions.questions`

Admitted questions to compare, at most 8.

### `Scenarios.call`

Call `actionId` inside the scenario under the intent's key, through the live action path.

### `scenarios`

The scenario routes of `client`'s cell, typed by the generated contract.

## [src/session.ts](src/session.ts)

Universal governed `SessionActor` TypeScript client (`norn.session.v1`), pluggable
CRDT adapter (`CrdtDocAdapter` + `createLoroAdapter` + `createMemoryCrdtAdapter`),
ephemeral presence, offline-first op queuing, and semantic checkpointing.

### `LoroDocLike`

Minimal duck-typed subset of `loro-crdt`'s `LoroDoc` for zero-dependency binding.

### `CrdtDocAdapter`

Pluggable client-side CRDT adapter compatible with Loro, Yjs, or custom drivers.

### `createLoroAdapter`

Bind a `loro-crdt` `LoroDoc` instance directly to `SessionClient`.

### `createMemoryCrdtAdapter`

Lightweight zero-dependency CRDT adapter wire-compatible with Rust `LoroWireDriver` (`NLR1`).

### `SessionClientOptions.capability`

Returns a fresh `CellActor`-minted signed session capability (`nses1...`).

### `SessionClient`

Governed WebSocket client for `SessionActor` (`norn.session.v1`):
handles capability auth, offline-first op queuing, presence broadcasting,
live revocation teardown, and pluggable IFC-safe telemetry.

### `SessionClient.sync`

Request a delta sync from `SessionActor` given a client state vector or stream sequence.

### `SessionClient.sendOp`

Submit a CRDT op, connector event, or stream chunk. Queues offline until `open`.

### `SessionClient.sendPresence`

Broadcast ephemeral RAM-only presence, cursor, or typing state.

### `SessionClient.checkpoint`

Request a semantic checkpoint from `SessionActor` to `CellActor`.

### `createSessionClient`

Create a governed `SessionClient` connected to a Rivet `SessionActor`.

### `CollaborativeBinding.pushUpdate`

Push a local binary CRDT update (queues offline automatically until authenticated).

### `CollaborativeBinding.requestSync`

Request delta sync using the CRDT document's current state vector.

### `CollaborativeBinding.checkpoint`

Commit a semantic checkpoint to `CellActor` with a stable idempotency key.

### `CollaborativeBinding.close`

Tear down the session socket cleanly.

### `createCollaborativeBinding`

Bind a `CrdtDocAdapter` (e.g. `createLoroAdapter(new LoroDoc())`) to a `SessionClient`
for offline-first collaborative sync + presence + semantic checkpointing.

## [src/shapes.ts](src/shapes.ts)

### `Check`

The documents the client returns as typed values, as the OpenAPI contract
(`sdks/openapi/norn-api.openapi.json`) declares them: every required and optional member, its
JSON type, and every constraint the contract states on it (string bounds and patterns, enums,
integer minimums, closed objects, unions). `test/shapes.test.ts` derives the same description
from the contract and requires them equal, so a contract change these shapes do not follow fails
the SDK's tests. An open object ignores members it does not declare (a newer cell may add them);
a closed one (`additionalProperties: false`) refuses them.

### `Check`

`type: integer`, `minimum: 0`, within JavaScript's exact integer range.

### `Check`

A string enum; `name` is the contract schema that declares it, `""` when it is inline.

### `Check`

An object with any members (`additionalProperties: true` or `{}`).

### `Check`

Exactly one member admits the value.

### `Check`

At least one member admits the value.

### `Check`

Every member admits the value.

### `SHAPES.Refusal`

Refusal@2: `allOf` the optional host details (an object, or null) and the required envelope.

### `length`

JSON Schema counts a string's length in code points.

### `conforms`

Whether `value` is the document `name` declares, member for member and constraint for constraint.

## [src/telemetry.ts](src/telemetry.ts)

### `NORN_TELEMETRY_SCHEMA`

Pluggable, strictly IFC-safe telemetry sink abstraction for `@norn/sdk`.

Core session and client code depends only on `TelemetrySink` and Norn's canonical
`TelemetryEvent` schema — never on a vendor SDK. Adapters translate the canonical
envelope at the edge:
- `NOOP_TELEMETRY_SINK`: deterministic no-op sink for tests or unconfigured apps.
- `createPostHogSink`: non-blocking batched PostHog `/batch` HTTP JSON adapter.
- `createNornEventSink`: first-class Norn universal analytics adapter (`norn.telemetry/1`).
- `createCompositeTelemetrySink`: fans out events to multiple sinks.

Hard IFC invariant: `TelemetryEvent` accepts only hashed identifiers and structural
numeric/enum metadata (byte counts, latencies, peer counts, refusal codes, actor kind).
Raw document text, message bodies, and marked/PII field values are unrepresentable.

### `hashTelemetryId`

Deterministic, synchronous, non-reversible 16-hex-character domain-separated identifier hash
(FNV-1a 64-bit double-mixed) so identifiers can be hashed synchronously in browsers and tests
without exposing raw IDs or PII.

### `createTelemetryEvent`

Construct a canonical, strictly IFC-safe `TelemetryEvent` with hashed identifiers.

### `NOOP_TELEMETRY_SINK`

Deterministic no-op sink used in tests or when telemetry is not configured.

### `createCompositeTelemetrySink`

Fan out canonical events to multiple sinks without blocking the caller.

### `formatPostHogBatch`

Format canonical `TelemetryEvent` items as a PostHog-compatible `/batch` JSON body.

### `formatNornTelemetryBatch`

Format canonical `TelemetryEvent` items as a `norn.telemetry/1` JSON batch body.

### `createPostHogSink`

Adapter 1: Non-blocking batched PostHog `/batch` HTTP JSON sink.

### `createNornEventSink`

Adapter 2: First-class canonical Norn analytics sink (`norn.telemetry/1`).
Always retains a bounded in-memory ring buffer and optionally forwards batches to `ingestUrl`.
