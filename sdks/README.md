# Core contracts

CI checks `norn openapi`, generated SDK types and the IR schema mirror.
After IR schema generation, run

```sh
cp crates/norn-ir/schema/artifact_envelope.schema.json sdks/openapi/norn-ir.schemas.json
```

`bun run generate` in `packages/norn-sdk` writes Effect Schema and derived types from
`sdks/openapi/norn-api.openapi.json` to `src/generated/norn-api.ts`.
