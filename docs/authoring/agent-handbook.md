# Norn Agent Handbook (CURRENT syntax only)

This is the authoritative, copy-paste-safe handbook for coding agents building or modifying Norn applications today. Every TypeScript definition block tagged `ts check`, `ts flow`, or `ts question` in this file is compiled and checked by CI (`tools/norn-ts/test/init.test.ts`).

**Hard rule:** Write **only** the `CURRENT` syntax in this handbook (and [`tools/norn-ts/profile/norn-authoring.d.ts`](../../tools/norn-ts/profile/norn-authoring.d.ts)). Do **not** write `TARGET` / `PROPOSED` syntax from `docs/authoring/dx-spec.md` or `docs/architecture/adr/` (for example `concept(...)`, `thing(...)`, `happening(...)`, `.where(...)`, `param(...)`, or `@norn/dsl`) — those do not compile yet.

---

## 1. Which CLI to run (`norn` vs `norn-ts`)

There are two clearly separated CLIs with distinct names:

| CLI | Where it lives | Use it for |
| --- | --- | --- |
| **`norn`** (native Rust binary) | `crates/norn-cli`, cached at `$XDG_CACHE_HOME/norn/runtime/bin/norn` | `check --source <path>`, `check --artifacts <path>`, `compile`, `fmt`, `profile`, `question`, `dashboard`, `test`, `dev`, `explain`, `eval`, `mcp`, `remote`, `cell`, `source`, `capabilities`, `openapi`, `source-digest`, `version` |
| **`norn-ts`** (TypeScript project & SDK CLI) | `tools/norn-ts` (`bun tools/norn-ts/src/cli.ts`, or `bunx norn-ts` inside a project) | `setup`, `init`, `codegen --ts`, `seed`, `plan`, `apply`, plus TS-wrapped `dev`, `check`, `compile`, `fmt`, `profile`, `question`, `dashboard`, `explain` |

**Zero-CI downstream rule:** Downstream Norn apps compile, format, check, and test locally via `norn` / `bunx norn-ts` with zero CI. Never add `.github/workflows/` inside a `norn.json` project — `norn check --source` refuses it.

---

## 2. 60-second setup & edit loop (no Rust build required)

From a checkout of this repository:

```sh
# 1. One-time: install TS deps and fetch prebuilt Rust norn, norn-dev-host, and checker WASM
(cd tools/norn-ts && bun install --frozen-lockfile && bun src/cli.ts setup)

# 2. Scaffold a new project outside the repo
bun tools/norn-ts/src/cli.ts init /tmp/my-app
cd /tmp/my-app

# 3. Edit src/*.ts, format, check, and serve locally
bunx norn-ts fmt --check
bunx norn-ts check src --org local --env dev
$XDG_CACHE_HOME/norn/runtime/bin/norn check --source src   # native Rust check (reads scope from norn.json)
bunx norn-ts dev                                    # hot-checks & installs every save on 127.0.0.1
```

While `bunx norn-ts dev` is running:
- URL is in `.norn/dev.json`; bearer tokens are in `.norn/dev.token` (actor) and `.norn/dev.reviewer.token` (independent reviewer).
- Inspect any declaration: `bunx norn-ts explain action <id>` or `bunx norn-ts explain concept <Name>`.
- Generate typed SDK declarations: `bunx norn-ts codegen --ts src --out src/generated/norn.d.ts` (add `--check` to assert zero drift).
- Serve MCP over stdio to an agent: `$XDG_CACHE_HOME/norn/runtime/bin/norn mcp`.

---

## 3. Verified CURRENT recipes

### 3.1 Entities, exact money, links, lifecycles, laws, actions, and access

Key conventions:
- Use `Norn.decimal(scale, { unit })` or `{ currency: "currencyField" }` for money/quantities — **never** `Schema.Number`.
- Reference other entities through `links`, never scalar foreign keys alone.
- Stamp creator/actor fields via `protected: ["submitted_by"]` on the type + `fromCaller: ["submitted_by"]` on the create action, and enforce dual-control via `independentOf: ["submitted_by"]` on the approval action.
- Every `Norn.decision` is a synchronous **rule** (RuleIR v2); human approvals use `Norn.approval` or `norn.decision@1`.

