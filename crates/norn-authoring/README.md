# norn-authoring

Native TypeScript authoring compiler and formatter for `@norn/authoring/v2`. See the [Rust API](src/lib.rs), [v2 API](../../tools/norn-ts/src/v2/index.ts), [authoring handbook](../../docs/authoring/agent-handbook.md) and [compiler integration tests](tests/suites.rs).

## Norn v2 agent skill (typed Core)

Pinned to `@norn/authoring/v2`, typed Core (`norn-core/1`), `RuleIR v3` (`ruleVersion: "3"`), `ActionContract v2` (`actionVersion: "2"`), and `EntityIR v2`.

Import only from `@norn/authoring/v2`: `Norn` (`domain`, `object`, `action`, `rule`, `law`, `affine`, `access`, `edits`, `declassify`, `view`, `ledger`, `noOverlap`, `refusal`, `setting`, `lexicon`, `resolve`, `review`), `T` (refined Core types), `E` (expressions), `P`, `Agg`, `marking`. A module holds imports, type declarations and `const` bindings. [`v2::compile_program`](src/compiler/v2/mod.rs) lowers it to canonical envelopes (`CoreProgram`, `RulePayloadV3`, `ActionContractV2`) plus an out-of-band origin map. Check with `norn check --source <path> --org <org> --env <env> [--foundation]` and generate a typed client with `norn compile <path> --org <org> --env <env> --client-out generated/norn.ts`.

- Decimals are strings: `E.dec("0.05")`, `T.decimal({ scale: 2, lo: "0", hi: "100.00" })`. A float literal is `NORN-V2-NUMERIC`.
- `E.div(num, den, { scale, rounding })` and `E.dateAddMonths(date, months, "clamp" | "reject")` state their mode (`NORN-V2-ROUNDING`, `NORN-V2-OVERFLOW-MODE`).
- `E.addDays(date, days)` and `E.daysBetween(from, to)` count calendar days on plain dates, without a time zone. `daysBetween` is 0 for the same day and negative when `to` is earlier. Give an optional date a value with `E.orElse` first. On an unrestricted `T.date()`, `addDays` can leave the calendar (years 0001 to 9999), so a lifecycle guard, which must always give an answer, refuses it; `daysBetween` always has an answer.
- `E.intervalsOverlap(aStart, aEnd, bStart, bEnd)` checks whether two half-open plain instant intervals `[aStart, aEnd)` and `[bStart, bEnd)` overlap. Zero-length or reversed endpoints trap (`InvalidInterval`), so it is never total and is unsuitable for marked inputs or provable laws.
- `T.text({ maxBytes, nonBlank: true })` marks an object property as non-blank using the Unicode whitespace pattern so empty or whitespace-only saves refuse with `core.out_of_range`. Omit `nonBlank` when blank text is allowed. In action inputs or nested lists and records, refuse blank values with `E.len(E.trim(...)) === 0`.
- Bounded public arithmetic writes refuse with `core.out_of_range` when the computed value leaves the field's declared range, so public fields do not need artificial `E.min`/`E.max` clamps. On marked fields, refusing on an out-of-range write leaks whether the marked value crossed the bound (`v2.ifc.flow`): declare `confidentialOutcome` when authorized callers may learn the refusal, or keep an intentional saturating clamp.
- Compare instants against `ctx.now` (`ctx.input.at > ctx.now`) and dates against `ctx.today` (`ctx.input.day > ctx.today`) directly with native comparison operators.
- Read objects through declared `slice` aliases: `E.read("loan", "balance")`.
- `T.prose({ maxBytes })` types running text up to 32,768 bytes and generates `<namespace>.<object>.<field>.edit`. Grant it with `Norn.edits(Object, "field")`. For a protected field, each role that edits it needs the marking in both `declassify` and `reveal`. `norn check` warns with `v2.prose.no_editor` when no role may edit a field or an editing role lacks one of the two. If no role has the marking in `declassify`, publishing fails with `v2.ifc.flow`.
- `Norn.declassify(value, marking, purpose)` takes a parameter or read, a marking id and a snake_case purpose.
- Never cast onto `ObjectId`, `Currency`, `ClaimHandle`, `Proof`, `*Proof` or `*Witness`, never write `any`, never add `@ts-ignore`, `@ts-expect-error` or `eslint-disable` to an authoring module: the compiler refuses them (`NORN-V2-BRAND-CAST`, `NORN-V2-ANY`, `NORN-V2-SUPPRESS`) with no escape hatch.
- Never edit files under `generated/`. The Oxlint preset [`norn-v2-preset.js`](../../tools/lint/norn-v2-preset.js) enforces both rules in app repos.

