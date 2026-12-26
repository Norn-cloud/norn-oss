# Typed authoring (`@norn/authoring/v2`, `norn-ts`)

[Norn TypeScript authoring and client reference](API.md)

Norn compiles `@norn/authoring/v2` (typed Core / `norn-core/1`: `RuleIR v3`,
`ActionContract v2`, `EntityIR v2`) to canonical JSON IR without executing user code.
The Rust checker decides admission; use the native `norn` CLI for compile, check,
format, test, local development and hosted cell operations.

Install exact dependencies with `bun install --frozen-lockfile`. `norn-ts` currently
provides SDK declaration generation:

```sh
bun src/cli.ts codegen --ts <artifacts.json|artifact-dir> [--base <artifacts.json|artifact-dir>]... [--out FILE.d.ts] [--check]
```

The generated declaration contains deterministic `ActionMap`, `ObjectMap` and
`DefinitionsDigest` types for the earlier `@norn/sdk/legacy` client. Use
`--base` for shared value types and supertypes. Use `--check` to detect
changes. For current typed modules, generate callers with
`norn compile . --client-out generated/norn.ts` and use the V2 transport in
`@norn/authoring/client`.

## Try a signed local workflow

Run `bun examples/signed-project.ts` with the matching `norn` CLI and
foundation installed. The [example](examples/signed-project.ts) uses
`withSignedCell` from `@norn/authoring/testing` to start a disposable
loopback cell, exercise the purchase request scenario and reopen the same
data without passing the source. It checks actor refusals, readback,
workspace isolation, identical retries and a changed amount.

The helper needs Bun and a local CLI. It generates an ephemeral test issuer
and user tokens for this instance only. Get a fresh transport after
`cell.restart()`. The issuer, host and temporary directory close when the
callback finishes or fails. Keep this helper out of deployed clients and
test production access separately with the actual signed-in identity.

Authoring references: the [v2 guide](../../crates/norn-authoring/README.md) and
the [agent handbook](../../docs/authoring/agent-handbook.md).

Generated clients check currency inputs and projected values against the
published `iso4217.currency_code` definition. After updating the registry,
run `bun tools/norn-ts/test/registry-currencies.ts` from the repository root
to refresh the SDK's copy.

## Read a generated row

Regenerate clients with `norn compile --client-out` after updating the CLI.
An object's `decoder` checks the stored properties returned by a read.
When the object declares relationships, its `links` member describes the
target types and cardinalities. It contains no instance IDs. Actions still
require the declared object IDs.

The HTTP client reads decimal and quantity fields as exact strings using
the original JSON number tokens. Custom transports that parse JSON before
the SDK sees it must provide these values as decimal strings. The decoder
refuses a JavaScript number once the original digits are unavailable.

Action outputs and review proposals have no generated row decoder. The
HTTP client returns numeric tokens as text when they would change on a
JavaScript round trip or lie outside the safe integer range. Other numbers
retain their numeric type. A custom fetch implementation should expose
`response.text()` or return exact decimal strings in `response.json()`.
If a successful response has already lost its digits, retry the same intent
and idempotency key with a transport that preserves the response text.

## Find one visible row by its declared key

Use `client.lookupView(read, { region: "west", reference: "R501" })` with
the same generated view query that you pass to `client.view(read)`.
The source object must declare the complete key in `unique`. The ungrouped
view must select each component directly under its own name. Required
text and enum fields support exact matches.

The transport sends the key in the body of
`POST /v1/views/{viewId}/lookup`. The host selects the candidate before
applying the list limit, then enforces the view filter, permissions and
projection at one snapshot. On success the client returns `row` and
`snapshotVersion`. A null row means no visible match. A refusal leaves
the result unknown. The snapshot version identifies the read and provides
no authority to reveal a property or commit a change.

## Open a view that has protected values

A view with a protected column answers without that column and names it in
`withheld`. If the view filters, sorts or groups by a protected value, the
whole view is refused with `view.reveal_required`. `client.view` and
`client.lookupView` refuse both cases, because the rows would be incomplete.

A person who may see the values opens the view with a reason:

```ts
const opened = await client.revealViews(
  [{ read: tills({ limit: 50 }) }, { read: counts(), key: { till: "T1" } }],
  { purpose: "Month-end review", idempotencyKey: crypto.randomUUID() },
)
```

One call opens up to eight views at one snapshot, or none of them. The cell
records the person, the reason and the views before it returns the rows.
Every call is recorded, also one with the same key. `revealViews` never runs
on its own, so ask the person before you call it.

