# Typed authoring

Norn type-checks Effect Schema shapes and `Effect.gen` flows against pinned
declarations. The native compiler lowers syntax to IR without running the
definitions. The Rust checker decides admission.

Install the exact dependencies with `bun install --frozen-lockfile`.

## Fast local setup (no Rust build)

Run `bun src/cli.ts setup` here or `scripts/dev/fetch-local-runtime.sh` from the repo root.
Commands discover the runtime via `XDG_CACHE_HOME` or `NORN_CACHE_DIR`.
For local builds set `NORN_CHECKER_WASM_PKG`, `NORN_DEV_HOST_BIN` or `NORN_BIN`.

## Which CLI (`norn` vs `norn-ts`)

Run `bun src/cli.ts` here or `bunx norn-ts` in a scaffolded project.
The native Rust CLI is `norn`. See the [checked recipes](../../docs/authoring/agent-handbook.md).

## Commands

- `setup [--version TAG] [--base-url URL]` fetches and SHA-256 verifies the prebuilt `norn-checker-wasm`, `norn-dev-host`, and `norn` runtime into `$XDG_CACHE_HOME/norn/runtime/`.
- `init <dir>` creates a project (`norn.json`, `src/`, `AGENTS.md`) and installs it.
- `dev [--port N] [--json]` runs the native dev host (`norn-dev-host`, from
  `norn-cell-do`; auto-discovered from `$XDG_CACHE_HOME/norn/runtime/bin/norn-dev-host`
  after `norn setup`, or overridden via `NORN_DEV_HOST_BIN`) over the
  project and reinstalls every save that is admitted.
- `fmt [path...] [--check]` formats typed sources.
- `check <pack-dir|file.ts> --org ID --env ID` compiles and admits a set.
- `compile <pack-dir|file.ts> --org ID --env ID --out FILE` writes its IR array.
- `profile <file.ts>` reports whether a file stays inside the supported syntax.
- `question <file.ts>` and `dashboard <file.ts>` emit candidate `QuestionIR` and
  dashboard values.
- `codegen --ts <artifacts.json|artifact-dir|pack-dir|project-dir> [--base <artifacts>]... [--out FILE.d.ts] [--check]`
  emits one deterministic, types-only `.d.ts` for an admitted set: `ActionMap`
  (action id → the input a caller sends, without actor-derived `fromCaller`
  fields, and the declared output; exact decimals as `string`), `ObjectMap` and
  `DefinitionsDigest`, for the `@norn/sdk` client. `--base` resolves shared value
  types and supertypes (`--base registry/core/artifacts` for registry packs)
  without typing them. A compiled set is read as admitted; a pack or project is
  admitted first. Shapes outside the closed dialect fail the run; `--check`
  fails on drift.
- `plan|apply <pack-dir|file.ts> --url URL --org ID --env ID` sends a pack to a
  running hosted cell's `definitions:plan` / `:apply`; the cell decides and installs
  only for an owner or admin. Credentials come from the environment
  (`--password-env VAR` with `--email`, or `--token-env VAR`).
- `explain <action|law|concept> <id> [--json]` explains a declaration of the project: what it reads and writes, the laws that apply, and refusals as code frames.

See the [quickstart](../../QUICK_START.md). Run `bun run typecheck` and `bun test`.

### Embedded rows

Preview [typed catalogs](../../crates/norn-authoring/tests/fixtures/v2/dx/catalog.ts) with
`norn apply --artifacts set.json --manifest rows.json --state live.json`.
Use `{"format":"norn.apply/1","resources":[]}` for embedded rows alone.
Run `bunx norn-ts seed` with the same flags to send changes to local dev
governed actions taking `{objectType,key,fields}`. Include inherited keys, omit
generated IDs, and refresh the snapshot after writes.

### Typed catalog workflows

Set `NORN_BIN` to the `norn` path printed by setup, then run
`bun test test/domain-examples.test.ts`.

The [examples](../../fixtures/authoring_v2/domain_examples) infer inputs from
writes. Manuscript acceptance declares its guard revision. Tests count copies
and upgrade both schemas with synthetic roles and IDs. Publication updates
catalog state only.

### Standalone typed questions

`bun src/cli.ts question file.ts` emits candidate `QuestionIR` values from
`Norn.question({ name, of, where, measure, by, asOf, population })`. `of` is an
object definition reference or installed qualified name, `measure` is an exact
metric identity, and direct predicates/dimensions retain the existing IR shape.
The initial population is `{ kind: "authorized_objects" }`; the host resolves
scope, visibility, source pins and population identity.
`asOf` declares `{ basis: "effective", from, to, freshness }`. The ordinary Rust
compute checker must admit the candidate and selected metric definitions before
execution. Knowledge-time policy, richer populations, rendering and ambiguity
interpretation remain separate qualification work.

The native scrap-yield correspondence golden is regenerated with
`bun src/cli.ts question fixtures/questions/scrap-yield.ts --out fixtures/questions/scrap-yield.question.json`.
The authoring suite checks reproduction; the exact cell suite strictly decodes
that same golden, compares it with the admitted native plan and evaluates it.
