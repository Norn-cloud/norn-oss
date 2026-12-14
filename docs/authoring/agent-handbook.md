# Authoring handbook

Check: `norn check --source <path> --org <org> --env <env> [--foundation]`.

## Typed Core (`@norn/authoring/v2`)

[API](../../tools/norn-ts/src/v2/index.ts), [guide](../../crates/norn-authoring/README.md):
- [Commerce](../../fixtures/authoring_v2/commerce/commerce.ts): objects, ledgers, access.
- [Late fee](../../tools/norn-ts/templates/agent-v2/accepted.ts): Core rule (`norn-core/1`).

## `@norn/authoring`

[API](../../tools/norn-ts/profile/norn-authoring.d.ts):
[Bills](../../tools/norn-ts/fixtures/handbook/actions/recipe.ts),
[Tiers](../../tools/norn-ts/fixtures/handbook/decisions/recipe.ts),
[Capture](../../tools/norn-ts/fixtures/handbook/flow.source.ts),
[Spend](../../tools/norn-ts/fixtures/handbook/question.ts).