```ts check
import { Norn } from "@norn/authoring"
import { Schema } from "effect"

export const Vendor = Norn.type({
  name: "ap.Vendor",
  title: "Vendor",
  version: "1.0.0",
  properties: Schema.Struct({
    vendor_id: Schema.String,
    name: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["vendor_id"] }],
})

export const Bill = Norn.type({
  name: "ap.Bill",
  title: "Vendor bill",
  version: "1.0.0",
  properties: Schema.Struct({
    bill_id: Schema.String,
    vendor_id: Schema.String,
    currency: Schema.Literals(["USD", "EUR"]),
    subtotal: Norn.decimal(2, { currency: "currency" }),
    tax: Norn.decimal(2, { currency: "currency" }),
    total: Norn.decimal(2, { currency: "currency" }),
    submitted_by: Schema.String,
    status: Schema.Literals(["submitted", "approved", "rejected"]),
  }),
  identity: [{ name: "primary", properties: ["bill_id"] }],
  links: [{ id: "vendor", target: Vendor, cardinality: { to: "one", from: "many" } }],
  protected: ["submitted_by"],
  defaults: { status: "submitted" },
  lifecycles: [{
    property: "status",
    initial: ["submitted"],
    terminal: ["approved", "rejected"],
    transitions: [
      { id: "approve", from: ["submitted"], to: "approved" },
      { id: "reject", from: ["submitted"], to: "rejected" },
    ],
  }],
})

export const TotalMatchesSum = Norn.law("bill_total_matches_subtotal_plus_tax", {
  on: Bill,
  must: (self) => self.total === self.subtotal + self.tax,
  because: "A bill total must equal its subtotal plus tax.",
})

const SubmitBillInput = Schema.Struct({
  bill_id: Schema.String,
  vendor_id: Schema.String,
  currency: Schema.Literals(["USD", "EUR"]),
  subtotal: Norn.decimal(2, { currency: "currency" }),
  tax: Norn.decimal(2, { currency: "currency" }),
  total: Norn.decimal(2, { currency: "currency" }),
  submitted_by: Schema.String,
})

const BillRef = Schema.Struct({ bill_id: Schema.String })

export const SubmitBill = Norn.action({
  id: "ap.bill.submit",
  title: "Submit a vendor bill",
  version: "1.0.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: SubmitBillInput,
  output: BillRef,
  fromCaller: ["submitted_by"],
  slice: [{ name: "vendor", type: Vendor, key: { property: { from: "input", property: "vendor_id" } } }],
  createLinks: [{ link: "vendor", targetType: Vendor, targetIdField: "vendor_id" }],
  writes: [{ type: Bill, change: "created" }],
  effect: {
    kind: "upsert_input_object",
    type: Bill,
    objectIdField: "bill_id",
    writeMode: { kind: "create_only" },
  },
})

export const ApproveBill = Norn.action({
  id: "ap.bill.approve",
  title: "Approve a vendor bill",
  version: "1.0.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: BillRef,
  output: BillRef,
  writes: [{ type: Bill, change: "modified" }],
  effect: {
    kind: "fire_transition",
    type: Bill,
    objectIdField: "bill_id",
    lifecycle: "status",
    transition: "approve",
  },
  independentOf: ["submitted_by"],
})

export const BillAccess = Norn.access({
  id: "ap.bill.access",
  title: "Bill access policy",
  version: "1.0.0",
  rules: [
    {
      ruleId: "finance_manage_bills",
      actions: [SubmitBill, ApproveBill],
      resourceType: Bill,
      scope: { dimensions: ["org", "environment"] },
      allOf: [{ role: { anyOf: ["Finance"] } }],
    },
  ],
})
```