Brands and proofs guard authors and agents; Cedar and the Ring 0 kernel stay the runtime authority, and the server cell's receipt is final.

Accepted ([`accepted.ts`](../../tools/norn-ts/templates/agent-v2/accepted.ts), type-checked with the package):

```ts
import { type Decimal, E, Norn, T } from "@norn/authoring/v2"

export const lateFee = Norn.rule({
  id: "lending.late_fee",
  params: { balance: T.decimal({ scale: 2, lo: "0", hi: "1000000.00" }) },
  output: T.decimal({ scale: 2, lo: "0", hi: "100000.00", rounding: "half_even" }),
  slice: { loan: { objectType: "lending.Loan", key: "trigger" } },
  body: E.div(E.mul(E.param<Decimal>("balance"), E.dec("0.05")), 12, { scale: 2, rounding: "half_even" }),
})
```

Rejected ([`rejected.ts`](../../tools/norn-ts/templates/agent-v2/rejected.ts)): `useNornAction(action)` returns `{ canRun, refusal, maskedFields, revealPrompt, optimisticPreview, submit }`; `submit` exists only while `canRun` holds, demands that action's run proof and takes branded ids:

```ts
if (!closeLot.canRun) return
// @ts-expect-error a plain string is not an ObjectId<"inventory.Lot">; ids come from reads and SDK calls
await closeLot.submit({ lot: "L1" }, closeLot.proof)
```

## Bind a field to a registry type

Use `T.named(name, type)` on object properties when an interface requires a
named value type. For example, an implementation of `core.Agent` can use
`display_name: T.named("core.display_name", T.text({ maxBytes: 96 }))`.
The registry supplies the shared constraints. The local type sets the byte
bound seen by actions and generated clients. Both apply to writes. The browser
defers writes to server preflight when a target has named properties or lacks a
local object declaration. The server applies the catalog constraints even for
registry objects with no local refinement.

`T.named("core.code", T.enum(["clerk"]))` restricts a code to one choice.
Use `T.option(T.named("iso8601.date", T.date()))` for a nullable date. For a
fixed-unit decimal, supply the matching `unit` in the `T.decimal` options,
for example `{ system: "ucum", code: "g" }`. The scale, rounding and unit
must match the registry definition. Check against the same `--foundation`
or `--base` catalog used by the host.

## Compare a code with a fixed set of choices

`ctx.target.code !== ctx.input.code` compares a text field with an enum input
exactly, including case and whitespace. Either order works with equality,
inequality, `E.eq` and `E.ne`. The comparison preserves each operand's type.
The compiler rejects ordering between these types and writes that assign
one type directly to the other.

## Link an owned line to its document

Declare `links: { document: T.link("billing.Invoice", "one") }` on the line and
`ownedRows: { lines: { of: InvoiceLine, max: 50 } }` on the invoice. The qualified
name lets the line refer to the invoice declared later. The row input contains
only business fields. Norn derives the document from the bound invoice, checks it
on replacement and removes both links when a line is deleted.

An owned row can have one required link. It must point to its owner and requires
cascade deletion. Rows without a required link retain their existing behavior.
Recompile the row actions when adding the link. Existing rows without a matching
backlink require migration before replacement. Declare the document and line
interfaces separately when their currency, amount and total contracts apply.

## Declare the currency of an amount

For a line amount or document total, put the currency path and aggregation
rule on the property. Both fields below belong to the same object.

```ts
properties: {
  currency: T.enum(["EGP"]),
  amount: T.decimal({
    scale: 2, lo: "0.00", hi: "10000.00",
    currencySource: { property: "currency" },
    additivity: { kind: "additive" },
  }),
}
```

Use `T.currency()` for the full set of codes in the published
`iso4217.currency_code` registry. Use a smaller enum such as
`T.enum(["EGP", "USD"])` when the application only accepts those currencies.
For a multi-currency document, check the currency of every line before adding
amounts. A currency path alone does not enforce equality or convert values.

A linked source such as `{ links: ["document"], property: "currency" }` must
resolve to one required currency field. A fixed unit and a currency source
are mutually exclusive. An additive amount can be summed within each currency.
Use `semi_additive` for snapshots and `non_additive` for values that require
a separate weighting calculation. Omitting additivity gives a plain decimal
no aggregation permission.

