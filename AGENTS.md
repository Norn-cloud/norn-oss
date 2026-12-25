# Norn contributor rules

This repository contains the typed Core engine (`norn-core`), checker, kernel, hosts, CLI and authoring tools.
Start with [CONTRIBUTING.md](CONTRIBUTING.md) and [QUICK_START.md](QUICK_START.md).

| Work | Read |
| --- | --- |
| App, pack, policy or connector | [norn-authoring skill](.agents/skills/norn-authoring/SKILL.md), [handbook](docs/authoring/agent-handbook.md), [typed declarations](crates/norn-authoring/README.md) |
| Screen, shell, map or agent overlay | [norn-ui-authoring skill](.agents/skills/norn-ui-authoring/SKILL.md), [DESIGN.md](DESIGN.md) |
| Engine, checker or proofs | this file, [CONTRIBUTING.md](CONTRIBUTING.md) |

## Every change

- State who can do what after the change, what is refused and what stays the same. Before handing over, compare the running result with that intent. Passing checks do not replace this comparison.
- One owner per change. Design owns screens, engine owns `crates/`, and the coordinator owns scope and wording. Hand over a request instead of editing another owner's area. The author never reviews their own change.
- Compile `@norn/authoring/v2` (typed Core / `RuleIR v3` / `ActionContract v2` / `EntityIR v2`) or Rust definitions to canonical JSON IR via `norn compile` / `norn check --source`. Change the source and regenerate IR, OpenAPI and SDK outputs (`--client-out` or `norn-ts codegen --ts`). Never edit generated artifacts directly.
- Code, schemas and executable checks define behavior. Keep commentary out of source, tests and doc attributes. Preserve binding metadata, executable doctests, literal test inputs and tool directives. Derive hover text and API indexes with `bun tools/lint/api.mjs --write`. Run the `source-comments` guard and add no suppression markers.
- Keep internal and customer names out of tracked files, commits and pull requests.

## Building an app

- Follow the [Norn authoring skill](.agents/skills/norn-authoring/SKILL.md). Find a reusable pack and copy the editable source with `norn add`. Keep the lock and review updates with `norn pack diff`. Declare the smallest typed change that delivers the workflow.
- Start with the installed CLI and the existing signed-in runtime. From the project root run `norn check` (or `norn check --source .` on older versions). A CLI built with `--features scenarios` can also run `norn test --source . <scenarios>`. Use declared bases, `--foundation` or `--base`. Downstream apps, their authored UI and SDK consumers have zero CI. Never scaffold a workflow or require a native engine build to change a domain.
- Use typed declarations, the common shell, admitted views and real scoped actions. Raw Exact contracts and Forma themes belong to shared renderer maintainers. Keep business logic in the model. A missing runtime binding is a shared capability gap. Keep it visible and use the working signed-in path. Do not build parallel React, HTML or login screens, hardcode records or broaden grants.
- Exercise the assembled result with an allowed actor and an unauthorized one. Check the persisted result, duplicate replay and workspace boundary. Record which properties each proof actually covers.

## Changing the engine

- Use `RUSTUP_TOOLCHAIN=1.100.0`. After dependency changes run `bun scripts/ci/moon-crates.ts`. `norn-gate registry boundaries` lists each crate's allowed dependencies.
- Before pushing run `norn-gate check` (guards, locks, name-gate, Verus, Spock, cargo; pass `--no-proofs` or `--no-cargo` to opt out). Keep guards intact and restrict ambient environment reads to `norn-gate registry laws`.
- PR CI runs Verus proofs, Spock specs, and fast deterministic checks; nightly/release runs `insta` snapshots, Hegel PBT, and VOPR/DPOR/model simulation. Report checked proofs, exhaustive finite checks, structural checks, runtime enforcement, samples and unknowns separately.
- Follow the No-Theater Verification Standard for engine assurance:
  1. **Sealed Typestate Witnesses at Boundaries**: enforce canonical keys, verified labels, disclosed rows, and transactional snapshots via private-constructor Rust types so bypasses fail at `rustc` compile time (never add new `syn` AST string-matchers to compensate for unsealed types).
  2. **No Mirror Lemmas or Pre-Computed Boolean Leaves**: every Verus contract must prove an independent relational, inductive, or refinement property over real boundary data — not repeat its body or accept booleans pre-computed by unverified glue.
  3. **Glue-Mutation Controls**: fault controls must cover caller/boundary glue, not only proof leaves.
  4. **Ungameable Metrics & Zero Grade Inflation**: never invent empty-gap micro-layers or count unit/route membership as whole-journey proof; report all 6 evidence classes separately.
  5. **Strict Test-Deletion Rule**: delete unit tests only when an S-grade relational Verus theorem + sealed type entails the entire assertion surface (including errors and conversions); preserve SQLite/WAL/reopen/VOPR, wire/serde, HTTP/WS/crypto, concurrency, native↔WASM parity, and live conformance tests.
