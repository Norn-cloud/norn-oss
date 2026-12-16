# Norn contributor rules

This repository contains the typed Core engine (`norn-core`), checker, kernel, hosts, CLI and authoring tools.
Start with [CONTRIBUTING.md](CONTRIBUTING.md) and [QUICK_START.md](QUICK_START.md).
Use [DESIGN.md](DESIGN.md) for UI boundaries, the [authoring handbook](docs/authoring/agent-handbook.md) for recipes, and [norn-authoring](crates/norn-authoring/README.md) for `@norn/authoring/v2` rules.

- Compile `@norn/authoring/v2` (typed Core / `RuleIR v3` / `ActionContract v2` / `EntityIR v2`) or Rust definitions to canonical JSON IR via `norn compile` / `norn check --source`. Change the source and regenerate IR, OpenAPI and SDK outputs (`--client-out` or `norn-ts codegen --ts`); never edit generated artifacts directly.
- Downstream `norn.json` apps verify locally or in-browser (`norn check --source`, `norn test [--explore]`, `norn explain`, `norn mcp [--explore]`). Use `--foundation` (or `--base`) for base packs and `norn add` / `norn pack diff|update` for locked upstream packs. Never scaffold CI workflows in downstream templates.
- Use `RUSTUP_TOOLCHAIN=1.100.0`. After dependency changes run `bun scripts/ci/moon-crates.ts`. `norn-gate registry boundaries` lists each crate's allowed dependencies.
- Before pushing run `norn-gate check` (guards, locks, name-gate, Verus, Spock, cargo; pass `--no-proofs` or `--no-cargo` to opt out). Keep guards intact and restrict ambient environment reads to `norn-gate registry laws`.
- PR CI runs Verus proofs, Spock specs, and fast deterministic checks; nightly/release runs `insta` snapshots, Hegel PBT, and VOPR/DPOR/model simulation. Report checked proofs, exhaustive finite checks, structural checks, runtime enforcement, samples and unknowns separately.
- Keep first-party source and tests free of comments, including doc, trailing and block comments. Preserve Rustdoc and executable examples in `#[doc = "..."]` or `#![doc = "..."]` attributes, and SDK references in Markdown or generated type metadata. Preserve literal test inputs and required tool directives. Do not add suppression markers. Run the repository’s source-comments guard.
- Keep internal names out of tracked files, commits and pull requests.