For a typed view, include the currency in both the group key and the output.
The output key can have a different name.

```ts
export const totals = Norn.view(rows, {
  id: "totals", from: Invoice, groupBy: ["currency"],
  select: { code: row => row.currency, total: Agg.sum("total") },
})
```

A single-code enum or an exact filter such as
`where: row => row.currency === "EGP"` fixes the currency for the whole view.
A disjunction that can include more currencies does not. These checks cover
sums and both extrema. Counting rows does not combine monetary values.
Grouping by a local field cannot establish the currency of a linked object.
Use a single-code linked source or store the currency on the row. For the
local option, set the amount’s `currencySource: { property: "currency" }`
and check that the local currency matches the linked object on every write.
A monetary sum also requires an additive contract or
a semi-additive contract for current rows at one snapshot.

For `canon.LineItem` and `canon.ItemizedDocument`, declare the currency locally on
each object. The metadata describes the amounts. To refuse an incorrect total,
compare the proposed total to an explicit fold of the submitted lines in the
action. See the [invoice fixture](../norn-cli/tests/fixtures/monetary_rows.ts.txt).

## Settle a value that several sources report

`Norn.resolve` states which source supplies a value, when a person must review
it and why. Use it inside the `decide` of an action.

```ts
const paidAmount = Norn.resolve({ bank: payment.bank_amount, odoo: payment.odoo_amount, postgres: payment.postgres_amount })
  .when("bank", () => payment.settled === true, "bank")
  .when(["odoo", "postgres"], (v) => E.abs(v.odoo - v.postgres) > E.dec("50.00"), Norn.review("amounts_differ"))
  .prefer("odoo").fallback("postgres").fallback("bank")
  .onConflict("preferHighest", "differences up to 50 are rounding")
```

- `.when(sources, predicate, winner)` applies only when every listed source has a
  value. Cases run in order and the first match decides. The winner is one of the
  listed sources or `Norn.review(reason)`. The predicate reads listed sources as
  `v.<source>`.
- `.prefer(first).fallback(next)` ranks every declared source once. The highest
  ranked source that has a value is the candidate.
- `.onMissing("useNext")` is the default. `.onMissing("review")` asks for a review
  when the first ranked source has no value.
- `.onConflict("review")` asks for a review when any present source differs from
  the candidate. `.onConflict("preferHighest", reason)` keeps the candidate and
  records the reason.

The result has five fields:

| Field | Content |
| --- | --- |
| `value` | The settled value, or none for a review |
| `source` | The name of the winning source, or none for a review |
| `outcome` | `"settled"` or `"review"` |
| `reason` | The stated reason, `"missing"`, `"conflict"` or `"currency_mismatch"`. None when a source wins without a conflict or through a `.when` case |
| `disagreed` | Whether any two present sources differ in value or currency, whichever case decided |

A review does not stop the action. Refuse it with
`Norn.refuseIf(legalName.outcome === "review", NeedsReview)`, or write the
outcome so that someone can act on it.

`value`, `source`, `outcome` and `reason` carry the markings of every candidate
and of every value the cases read. `disagreed` carries only the markings of the
candidates. When the currencies are compared, all five also carry the markings
of the currency properties. Write a result to a property with those markings or
declassify it.

When candidates name different currency properties through `currencySource`,
the currencies of all present candidates are compared before any `.when` case.
A difference gives a review with the reason `"currency_mismatch"` and sets
`disagreed`. Candidates that name the same currency property need no comparison.
If one candidate has a `currencySource`, every candidate must be read directly
from a property that has one. The compiler refuses an input, a constant or a
computed amount there because its currency is unknown.

A resolution compares 2 to 8 scalar candidates and has at most 8 cases. Source
names use snake_case. Candidates share one type, scale and fixed unit. The
compiler refuses a missing or incomplete policy with `NORN-V2-RESOLVE`. It also
refuses a built-in reason in `Norn.review`. To compare `source` with a name, use
`E.orElse(paidAmount.source, "none") === "bank"`.

See the [accepted fixture](tests/fixtures/v2/dx/resolve.ts), its
[scenario](../norn-cli/tests/fixtures/v2/resolve.scenario.json), the
[currency fixture](tests/fixtures/v2/dx/resolve_currency.ts) and the
[refused fixture](tests/fixtures/v2/dx/resolve_bad.ts).

