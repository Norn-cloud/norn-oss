# Authoring handbook

Check: `norn check --source <path> --org <org> --env <env> [--foundation]`.
Compile with typed client: `norn compile <path> --org <org> --env <env> --client-out generated/norn.ts`.

## Typed Core (`@norn/authoring/v2`)

Produces `norn-core/1` (`RuleIR v3`, `ActionContract v2`, `EntityIR v2`).
[API](../../tools/norn-ts/src/v2/index.ts), [guide](../../crates/norn-authoring/README.md):
- [Commerce](../../fixtures/authoring_v2/commerce/commerce.ts): objects, ledgers, access.
- [Late fee](../../tools/norn-ts/templates/agent-v2/accepted.ts): Core rule (`norn-core/1`).
- [Domain examples](../../fixtures/authoring_v2/domain_examples): inferred inputs, guard revisions, schema upgrades.
