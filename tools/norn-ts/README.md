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
`DefinitionsDigest` types for `@norn/sdk`. Use `--base` (for example,
`registry/core/artifacts`) for shared value types and supertypes; `--check` fails
when output differs. For typed authoring modules, prefer native `norn compile
--client-out`.

Authoring references: the [v2 guide](../../crates/norn-authoring/README.md) and
the [agent handbook](../../docs/authoring/agent-handbook.md).