## Review a connector observation

The [synthetic allocation example](tests/fixtures/v2/dx/review.ts) stores an OWA claim graph as text on a restricted object. Use one stable object key per observed event. The graph must contain the same subject type and key on every claim. Keep the source reference, evidence digest, UTC occurrence and recording times, and confidence in basis points. Append corrections with a new claim id and a supersedes edge pointing at the old claim. Retain the graph across corrections to preserve queryable history.

Declare `review` on the action whose existing checks should run. Map each binding to a claim predicate or `"$subject"` and each input to one predicate. The independent object's binding determines its type. In the example the extractor provides a payment reference and amount in minor units. Only the stored payment supplies the available balance. If the proposed amount is 7,200,000 and the balance is 72,000, the payment invariant rejects the proposal.

Drain or reconcile pending timers before converting their target to review-only execution. Removing a timer declaration or making its target review-only causes pending deliveries to end with a refusal. They do not automatically become review proposals.

Upgrade every definition reader before installing a set containing a review mapping. Older readers can reject the entire set, including unrelated actions. Check parsing with each deployed reader and retain a compatible definition set for rollback. A rollback must preserve the evidence quarantine, including inherited mappings. Keep a compatible reader in service if an older set would drop that protection.

After installing definitions and regenerating the client, call `reviewEvidence(transport, allocate, scanKey, scanVersion, definitionsVersion)` from the client package. The native endpoint accepts a versioned reference only.

```http
POST /v2/actions/sample.allocate/review?orgId=sample&environmentId=dev
Content-Type: application/json

{"definitionsVersion":5,"evidence":{"objectType":"sample.Scan","key":"page-1","version":3}}
```

The reviewer needs action authority, explicit reads, source access and clearance for the participating rows. Unavailable and hidden references share a refusal. A successful response means a proposal was constructed. Inspect `proposal.finding` before using it. Review never commits the action. A mapped action requires review even for preflight. Use the generated action with `reviewEvidence(transport, action, key, version, definitionsVersion)`. If the evidence is marked, the answer carries `protected` in place of the proposal: the property, and whether this reviewer has opened this version. `openReview` with the same arguments calls `POST /v2/actions/{actionId}/open-review`, records the opening and returns the proposal. It needs the right to reveal the property. An unopened review can still be accepted; the acceptance records that it was not opened. Only an explicit `acceptReview(transport, answer)` submits the returned acceptance token to `POST /v2/actions/{actionId}/accept-review`. The native host repeats the checks and binds acceptance to the reviewer, installed definitions, evidence version, independent facts and prepared writes. If the response is lost, retry the same answer to recover the receipt while access, installed definitions and host key still match. An acceptance refused because something changed, or because its token expired, is recorded in the ledger with the person, action and evidence. Repeating the same token against the same evidence version adds no entry. Refresh the proposal if its token expires or the host key changes.

Use one stable evidence key per subject and action in scope. Corrections retain the original graph and append claims and supersession edges. The mapped source stays quarantined from authoritative queries after acceptance. Acceptance writes the declared target and records the source dependency. Replaying a source at a new version cannot apply a second allocation. Corrections after acceptance require a separate compensating action. This path supports pinned targets on the native host. Series, owned effects, quantities, egress and WebAssembly execution are unsupported.

For an independently confirmed predicate, declare `confirmations: { present: { binding: "attendance", digestProperty: "confirmed_digest" } }`. Restrict writes to that digest to an independent authority. Store the canonical digest of the exact OWA claim, including confidence and source. The Rust proposal provides `history_for` and `confirmed_fact`. Aggregate with `confirmed_facts` to deduplicate repeated subjects in scope and reject conflicting revisions. A confirmed false value still means absent. In TypeScript, use `historyFor(answer, "present")` and `confirmedFacts(answers, "present")` with successful review responses from one authorized scope. Check the aggregate result before counting facts whose value is exactly true. Keep failed responses visible as gaps in coverage.

## Use one model for entry, live reads and questions

Use a property such as `Payment.properties.allocated` as the input definition for an action that sets that property. When implicit input inference encounters incompatible property types or link targets for one input, compilation stops. Resolve the meaning in the model or declare the input explicitly. The generated decoder checks numeric bounds. The host still evaluates action authority and laws.

Create one client per authenticated session. Supply a connected live client for the same actor, cell, organization and environment as the HTTP transport. Dispose subscriptions when the screen closes and discard the client when the session changes.