### 3.2 Synchronous rules (`Norn.decision`) and `norn-zen/7` expressions

Synchronous rules compile to JDM/ZEN (`RuleIR v2`) and never execute JavaScript at runtime. Pick the right `contract`:
- `contract: "sub_decision"` for pure helper rules with custom input/output schemas.
- `contract: "decide"` for top-level commit rules (must declare `input: { slice, event }` and `output: { facts, commands, timers }`).

Keep callbacks inside the `norn-zen/7` subset:
- **Allowed:** comparisons (`===`, `!==`, `<`, `<=`, `>`, `>=`), boolean ops (`&&`, `||`, `!`), checked arithmetic (`+`, `-`, `*`, `/`; **no `%`**), ternary `?:`, nullish coalescing `??`, property reads, string methods, array closures (`.some`, `.every`, `.filter`, `.map`, `.filter(...).length`), `Norn.sum`, `Norn.floor`, `Norn.byteLength`, `Norn.take`, date/timestamp/interval helpers (`parseDate`, `parseTimestamp`, `dateBefore`, `timestampBefore`, `timestampAtOrBefore`, `daysBetween`, `addDays`, `secondsBetween`, `addSeconds`, `intervalsOverlap`, `intervalGapSeconds`, `intervalIntersectionSeconds`, `resolveLocalTimestamp`).
- **Refused:** local helper function calls, `Date.now()`, `Math.random()`, `try`/`catch`, loops (`for`/`while`), mutation, and arbitrary imports.

```ts check
import { Norn } from "@norn/authoring"
import { Schema } from "effect"

export const TierRule = Norn.decision(
  {
    id: "pricing.tier.classify",
    title: "Classify order tier",
    version: "1.0.0",
    contract: "sub_decision",
    scopeRequired: ["orgId", "environmentId"],
    input: Schema.Struct({ amountMinor: Schema.Int, vip: Schema.Boolean }),
    output: Schema.Struct({ tier: Schema.Literals(["standard", "priority", "executive"]) }),
  },
  (input) => ({
    tier: input.vip || input.amountMinor >= 100_000
      ? "executive"
      : input.amountMinor >= 10_000
        ? "priority"
        : "standard",
  }),
)
```

### 3.3 Durable flows (`Norn.fn` + `Norn.flow` with `Effect.gen`)

A `Norn.flow` lowers at compile time into a Run entity (lifecycle state machine) and one JDM `decide` rule. The `Effect.gen` callback is read statically — never executed by JS. Declare external side effects as `Norn.fn` and typed failures as `Data.TaggedError`.

```ts flow
import { Data, Effect } from "effect"
import { Norn } from "@norn/authoring"

export class ChargeDeclined extends Data.TaggedError("ChargeDeclined")<{ readonly reason: string }> {}

export const loadOrder = Norn.fn<
  { readonly orderId: string },
  { readonly id: string; readonly totalMinor: number }
>({ id: "billing.load_order", version: "1.0.0" })

export const capturePayment = Norn.fn<
  { readonly orderId: string; readonly totalMinor: number },
  { readonly receiptId: string },
  ChargeDeclined
>({ id: "billing.capture_payment", version: "1.0.0" })

export default Norn.flow(
  { id: "billing.capture_flow", version: "1.0.0" },
  Effect.gen(function* () {
    const order = yield* Norn.perform("load", loadOrder, { orderId: "ord-1" })
    const payment = yield* Norn.perform("capture", capturePayment, {
      orderId: order.id,
      totalMinor: order.totalMinor,
    })
    return { orderId: order.id, receiptId: payment.receiptId }
  }),
)
```

### 3.4 Standalone questions (`Norn.question`)

```ts question
import { Norn } from "@norn/authoring"

export const WeeklySpend = Norn.question({
  name: "ap.weekly_spend",
  of: "ap.Bill",
  where: [{ property: "status", operator: "eq", value: "approved" }],
  measure: "ap.bill_total",
  by: [{ property: "submitted_at", grain: "week" }],
  asOf: {
    basis: "effective",
    from: "2026-01-05T00:00:00Z",
    to: "2026-12-28T00:00:00Z",
    freshness: { kind: "live", maxAgeMs: 5000 },
  },
  population: { kind: "authorized_objects" },
})
```

