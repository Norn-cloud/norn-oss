# `@norn/authoring` (`norn-ts`)

Typed `@norn/authoring/v2` authoring surface, runtime client, and TypeScript `.d.ts` codegen.
For compiling, checking, testing, and serving `@norn/authoring/v2` definitions, use the native
[norn CLI](../../crates/norn-cli/README.md) (`norn compile`, `norn check --source`, `norn test`).

## Exports

- `@norn/authoring` / `@norn/authoring/v2` (`src/v2/index.ts`): typed Core domain, object, rule, action, law, access, view, and lexicon builders plus nominal brands (see [norn-authoring](../../crates/norn-authoring/README.md)).
- `@norn/authoring/client` and `@norn/authoring/client/effect`: runtime HTTP and Effect clients for `norn compile --client-out` modules.
- `@norn/authoring/codegen`: v2 TypeScript `.d.ts` generator over compiled JSON artifact sets.

## CLI (`norn-ts`)

- `norn-ts codegen --ts <artifacts.json|artifact-dir> [--base <artifacts>]... [--out FILE.d.ts] [--check]`: emits deterministic types-only `.d.ts` (`ActionMap`, `ObjectMap`, `DefinitionsDigest`) from compiled EntityIR v2 / ActionIR JSON artifacts.
- `norn-ts --version` / `norn-ts --help`.

## Development

```sh
bun install --frozen-lockfile
bun run typecheck
bun run lint
bun test
```