```ts
const client = createNornClient(createHttpTransport({ baseUrl, orgId, environmentId, headers, live }))
const id = Payment.id.parse(paymentKey)
if (id === null) throw new Error("Invalid payment key")
const stop = client.watchObject(Payment.decoder, id)
const read = () => client.useNornObject(Payment.decoder, id)
```

Subscribe to client changes and call `read()` on each update. Render withheld and loading states explicitly. Call `stop()` on disposal. A watched update invalidates prior action checks. Run `client.check(action, input)` again before submission. The HTTP transport uses v2 preflight and submission. A receipt with status `accepted` can represent a replay. Retain the same prepared intent for retries.

For a mapped action, use `client.review(allocate, scanKey, scanVersion, definitionsVersion)`, display the finding, then call `client.accept(answer)` only on explicit approval of a successful proposal. When the answer has `protected`, say so before the reviewer decides and offer `client.openReview` with the same arguments.

A direct `Agg.count()` over Payment generates `RowCount<"sample.Payment">`. For a workspace metric, declare the required population separately in the question to `norn_check_answerable`, for example `{"rowCounts":{"cinema.scans":"cinema.Person"},"requireClosedWorld":true}`. A metric counting Scan rows cannot satisfy that request. A matching row type alone cannot establish that every visitor was recorded exactly once. Model group admissions and attendance explicitly before using attendance to plan staffing.

## Find the latest confirmed event

The [event history example](tests/fixtures/v2/dx/temporal_views.ts) filters
for confirmed records and groups by stream. `Agg.max("event_at")` gives
the latest reported event time. The separate `captured_at` column records
when the importer received it.

`Agg.min` and `Agg.max` skip missing values. Both return `null` when no
value is present. A grouped view with no matching records returns no rows.
Instants compare by UTC time to the nanosecond. Views return them in the
same format as stored timestamps. Dates retain their calendar day.

`Agg.count()` counts all visible records that pass the filter, including
records without an event time. The example's global view adds
`E.isSome(row.event_at)` to count only dated events.

## Plan capacity from a live count view

The [capacity example](tests/fixtures/v2/dx/capacity.ts) defines an admission per visitor, a closed-period count view and an action that respects available staff. Compile it with client generation. Import `view`, `AttendanceViewRow` and `staff` from the generated module and `CapacityGoal` from `@norn/authoring/client`.

```ts
const counts = view.attendance()
const goal = {
  population: "cinema.Admission", period: "period", count: "visitors",
  target: { actionId: staff.actionId, ids: { shift: shiftId }, input: "units" },
  through: 10, advance: true, horizon: 2, historyBlocks: 5,
  maxMae: 5, minCoverageBps: 8000, capacityPerUnit: 10,
  unitCost: 20, changeCost: 1, maxCost: 100,
  current: [2, 1], committed: [null, null],
  alternatives: [[2, 1], [2, 2], [3, 2]],
  recourse: [{ after: 1, atLeast: 15, units: [2, 2] }, null, null],
} as const satisfies CapacityGoal<AttendanceViewRow>

const result = await client.planCapacity(counts, goal)
```

A native host with DataFusion accepts this goal at `POST /v1/views/cinema.attendance/decision` in the same scope as the view. Its cell MCP tool is `norn_plan_capacity` with arguments `{ viewId, goal }`. Only the host reads observations. The view must select one direct integer group key and one count. The default limit must include the complete requested window. Supply consecutive period numbers and publish only completed periods. A gap blocks planning, including zero attendance when no row exists. A matching population and consecutive buckets cannot establish unique enrollment, full visibility or real-world completeness. Compare results only within the authorized population. Keep the certificate with the goal and protect it with the returned markings and purposes.

The example uses five historical blocks of two periods. Each block is one equally weighted scenario for the next two periods. Choose a repeating block length that fits the business. The first three blocks seed an expanding historical evaluation. Each later period compares the earlier median with the realized count and a repeat-last-block baseline. Any step exceeding the specified mean absolute error or losing to the baseline withholds the frontier. The scores use current revisions of visible history. They cannot reconstruct knowledge at past decision times.

For automatic local alternatives, import `capacitySchedules` from `@norn/authoring/client`. Use `capacitySchedules(staff, "units", current, committed, 1)` to enumerate every schedule within one unit of the current assignment per step, intersected with the generated integer input bounds and commitments. Omit the optional branch list when changing the candidate set unless it is realigned to those indices. Infeasible or oversized ranges fail explicitly.

