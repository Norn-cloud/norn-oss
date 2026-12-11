# Typed authoring

Norn type-checks Effect Schema shapes and `Effect.gen` flows against pinned
declarations. The native compiler lowers syntax to IR without running the
definitions. The Rust checker decides admission.

Install the exact dependencies with `bun install --frozen-lockfile`.

## Fast local setup (no Rust build)

Download the verified prebuilt runtime (`norn-checker-wasm`, `norn-dev-host`, and `norn`) once into `$XDG_CACHE_HOME/norn/runtime/`:

```bash
bun src/cli.ts setup                  # or from repo root: scripts/dev/fetch-local-runtime.sh
```

Once cached, `norn check`, `norn explain`, and `norn dev` auto-discover `$XDG_CACHE_HOME/norn/runtime/` with zero extra environment variables (respecting `XDG_CACHE_HOME` and `NORN_CACHE_DIR`). Override with `NORN_CHECKER_WASM_PKG` or `NORN_DEV_HOST_BIN` whenever testing a local Rust build (for example from `crates/norn-checker-wasm/scripts/build-pkg.sh`).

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

The [quickstart](../../QUICK_START.md) walks through setup and local development.
`bun run typecheck` and `bun test` exercise the profile, compiler,
builders and native/WASM checker contracts.

### Typed catalog workflows

Run `bun test test/domain-examples.test.ts` with the matching native CLI.
The [examples](../../fixtures/authoring_v2/domain_examples) infer inputs from
direct writes. Manuscript acceptance explicitly references the revision used
in its guard. The test measures remaining copies and exercises both workflows
through an additive schema change. Actors supply synthetic roles and subject IDs.
Publication changes catalog state. External document delivery is out of scope.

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
