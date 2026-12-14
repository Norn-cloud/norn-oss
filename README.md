# Norn

Norn is an embedded Rust engine for typed definitions, checked decisions and transactional cells. The checker issues content-addressed admission receipts. The kernel admits effects, and SQLite cells record ordered commits.

Start with the [quickstart](QUICK_START.md) and [checked TypeScript recipes](docs/authoring/agent-handbook.md). The [release registry](crates/norn-skeleton-guard/src/release.rs) lists the behaviors covered by executable examples and the remaining gaps.

## Working in the repository

- Author definitions with [norn-ts](tools/norn-ts/README.md) or Rust. Both compile to canonical JSON IR. The [native CLI](crates/norn-cli/README.md) checks source and runs local cells.
- Follow a decision through the [checker](crates/norn-checker/README.md), [kernel](crates/norn-kernel/README.md) and [cell host](crates/norn-cell/README.md). The [SDK](packages/norn-sdk/README.md) contains generated wire types.
- Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup and [the guard guide](crates/norn-skeleton-guard/README.md) for dependency, source and regression checks. Run `moon run scripts:core` for the core checks.

Norn-owned code is licensed under [Apache-2.0](LICENSE). Third-party licences and notices remain intact.
