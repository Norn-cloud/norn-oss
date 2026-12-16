# Norn TypeScript authoring and client reference

[`client/http.ts`](#srcclienthttpts) · [`client/index.ts`](#srcclientindexts) · [`codegen/v2.ts`](#srccodegenv2ts) · [`v2/brand.ts`](#srcv2brandts) · [`v2/builders.ts`](#srcv2buildersts) · [`v2/core-wire.ts`](#srcv2core-wirets) · [`v2/define.ts`](#srcv2definets) · [`v2/hooks.ts`](#srcv2hooksts) · [`v2/index.ts`](#srcv2indexts) · [`v2/lexicon.ts`](#srcv2lexiconts) · [`v2/view.ts`](#srcv2viewts)

## [src/client/http.ts](src/client/http.ts)

The built-in HTTP transport over a Norn host's REST API: `POST /v1/actions/{actionId}` for
submits, `GET /v1/objects/{type}/{id}` for loads, `GET /v1/objects/{type}` for cursor
pages and `GET /v1/views/{viewId}` for bounded view reads, each scoped by `orgId` and `environmentId`. The host has no dry-run route, so the
preflight only admits a call whose input already encoded; the cell decides on submit.

### `FetchLike`

The `fetch` subset the transport needs; `globalThis.fetch` satisfies it.

### `ObjectQueryWire`

Query string fields of `GET /v1/objects/{type}` (`ObjectQueryParams`), already serialized.

### `NornTransport`

The transport a client calls: preflight, submit, row loads, optional cursor queries and capability tokens.

### `NornTransport.load`

The object envelope (or a bare row); rejects with a [`NornRequestError`](#nornrequesterror) on a refusal.

### `NornTransport.query`

One query page; rejects with a [`NornRequestError`](#nornrequesterror) on a refusal.

### `NornTransport.queryView`

The `{ viewId, limit, rows }` of one bounded view read; rejects with a [`NornRequestError`](#nornrequesterror) on a refusal.

### `NornRequestError`

A read the host refused, carrying its decoded `norn/refusal@2`.

### `HttpTransportOptions`

Where and how the transport reaches the host.

### `HttpTransportOptions.baseUrl`

The host origin, for example `https://norn.example`; a trailing slash is ignored.

### `HttpTransportOptions.headers`

Extra headers (authorization) sent on every request, or a function computing them per request.

### `HttpTransportOptions.newIdempotencyKey`

The idempotency key of a submit given none; a random UUID by default.

### `createHttpTransport`

A [`NornTransport`](#norntransport) over the host's REST API.

## [src/client/index.ts](src/client/index.ts)

Framework-agnostic headless client helpers behind generated `generated/norn.ts` files: branded
object id codecs, schema-checked row decoders and action callers, and the `useNornAction` /
`useNornObject` helpers React hooks or Effect UI adapters wrap. Every branded value is minted
here after a check, so app code never casts to `ObjectId<T>`, `Decimal` or a run proof. The
browser preflight is optimistic; the server cell decides and its receipt is final.

### `CoreTypeJson`

A refined core type as the compiler serializes it (`norn_ir::v2::ty::CoreType`).

### `Decoded`

A decoded value, or the JSON pointer of the first mismatch.

### `FieldSchema`

One field of an object row or action input: a core type, or one or many links to an object type.

### `ObjectIdCodec`

Checks and brands raw ids of one object type.

### `ObjectIdCodec.parse`

The branded id, or `null` when `raw` is empty, too long or holds control characters.

### `objectIdOf`

The id codec of `objectType`.

### `parseDecimal`

The exact decimal `raw`, or `null` when it is not a plain decimal string.

### `parseDate`

The calendar date `raw` (`YYYY-MM-DD`), or `null` when it is not a real date.

### `decodeField`

Decodes one JSON value against a field schema (bounds are the server's to enforce).

### `decodeRecord`

Decodes a closed record; missing optional fields decode to `null`.

### `Markings`

The markings of each marked property, keyed by property.

### `Hidden`

How the server hid one property of a readable row.

### `maskOf`

A marked property's mask: the server's when it hid the property, or a strict `{ masked: true }` wrapper on a bare row.

### `decodeValues`

Decodes a row's values: a marked property to a `Masked` value (a hidden one, or a strict wrapper
on a bare row, is masked unchecked; any other must match its schema), a hidden unmarked one to
its projection.

### `ObjectDecoder`

A typed decoder of one object type's rows; each marked property decodes to a `Masked` value.

### `objectDecoder`

The row decoder of `objectType`; `Row` is the generated row type the schema checks, `markings` its marked properties.

### `ViewRead`

One bounded read of a view: its id, the checked row limit and the decoder of each result row.

### `viewQuery`

The typed query of view `viewId`: `query({ limit })` checks `1 <= limit <= maxLimit`, defaulting to `defaultLimit`.

### `RequiredConfirmation`

How firmly a UI confirms a call before it submits: not at all, with a click, or by typing.

### `ActionMeta`

What a UI needs to know before it calls an action; both default to the least strict.

### `ActionMeta.consumption`

The strictest consumption mode among the object types the action consumes.

### `ActionCaller`

A typed action caller: the action reference, its checked input encoder and its declared refusals.

### `ActionCaller.refusals`

The payload schema of every refusal the action declares, keyed by refusal code.

### `ActionCaller.refusalCodes`

Every declared refusal code, sorted.

### `ActionCaller.encode`

The wire body of a call, or the first field that does not match the input schema.

### `ActionCaller.refused`

`refusal` as one of the declared refusals, its payload decoded from `reason.values`; `null` for any other refusal.

### `actionCaller`

The caller of `actionId`; `ids` maps each consumed or pinned binding to its object type,
`refusals` each declared refusal to its payload, `meta` says how a UI confirms a call.

### `Send`

A fetch the hosted transport posts through.

### `hostedTransport`

The hosted v2 routes: the server issues permission tokens, re-authorizes at commit and returns the final receipt.

### `ObjectState`

One object's load state; a hidden marked property is a masked `Masked` value, a hidden unmarked one holds its projection, unchecked.

### `ObjectState.maskedFields`

Every masked property, with its marking and whether the viewer may reveal it.

### `ObjectState.withheldProperties`

Properties a policy kept out of the row; they read as `null`.

### `LoadedState`

A loaded object state (never `loading`).

### `Comparable`

The value a filter compares a property with: a marked property's underlying value.

### `FilterClause`

One filter clause of `GET /v1/objects/{type}`, typed by the row's properties.

### `SortKey`

One sort key; ascending by default.

### `ListQuery`

A cursor-paginated query: at most 8 clauses (all must hold), 3 sort keys and 200 rows a page.

### `ListQuery.after`

The `next` cursor of the previous page of the same query.

### `ListedObject`

One listed object.

### `ObjectPage`

One page of a list, in the applied order.

### `ObjectPage.next`

The cursor of the next page; `null` at the end.

### `InvalidateScope`

Narrows `invalidate` to one action's calls, one object type (and id), or both.

### `IntentId`

An opaque handle on one prepared call; only `prepare` mints one.

### `PreparedIntent`

A frozen call: its canonical wire bytes bound to one immutable idempotency key.

### `PreparedIntent.body`

The canonical wire body `submit` must match byte for byte.

### `NornClient`

The headless client a UI binding wraps.

### `NornClient.prepare`

Freezes `call` into an intent; its key is never reused for another payload.

### `NornClient.submit`

Submits a checked call under its prepared intent; input that differs from the frozen bytes is refused.

### `NornClient.useNornAction`

The latest checked state of `call` (or, without one, of the action's most recent check);
unchecked calls cannot run.

### `NornClient.check`

Preflights `call`; a run proof exists only when the preflight admits it.

### `NornClient.retry`

Drops the cached state of `call` and checks it again.

### `NornClient.useNornObject`

The latest state of one object, loading it on first use.

### `NornClient.list`

One page of `decoder`'s objects; loaded rows also refresh `useNornObject`.

### `NornClient.view`

The decoded rows of one bounded view read, or the host's refusal (a withheld column refuses the whole read).

### `NornClient.invalidate`

Drops cached checks and objects (all of them, or those in `scope`) so the next use reloads.

### `NornClient.subscribe`

Called after any action or object state changes; returns the unsubscribe function.

### `NornClientOptions`

Client options.

### `NornClientOptions.newIdempotencyKey`

The idempotency key minted per checked call; a random UUID by default.

### `ClientOptions`

Alias of [`NornClientOptions`](#nornclientoptions) for local-cell callers.

### `decodeRow`

Checks a readable envelope's row; a masked or withheld property is not checked (see `decodeValues`).

### `createNornClient`

A headless client over `transport`.

## [src/codegen/v2.ts](src/codegen/v2.ts)

### `mayReadActor`

Fail-closed `actor` read analysis on typed `CoreProgram` wire ASTs.

### `GenerateOptions.base`

Artifacts that resolve value types, supertypes and extensions but are not typed themselves.

### `generateTypes`

The `.d.ts` text for an artifact set. Pure: the same set and base always yield the same bytes, in any order.

### `readArtifactSet`

The artifacts of a compiled set: a JSON array (`norn compile --out`), one envelope, or a directory of envelopes.

### `codegenCli`

`norn-ts codegen --ts`: emits deterministic types-only `.d.ts` for compiled EntityIR v2 / ActionIR JSON artifact sets.

## [src/v2/brand.ts](src/v2/brand.ts)

### `objectIdBrand`

Nominal brands and operation-scoped witnesses. They are author and agent guardrails checked
by `tsc`, the Norn v2 compiler cast ban and the Oxlint anti-forgery preset; Cedar and the
Ring 0 kernel stay the runtime authority. No brand has a public constructor: values come
only from the SDK calls that check them.

### `ObjectId`

The id of one object of qualified type `T` (`"inventory.Lot"`).

### `Currency`

An ISO 4217 code known to be currency `C`.

### `Decimal`

An exact decimal value; never a binary float.

### `CalendarDate`

A calendar date with no time and no zone.

### `Proof`

A witness that the check named `Tag` passed for one operation.

### `BindingMode`

How an action uses a bound resource (`norn_ir::v2::claims::BindingMode`).

### `ClaimHandle`

A typed handle on one durable claim an action consumes, produces or pins.

### `DecimalString`

Exact decimal source text (`"12.50"`); the compiler refuses anything inexact.

### `IsoDate`

A `YYYY-MM-DD` calendar date.

### `ObjectTypeName`

`namespace.Type`, for example `"inventory.Lot"`.

### `QualifiedId`

A dotted snake_case id with at least one dot, for example `"lending.late_fee"`.

### `Rounding`

Rounding modes (`norn_ir::Rounding`).

### `mint`

SDK-internal: the single place a checked value receives its nominal type.

## [src/v2/builders.ts](src/v2/builders.ts)

Typed v2 authoring builders. Every call returns inert data with no callback, so the native
compiler (`crates/norn-authoring/src/compiler/v2`) lowers the same source to `RulePayloadV3`
(`ruleVersion: "3"`) and `ActionContractV2` (`actionVersion: "2"`).

### `TypeSpec`

A `T.*` type descriptor whose values have TypeScript type `V`.

### `Expr`

An `E.*` expression whose value has TypeScript type `V`.

### `Native`

An expression usable with native operators inside `decide`, invariant and law lambdas: numeric values
act as `number`, booleans as `boolean`, enums and text as their string type. The native compiler lowers
`+ - * === !== < <= > >= && || ! -` and `cond ? a : b` to the same core operations as `E.*`.

### `Operand`

An expression or a literal of the same type; a native arithmetic result is a numeric operand.

### `T`

Refined core types (`norn_ir::v2::ty::CoreType`).

### `T`

A link property to an object definition or a qualified type name, with its cardinality.

### `T.protected`

A property protected by `marking`: `marking(id, spec)` spelled on `T`.

### `T`

A property backed by a governed `SessionActor` CRDT room (`collaborative(spec, options?)`).

### `E`

Core expressions. Division and month shifts always state their rounding or overflow mode.

### `E.round`

`value` at `scale` fraction digits, rounded by `mode`: a division by one.

### `E.intervalsOverlap`

Half-open `[aStart, aEnd)` and `[bStart, bEnd)` overlap over four `T.instant()` operands (`Op::IntervalsOverlap`).

### `E.fold`

Folds a bounded list (`Op::Fold`): `step` is a pure `(acc, elem) => expression`; record elements read as `elem.member`.

### `SliceEntry`

One bounded object read (`norn_ir::SliceDeclaration`), keyed by the trigger or an earlier entry.

### `DerivationBound`

A range every integer result of a rule lies in (`norn_ir::v2::core::DerivationBound`); `norn check` must prove it.

### `RuleDefinition`

A RuleIR v3 rule definition.

### `RuleDefinition.bound`

`Norn.bounded(lo, hi)` or `Norn.nonNegative()`: proved by `norn check`, else refused with a counterexample or as unknown.

### `UnknownPolicy`

A partial or unconfigured connector mapping requires an explicit policy.
Otherwise omission defaults to refusal. Both outcomes block the write.
`require_approval` signals review without granting approval.

### `LawDefinition`

A boolean RuleIR v3 rule that must hold.

### `AffineAction`

A v2 action claim contract and typed handles on every bound resource.

### `law`

`Norn.law(spec)`: a boolean `RuleIR` v3 rule; `Norn.law(domain, spec)`: a universal law over every row of one object.

### `Norn`

Typed v2 definition builders.

### `Norn.bounded`

Every integer result of the rule lies in `lo..=hi`.

### `Norn.nonNegative`

Every integer result of the rule is at least zero.

### `Norn.declassify`

Lower `value`'s label under `marking` for the named `purpose` (`Op::Declassify`).

### `Norn.endorse`

Raise `value`'s integrity to trusted behind a `schema`, `signature` or `approval` boundary (`Op::Endorse`).

## [src/v2/core-wire.ts](src/v2/core-wire.ts)

### `CoreRounding`

The parameter-free CoreProgram wire subset used for classified entity
invariants, lifecycle guards, and LawIR predicates.

### `CoreBinOp`

`add` is typed arithmetic for numbers and bounded UTF-8 concatenation for text.

### `CoreProgram`

A parameter-free CoreProgram for invariants, lifecycle guards, and laws.

### `RulePayloadV3`

Typed invariant contract embedded in an EntityIR v2 interface or object.

## [src/v2/define.ts](src/v2/define.ts)

Functional "define it once" builders. A domain declares its version, scope and access once;
objects (anchored to L1/L2 interfaces), refusals, actions and laws inherit them. Every builder
returns plain branded data: there is no class, no `extends` and no `Story` API. Lambdas
(`decide`, invariants, laws) are pure; the native compiler lowers their source to structured core
programs and derives each action's input schema, slice, writes and claim contract from them.

### `InterfaceName`

An L1/L2 interface an object type implements (`finance.CashContainer`).

### `SemVer`

`MAJOR.MINOR.PATCH`.

### `Cardinality`

How many targets a link has: `one` (required), `optional`, `many` or `oneOrMore`.

### `Consumption`

How actions may consume an object's instances.

### `Marked`

A property type carrying an inline data marking.

### `CollaborativeOptions`

Options configuring a collaborative CRDT property backed by `SessionActor`.

### `Collaborative`

A property type backed by a governed `SessionActor` CRDT room (`session/crdt/...`).

### `LinkSpec`

A link to `Target` (an object definition or a qualified type name).

### `DomainDef`

`Norn.domain`: the namespace, version, tenant scope and access policy, declared once.

### `DomainDef.timezone`

Optional IANA timezone (e.g. `"Africa/Cairo"`) for `ctx.today`, settings and naming series; defaults to `"UTC"`.

### `ScopeDimension`

A tenant scope dimension every commit of a domain is bound to.

### `NamingSeries`

`namingSeries`: a generated business number, `prefix` then a yearly or monthly part then a `pad`-digit counter.

### `OwnedRows`

One `ownedRows` collection: ordered child rows that live and die with the parent.

### `LifecycleOutcome`

How a lifecycle run ends in a declared state (`LIFE-SOUND-1`).

### `LifecycleEndings`

Declared ending outcomes keyed by lifecycle state.

### `Lifecycle`

A lifecycle the object's `status` moves through.

### `Catalog`

Literal rows managed by a governed upsert accepting { objectType, key, fields }.

### `ObjectDef`

`Norn.object`: an anchored object type.

### `ObjectView`

What a lambda sees of one object: every property and lifecycle `status` as an expression, every link as a view.

### `Writable`

Indexed input reads include undefined under noUncheckedIndexedAccess.
An actual undefined literal is refused by the native compiler.

### `WriteShape`

The properties (and single links, re-pointed to a binding or an id) an action may write on one bound object.

### `RefusalDef`

`Norn.refusal`: a structured `norn/refusal@2` refusal with typed payload operands.

### `RefuseIf`

One refusal precondition of a `decide` result.

### `InputView`

Declared operands retain their types. The compiler resolves every other input
from the property it is written to and rejects uses with no destination.

### `Actor`

The runtime-injected caller: never part of an action's input schema.

### `ActionCtx`

The `decide` context: `ctx.input.<name>`, the actor and clock, and a view of every consumed or pinned binding.

### `Transfer`

One conserved move of a ledger quantity from one bound object to another.

### `Decision`

What `decide` returns: refusal preconditions, the writes of a successful commit and its ledger transfers.

### `Command`

One outbox command the commit emits to a connector or long-lived `SessionActor`.

### `Command.sessionKind`

Optional `SessionActor` plane (`connector` or `stream`) for long-lived socket delivery.

### `TimerDeadline`

Typed deadline derived from one bound object: the first valid instant of the
local calendar day strictly following an inclusive `T.date()` property in the
declared IANA timezone (or the domain's timezone when omitted).

### `TimerDeadline.timezone`

Optional IANA timezone overriding the domain's `timezone` (defaults to domain timezone or `"UTC"`).

### `Timer`

A follow-up action scheduled either an ISO 8601 duration `after` commit, or at a
typed `at` deadline derived from a pinned or produced record.

### `ReceiptSpec`

Accepts an external receipt onto one binding, keyed by an input reference field.

### `ActionDef`

`Norn.action`: a claim contract and a pure `decide` lambda.

### `ActionDef.confidentialOutcome`

Markings protecting a confidential atomic commit-versus-refusal outcome; empty means public.

### `RowWrites`

`ownedRows` of an action: per binding, each owned collection replaced by the row list in the named input.

### `Invariant`

A row predicate, optionally paired with its policy for incomplete evidence.

### `DomainLaw`

`Norn.law(domain, ...)`: a universal law over every row of one object type.

### `SettingDef`

`Norn.setting`: one reviewed, effective-dated parameter (`YYYY-MM-DD` or `YYYY-MM-DDTHH:MM:SSZ` bounds).
Inside `decide`, invariant and law lambdas it is the exact constant of its declared type.

### `SettingValue`

A setting literal: an exact decimal string for decimals, a number for ints, else the value itself.

### `LedgerDef`

`Norn.ledger`: a conserved Ring-0 quantity held in one int or decimal property of an object.

### `AccessDef`

`Norn.access`: the roles that run a policy's actions, extra per-role grants, per-role marking reveals, and separation-of-duties declarations.

### `SeparationOfDutiesSpec`

Typed separation-of-duties policy declarations for `Norn.access`.

### `Abac`

Attribute-based access: maker-checker separation and resource-attribute permits.

### `NoOverlapDef`

`Norn.noOverlap`: no two rows of one partition hold overlapping `[start, end)` windows.

### `Pattern`

A `Norn.match` pattern: a `P.*` pattern or an exact literal.

### `MatchArm`

One `Norn.match` arm: a pattern per scrutinee and the value it selects.

### `P`

Match patterns, typed by the scrutinee column they test.

### `marking`

Mark one property type inline (`marking("treasury.blind_count", T.decimal(...))`).

### `collaborative`

Declare a property as collaborative (`SessionActor` CRDT room + optional presence & checkpoint action).

### `link`

`T.link(target, cardinality)`.

### `none`

An empty record of the declared shape (the shape has no required keys when its member is omitted).

### `Define`

The domain-form builders.

### `Define.confidentialOutcome`

Markings protecting a confidential atomic commit-versus-refusal outcome; omitted means public.

### `Define.refuseIf`

A refusal precondition: refuse with `refusal` (and its payload operands) when `when` holds.

### `Define.match`

An exhaustive decision table (`norn_ir::v2::matching::MatchTable`). `unique` (the default)
demands disjoint arms, `first` takes the first match and `collect` every match.

## [src/v2/hooks.ts](src/v2/hooks.ts)

The stable headless action hook contract a UI binds to (`useNornAction`), framework-free so
React hooks and Effect UI `Cmd`/`Sub` adapters share it. The browser preflight is optimistic;
the server cell decides and its receipt is final.

### `RefusalCategory`

What the caller can do about a refusal (`norn/refusal@2` `category`).

### `RefusalReason`

Structured refusal evidence: the governing law, the refused subject and its typed operands.

### `RefusalDiagnostic`

One checker finding, pointing into the submitted document.

### `Refusal`

A `norn/refusal@2` projection.

### `MaskMode`

How the server projected a marked value for this viewer (`NornMaskMode`).

### `MaskedField`

An input or output field the viewer sees masked under `marking`.

### `MaskedField.mode`

The projection applied; `refuse` means the value was left out.

### `Masked`

A marked property's value: revealed to this viewer, or masked under its markings, holding the
non-null projection the server sent (`"[REDACTED]"`, a pseudonym) unchecked when there was one.

### `revealed`

A marked value the viewer may read.

### `maskedValue`

A marked value the server masked; `mode` and `projected` are kept only when known.

### `isMasked`

Whether `value` is masked for this viewer.

### `RevealPrompt`

A pending request to reveal a masked field for a declared purpose.

### `PreviewChange`

One property the optimistic preview would change.

### `OptimisticPreview`

The local preflight's predicted result, pending the server cell's receipt.

### `OptimisticPreview.checkerReceipt`

`norn-checker/receipt@2` hash of the definitions the preflight ran.

### `PendingDecision`

The approval decision a parked call waits on (`POST /v1/decisions/{id}:decide`).

### `SubmitResult`

The server cell's answer. `committed` and `replayed` are final; `pending` means an approval
gate parked the call with nothing committed, and its `refusal` (`approval.pending`) says so
for views that only read `ok`.

### `SubmitOptions`

Per-submit options; a caller-supplied key makes a resubmit replay instead of commit twice.

### `RunProof`

Witness that the preflight admitted action `Id`; only a runnable hook state carries one.

### `ActionRef`

A typed reference to one action's input and output.

### `ActionHookState`

What `useNornAction(action)` exposes. `submit` exists only while `canRun` holds, and it
demands the run proof of the same action, so an unchecked submit does not type-check.

### `UseNornAction`

The hook signature framework adapters implement.

### `ActionMsg`

Effect UI `Sub` messages a hook adapter emits.

### `SubmitActionCmd`

The Effect UI `Cmd` that submits a checked action.

## [src/v2/index.ts](src/v2/index.ts)

`@norn/authoring/v2`: typed v2 authoring builders (including the functional "define it once" domain builders), nominal
brands and the headless action hook contract.

## [src/v2/lexicon.ts](src/v2/lexicon.ts)

`Norn.lexicon`: layered (`base | industry | tenant`) localized label catalogs (`LEXICON-1`).

Keeps human labels, descriptions, taxonomy aliases, 6-form CLDR plurals, inline UI strings,
glossary locks, and review states outside every semantic identity digest. The native v2 compiler
(`crates/norn-authoring/src/compiler/v2/dx_lexicon.rs`) lowers `Norn.lexicon(...)` directly to
canonical `labels` (`labelsVersion: "0.1"`) IR envelopes checked by `norn-checker`.

### `LocaleText`

BCP 47 language tag -> localized text (`{ en: "Invoice", "ar-EG": "فاتورة" }`).

### `LexiconLayer`

Layer precedence of a lexicon catalog (`base < industry < tenant`).

### `LabelReviewStatus`

Review state of a localized entry.

### `LabelTarget`

Canonical language-neutral definition target (`norn_ir::LabelTarget`).

### `PluralForms`

6-form CLDR cardinal plural forms per locale (`norn_ir::PluralForms`).

### `GlossaryMode`

How a locked glossary term is rendered across locales (`norn_ir::GlossaryMode`).

### `GlossaryLock`

Locked glossary term enforced across translations (`norn_ir::GlossaryLock`).

### `LexiconEntry`

One localized entry targeting a canonical definition or UI string.

### `LexiconUiString`

Shorthand inline UI string entry lowered to `LabelTarget::UiString`.

### `LexiconSpec`

Spec accepted by `Norn.lexicon(spec)` or `Norn.lexicon(domain, spec)`.

### `LexiconDef`

`Norn.lexicon`: inert data value lowered by the native v2 compiler to a `labels` artifact.

### `lexicon`

`Norn.lexicon(spec)` (standalone overlay) or `Norn.lexicon(domain, spec)` (domain-bound).

## [src/v2/view.ts](src/v2/view.ts)

`Norn.view`: a Tier-2 relational view over the rows of one object type. `where` and computed `select`
lambdas are pure; the native compiler lowers them to core programs (`norn_ir::v2::view::ViewIrV2`). A
`select` lambda that only reads one stored path is a field column, and `Agg.*` columns are exact
aggregates over each group's rows.

### `AggFn`

An exact aggregate function.

### `Aggregate`

An exact aggregate of `fun` over each group's rows of stored column `C` (none for `count`).

### `Agg`

Exact aggregates: `sum` keeps the column's scale, `min` and `max` are absent for an empty group.

### `KeysOf`

The stored properties of `D` whose values are `V`.

### `ViewColumn`

One `select` entry: a pure row lambda, or an aggregate over a stored column of the right type.

### `OrderKey`

One ordering key: a selected column and its direction (ascending by default).

### `ViewLimit`

Rows returned without an explicit limit, and the most a caller may ask for.

### `ViewDef`

`Norn.view`: a filtered, optionally grouped and aggregated, ordered and bounded read of one object type.

### `view`

`Norn.view(domain, spec)`; `access` defaults to the domain's policy.