### 3.5 Calling actions from TypeScript (`@norn/sdk`)

Generate types with `bunx norn-ts codegen --ts src --out src/generated/norn.d.ts`, then handle all three `CallResult` arms (`receipt | pending | refused`):

```ts
import { createNornClient } from "@norn/sdk"
import type { ActionMap } from "./generated/norn.d.ts"

const client = createNornClient<ActionMap>({
  baseUrl: process.env.NORN_URL!,
  token: process.env.NORN_TOKEN!,
  scope: { orgId: "local", environmentId: "dev" },
})

const result = await client.call("ap.bill.submit", {
  input: { bill_id: "B-1", vendor_id: "V-1", currency: "USD", subtotal: "100.00", tax: "10.00", total: "110.00" },
  idempotencyKey: "submit-B-1",
})

switch (result.outcome) {
  case "receipt": /* committed */ break
  case "pending": /* awaiting human approval or flow step */ break
  case "refused": /* inspect result.code and result.message */ break
}
```

Note that `fromCaller` fields (`submitted_by`) are omitted from `ActionMap` inputs because the cell stamps them from the verified principal.

---

### 3.6 Beta 2 (`v0.2.0-beta.2`) foundations, builders, and automated checks

When modeling a new domain pack (under `packs/` or a downstream `norn.json` app) or refactoring an existing pilot:

1. **Anchor onto the L1 Constitution & 9 Foundation Packs (`registry/catalog.json`):**
   - Core constitutional primitives: `core.Principal`, `core.Evidence`, and `core.Observation` (C2/C3/C4 valid vs. recorded time).
   - Foundation packs: `core`, `rea`, `org`, `place`, `time`, `data`, `goals`, `governance`, `agreements` (8 of the 9 carry a `ProfilePin` in `registry/catalog.json`; `time` currently has `profilePin: null`).
   - Split your packs cleanly along the **5-axis pack taxonomy** (`foundation`, `domain`, `normative_overlay`, `connector`, `lexicon`) so statutory/tax rules (`normative_overlay`), vendor mappings (`connector`), and EN/AR copy (`lexicon`) stay decoupled from core business entities (`domain`).