The engine accepts 5–64 blocks, 1–64 steps and 1–256 distinct candidate schedules. All costs use the same minor unit. A non-null commitment fixes a step. With `advance`, the newest visible period at or after `through` becomes the cutoff. This requires descending period order, a reusable relative schedule and no pinned commitments. Otherwise the cutoff stays fixed. An optional branch changes only steps after the indicated observation. Both branches must fit the budget and commitments. The example changes the second assignment when the first observed count reaches 15.

Each frontier entry indexes the submitted alternatives. Cost and disruption use the worse branch for each measure. Divide `uncovered` by the path count for mean shortfall. `worstShortfall` is the maximum total shortage on a single path. `coveredPaths` counts paths with no shortage at any step. The coverage threshold in basis points applies to the historical scenarios. It does not guarantee future service levels. The search is exhaustive only over the supplied schedules, assuming decisions do not change arrivals.

Use `client.watchCapacity(counts, goal, render)` with a live transport and dispose the returned subscription on exit. Clear prior choices on refusal, refresh or disconnect. Check both `certificate.blocker` and `certificate.forecast?.blocker`. The client can re-read the certificate and preflight a selected first step with `client.checkCapacity(counts, goal, certificate, index, staff, call, "units")`. Supply the generated action call with the correct shift ID and selected units. The app owns the mapping to the shift. Set `shiftId` to the generated ID for the first period and replace it when that assignment changes. Without a target the goal is read-only. For a bound single-integer action, use the checked state's submit method after explicit confirmation. The HTTP client routes this through `POST /v2/actions/{actionId}/apply-capacity`. The native host repeats the governed read, checks the certificate, target IDs, frontier membership and first assignment, then checks the snapshot again under the cell lock and repeats this a fixed number of times when another save lands in between. The certificate covers the forecast, its bounds and the target records as this person sees them. A stale selection needs a fresh review. The certificate grants no authority. The ordinary action remains independently callable by authorized users, so enforce all binding business rules on the action.

## Scoped decisions and observations

Use `decisionBasis` on a v2 action only when the domain explicitly permits that
decision. The action still needs its ordinary execution grant. Keep required
independent reviews on `independentActor` and do not combine the two policies.

For `"companyMandate"` or `"branchMandate"`, pin the subject first and a distinct
object named `mandate` second. Only the subject's status may change. The subject
and mandate carry the same unmarked text `company_id`. Branch mandates also
require matching, nonempty `branch_id` values. A shared grant type can declare
`branch_id: T.option(T.text({ maxBytes: 48 }))` without markings. Keep the
branch required on branch-scoped subjects. Company mandates require an absent
or null branch on the grant.

Store `principal_id` (the authenticated subject), `action_id` (the qualified
action), `grant_state` (`active`), `valid_from` and `valid_until` on the mandate
as unmarked text. Use YYYY-MM-DD and an exclusive end date in the action's
calendar. Keep grant issuance and revocation separate from the decision.
The authenticated user needs the following issuer-controlled string attributes.

| Attribute | Required value |
| --- | --- |
| `mandate_org`, `mandate_env` | Physical organization and environment |
| `mandate_type`, `mandate_id` | Qualified grant type and stored object key |
| `mandate_version` | Decimal stored fact version |
| `mandate_action` | Qualified action ID |
| `company_id`, `branch_id` | Exact grant scope, omitting branch for company authority |

Issue credentials for one mandate at a time. Never copy those attributes from
request input. Updating the pinned grant invalidates the old version. Custom
hosts must verify the same binding or direct decisions are denied. The action
record stores the basis, policy, subject version and mandate evidence in
`principalInputs`. The compiler reserves the boolean system parameter
`__norn_decision_basis_v1` for these actions. Native hosts that reject unknown
system parameters refuse them after rollback. WebAssembly can load the pack
but refuses these actions locally.

Use `"recordObservation"` for the final status write on a dedicated one-step
record ending in `recorded`. Keep measured values on the original observation.
The recording step reads only its own status. Keep expected quantities out of
the recorder's read grants and handle adjustments and approvals separately.

### Check authority again on a repeat

