# Norn contributor rules

This repository contains the typed Core engine (`norn-core`), checker, kernel, hosts, CLI and authoring tools.
Start with [CONTRIBUTING.md](CONTRIBUTING.md) and [QUICK_START.md](QUICK_START.md).
Use [DESIGN.md](DESIGN.md) for UI boundaries, the [authoring handbook](docs/authoring/agent-handbook.md) for recipes, and [norn-authoring](crates/norn-authoring/README.md) for `@norn/authoring/v2` rules.

- Compile `@norn/authoring/v2` (typed Core / RuleIR v3 / ActionContract v2), `@norn/authoring`, or Rust definitions to canonical JSON IR via `norn compile` / `norn check --source`. Change the source and regenerate IR, OpenAPI and SDK outputs (`--client-out` or `norn-ts codegen --ts`); never edit generated artifacts directly.
- Downstream `norn.json` apps verify locally or in-browser (`norn check --source`, `norn test [--explore]`, `norn explain`, `norn mcp [--explore]`). Use `--foundation` (or `--base`) for base packs and `norn add` / `norn pack diff|update` for locked upstream packs. Never scaffold CI workflows in downstream templates.
- Use `RUSTUP_TOOLCHAIN=1.100.0`. After dependency changes run `bun scripts/ci/moon-crates.ts`. `norn-gate registry boundaries` lists each crate's allowed dependencies.
- Before pushing run `norn-gate check --no-cargo`. Use `norn-gate check --base REF` for the resolved graph and baseline comparisons. Keep guards and ceilings intact. Fund new tests by consolidating existing cases. Restrict ambient environment reads to the entry points in `norn-gate registry laws`.
- Prefer table-driven, property, snapshot or state-space checks. Report checked proofs, exhaustive finite checks, structural checks, runtime enforcement, samples and unknowns separately.
- Keep internal names out of tracked files, commits and pull requests.
