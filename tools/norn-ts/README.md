# Typed authoring (`@norn/authoring/v2`, `norn-ts`)

[Norn TypeScript authoring and client reference](API.md)

Norn compiles `@norn/authoring/v2` (typed Core / `norn-core/1`: `RuleIR v3`,
`ActionContract v2`, `EntityIR v2`) to canonical JSON IR without executing user code.
The Rust checker decides admission.

Install exact dependencies with `bun install --frozen-lockfile`. Run `bun src/cli.ts`
here or `bunx norn-ts` in a scaffolded project. For native `norn` vs `norn-ts`, setup,
and runtime cache paths (`XDG_CACHE_HOME`, `NORN_CHECKER_WASM_PKG`, `NORN_DEV_HOST_BIN`,
`NORN_BIN`), see [QUICK_START.md](../../QUICK_START.md) and the
[authoring handbook](../../docs/authoring/agent-handbook.md).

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

Actionable capacity plans require a live native host. On WebAssembly and pinned mounts, omit the target for read-only forecasts. Retry a lost submission response with the same selection, certificate and idempotency key. A new certificate represents a new decision.

The client retains the first forecast for each series and closed period. Subsequent governed snapshots supply realized counts, and corrections append a new outcome. `trackCapacity` subscribes without a panel. `recordCapacity` records a single returned certificate. Business periods and snapshot versions are independent clocks. Pass both to `history.score(period, snapshotVersion)` for a historical cutoff. History is local to this browser and key. Offline periods outside the returned observation window remain missing. Clearing site data removes local history. Use the returned per-series report when a history contains several models.

## `norn-ts` commands

- `setup [--version TAG] [--base-url URL]` fetches and SHA-256 verifies prebuilt `norn-checker-wasm`, `norn-dev-host`, and `norn` into `$XDG_CACHE_HOME/norn/runtime/`.
- `init <dir> [--template starter|empty|three-systems]` scaffolds `norn.json`, `src/`, `AGENTS.md`, and `.agents/traits/`.
- `dev [--port N] [--load FILE]... [--json]` runs `norn-dev-host` (auto-discovered after `norn-ts setup` or via `NORN_DEV_HOST_BIN`) and reinstalls admitted saves.
- `fmt [path...] [--check]` formats typed sources.
- `check <pack-dir|file.ts> --org ID --env ID` compiles and admits through WASM.
- `compile <pack-dir|file.ts> --org ID --env ID --out FILE` writes canonical IR.
- `profile <file.ts>` checks whether a file stays inside the supported syntax.
- `question <file.ts>` and `dashboard <file.ts>` emit candidate `QuestionIR` and dashboard JSON.
- `codegen --ts <artifacts.json|artifact-dir|pack-dir|project-dir> [--base <artifacts>]... [--out FILE.d.ts] [--check]` emits deterministic types-only `.d.ts` (`ActionMap`, `ObjectMap`, `DefinitionsDigest`) for `@norn/sdk`. Use `--base` (e.g. `registry/core/artifacts`) for shared value types/supertypes; `--check` fails on drift. For `@norn/authoring/v2` modules, prefer native `norn compile --client-out`.
- `plan|apply <pack-dir|file.ts> --url URL --org ID --env ID` calls a hosted cell's `definitions:plan`/`:apply` (`--password-env` + `--email`, or `--token-env`).
- `explain <action|law|concept> <id> [--json]` explains a project declaration, its reads/writes, laws, and refusals.

Run `norn-gate check --no-proofs --no-cargo` and `bun test`.

### Embedded rows and typed catalogs

Preview [typed catalogs](../../crates/norn-authoring/tests/fixtures/v2/dx/catalog.ts) with
`norn apply --artifacts set.json --manifest rows.json --state live.json`
(use `{"format":"norn.apply/1","resources":[]}` for embedded rows alone).
Run `bunx norn-ts seed` with the same flags against local dev governed actions taking
`{objectType,key,fields}`. Include inherited keys, omit generated IDs, and refresh snapshots after writes.

Set `NORN_BIN` to the `norn` binary, then run `bun test test/domain-examples.test.ts` to exercise
the [v2 domain examples](../../fixtures/authoring_v2/domain_examples) (inferred inputs, guard revisions, schema upgrades).

## Generated API help

Generated TypeScript exports two types with no runtime code. `$NornGenerated` identifies the generator. The native client's `$NornDocs` maps exported names and marked row fields to their descriptions, for example `$NornDocs["CashDrawerRow"]`. In types-only declarations, `$NornDocs` indexes declaration help by line. Decimal fields get editor hover text from the validated scale. Regenerate the module whenever definitions change.