2. **Use the Beta 2 typed TS/Effect builders** (`tools/norn-ts/src/builder/`, not yet re-exported on `@norn/authoring`'s `Norn.*` facade):
   - **`LB` (`lexicon.ts`, `LEXICON-1`):** localized labels, aliases, CLDR plurals, `UiString`, and locked domain glossary terms (checked for ambiguous aliases, glossary violations, and placeholder mismatches).
   - **`G` (`goals.ts`):** declare goals, quantified objectives, hard constraints, and local-to-global contribution edges using preemptive lexicographic tiers (`constitutional_hard` < `safety_harm_floor` < `legal_normative` < `strategic_mission` < `operational_target`). Safety/constitutional tiers are non-compensatory by construction and compiled by Ring-0 `norn-projections::optimization` to catch UNSAT bounds, unit mismatches, opposing objectives, and priority inversions statically.
   - **`BI` (`bi.ts`):** semantic metrics, forecasts, and scenario declarations.
   - **`DL` (`datalog.ts`):** declarative `norn.datalog.v1` governance / CoI / blast-radius rules.
3. **Action precondition root (`{ root: "context" }`):**
   - Action preconditions evaluate against `{ input, slice }` (`context`), not bare input fields. Always bind preconditions with `Norn.expression(Schema.Struct({ input: MyInput }), (ctx) => ..., { root: "context" })` so expressions reference `input.<field>` and pass finite-domain core-law preservation checks.
4. **Fail-closed reads, subtype keys, and verified upload ingest:**
   - Declare explicit `Norn.access` policies with `actions: ["norn.read"]` (and purpose-scoped `norn.read.slice`) for every sensitive entity; enforce with `norn check --forbid-unscoped-reads`.
   - Subtype composite identity keys may reference inherited properties (`#34`), making specialization onto L1/domain parents clean without duplicating key fields.
   - Use verified byte-upload intake (`#23`) to hash, verify, and ingest CSV/JSON payloads directly into admitted pinned typed mappings.
5. **Read all four advisory reports emitted automatically by `norn check` for admitted artifact sets** (rejected sets return only the refusal report):
   - **`"redTeam"`:** `scopeConfinement`, `unauthenticatedSettlements`, `selfRatifiableTransitions`, `unconstrainedWrites`, `rogueBlastRadius`, and `missingReadPolicies` (recursive CoI/delegation/goal-cascade checks live in the Rust `norn_checker::red_team::governance` API and are not yet attached to `norn check` JSON).
   - **`"structural"`:** `STRUCT-FP-1` WL+Aroma duplicate & near-duplicate clustering across all 9 IR surfaces, `BoundaryProbe` (`T - 1` vs `T` and `T` vs `T + 1` lower/upper threshold-cliff / smurfing detection), and `RelationProver` (equivalence, subsumption, contradiction proofs with honest evidence labels).
   - **`"ontologyLint"`:** naming/smells (`NORN-REL-001` scalar FK, `NORN-OBJ-002` mega object, `NORN-SRC-003` source mirroring) plus **modeling-gap auto-detection**:
     - `NORN-GAP-001` (`ontology.lint.unattached_state_enum`): state-like enum (`status`/`state`/`*_status`/`*_state`) with no lifecycle attached.
     - `NORN-GAP-002` (`ontology.lint.missing_upper_lifecycle`): entity links to a stateful upper-ontology/base type without extending it or declaring/inheriting a lifecycle.
     - `NORN-GAP-003` (`ontology.lint.unwired_lifecycle_transition`): declared manual transition not fired by any action or rule in the artifact set.
   - **`"obligations"`:** conservative proof-obligation inventory (`generated_unproved` vs `unavailable`; large multi-pack unions that exceed the 8,192-goal or 8 MiB portable challenge budget report `unavailable` with the exact budget count and should be checked per-pack).

---

## 4. Top 12 agent pitfalls → instant fixes

| Symptom / Mistake | Why it fails | Fix |
| --- | --- | --- |
| Writing `concept(...)`, `thing(...)`, `happening(...)`, `.where(...)`, `param(...)`, or importing `@norn/dsl` | Those are `TARGET`/`PROPOSED` design notations in `dx-spec.md`, not implemented constructors. | Use `Norn.type`, `Norn.interfaceType`, `Norn.action`, `Norn.law`, `Norn.setting`, `Norn.decision`, `Norn.flow` from `@norn/authoring`. |
| Using `Schema.Number` for money or quantities | Floating-point values are refused in exact arithmetic and money properties. | Use `Norn.decimal(scale, { unit })`, `Norn.decimal(scale, { currency: "prop" })`, or `Schema.Int`. Send decimals over JSON as strings (`"19.99"`). |
| Using `norn check src` instead of `norn check --source src` | Native Rust `norn check` requires `--source <path>` for `.ts` or `--artifacts <path>` for compiled JSON IR. | Run `norn check --source src` (or `bunx norn-ts check src --org ID --env ID`). |
| Running `bunx norn` and getting the wrong binary | `tools/norn-ts` exposes `norn-ts`, while the native Rust CLI is `norn`. | Use `norn` for native Rust commands (`check --source`, `test`, `mcp`, `eval`, `cell`) and `bunx norn-ts` for project/SDK commands (`setup`, `init`, `dev`, `codegen`, `plan`, `apply`). |
| Calling a local TS helper, `Date.now()`, `Math.random()`, `%`, or `for`/`while` inside `Norn.expression` / `Norn.decision` / `Norn.law` | Callbacks compile statically to `norn-zen/7` IR; JS runtime code never executes. | Inline expressions using supported operators, array closures (`.some`/`.every`/`.filter`/`.map`), and `Norn.*` / date helpers. |
| Passing `submitted_by` from caller input on a `protected` property | `ACTOR-STAMP-1` refuses caller-supplied values for protected actor fields. | Add `fromCaller: ["submitted_by"]` on the create action and omit it from SDK client calls. |
| Using `upsert_input_object` without explicit `writeMode` when stamping protected fields | Protected actor-stamping requires `{ kind: "create_only" }` so later updates cannot overwrite the creator. | Set `writeMode: { kind: "create_only" }` (or `"upsert"` / `"update_only"` / `{ kind: "draft_only", lifecycle, state }`). |
| Storing foreign keys only as `customer_id: Schema.String` without `links` | The checker cannot validate referential integrity or traverse link paths in questions/laws. | Declare `links: [{ id: "customer", target: Customer, cardinality: ... }]`, read the target in the action's `slice`, and populate via `createLinks`. |
| Adding `.github/workflows/` to a downstream Norn app | Downstream apps are zero-CI by contract; `norn check --source` refuses `.github/workflows/`. | Delete `.github/workflows/` from the app and run `norn fmt --check` + `norn check --source` locally. |
| Using `Norn.decision` when you want a human approval | `Norn.decision` is a synchronous automated rule (RuleIR v2), not a human gate. | Use `Norn.approval(...)` or a flow `Norn.perform` of `norn.decision@1`. |
| Using `contract: "decide"` with custom input/output fields | Top-level `decide` rules require `input: { slice, event }` and `output: { facts, commands, timers }`. | Use `contract: "sub_decision"` for pure helper rules, or wrap commit rules in `{ slice, event }` → `{ facts, commands, timers }`. |
| Writing raw JSON IR or editing `.norn/` by hand | IR is compiler-owned and content-addressed; hand edits drift from sources and fail hash/receipt checks. | Edit `src/*.ts` only and re-run `norn check --source` or `bunx norn-ts compile`. |
| Writing action preconditions with bare field names (`(x) => x.amount > 0`) instead of `context.input` | Action preconditions evaluate in `context` scope (`input.*` / `slice.*`), so bare identifiers evaluate as `null` and trigger `core.laws.preservation_violated`. | Wrap with `Norn.expression(Schema.Struct({ input: InputSchema }), (ctx) => ctx.input.amount > 0, { root: "context" })`. |
| Adding an enum `status` property without a `lifecycles` block, or leaving declared transitions unwired | `LIFE-SOUND-1..9` and transition guards never activate on plain enums, and dead transitions hide broken flows (`NORN-GAP-001` / `NORN-GAP-003`). | Attach a `lifecycles` block to state enums and wire every manual transition via `fire_transition` or a decide rule. |
| Claiming a law is "verified" because `check` passed | `admitted: true` means type/well-formedness/static checks passed, not a universal formal proof. | Run `bunx norn-ts explain law <id>` and report evidence honestly (`structural`, `bounded`, `runtime-enforced`, `checked proof`, or `unknown`). |

---

## 5. Honest boundaries (what is NOT built yet)

Do not waste time trying to author around these — report the gap instead:
- **No `concept()`, `.where()` defined classifiers, or conjunctive pack overlays** yet (tracked in `docs/authoring/dx-spec.md`).
- **No commit-path evaluation of defeasible `unless` / `severity: { override }` laws** yet (authoring/admission accepts `unless` syntax, runtime returns `core.laws.unsupported_semantics`).
- **No `norn call` CLI subcommand** yet — call actions via `curl` against `.norn/dev.json` or `@norn/sdk`.
- **No public npm/PyPI/crates.io registry packages** yet — internal projects install `@norn/authoring`, `@norn/cli`, and `@norn/sdk` from a checkout (`file:` dependencies created by `norn-ts init`) or `drop-*` release archives.
