# Runnable typed authoring

Use the native `norn` CLI to compile and check typed authoring modules. The CLI
runs the checker in process; the TypeScript SDK CLI is limited to declaration
generation.

From the repository root:

```sh
norn check --source fixtures/authoring_v2/commerce/commerce.ts --org example --env local --foundation
norn compile fixtures/authoring_v2/commerce/commerce.ts --org example --env local --out /tmp/commerce.json --client-out /tmp/commerce.client.ts
```

Compilation reads module syntax without running application code. The checker
report includes admission diagnostics and the canonical receipt digest. Changing
a definition requires checking it again.

The [release registry](../../../crates/norn-skeleton-guard/src/release.rs) lists
executable release evidence and remaining gaps. See the [authoring handbook](../agent-handbook.md)
for `@norn/authoring/v2` (`RuleIR v3`, `ActionContract v2`, `EntityIR v2`).