## Mix expressions with operators

Within a compiled action, `E.dec("0.00")` can appear beside a decimal property
in a conditional, comparison or fold. Expressions keep their original types,
including optionality. Use `E.orElse` to supply a value when an input can be null.
The compiler extracts the expression tree without evaluating the callback in JavaScript.

A match can inspect a computed quantity such as `Norn.match([a - b], arms)`.
The `collect` policy returns a list. A comparison or conditional can feed
`Norn.declassify(a > b, "pricing.amount", "comparison")`. The native checker
still requires an authorized release of that marking. Use `E.sub(a, b)` when
the TypeScript result itself must retain a decimal brand.

Use the declaration directly when available, for example
`pins: { invoice: Invoice }`. For a forward reference such as
`pins: { invoice: "rows.Invoice" }`, include this type-only association in
a project `.d.ts` file alongside the sources.

```ts
import type { Invoice } from "./rows"

declare module "@norn/authoring/v2" {
  interface ObjectBindings {
    readonly "rows.Invoice": typeof Invoice
  }
}
```

The qualified name must match the declared object. The SDK can then check
field names, writes, owned row inputs and inherited fields for a qualified
`extends` name. The declaration has no runtime
effect. The native compiler still resolves the actual object in the pack.

## Exports

- `@norn/authoring/v2` (`src/v2/index.ts`): typed Core domain/object/rule/action/access/view/lexicon builders and nominal brands (see [v2 guide](../../crates/norn-authoring/README.md)).
- `@norn/authoring/client` and `@norn/authoring/client/effect`: runtime client for `norn compile --client-out` modules.

Configure the HTTP client with an absolute HTTPS base URL without credentials, query parameters or a fragment. Local development also accepts HTTP on `localhost`, `127.0.0.1` and `[::1]`. The transport requests redirect rejection. Custom fetch implementations must honor it.

### Capacity decision panel

`mountCapacityDecisionPanel` from `src/client/decision-panel.ts` mounts an accessible plain-DOM review for a capacity result. Bind the goal's `target` to the action id, exact pinned object ids and integer input property. The caller maps the chosen schedule to its action input. The panel displays the forecast and Pareto options, asks the server to check a selected option, then requires a separate click to submit the first assignment. It never submits when a view updates or a schedule is selected. Stop it when its containing screen is disposed.

```ts
const stop = mountCapacityDecisionPanel({
  root: panelElement,
  client,
  view: view.attendance(),
  goal,
  action: assignShift,
  input: "units",
  makeCall: (schedule) => ({
    ids: { shift: shift.id },
    input: { units: schedule[0] },
  }),
})

stop()
```

The host re-reads the authorized view and checks the recommendation against the declared target before action preflight. Existing action laws and authority remain in force. A stale certificate disables the prior choice through the live update. The panel uses semantic headings, a polite status region and labeled buttons. Styling remains with the application.

To compare forecasts with later outcomes, pass an optional `history` to the panel. Create it from an authenticated identity and a caller-managed, non-extractable AES-GCM key. Dispose the panel and discard access to the key on logout or any change in scope, purpose or clearance. Use the same key on a later authorized session to reopen local history.

```ts
const history = new ForecastHistory({
  cellScope, orgId, environmentId, actor, purpose, clearanceDigest, encryptionKey,
}, new EncryptedIndexedDbForecastHistory())
```

Actionable capacity plans require a live native host. On WebAssembly and pinned mounts, omit the target for read-only forecasts. After a lost response, use `recoverReceipt()` on the checked capacity state. It reuses the selection, certificate and idempotency key and cannot submit a new write. A new certificate represents a new decision.

Engines that ask for this choice refuse a save with `action.outcome_choice_required` when the action has a confidential outcome and the caller may see its result; nothing is saved. Pass `openResult` with a reason when you submit, and the client opens the result; the server records the person and the reason. The capacity panel and `submitAction` take the same option. At the transport level of such an engine, `outcome: "closed"` in the body saves without showing the result.

The client retains the first forecast for each series and closed period. Subsequent governed snapshots supply realized counts, and corrections append a new outcome. `trackCapacity` subscribes without a panel. `recordCapacity` records a single returned certificate. Business periods and snapshot versions are independent clocks. Pass both to `history.score(period, snapshotVersion)` for a historical cutoff. History is local to this browser and key. Offline periods outside the returned observation window remain missing. Clearing site data removes local history. Use the returned per-series report when a history contains several models.