A repeated request with the same idempotency key returns its recorded result
without running the action's refusals again. Set `authority` on an action to the
name of the consumed or pinned object that carries the caller's authority, such
as a grant. A repeat then runs every refusal that reads that object against its
current state. The author of the original request receives
`action.recorded_access_ended` once one of them refuses. Nothing is written.

At least one refusal must read the named object. It may not read a value that
the action itself changes or release a marked value. `authority` cannot be
combined with `review`, `confidentialOutcome` or a produced type that uses a
naming series. The compiler reserves the boolean system parameter
`__norn_replay_authority_v1` for these actions. Older native hosts refuse them.
WebAssembly can load the pack but refuses these actions locally.

### Open a confidential result

An action with `confidentialOutcome` tells its result only on request. Send
`"outcome": {"open": "<reason>"}` with the save to see whether it was accepted
or refused. The cell records the person and the reason before it answers, also
for a repeated call. Send `"outcome": "closed"` to save without seeing the
result. The answer then looks the same whether the action was accepted or
refused.

A caller who may reveal every marking of the outcome has to send one of the two.
Without it the call is refused with `action.outcome_choice_required` and nothing
is saved. A caller who may not reveal them gets the closed answer, and `open` is
refused with `action.outcome_withheld`.

To open the result, the caller must also be allowed to reveal every marking on
the records the action uses, as they are marked now. Otherwise `open` is refused
with `action.outcome_withheld`, or with `action.outcome_unopened` for a repeated
call. `closed` still works.

A closed result can be opened later:
send the same call with the same `idempotencyKey` and `open`. If the call was
processed but its result can't be opened, the answer is a 503
`action.outcome_unopened`; the same call with `closed` confirms it. `/preflight`
never tells the result and refuses `outcome`. The record's history and `/v1/activity` list such
a save without its properties, accepted or not, and `/snapshot` holds no records
for it.

### Record a blind count

Use the paired [survey actions](../norn-cli/tests/fixtures/v2/count_recording.ts)
when the same authorized person may open a process, count and record evidence.
Choose explicit role grants. Keep the masked expected amount outside the
counter's reveal grants. The grant issuer and the counter can have the same
role. They must be distinct authenticated principals.

- Bind `issuerField` on both actions to required unmarked text set directly
  from `ctx.actor.id` by every grant creator. Use a dedicated authorization
  type. Keep the principal, issuer and scope immutable. Allow suspension
  or revocation only. Refuse self-issuance before creating a grant.
  Existing rows without authenticated issuance need explicit review and
  reissuance under the project's uniqueness rules. Never infer an issuer.
- Declare `decisionBasis.kind` as `beginCount`. Pin an affine `core.Process`
  first, then a live authorization. Write only `status: "counting"` and
  `counted_by: ctx.actor.id`. This step has no inputs.
- Declare `recordCount` on the consuming action. Pin the authorization and the
  source. Map every field of a unique source key to an immutable subject field,
  for example `source: { binding: "site", key: { code: "site" }, measurementField: "observed" }`.
  Close the subject and produce one immutable `core.Observation` or
  `data.Observation` with an explicit required link to it. Copy the
  unmarked nonnegative measurement from input. Leave the observation row
  unmarked so the link can be written. The example records a marked
  difference, releases a named absolute-difference band under policy and
  refuses a major discrepancy.
- Both steps use the same actor, authority type and scope fields. The native
  runtime checks the active authorization, distinct issuer, authenticated
  counter and subject scope on first use and retry. Keep any additional company, site, role and validity
  checks in the action guards. The action record binds the decision, policy
  and versions of the subject, authority and any measured source.

The checker admits only the `open → counting → closed` path and one writer
of that observation. Adjustment, transfer, payout and approval are separate
decisions. Use a matching native engine and SDK. Older engines cannot execute
these declarations and the WebAssembly host refuses decision bases.
Exercise refusal, replay and readback with the
[count scenario](../norn-cli/tests/fixtures/v2/count_recording.scenario.json).

### Close a thread or archive a revision

Use `emergencyStop` when an action only restricts future operations. A terminal
archive can qualify if it removes authority, records at most the allowed
audit stamps and never completes a business obligation. Independent rejection
of a pending proposal can remain available. Approval must stay closed.
The checker evaluates the effects and reachable grants. An action's name
does not establish that it is restrictive.

Archive a published revision with `priorApproval`, naming the approval actions,
immutable terms and stored integer `cycleField`. Each return to an unapproved
state must strictly increment that field on the same binding. Every path back
to archival must pass independent approval again.
