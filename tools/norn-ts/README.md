# Typed authoring (`@norn/authoring`, `norn-ts`)

Norn compiles `@norn/authoring/v2` (typed Core / `norn-core/1`) and `@norn/authoring`
(Effect Schema + `Effect.gen` flows) to canonical JSON IR without executing user code.
The Rust checker decides admission.

Install exact dependencies with `bun install --frozen-lockfile`. Run `bun src/cli.ts`
here or `bunx norn-ts` in a scaffolded project. For native `norn` vs `norn-ts`, setup,
and runtime cache paths (`XDG_CACHE_HOME`, `NORN_CHECKER_WASM_PKG`, `NORN_DEV_HOST_BIN`,
`NORN_BIN`), see [QUICK_START.md](../../QUICK_START.md) and the
[authoring handbook](../../docs/authoring/agent-handbook.md).

## Exports

- `@norn/authoring` (`profile/norn-authoring.d.ts`): v1 builders and Effect flows.
- `@norn/authoring/v2` (`src/v2/index.ts`): typed Core domain/rule/action/access/view/lexicon builders and nominal brands (see [v2 guide](../../crates/norn-authoring/README.md)).
- `@norn/authoring/client` and `@norn/authoring/client/effect`: runtime client for `norn compile --client-out` modules.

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

Run `norn-gate check --no-cargo` and `bun test`.

### Embedded rows and typed catalogs

Preview [typed catalogs](../../crates/norn-authoring/tests/fixtures/v2/dx/catalog.ts) with
`norn apply --artifacts set.json --manifest rows.json --state live.json`
(use `{"format":"norn.apply/1","resources":[]}` for embedded rows alone).
Run `bunx norn-ts seed` with the same flags against local dev governed actions taking
`{objectType,key,fields}`. Include inherited keys, omit generated IDs, and refresh snapshots after writes.

Set `NORN_BIN` to the `norn` binary, then run `bun test test/domain-examples.test.ts` to exercise
the [v2 domain examples](../../fixtures/authoring_v2/domain_examples) (inferred inputs, guard revisions, schema upgrades).

### Standalone typed questions

`bun src/cli.ts question file.ts` (or native `norn question file.ts`) emits candidate `QuestionIR`
from `Norn.question({ name, of, where, measure, by, asOf, population })` (`population: { kind: "authorized_objects" }`,
`asOf: { basis: "effective", from, to, freshness }`). The Rust compute checker admits the candidate and
selected metrics before execution; [scrap-yield.ts](fixtures/questions/scrap-yield.ts) is checked in
[compiler parity tests](../../crates/norn-authoring/tests/compiler_parity.rs).
