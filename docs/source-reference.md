# Source reference

[`fixtures/authoring_v2/treasury/app.ts`](#fixturesauthoring_v2treasuryappts) · [`fixtures/examples/purchase-requests/src/purchasing.ts`](#fixturesexamplespurchase-requestssrcpurchasingts) · [`fixtures/packs/batches/batches.ts`](#fixturespacksbatchesbatchests) · [`fixtures/packs/compartmented-ifc/compartmented.ts`](#fixturespackscompartmented-ifccompartmentedts) · [`fixtures/packs/scans/scans.ts`](#fixturespacksscansscansts) · [`fixtures/packs/single-currency-clearing/clearing.ts`](#fixturespackssingle-currency-clearingclearingts) · [`scripts/ci/local-fast-loop.ts`](#scriptscilocal-fast-loopts) · [`scripts/ci/test-tiers.test.ts`](#scriptscitest-tierstestts) · [`scripts/ci/test-tiers.ts`](#scriptscitest-tiersts) · [`scripts/importers/erpnext-runtime.ts`](#scriptsimporterserpnext-runtimets) · [`sdks/python/models/demo/sales.ts`](#sdkspythonmodelsdemosalests) · [`tools/lint/norn-v2-preset.js`](#toolslintnorn-v2-presetjs) · [`tools/lint/plugins/norn-anti-forgery.js`](#toolslintpluginsnorn-anti-forgeryjs) · [`tools/lint/plugins/norn-anti-slop.js`](#toolslintpluginsnorn-anti-slopjs) · [`verification/ontology/scripts/build-company-commerce-pack.ts`](#verificationontologyscriptsbuild-company-commerce-packts) · [`verification/ontology/scripts/semantic-check.ts`](#verificationontologyscriptssemantic-checkts) · [`verification/ontology/scripts/validate-semantics.ts`](#verificationontologyscriptsvalidate-semanticsts)

## [../fixtures/authoring_v2/treasury/app.ts](../fixtures/authoring_v2/treasury/app.ts)

### `submitBlindCount`

A blind count: the cashier submits what they counted and never sees the expected balance.

### `shiftStatus`

The shift's lifecycle status, once loaded.

### `refusalNote`

What the cashier sees for each refusal `reconcile_count` may raise; the switch is exhaustive over the generated union.

## [../fixtures/examples/purchase-requests/src/purchasing.ts](../fixtures/examples/purchase-requests/src/purchasing.ts)

### `Priced`

What a supplier and a request share: the currency they deal in.

## [../fixtures/packs/batches/batches.ts](../fixtures/packs/batches/batches.ts)

### `BatchAccess`

Who records a batch on a hosted cell: its members, admins and owner.

## [../fixtures/packs/compartmented-ifc/compartmented.ts](../fixtures/packs/compartmented-ifc/compartmented.ts)

### `CreateUnmarkedDispatch`

Positive witness: reads only unmarked `dossier.code`, so `createLinks` commits with 0 compartment taint.

### `CreateAlphaInfluencedDispatch`

Adversarial predicate-influence witness: reads `compartment.alpha` before `createLinks`, forcing refusal.

### `CreateJointInfluencedDispatch`

Conjunction witness: reads BOTH `alpha_brief` and `beta_brief` without `createLinks`; inherits `alpha ∪ beta`.

## [../fixtures/packs/scans/scans.ts](../fixtures/packs/scans/scans.ts)

### `CorrectScannedDocument`

The governed correction: a patch of the total that records why, from which
evidence object, and who (the verified actor, never caller input). The
document's laws run on the corrected values, so a correction that breaks
them is refused with the law's pin.

### `LineCorrectionWriter`

The line correction's writer: the line takes the printed amount, and its
document records the correction (and takes its printed total, when that was
misread too), in one commit. The document's law sums its lines as the
commit leaves them, so it judges the corrected whole. Who corrected is the
verified actor.

### `CorrectDocumentLine`

The governed correction of one printed line: the line's amount as printed,
cited by the evidence read for that line. The document's law is checked
again over its lines with the corrected amount; when the document's printed
total was misread too, the same correction fixes it, so the law judges both
at once.

### `CorrectionAccess`

Who may correct: a data steward, or any member of the org.
A line correction also patches its document (the total, when it was misread
too), so the line action is granted on both the lines and the documents.

## [../fixtures/packs/single-currency-clearing/clearing.ts](../fixtures/packs/single-currency-clearing/clearing.ts)

### `SettlePayment`

Single-turn atomic settlement: consumes the authenticated AML/sanctions
`FunctionReceipt` (`acceptReceipt`), checks that `reservation_id` matches
the payment's stored reservation, writes `screening_digest` +
`screening_decision`, captures the funded USD quantity reservation
(`post_reservation`), and transitions `reserved -> settled` in one SQLite commit.

## [../scripts/ci/local-fast-loop.ts](../scripts/ci/local-fast-loop.ts)

Local fast-verification loop with low RAM, zero linking, and cached proof delegation.

Runs up to four stages reusing `norn-gate` as the single source of truth for guards
and proof suites:

1. `gate`  -- `norn-gate local --fast` (or `norn-gate check --no-cargo --only <subset>`),
              skipped cleanly if `norn-gate` is not installed.
2. `spock` -- Bootstraps checksum-pinned Spock `v0.18.0` and Z3 `4.15.4.0` under
              `$NORN_TOOLS_DIR` (default `~/.cache/norn-tools`) and delegates to
              `norn-gate prove --spock --json`.
3. `verus` -- Bootstraps checksum-pinned Verus `0.2026.11.22.1ce6a59` under
              `$NORN_TOOLS_DIR` and delegates to `norn-gate prove --verus --json`.
4. `cargo` -- `cargo check` (or `cargo clippy` with `--clippy`) with
              `RUSTUP_TOOLCHAIN=1.100.0` and zero linking (never `build`/`test`/`run`,
              never `--target-dir`, `--release`, `-j`/`--jobs`, or `+toolchain`).

Examples:
  bun scripts/ci/local-fast-loop.ts --crate norn-core
  bun scripts/ci/local-fast-loop.ts --proofs-only
  bun scripts/ci/local-fast-loop.ts --skip-cargo
  bun scripts/ci/local-fast-loop.ts --bootstrap-only
  bun scripts/ci/local-fast-loop.ts --crate norn-core --clippy --json

## [../scripts/ci/test-tiers.test.ts](../scripts/ci/test-tiers.test.ts)

### `evalNextestFilter`

Recursive-descent evaluator for the emitted cargo-nextest filterset DSL:
  expr   := orExpr
  orExpr := andExpr ( '|' andExpr )*
  andExpr:= unary ( '&' unary )*
  unary  := 'not' '(' expr ')' | '(' expr ')' | atom
  atom   := 'all()' | 'none()' | 'package(=' id ')' | 'kind(=' id ')' | 'binary(=' id ')' | 'test(/' regex '/)'

## [../scripts/ci/test-tiers.ts](../scripts/ci/test-tiers.ts)

### `stripRustCommentsAndStrings`

Strip Rust comments and string/char literals while preserving newlines and
replacing string/comment interiors with spaces so brace matching and keyword
scans never see comments or string literals.

### `buildRustNextestFilter`

Build an exact `cargo nextest -E` filter expression for `tier` scoped to `packages`
(or all workspace packages when omitted).

Parity guarantee by construction:
- `all`: returns `null` (no filter; executes every test across lib, bin, and test targets).
- `fast`: selects `fastOnly ∪ releaseEvidenceHeavy` across all targets (lib, bin, test),
  so every deterministic test AND every `release.rs` `runnable-status` row runs.
- `heavy`: selects `not(<fastOnly>)` across all targets (lib, bin, test), which is the
  exact logical complement of `fastOnly` — covering EVERY property, Hegel, insta snapshot,
  simulation, DST, DPOR, VOPR, and fuzz test in `lib`, `bin`, and `test` targets (and any
  newly added test automatically defaults to `heavy`).

## [../scripts/importers/erpnext-runtime.ts](../scripts/importers/erpnext-runtime.ts)

Acquire checksum-pinned interoperability test schemas outside the source tree.

### `extract`

An archive pin lists the members tests read, each with its own digest; only those members are written, under plain names.

## [../sdks/python/models/demo/sales.ts](../sdks/python/models/demo/sales.ts)

### `ChurnPrediction`

One customer's churn prediction from one applied model version.

### `RecordChurnPrediction`

Create-only, by the convention `norn_models.apply_model` follows
(`<namespace>.<lowercased type>.record`). The scored customer and a
production model version must exist; both are linked.

### `ChurnModel`

Churn risk from tenure, spend and plan. Its internals stay opaque: the caller's `predict` computes it.

## [../tools/lint/norn-v2-preset.js](../tools/lint/norn-v2-preset.js)

Oxlint anti-forgery and anti-slop preset for apps built on `@norn/authoring/v2`: run
`oxlint --config node_modules/@norn/lint/norn-v2-preset.js`, or spread it into an app config.

## [../tools/lint/plugins/norn-anti-forgery.js](../tools/lint/plugins/norn-anti-forgery.js)

Norn anti-forgery rules for downstream app repos. Brands and proofs are author and agent
guardrails (Cedar and the Ring 0 kernel stay the runtime authority); these rules keep code from
minting them by cast, and keep hands off signed files under `generated/`.

### `collectAliases`

Local names that denote a brand: renamed imports, and type aliases or interfaces carrying one (any scope).

## [../tools/lint/plugins/norn-anti-slop.js](../tools/lint/plugins/norn-anti-slop.js)

### `LANGUAGES`

Norn anti-slop rules: patterns coding agents emit that hide failures or bypass Norn's typed
authoring. Swallowed errors, optional fields smuggled through `...(cond ? x : {})`, and
hand-rolled `{ en, ar }` maps that belong in a `Norn.labels` catalog or a builder's `label`.

## [../verification/ontology/scripts/build-company-commerce-pack.ts](../verification/ontology/scripts/build-company-commerce-pack.ts)

Build the checked-in company-commerce v0 pack from pinned projections.

## [../verification/ontology/scripts/semantic-check.ts](../verification/ontology/scripts/semantic-check.ts)

Run the closed registry, structural, OWL, and SHACL v0 checks.

## [../verification/ontology/scripts/validate-semantics.ts](../verification/ontology/scripts/validate-semantics.ts)

Run bounded OWL 2 RL and SHACL differential checks over the v0 registry.
