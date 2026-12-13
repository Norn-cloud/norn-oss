# Norn contributor rules

This repository contains the engine, checker, hosts, CLI and authoring tools.
Start with [CONTRIBUTING.md](CONTRIBUTING.md) and [QUICK_START.md](QUICK_START.md).
Use [DESIGN.md](DESIGN.md) for UI boundaries and the [authoring handbook](docs/authoring/agent-handbook.md) for typed definitions.

- Compile TypeScript or Rust definitions to canonical JSON IR. Change the source and regenerate IR, OpenAPI and SDK outputs. Never edit generated artifacts directly.
- Downstream `norn.json` apps use local or in-browser checks. Run `norn check --source` locally. Never scaffold CI workflows in downstream templates.
- Use `RUSTUP_TOOLCHAIN=1.100.0`. After dependency changes run `python3 scripts/ci/moon_crates.py`. `norn-gate registry boundaries` lists each crate's allowed dependencies.
- Before pushing run `norn-gate check --no-cargo`. Use `norn-gate check --base REF` for the resolved graph and baseline comparisons. Keep guards and ceilings intact. Fund new tests by consolidating existing cases. Restrict ambient environment reads to the entry points in `norn-gate registry laws`.
- Prefer table-driven, property, snapshot or state-space checks. Report checked proofs, exhaustive finite checks, structural checks, runtime enforcement, samples and unknowns separately.
- Keep internal names out of tracked files, commits and pull requests.
