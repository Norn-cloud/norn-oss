# Norn

Norn is an embedded Rust engine for typed definitions, checked decisions over typed Core (`norn-core`), and transactional cells. The checker issues content-addressed admission receipts, the kernel admits effects, and SQLite cells record ordered commits.

Start with the [quickstart](QUICK_START.md) and [authoring handbook](docs/authoring/agent-handbook.md). The [release registry](crates/norn-skeleton-guard/src/release.rs) lists executable release evidence and remaining gaps.

## Working in the repository

- Author definitions in `@norn/authoring/v2` or `@norn/authoring` ([norn-ts](tools/norn-ts/README.md), [norn-authoring](crates/norn-authoring/README.md)) or Rust. Both compile to canonical JSON IR. The [native CLI](crates/norn-cli/README.md) checks source, manages packs (`add`, `pack`), serves MCP/tools, and runs local or self-hosted cells.
- Follow execution through [norn-core](crates/norn-core/README.md), [checker](crates/norn-checker/README.md), [kernel](crates/norn-kernel/README.md), and [cell host](crates/norn-cell/README.md). See [registry](registry/README.md) and [packs](packs/README.md) for ontology packs, and [SDK](packages/norn-sdk/README.md) for wire types.
- Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup and [the guard guide](crates/norn-skeleton-guard/README.md) for dependency, source and regression checks. Run `moon run scripts:core` for core checks.

Norn-owned code is licensed under [Apache-2.0](LICENSE). Third-party licences and notices remain intact.
