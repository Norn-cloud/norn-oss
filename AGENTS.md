# Norn Agent Rules

`Norn-cloud/norn-oss` is Norn's open engine, checker, kernel, cells, CLI (`norn`), and SDKs.

- **Declarative typed authoring:** Definitions compile from typed TypeScript (`tools/norn-ts`) or Rust to canonical JSON IR. Never hand-edit generated IR, OpenAPI specs, or SDKs.
- **Zero-CI downstream apps:** Downstream `norn.json` apps compile, format, and check locally or in-browser via `norn check --source` with zero CI; never scaffold `.github/workflows/` in downstream app templates.
- **Rust toolchain & workspace sync:** Pin `RUSTUP_TOOLCHAIN=1.100.0`. After changing any `Cargo.toml` dependencies, run `python3 scripts/ci/moon_crates.py`.
- **Guards & ceilings:** Run `norn-guard check --no-cargo` before pushing. Never weaken a guard, raise a `test-loc` ceiling, or add ambient `std::env::var*` reads outside the designated CLI/config entry points in `LAWS.toml`.
- **Verification bar:** Label evidence honestly (`checked proof`, `exhaustive-finite`, `structural`, `runtime-enforced`, `sampled`). Prefer table-driven, property (`Hegel`/`proptest`), snapshot (`insta`), DPOR, or Stateright tests over copy-pasted plain examples.
- **Public repo hygiene:** Keep internal/private tool names out of commits, PRs, and tracked files (`Name gate`).
- **Deep references:** Detailed CLI, authoring, and UI rules live in `CONTRIBUTING.md`, `QUICK_START.md`, `DESIGN.md`, and repo skills — do not duplicate them here.
