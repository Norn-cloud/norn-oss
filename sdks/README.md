# Core contracts

CI checks `norn openapi`, generated SDK types and the IR schema mirror.
After IR schema generation, run

```sh
cp crates/norn-ir/schema/artifact_envelope.schema.json sdks/openapi/norn-ir.schemas.json
```

`norn openapi` is the source for `sdks/openapi/norn-api.openapi.json`; CI compares
that exact output with the tracked document and generated SDK types. Run `bun run
generate` in `packages/norn-sdk` to refresh `src/generated/norn-api.ts`.

The former 74-path document and generated SDK types are retained at
`sdks/openapi/norn-api.legacy.openapi.json` and
`packages/norn-sdk/src/legacy/generated/norn-api.ts`. Run `bun run generate:legacy`
to reproduce those types. Legacy operations are available only from `@norn/sdk/legacy`.
